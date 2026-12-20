//! Store game pages, covers, a person's changes and plays started from LootDen, ported from the
//! TS server's test/store-games.test.ts (the pairing code tests are in tests/auth.rs).

mod harness;

use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use harness::{FakeNet, Options, TestApp, json_resp, make_library, param};
use lootden_server::addons::types::{AddonCtx, AddonInfo, LibraryAddon, OwnedGame, field};
use lootden_server::metadata::http::BoxFuture;
use lootden_shared::Role;
use lootden_shared::addons::AddonField;
use serde_json::{Value, json};

struct FakeSteam(AddonInfo);

impl LibraryAddon for FakeSteam {
    fn info(&self) -> &AddonInfo {
        &self.0
    }
    fn games<'a>(&'a self, _: &'a AddonCtx) -> BoxFuture<'a, Result<Vec<OwnedGame>, String>> {
        Box::pin(async {
            Ok(vec![OwnedGame {
                external_id: "620".into(),
                title: "Portal 2".into(),
                cover_url: Some("https://cdn.example/620.jpg".into()),
                ..Default::default()
            }])
        })
    }
}

fn fake_steam() -> Arc<dyn LibraryAddon> {
    Arc::new(FakeSteam(AddonInfo {
        id: "steam",
        name: "Steam",
        description: "For tests",
        homepage: None,
        fields: vec![AddonField {
            secret: true,
            required: true,
            ..field("key", "API key")
        }],
        sign_in: None,
    }))
}

/// The Steam store, as far as these tests need it: a search and one game's details.
async fn app() -> (TestApp, Arc<Mutex<Vec<String>>>, tempfile::TempDir) {
    let searches = Arc::new(Mutex::new(Vec::<String>::new()));
    let s = searches.clone();
    let net = FakeNet::new(move |req| {
        let u = url::Url::parse(&req.url).unwrap();
        if u.path() == "/api/storesearch/" {
            let term = param(&req.url, "term").unwrap_or_default();
            s.lock().unwrap().push(term.clone());
            return json_resp(
                200,
                if term == "Far Cry 6" {
                    json!({ "items": [{ "id": 2369390, "name": "Far Cry® 6", "type": "app" }] })
                } else {
                    json!({ "items": [] })
                },
            );
        }
        if u.path() == "/api/appdetails" {
            let id = param(&req.url, "appids").unwrap();
            let name = if id == "620" { "Portal 2" } else { "Far Cry® 6" };
            return json_resp(
                200,
                json!({ id.clone(): { "success": true, "data": {
                    "name": name, "steam_appid": id.parse::<i64>().unwrap(), "short_description": format!("About {name}"),
                    "genres": [{ "description": "Action" }], "screenshots": [{ "path_full": format!("https://shots.example/{id}.jpg") }],
                    "developers": ["Valve"]
                } } }),
            );
        }
        panic!("Unexpected network call in test: {}", req.url);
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
    app.state.addons.set_list(vec![fake_steam()]);
    app.state.addons.set_resolver(Arc::new(|_| {
        Box::pin(async { vec!["93.184.216.34".parse::<IpAddr>().unwrap()] })
    }));
    (app, searches, root)
}

async fn connect(app: &TestApp, who: &str) {
    let r = app
        .req(Method::PUT, "/api/addons/steam/account")
        .auth(who)
        .json(json!({ "config": { "key": "k" } }))
        .send()
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
}

#[tokio::test]
async fn finds_details_and_covers_by_title_even_for_games_only_on_the_pc() {
    let (app, searches, _root) = app().await;
    let sam = app.person("sam", Role::User).await;

    // A Ubisoft game the PC found: the server has never heard of it, so the title comes along.
    let res = app.get("/api/store-games/ubisoft/5266?title=FarCry6", &sam).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.text());
    let page = res.json();
    assert_eq!(page["game"], Value::Null);
    assert_eq!(page["info"]["name"], "Far Cry® 6");
    assert_eq!(page["info"]["summary"], "About Far Cry® 6");
    assert_eq!(
        page["coverUrl"],
        "https://cdn.cloudflare.steamstatic.com/steam/apps/2369390/library_600x900.jpg"
    );
    assert_eq!(page["backgroundUrl"], "https://shots.example/2369390.jpg");

    let cover = app.get("/api/store-games/ubisoft/5266/cover?title=FarCry6", &sam).await;
    assert_eq!(cover.status, StatusCode::FOUND);
    assert_eq!(cover.header("location"), page["coverUrl"].as_str());
    assert_eq!(
        *searches.lock().unwrap(),
        vec!["Far Cry 6".to_string()],
        "matched once, then remembered for everyone"
    );

    let none = app
        .get("/api/store-games/ubisoft/1/cover?title=Nothing%20Like%20It", &sam)
        .await;
    assert_eq!(none.status, StatusCode::NOT_FOUND);
    assert_eq!(
        app.get("/api/store-games/ubisoft/5266/cover?title=FarCry6", "")
            .await
            .status,
        StatusCode::UNAUTHORIZED,
        "signed-in people only"
    );
}

#[tokio::test]
async fn looks_a_store_game_up_again_on_refresh_keeping_its_match_when_nothing_is_found() {
    let (app, searches, _root) = app().await;
    let kim = app.person("kim", Role::User).await;
    let first = app
        .get("/api/store-games/ubisoft/5266?title=FarCry6", &kim)
        .await
        .json();
    assert_eq!(first["info"]["name"], "Far Cry® 6");
    app.state
        .with_db(|c, _| {
            c.execute(
                "UPDATE store_game_info SET info = ? WHERE provider = 'steam' AND provider_id = '2369390'",
                [json!({ "name": "Stale", "summary": null }).to_string()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let before = searches.lock().unwrap().len();
    let fresh = app
        .req(Method::POST, "/api/store-games/ubisoft/5266/refresh?title=FarCry6")
        .auth(&kim)
        .send()
        .await;
    assert_eq!(fresh.status, StatusCode::OK, "{}", fresh.text());
    assert_eq!(
        fresh.json()["info"]["name"],
        "Far Cry® 6",
        "details fetched again, not the month-old copy"
    );
    assert_eq!(searches.lock().unwrap().len(), before + 1, "matched by title again");

    // A title nothing matches now: the earlier match stays.
    let kept = app
        .req(
            Method::POST,
            "/api/store-games/ubisoft/5266/refresh?title=Totally%20Different",
        )
        .auth(&kim)
        .send()
        .await;
    assert_eq!(kept.json()["info"]["name"], "Far Cry® 6");
}

#[tokio::test]
async fn lets_each_person_rename_a_game_pick_another_match_and_set_their_own_art() {
    let (app, _searches, _root) = app().await;
    let sam = app.person("sam", Role::User).await;
    let kim = app.person("kim", Role::User).await;
    connect(&app, &sam).await;
    connect(&app, &kim).await;

    // A Steam game is matched straight by its app id.
    let page = app.get("/api/store-games/steam/620", &sam).await.json();
    assert_eq!(page["game"]["title"], "Portal 2");
    assert_eq!(page["info"]["provider"], "steam");
    assert_eq!(
        page["coverUrl"], "https://cdn.example/620.jpg",
        "the store's own cover first"
    );

    let put = |body: Value| {
        app.req(Method::PUT, "/api/store-games/steam/620")
            .auth(&sam)
            .json(body)
            .send()
    };
    let renamed = put(json!({ "title": "Portal Two" })).await.json();
    assert_eq!(renamed["game"]["title"], "Portal Two");
    let art = app
        .req(Method::PUT, "/api/store-games/steam/620/artwork/cover")
        .auth(&sam)
        .json(json!({ "url": "https://art.example/mine.png" }))
        .send()
        .await
        .json();
    assert_eq!(art["coverUrl"], "https://art.example/mine.png");
    let script = app
        .req(Method::PUT, "/api/store-games/steam/620/artwork/cover")
        .auth(&sam)
        .json(json!({ "url": "javascript:alert(1)" }))
        .send()
        .await;
    assert_eq!(script.status, StatusCode::BAD_REQUEST);

    let png = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
    let up = app
        .req(Method::PUT, "/api/store-games/steam/620/artwork/background")
        .auth(&sam)
        .bytes("image/png", png.clone())
        .send()
        .await;
    assert_eq!(up.status, StatusCode::OK, "{}", up.text());
    let bg = up.json()["backgroundUrl"].as_str().unwrap().to_string();
    assert!(bg.starts_with("/api/store-games/steam/620/background?v="), "{bg}");
    let served = app.get(&bg, &sam).await;
    assert_eq!(served.header("content-type"), Some("image/png"));
    assert_eq!(served.body, png);

    let list = app.get("/api/store-games", &sam).await.json();
    assert_eq!(list[0]["title"], "Portal Two");
    let cover = list[0]["coverUrl"].as_str().unwrap();
    assert!(cover.starts_with("/api/store-games/steam/620/cover?v="), "{cover}");
    assert_eq!(
        app.get(cover, &sam).await.header("location"),
        Some("https://art.example/mine.png")
    );

    // Kim's copy is untouched.
    let theirs = app.get("/api/store-games", &kim).await.json();
    assert_eq!(theirs[0]["title"], "Portal 2");
    assert_eq!(theirs[0]["coverUrl"], "https://cdn.example/620.jpg");
    assert_eq!(theirs[0]["artUrl"], "/api/store-games/steam/620/cover");

    // A different match, then back to the automatic one, and the store's title again.
    let bad = put(json!({ "match": { "provider": "steam", "providerId": "../etc" } })).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let other = put(json!({ "match": { "provider": "steam", "providerId": "2369390" } }))
        .await
        .json();
    assert_eq!(other["info"]["name"], "Far Cry® 6");
    assert_eq!(
        other["custom"]["match"],
        json!({ "provider": "steam", "providerId": "2369390" })
    );
    let back = put(json!({ "match": null, "title": null })).await.json();
    assert_eq!(back["info"]["name"], "Portal 2");
    assert_eq!(back["game"]["title"], "Portal 2");
    let reset = app
        .req(Method::DELETE, "/api/store-games/steam/620/artwork/cover")
        .auth(&sam)
        .send()
        .await
        .json();
    assert_eq!(reset["coverUrl"], "https://cdn.example/620.jpg");
}

#[tokio::test]
async fn games_started_from_lootden_count_as_their_last_play_for_that_person_only() {
    let (app, _searches, _root) = app().await;
    let sam = app.person("sam", Role::User).await;
    let kim = app.person("kim", Role::User).await;
    connect(&app, &sam).await;
    connect(&app, &kim).await;
    let portal = |who: String| {
        let app = &app;
        async move {
            let list = app.get("/api/store-games", &who).await.json();
            list.as_array()
                .unwrap()
                .iter()
                .find(|g| g["externalId"] == "620")
                .unwrap()["lastPlayedAt"]
                .clone()
        }
    };
    assert_eq!(portal(sam.clone()).await, Value::Null);

    let played = app
        .req(Method::POST, "/api/store-games/steam/620/played")
        .auth(&sam)
        .json(json!({ "title": "Portal 2" }))
        .send()
        .await;
    assert_eq!(played.status, StatusCode::OK);
    let at = played.json()["playedAt"].clone();
    assert_eq!(portal(sam.clone()).await, at);
    assert_eq!(portal(kim.clone()).await, Value::Null);

    // An Xbox console game only the app lists: the server keeps the play so the home page can order it.
    app.req(Method::POST, "/api/store-games/xbox-console/9NBLGGH4R315/played")
        .auth(&sam)
        .json(json!({ "title": "Forza Horizon 5" }))
        .send()
        .await;
    let plays = app.get("/api/store-games/plays", &sam).await.json();
    let mut seen: Vec<String> = plays
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            format!(
                "{}:{}:{}",
                p["addon"].as_str().unwrap(),
                p["externalId"].as_str().unwrap(),
                p["title"].as_str().unwrap()
            )
        })
        .collect();
    seen.sort();
    assert_eq!(
        seen,
        ["steam:620:Portal 2", "xbox-console:9NBLGGH4R315:Forza Horizon 5"]
    );
    assert_eq!(app.get("/api/store-games/plays", &kim).await.json(), json!([]));

    let odd = app
        .req(Method::POST, "/api/store-games/Not%20A%20Store/1/played")
        .auth(&sam)
        .send()
        .await;
    assert_eq!(odd.status, StatusCode::NOT_FOUND);
    let anon = app.req(Method::POST, "/api/store-games/steam/620/played").send().await;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn encrypts_store_account_secrets_and_ones_saved_before_encryption() {
    use lootden_server::{AppState, Config, db};
    let data = tempfile::tempdir().unwrap();
    let games = tempfile::tempdir().unwrap();
    let config = Config {
        games_dir: games.path().to_path_buf(),
        data_dir: data.path().to_path_buf(),
        ..Config::from_lookup(|_| None)
    };
    let conn = db::open_in_memory().unwrap();
    conn.execute(
        "INSERT INTO users (username, display_name, role, avatar, created_at) VALUES ('old', 'Old', 'user', 'a', '2026-01-01')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO addon_accounts (user_id, addon, config, connected_at) VALUES (1, 'steam', ?, '2026-01-01')",
        [r#"{"key":"plain-secret"}"#],
    )
    .unwrap();
    let state = AppState::new(conn, &config).unwrap();
    let raw: String = state
        .with_db(|c, _| Ok(c.query_row("SELECT config FROM addon_accounts WHERE user_id = 1", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert!(raw.starts_with("enc:v1:") && !raw.contains("plain-secret"), "{raw}");
    assert_eq!(state.vault.decrypt(&raw).unwrap(), r#"{"key":"plain-secret"}"#);
}
