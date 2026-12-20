//! Update checks, ported from the TS server's test/features.test.ts ("compares versions and
//! checks GOG for a newer installer").

mod harness;

use std::cmp::Ordering;

use harness::{FakeNet, Options, TestApp, json_resp, make_library, put};
use lootden_server::versions::{compare_versions, version_in};
use serde_json::{Value, json};

#[tokio::test]
async fn compares_versions_and_checks_gog_for_a_newer_installer() {
    assert_eq!(compare_versions("1.10.2", "1.9"), Ordering::Greater);
    assert_eq!(compare_versions("1.2", "1.2.0"), Ordering::Equal);
    assert_eq!(compare_versions("Build 120", "Build 99"), Ordering::Greater);
    assert_eq!(version_in("Patch 1.2.3 is live").as_deref(), Some("1.2.3"));
    assert_eq!(version_in("Halloween event!"), None);
    assert_eq!(version_in("Update 1.1.0.21 notes").as_deref(), Some("1.1.0.21"));
    assert_eq!(compare_versions("1.1.0.21", "1.1.0.19"), Ordering::Greater);

    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    put(root.path(), "Dredge v1.2.zip", "zip");
    let net = FakeNet::new(|req| {
        let host = url::Url::parse(&req.url)
            .unwrap()
            .host_str()
            .unwrap_or_default()
            .to_string();
        match host.as_str() {
            "embed.gog.com" => json_resp(
                200,
                json!({ "products": [{ "id": 42, "title": "DREDGE", "url": "/game/dredge" }] }),
            ),
            "api.gog.com" => json_resp(
                200,
                json!({ "downloads": { "installers": [{ "os": "windows", "version": "1.5.3" }] } }),
            ),
            _ => json_resp(404, json!("nope")),
        }
    });
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(net),
            ..Default::default()
        },
    )
    .await;
    let svc = "Bearer svc";
    let game = app.game(|g| g.title.to_lowercase().contains("dredge")).await;

    let check = app
        .req(axum::http::Method::POST, &format!("/api/games/{}/version", game.id))
        .auth(svc)
        .send()
        .await
        .json();
    assert_eq!(
        [&check["current"], &check["latest"], &check["source"], &check["behind"]],
        [&json!("1.2"), &json!("1.5.3"), &json!("gog"), &json!(true)]
    );
    assert_eq!(check["detail"], "GOG has v1.5.3; this copy is v1.2");
    assert_eq!(check["url"], "https://www.gog.com/game/dredge");
    // The cover's version pill hears about it straight away.
    let again = app.game(|g| g.id == game.id).await;
    assert_eq!(
        serde_json::to_value(again.store_version).unwrap(),
        json!({ "latest": "1.5.3", "source": "gog", "behind": true })
    );
    let updates = app.get("/api/updates", svc).await.json();
    assert_eq!(updates[0]["title"], json!(game.title));
    let stored = app.get(&format!("/api/games/{}/version", game.id), svc).await.json();
    assert_eq!(stored["latest"], "1.5.3");
    let alerts = app.get("/api/alerts", svc).await.json();
    assert_eq!(alerts["alerts"][0]["kind"], "updates");
    let home = app.get("/api/home", svc).await.json();
    assert!(
        home["sections"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s: &Value| s["id"] == "updates")
    );
}
