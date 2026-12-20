//! Discord, ported from the Discord part of the TS server's test/house.test.ts (house watch's
//! reminders aren't ported yet).

mod harness;

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use harness::{FakeNet, Options, TestApp, json_resp, make_library};
use lootden_server::integrations::discord::{self, Unlock};
use lootden_shared::Role;
use serde_json::{Value, json};

#[tokio::test]
async fn posts_to_discord_through_a_webhook() {
    let posts = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let p = posts.clone();
    let net = FakeNet::new(move |req| {
        if req.url.starts_with("https://discord.com/api/webhooks/") {
            let body = serde_json::from_slice(req.body.as_deref().unwrap_or_default()).unwrap();
            p.lock().unwrap().push((req.url.clone(), body));
            return json_resp(200, json!({}));
        }
        json_resp(404, json!({}))
    });
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(net),
            ..Default::default()
        },
    )
    .await;
    let admin = app.person("boss", Role::Admin).await;
    let titles = || {
        posts
            .lock()
            .unwrap()
            .iter()
            .map(|(_, b)| b["embeds"][0]["title"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };

    // A bad webhook is refused, a good one is masked.
    let bad = app
        .req(Method::PUT, "/api/discord")
        .auth(&admin)
        .json(json!({ "webhookUrl": "https://evil.example/hook" }))
        .send()
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        app.req(Method::POST, "/api/discord/test")
            .auth(&admin)
            .send()
            .await
            .status,
        StatusCode::BAD_GATEWAY
    );
    let saved = app
        .req(Method::PUT, "/api/discord")
        .auth(&admin)
        .json(json!({ "webhookUrl": "https://discord.com/api/webhooks/123/abc-DEF?x=1" }))
        .send()
        .await
        .json();
    assert_eq!(saved["webhookUrl"], "********");
    assert_eq!(saved["connected"], true);
    assert_eq!(saved["achievements"], "rare");
    assert_eq!(
        app.req(Method::POST, "/api/discord/test")
            .auth(&admin)
            .send()
            .await
            .status,
        StatusCode::OK
    );
    assert!(
        posts
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .0
            .ends_with("/123/abc-DEF?wait=true")
    );
    assert_eq!(posts.lock().unwrap().last().unwrap().1["username"], "LootDen");

    // Game nights are posted when they're made.
    app.person("ben", Role::User).await;
    let ben: i64 = app
        .state
        .with_db(|c, _| Ok(c.query_row("SELECT id FROM users WHERE username = 'ben'", [], |r| r.get(0))?))
        .await
        .unwrap();
    let night = app
        .req(Method::POST, "/api/game-nights")
        .auth(&admin)
        .json(json!({ "title": "Mario night", "date": "2030-01-05", "time": "19:00", "players": [ben] }))
        .send()
        .await;
    assert_eq!(night.status, StatusCode::OK, "{}", night.text());
    for _ in 0..50 {
        if titles().iter().any(|t| t == "📅 Mario night") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(titles().iter().any(|t| t == "📅 Mario night"));
    let night_post = posts.lock().unwrap().last().unwrap().1.clone();
    assert_eq!(
        night_post["embeds"][0]["description"],
        "Saturday 5 January at 19:00\nWith Ben"
    );

    // Rare achievements only, by default.
    let unlocks = [
        Unlock {
            name: "Common".into(),
            rarity: Some(60.0),
        },
        Unlock {
            name: "Tricky".into(),
            rarity: Some(4.2),
        },
    ];
    discord::achievements(&app.state, "Ben", "Portal 2", Some(true), &unlocks).await;
    let last = posts.lock().unwrap().last().unwrap().1.clone();
    assert_eq!(last["embeds"][0]["title"], "🏆 Ben unlocked \"Tricky\" in Portal 2");
    assert_eq!(last["embeds"][0]["description"], "Only 4.2% of players have it.");

    app.req(Method::PUT, "/api/discord")
        .auth(&admin)
        .json(json!({ "kidSafeOnly": true }))
        .send()
        .await;
    let before = posts.lock().unwrap().len();
    discord::finished(&app.state, "Ben", "x", "Grown-up game", None, "done").await;
    assert_eq!(
        posts.lock().unwrap().len(),
        before,
        "kid-safe only leaves unknown games out"
    );
    discord::finished(&app.state, "Ben", "x", "Portal 2", Some(true), "completed").await;
    assert_eq!(titles().last().unwrap(), "💯 Ben completed Portal 2");
}
