//! Virus scans before an import joins the library: ported from the scan case of the TS server's
//! test/features.test.ts. The ClamAV output parser is a unit test in `scans`.

mod harness;

use axum::http::Method;
use harness::{Options, TestApp, make_library};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SVC: &str = "Bearer svc";

/// A fake clamd: flags anything with "bad" in the path.
async fn fake_clamd() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.ends_with(b"\0") {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                let answer = if text.starts_with("zPING") {
                    "PONG\0".to_string()
                } else {
                    let target = &text["zMULTISCAN ".len()..text.len() - 1];
                    if target.contains("bad") {
                        format!("{target}/game.exe: Win.Test.Eicar FOUND\0")
                    } else {
                        format!("{target}: OK\0")
                    }
                };
                let _ = sock.write_all(answer.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    port
}

async fn set_scan(app: &TestApp, scan: Value) {
    app.state
        .with_db(move |c, _| {
            c.execute(
                "INSERT INTO settings (key, value) VALUES ('connectors', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [json!({ "scan": scan }).to_string()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn scans_imports_with_clamav_and_holds_flagged_ones_for_review() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let port = fake_clamd().await;
    let app = TestApp::new(root.path(), Options::default()).await;
    set_scan(
        &app,
        json!({ "clamav": "clamd", "clamdHost": "127.0.0.1", "clamdPort": port, "virusTotalKey": "", "hold": true }),
    )
    .await;
    let test = app.req(Method::POST, "/api/scans/test").auth(SVC).send().await;
    assert_eq!(test.status, 200, "{}", test.text());
    assert!(test.json()["message"].as_str().unwrap().contains("ClamAV answered"));

    let good = root.path().join("Good Game");
    let bad = root.path().join("bad game");
    for dir in [&good, &bad] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("game.exe"), "x").unwrap();
    }
    assert_eq!(
        app.state.after_import(&good, "Good Game").await.unwrap(),
        Some(good.clone())
    );
    assert_eq!(app.state.after_import(&bad, "bad game").await.unwrap(), None);
    assert!(!bad.exists(), "moved out of the games folder");
    let alerts = app.get("/api/alerts", SVC).await.json();
    assert_eq!(alerts["alerts"][0]["kind"], "flagged", "{alerts}");

    let scans = app.get("/api/scans", SVC).await.json();
    let held = scans
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["status"] == "flagged")
        .unwrap()
        .clone();
    assert!(held["findings"][0]["threat"].as_str().unwrap().contains("Eicar"));
    assert_eq!(held["findings"][0]["file"], "bad game/game.exe");
    assert!(held["heldPath"].as_str().unwrap().contains(".held"));
    assert_eq!(
        scans
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["status"] == "clean")
            .count(),
        1
    );

    let wrong = app
        .req(Method::POST, &format!("/api/scans/{}", held["id"]))
        .auth(SVC)
        .json(json!({ "action": "keep" }))
        .send()
        .await;
    assert_eq!(wrong.status, 400);
    let released = app
        .req(Method::POST, &format!("/api/scans/{}", held["id"]))
        .auth(SVC)
        .json(json!({ "action": "release" }))
        .send()
        .await;
    assert_eq!(released.status, 200, "{}", released.text());
    assert!(bad.exists());
    assert_eq!(released.json()[0]["status"], "released");
    // Nothing is held under it any more.
    let again = app
        .req(Method::POST, &format!("/api/scans/{}", held["id"]))
        .auth(SVC)
        .json(json!({ "action": "delete" }))
        .send()
        .await;
    assert_eq!(again.status, 400);
    assert_eq!(again.json()["error"], "Nothing held under that id");
}

#[tokio::test]
async fn scanning_off_lets_imports_through_and_the_test_says_so() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(root.path(), Options::default()).await;
    let game = root.path().join("Some Game");
    std::fs::create_dir_all(&game).unwrap();
    assert_eq!(
        app.state.after_import(&game, "Some Game").await.unwrap(),
        Some(game.clone())
    );
    assert_eq!(app.get("/api/scans", SVC).await.json(), json!([]));
    let test = app.req(Method::POST, "/api/scans/test").auth(SVC).send().await;
    assert_eq!(test.status, 400);
    assert!(test.json()["error"].as_str().unwrap().contains("Scanning is off"));
    // A broken scanner doesn't block the import; it's recorded.
    set_scan(
        &app,
        json!({ "clamav": "clamd", "clamdHost": "127.0.0.1", "clamdPort": 1, "hold": true }),
    )
    .await;
    assert_eq!(
        app.state.after_import(&game, "Some Game").await.unwrap(),
        Some(game.clone())
    );
    assert_eq!(app.get("/api/scans", SVC).await.json()[0]["status"], "error");
    let player = app.person("player", lootden_shared::Role::User).await;
    assert_eq!(app.get("/api/scans", &player).await.status, 403);
}
