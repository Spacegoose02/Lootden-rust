//! Alerts, the journal and backlog, and library stats, ported from the TS server's
//! test/features.test.ts (the wanted list and download client parts are in tests/wishlist.rs
//! and tests/downloads.rs).

mod harness;

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use harness::{FakeNet, Options, TestApp, json_resp, make_library};
use lootden_shared::Role;
use serde_json::{Value, json};

#[tokio::test]
async fn records_alerts_and_sends_the_switched_on_kinds_through_apprise() {
    let sent = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let s = sent.clone();
    let net = FakeNet::new(move |req| {
        let body: Value = serde_json::from_slice(req.body.as_deref().unwrap_or_default()).unwrap_or(Value::Null);
        s.lock().unwrap().push((req.url.clone(), body));
        json_resp(200, json!({ "ok": true }))
    });
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(net),
            configure: Some(Box::new(|c| c.public_url = "https://games.example".into())),
            ..Default::default()
        },
    )
    .await;
    let svc = "Bearer svc";
    app.state
        .with_db(|c, _| {
            let mut notify = lootden_server::downloads::settings::load(c)?.notify;
            notify["appriseUrl"] = json!("http://apprise:8000");
            notify["appriseTargets"] = json!("ntfys://lootden");
            notify["grabbed"] = json!(false);
            lootden_server::downloads::settings::save(c, &json!({ "notify": notify }))
                .map_err(lootden_server::AppError::BadRequest)?;
            Ok(())
        })
        .await
        .unwrap();
    app.state
        .notify(
            "released",
            "Hades is out",
            Some("Released 2026-10-01"),
            Some("/wishlist"),
            Default::default(),
        )
        .await;
    app.state
        .notify("grabbed", "Sent Hades", None, Some("/downloads"), Default::default())
        .await;
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1, "grabbed is switched off");
        assert_eq!(sent[0].0, "http://apprise:8000/notify");
        assert_eq!(sent[0].1["urls"], "ntfys://lootden");
        assert_eq!(sent[0].1["title"], "LootDen: Hades is out");
        assert!(
            sent[0].1["body"]
                .as_str()
                .unwrap()
                .contains("https://games.example/wishlist")
        );
    }
    let list = app.get("/api/alerts", svc).await.json();
    assert_eq!(list["unread"], 2);
    assert_eq!(list["alerts"][0]["title"], "Sent Hades");
    app.req(Method::POST, "/api/alerts/read").auth(svc).send().await;
    assert_eq!(app.get("/api/alerts", svc).await.json()["unread"], 0);
    let test = app.req(Method::POST, "/api/alerts/test").auth(svc).send().await;
    assert_eq!(test.status, StatusCode::OK, "{}", test.text());

    // The desktop app couldn't back up a game's saves: an alert for admins.
    let sam = app.person("sam", Role::User).await;
    let game = app.game(|g| g.title.starts_with("Portal")).await;
    let failed = app
        .req(Method::POST, &format!("/api/games/{}/saves/failed", game.id))
        .auth(&sam)
        .json(json!({ "device": "Den PC", "error": "disk full" }))
        .send()
        .await;
    assert_eq!(failed.status, StatusCode::OK, "{}", failed.text());
    let latest = app.get("/api/alerts", svc).await.json()["alerts"][0].clone();
    assert_eq!(latest["kind"], "saveFailed");
    assert_eq!(latest["title"], format!("Couldn't back up {}'s saves", game.title));
    assert_eq!(latest["body"], "Sam on Den PC: disk full");
    assert_eq!(app.get("/api/alerts", &sam).await.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn keeps_a_journal_and_backlog_per_profile_picks_from_it_and_counts_library_stats() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(root.path(), Options::default()).await;
    let sam = app.person("sam", Role::User).await;
    let pc: Vec<_> = app
        .games()
        .await
        .into_iter()
        .filter(|g| g.platform == "pc" && g.kind == lootden_shared::PackageKind::Game)
        .collect();
    let (a, b) = (&pc[0], &pc[1]);

    let empty = app.get("/api/backlog/roulette", &sam).await.json();
    assert_eq!(empty["from"], "unplayed", "falls back to unplayed games");

    let journal = |id: &str| format!("/api/games/{id}/journal");
    app.req(Method::PUT, &journal(&a.id))
        .auth(&sam)
        .json(json!({ "status": "backlog", "rating": 9 }))
        .send()
        .await;
    let j = app
        .req(Method::POST, &format!("/api/games/{}/journal/entries", b.id))
        .auth(&sam)
        .json(json!({ "text": "Beat the first boss" }))
        .send()
        .await
        .json();
    assert_eq!(j["status"], "playing", "writing about a game marks it as playing");
    let ja = app.get(&journal(&a.id), &sam).await.json();
    assert_eq!(
        (ja["status"].clone(), ja["rating"].clone()),
        (json!("backlog"), json!(5))
    );
    let bad = app
        .req(Method::PUT, &journal(&a.id))
        .auth(&sam)
        .json(json!({ "status": "someday" }))
        .send()
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);

    let backlog = app.get("/api/backlog", &sam).await.json();
    assert_eq!(backlog["counts"]["backlog"], 1);
    assert_eq!(backlog["counts"]["playing"], 1);
    let pick = app.get("/api/backlog/roulette", &sam).await.json();
    assert_eq!(
        (
            pick["game"]["id"].clone(),
            pick["from"].clone(),
            pick["poolSize"].clone()
        ),
        (json!(a.id), json!("backlog"), json!(1))
    );

    let entry = j["entries"][0]["id"].as_i64().unwrap();
    app.req(Method::DELETE, &format!("/api/journal/entries/{entry}"))
        .auth(&sam)
        .send()
        .await;
    assert_eq!(app.get(&journal(&b.id), &sam).await.json()["entries"], json!([]));

    // Other stores' games keep a journal too, under store:<addon>:<id>.
    let store = app.get("/api/games/store:steam:620/journal", &sam).await;
    assert_eq!(store.status, StatusCode::OK);
    assert_eq!(
        app.get("/api/games/nope/journal", &sam).await.status,
        StatusCode::NOT_FOUND
    );

    let stats = app.get("/api/stats/library", &sam).await.json();
    let listed = app.get("/api/games", &sam).await.json();
    assert_eq!(stats["gameCount"], json!(listed.as_array().unwrap().len()));
    assert_eq!(stats["addedByMonth"].as_array().unwrap().len(), 12);
    assert_eq!(stats["backlog"]["backlog"], 1);
    let biggest = stats["biggest"].as_array().unwrap();
    assert!(biggest[0]["bytes"].as_u64() >= biggest.last().unwrap()["bytes"].as_u64());
}
