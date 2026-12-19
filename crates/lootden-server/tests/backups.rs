//! Database backups, ported from the TS server's test/organize.test.ts ("database backups").

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
};
use http_body_util::BodyExt;
use lootden_server::backups::{PENDING_RESTORE, apply_pending_restore, list, prune, set_settings};
use lootden_server::{AppState, Config, app, auth, db, users};
use lootden_shared::Role;
use serde_json::Value;
use tower::ServiceExt;

async fn send(
    router: &Router,
    method: Method,
    uri: &str,
    auth: &str,
    ct: Option<&str>,
    body: Vec<u8>,
) -> (StatusCode, Vec<u8>) {
    let mut req = Request::builder().method(method).uri(uri).header("authorization", auth);
    if let Some(ct) = ct {
        req = req.header("content-type", ct);
    }
    let res = router
        .clone()
        .oneshot(req.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = res.status();
    (status, res.into_body().collect().await.unwrap().to_bytes().to_vec())
}

fn json(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap_or(Value::Null)
}

#[tokio::test]
async fn makes_lists_uploads_and_restores_backups() {
    let (games, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let config = Config {
        games_dir: games.path().to_path_buf(),
        data_dir: data.path().to_path_buf(),
        metadata_auto: false,
        ..Config::from_lookup(|_| None)
    };
    let state = AppState::new(db::open_in_memory().unwrap(), &config).unwrap();
    let router = app(state.clone(), None);
    let person = |name: &'static str, role: Role| {
        let state = state.clone();
        async move {
            let u = state
                .create_user(
                    users::NewUser {
                        username: name.into(),
                        role: Some(role),
                        ..Default::default()
                    },
                    Some("password1".into()),
                    false,
                )
                .await
                .unwrap();
            let t = state
                .with_db(move |c, _| Ok(auth::create_api_token(c, u.id, "t")?))
                .await
                .unwrap();
            format!("Bearer {}", t.token)
        }
    };
    let admin = person("boss", Role::Admin).await;
    let kid = person("kid", Role::User).await;
    assert_eq!(
        send(&router, Method::GET, "/api/backups", &kid, None, vec![]).await.0,
        StatusCode::FORBIDDEN
    );

    let (_, made) = send(&router, Method::POST, "/api/backups", &admin, None, vec![]).await;
    let made = json(&made);
    assert_eq!(made["backups"].as_array().unwrap().len(), 1);
    assert_eq!(made["settings"], serde_json::json!({ "daily": true, "keep": 7 }));
    let name = made["backups"][0]["name"].as_str().unwrap().to_string();
    let m = name
        .strip_prefix("lootden-")
        .unwrap()
        .strip_suffix("-manual.db")
        .unwrap();
    assert!(m.len() == 15 && m.as_bytes()[8] == b'-', "{name}");
    let (status, download) = send(
        &router,
        Method::GET,
        &format!("/api/backups/{name}"),
        &admin,
        None,
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(&download[..15], b"SQLite format 3");

    // Upload: a different second, so the name differs from the manual one.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let (status, up) = send(
        &router,
        Method::POST,
        "/api/backups/upload",
        &admin,
        Some("application/octet-stream"),
        download.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&up));
    assert_eq!(json(&up)["backups"].as_array().unwrap().len(), 2);
    let (status, junk) = send(
        &router,
        Method::POST,
        "/api/backups/upload",
        &admin,
        Some("application/octet-stream"),
        b"not a database at all".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        json(&junk)["error"]
            .as_str()
            .unwrap()
            .contains("isn't a LootDen backup")
    );
    let (status, _) = send(
        &router,
        Method::POST,
        "/api/backups/upload",
        &admin,
        Some("text/plain"),
        download.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

    let (_, staged) = send(
        &router,
        Method::POST,
        &format!("/api/backups/{name}/restore"),
        &admin,
        None,
        vec![],
    )
    .await;
    assert_eq!(json(&staged)["pendingRestore"], true);
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/backups/..%2Fsecret.key",
            &admin,
            None,
            vec![]
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );

    // The next start swaps it in, keeping the old database.
    let live = data.path().join("lootden.db");
    drop(db::open(&live).unwrap());
    assert_eq!(apply_pending_restore(data.path(), &live), Ok(true));
    assert!(data.path().join("lootden.db.before-restore").exists());
    assert!(!data.path().join(PENDING_RESTORE).exists());
    let restored = db::open(&live).unwrap();
    let n: i64 = restored
        .query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))
        .unwrap();
    assert!(n >= 2);
    drop(restored);

    let d = data.path().to_path_buf();
    state
        .with_db(move |c, _| {
            set_settings(c, None, Some(1.0))?;
            prune(c, &d)?;
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(list(data.path()).len(), 1);
    std::fs::write(data.path().join(PENDING_RESTORE), "x").unwrap();
    assert!(
        apply_pending_restore(data.path(), &live)
            .unwrap_err()
            .contains("isn't a LootDen backup")
    );
    assert_eq!(
        &std::fs::read(&live).unwrap()[..15],
        b"SQLite format 3",
        "a bad restore leaves the database alone"
    );

    // Cancel a staged restore.
    let (_, after) = send(&router, Method::DELETE, "/api/backups/restore", &admin, None, vec![]).await;
    assert_eq!(json(&after)["pendingRestore"], false);
    let (_, s) = send(
        &router,
        Method::PUT,
        "/api/backups/settings",
        &admin,
        Some("application/json"),
        br#"{"daily":false,"keep":3}"#.to_vec(),
    )
    .await;
    assert_eq!(json(&s)["settings"], serde_json::json!({ "daily": false, "keep": 3 }));
}
