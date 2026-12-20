//! Steam Workshop, ported from the TS server's test/workshop.test.ts.

mod harness;

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use harness::{Options, TestApp, make_library};
use lootden_server::metadata::http::{BoxFuture, Fetch, Req, Resp};
use lootden_shared::Role;
use serde_json::{Value, json};

/// Steam's Workshop API, as far as these tests need it.
#[derive(Default)]
struct Steam {
    calls: Mutex<Vec<String>>,
}

impl Fetch for Steam {
    fn fetch(&self, req: Req) -> BoxFuture<'_, Result<Resp, String>> {
        self.calls.lock().unwrap().push(req.url.clone());
        let r = if req.url.ends_with("/ISteamRemoteStorage/GetPublishedFileDetails/v1/") {
            let body = String::from_utf8(req.body.clone().unwrap_or_default()).unwrap();
            let ids: Vec<String> = body
                .split('&')
                .filter(|kv| kv.starts_with("publishedfileids"))
                .map(|kv| kv.split_once('=').unwrap().1.to_string())
                .collect();
            let details: Vec<Value> = ids
                .iter()
                .map(|id| {
                    if id == "999999" {
                        json!({"publishedfileid": id, "result": 9})
                    } else {
                        json!({"publishedfileid": id, "result": 1, "title": format!("Item {id}"),
                            "consumer_app_id": if id == "777777" { 400 } else { 620 }, "file_size": "2048",
                            "lifetime_subscriptions": 12, "short_description": "[b]Bold[/b] hats"})
                    }
                })
                .collect();
            Ok(Resp {
                status: 200,
                headers: vec![],
                body: json!({"response": {"publishedfiledetails": details}})
                    .to_string()
                    .into_bytes(),
            })
        } else {
            Err(format!("Unexpected network call in test: {}", req.url))
        };
        Box::pin(async move { r })
    }

    fn rate_limited(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn admins_set_the_app_id_and_mods_folder_and_pasted_items_are_looked_up() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let steam = Arc::new(Steam::default());
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(steam.clone()),
            ..Default::default()
        },
    )
    .await;
    let game = app.game(|g| g.title.starts_with("Portal")).await;
    let admin = app.person("boss", Role::Admin).await;
    let sam = app.person("sam", Role::User).await;
    let kid = app.kid("kiddo").await;
    let url = format!("/api/games/{}/workshop", game.id);

    assert_eq!(
        app.get(&url, &sam).await.json(),
        json!({"appId": null, "modsPath": "", "canBrowse": false})
    );
    assert_eq!(app.get(&url, &kid).await.status, StatusCode::FORBIDDEN);
    let put = |who: &str, body: Value| app.req(Method::PUT, &url).auth(who).json(body).send();
    assert_eq!(
        put(&sam, json!({"appId": "620", "modsPath": "Mods"})).await.status,
        StatusCode::FORBIDDEN
    );
    for mods in ["../Windows", "C:/Games", "/etc", "Mods/../.."] {
        assert_eq!(
            put(&admin, json!({"appId": "620", "modsPath": mods})).await.status,
            StatusCode::BAD_REQUEST,
            "{mods}"
        );
    }
    assert_eq!(
        put(&admin, json!({"appId": "abc", "modsPath": ""})).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        put(&admin, json!({"appId": "620", "modsPath": "Content\\Workshop\\"}))
            .await
            .json(),
        json!({"appId": "620", "modsPath": "Content/Workshop", "canBrowse": false})
    );

    let ids =
        lootden_server::http::uri_component("https://steamcommunity.com/sharedfiles/filedetails/?id=1234567 999999");
    let found = app.get(&format!("{url}/items?ids={ids}"), &sam).await.json();
    assert_eq!(found["total"], 1);
    assert_eq!(
        found["items"][0],
        json!({
            "id": "1234567",
            "appId": "620",
            "title": "Item 1234567",
            "previewUrl": null,
            "sizeBytes": 2048,
            "updatedAt": null,
            "subscriptions": 12,
            "summary": "Bold hats",
            "url": "https://steamcommunity.com/sharedfiles/filedetails/?id=1234567",
        })
    );
    let other = app.get(&format!("{url}/items?ids=777777"), &sam).await;
    assert_eq!(other.status, StatusCode::BAD_REQUEST);
    assert!(other.json()["error"].as_str().unwrap().contains("different game"));
    assert_eq!(
        app.get(&format!("{url}/items?ids=nope"), &sam).await.status,
        StatusCode::BAD_REQUEST
    );

    // Browsing needs a Steam Web API key, which nobody has saved here.
    assert_eq!(
        app.get(&format!("{url}/items?q=hats"), &sam).await.status,
        StatusCode::BAD_GATEWAY
    );
    assert!(!steam.calls.lock().unwrap().iter().any(|c| c.contains("QueryFiles")));
}

#[tokio::test]
async fn games_bought_on_steam_look_items_up_by_app_id() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(Arc::new(Steam::default())),
            ..Default::default()
        },
    )
    .await;
    let sam = app.person("sam2", Role::User).await;
    let kid = app.kid("kiddo2").await;
    assert_eq!(
        app.get("/api/store-games/steam/620/workshop", &sam).await.json(),
        json!({"appId": "620", "modsPath": "", "canBrowse": false})
    );
    assert_eq!(
        app.get("/api/store-games/steam/620/workshop", &kid).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/api/store-games/steam/abc/workshop", &sam).await.status,
        StatusCode::NOT_FOUND
    );
    let found = app
        .get("/api/store-games/steam/620/workshop/items?ids=111111", &sam)
        .await
        .json();
    assert_eq!(found["items"][0]["id"], "111111");
    assert_eq!(found["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        app.get("/api/store-games/steam/620/workshop/items?ids=777777", &sam)
            .await
            .status,
        StatusCode::BAD_REQUEST,
        "another game's item"
    );
}
