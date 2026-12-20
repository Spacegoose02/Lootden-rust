//! Library add-ons, ported from the TS server's test/addons.test.ts.

mod harness;

use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use harness::{FakeNet, Options, TestApp, json_resp, make_library, param, raw_resp, req_header};
use lootden_server::addons::guard::Resolver;
use lootden_server::addons::registry::Config;
use lootden_server::addons::types::{AddonCtx, AddonInfo, LibraryAddon, OwnedGame, field};
use lootden_server::addons::{consoles, stores};
use lootden_server::metadata::http::{BoxFuture, SharedFetch};
use lootden_shared::Role;
use lootden_shared::addons::AddonField;
use serde_json::{Value, json};

/// Every host is a public address, except nas.lan.
fn resolver() -> Resolver {
    Arc::new(|h: String| {
        Box::pin(async move {
            let ip: IpAddr = if h == "nas.lan" { "192.168.1.5" } else { "93.184.216.34" }
                .parse()
                .unwrap();
            vec![ip]
        })
    })
}

async fn app_with(fetch: Option<SharedFetch>, addons: Vec<Arc<dyn LibraryAddon>>) -> (TestApp, tempfile::TempDir) {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(
        root.path(),
        Options {
            fetch,
            ..Default::default()
        },
    )
    .await;
    app.state.addons.set_list(addons);
    app.state.addons.set_resolver(resolver());
    (app, root)
}

async fn put_account(app: &TestApp, who: &str, addon: &str, config: Value) -> harness::Res {
    app.req(Method::PUT, &format!("/api/addons/{addon}/account"))
        .auth(who)
        .json(json!({ "config": config }))
        .send()
        .await
}

fn pick(list: &Value, keys: &[&str]) -> Vec<Vec<Value>> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|g| keys.iter().map(|k| g[*k].clone()).collect())
        .collect()
}

/// A store whose owned games the test changes between syncs.
struct FakeStore {
    info: AddonInfo,
    owned: Arc<Mutex<Vec<OwnedGame>>>,
}

impl LibraryAddon for FakeStore {
    fn info(&self) -> &AddonInfo {
        &self.info
    }
    fn games<'a>(&'a self, ctx: &'a AddonCtx) -> BoxFuture<'a, Result<Vec<OwnedGame>, String>> {
        Box::pin(async move {
            if ctx.get("key") != "good" {
                return Err("Wrong API key".into());
            }
            Ok(self.owned.lock().unwrap().clone())
        })
    }
    fn launch_url(&self, id: &str) -> Option<String> {
        Some(format!("steam://rungameid/{id}"))
    }
}

fn owned(id: &str, title: &str, playtime: Option<i64>) -> OwnedGame {
    OwnedGame {
        external_id: id.into(),
        title: title.into(),
        playtime_seconds: playtime,
        ..Default::default()
    }
}

#[tokio::test]
async fn connects_an_account_per_person_syncs_its_games_and_masks_secrets() {
    let games = Arc::new(Mutex::new(Vec::new()));
    let fake = FakeStore {
        info: AddonInfo {
            id: "fake",
            name: "Fake Store",
            description: "For tests",
            homepage: None,
            fields: vec![
                AddonField {
                    required: true,
                    ..field("user", "User name")
                },
                AddonField {
                    secret: true,
                    required: true,
                    ..field("key", "API key")
                },
            ],
            sign_in: None,
        },
        owned: games.clone(),
    };
    let (app, _root) = app_with(None, vec![Arc::new(fake), Arc::new(stores::json_list())]).await;
    let sam = app.person("sam", Role::User).await;
    let kim = app.person("kim", Role::User).await;

    let list = app.get("/api/addons", &sam).await.json();
    assert_eq!(
        pick(&list, &["id", "account"]),
        vec![vec![json!("fake"), Value::Null], vec![json!("json-list"), Value::Null]]
    );

    let missing = put_account(&app, &sam, "fake", json!({ "user": "sam" })).await;
    assert_eq!(missing.status, StatusCode::BAD_REQUEST);
    assert!(missing.json()["error"].as_str().unwrap().contains("API key is needed"));

    let bad = put_account(&app, &sam, "fake", json!({ "user": "sam", "key": "nope" })).await;
    assert!(
        bad.json()["error"]
            .as_str()
            .unwrap()
            .contains("Fake Store: Wrong API key"),
        "{}",
        bad.text()
    );
    let failing = app.get("/api/addons", &sam).await.json()[0]["account"].clone();
    assert_eq!(failing["error"], "Wrong API key", "the error stays on the account");

    *games.lock().unwrap() = vec![owned("620", "Portal 2", Some(3600)), owned("999", "Hades", None)];
    let ok = put_account(&app, &sam, "fake", json!({ "user": "sam", "key": "good" }))
        .await
        .json();
    assert_eq!(ok["games"], 2);
    assert_eq!(
        ok["addons"][0]["account"]["config"],
        json!({ "user": "sam", "key": "********" })
    );
    assert_eq!(ok["addons"][0]["account"]["error"], Value::Null);

    let list = app.get("/api/store-games", &sam).await.json();
    assert_eq!(
        pick(&list, &["title", "store", "launchUrl", "playtimeSeconds"]),
        vec![
            vec![
                json!("Hades"),
                json!("Fake Store"),
                json!("steam://rungameid/999"),
                Value::Null
            ],
            vec![
                json!("Portal 2"),
                json!("Fake Store"),
                json!("steam://rungameid/620"),
                json!(3600)
            ],
        ]
    );
    let portal = app.game(|g| g.title.starts_with("Portal")).await;
    assert_eq!(
        list[1]["libraryGameId"],
        json!(portal.id),
        "matched to the LootDen copy by title"
    );
    assert_eq!(
        app.get("/api/store-games", &kim).await.json(),
        json!([]),
        "each person sees only their own"
    );

    // Saving with the masked key keeps it; a game gone from the store leaves the list.
    *games.lock().unwrap() = vec![owned("620", "Portal 2", Some(7200))];
    let again = put_account(&app, &sam, "fake", json!({ "user": "sam", "key": "********" }))
        .await
        .json();
    assert_eq!(again["games"], 1);
    let list = app.get("/api/store-games", &sam).await.json();
    assert_eq!(pick(&list, &["playtimeSeconds"]), vec![vec![json!(7200)]]);

    // Admins can switch an add-on off; its games are hidden and it can't be connected.
    let refused = app
        .req(Method::PUT, "/api/addons/fake")
        .auth(&sam)
        .json(json!({ "enabled": false }))
        .send()
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let admin = app.person("boss", Role::Admin).await;
    app.req(Method::PUT, "/api/addons/fake")
        .auth(&admin)
        .json(json!({ "enabled": false }))
        .send()
        .await;
    assert_eq!(app.get("/api/store-games", &sam).await.json(), json!([]));
    let off = put_account(&app, &kim, "fake", json!({ "user": "k", "key": "good" })).await;
    assert!(off.json()["error"].as_str().unwrap().contains("switched off"));
    app.req(Method::PUT, "/api/addons/fake")
        .auth(&admin)
        .json(json!({ "enabled": true }))
        .send()
        .await;

    let gone = app
        .req(Method::DELETE, "/api/addons/fake/account")
        .auth(&sam)
        .send()
        .await
        .json();
    assert_eq!(gone[0]["account"], Value::Null);
    assert_eq!(app.get("/api/store-games", &sam).await.json(), json!([]));
}

#[tokio::test]
async fn reads_a_json_games_list_and_keeps_people_off_the_servers_own_network() {
    let net = FakeNet::new(|req| match req.url.as_str() {
        "https://lists.example/hop" => raw_resp(302, &[("location", "http://nas.lan/games.json")], ""),
        "https://lists.example/games.json" => json_resp(
            200,
            json!({ "games": [
                { "id": 7, "title": "Dredge", "store": "itch", "launch": "itch://games/7", "playtimeMinutes": 90 },
                { "name": "No Id Game" },
                { "id": 8 }
            ] }),
        ),
        "http://nas.lan/games.json" => json_resp(200, json!([{ "title": "LAN Game" }])),
        _ => raw_resp(404, &[], "missing"),
    });
    let (app, _root) = app_with(Some(net), vec![Arc::new(stores::json_list())]).await;
    let sam = app.person("sam", Role::User).await;
    let admin = app.person("boss", Role::Admin).await;

    let r = put_account(
        &app,
        &sam,
        "json-list",
        json!({ "url": "https://lists.example/games.json" }),
    )
    .await;
    assert_eq!(r.json()["games"], 2, "{}", r.text());
    let games = app.get("/api/store-games?addon=json-list", &sam).await.json();
    assert_eq!(
        pick(&games, &["title", "externalId", "launchUrl", "playtimeSeconds"]),
        vec![
            vec![json!("Dredge"), json!("7"), json!("itch://games/7"), json!(5400)],
            vec![json!("No Id Game"), json!("No Id Game"), Value::Null, Value::Null],
        ]
    );

    let lan = put_account(&app, &sam, "json-list", json!({ "url": "http://nas.lan/games.json" })).await;
    assert!(
        lan.json()["error"].as_str().unwrap().contains("server's own network"),
        "{}",
        lan.text()
    );
    let hop = put_account(&app, &sam, "json-list", json!({ "url": "https://lists.example/hop" })).await;
    assert!(
        hop.json()["error"].as_str().unwrap().contains("server's own network"),
        "also after a redirect"
    );
    let by_admin = put_account(&app, &admin, "json-list", json!({ "url": "http://nas.lan/games.json" })).await;
    assert_eq!(by_admin.json()["games"], 1, "an admin's account may read the LAN");
}

#[tokio::test]
async fn steam_lists_owned_games_with_play_time_and_says_what_to_fix_when_private() {
    let games: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(Some(json!([
        { "appid": 620, "name": "Portal 2", "playtime_forever": 840, "rtime_last_played": 1760000000 },
        { "appid": 1145360, "name": "Hades", "playtime_forever": 0 }
    ]))));
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let (g, c) = (games.clone(), calls.clone());
    let net = FakeNet::new(move |req| {
        let u = url::Url::parse(&req.url).unwrap();
        c.lock().unwrap().push(format!("{}{}", u.host_str().unwrap(), u.path()));
        if u.host_str() == Some("steamcommunity.com") {
            return raw_resp(200, &[], "<profile><steamID64>76561197960287930</steamID64></profile>");
        }
        if param(&req.url, "key").as_deref() != Some("k") {
            return raw_resp(403, &[], "Forbidden");
        }
        assert_eq!(param(&req.url, "steamid").as_deref(), Some("76561197960287930"));
        match g.lock().unwrap().clone() {
            Some(list) => json_resp(200, json!({ "response": { "game_count": 2, "games": list } })),
            None => json_resp(200, json!({ "response": {} })),
        }
    });
    let (app, _root) = app_with(Some(net), vec![Arc::new(stores::steam())]).await;
    let sam = app.person("sam", Role::User).await;

    let bad = put_account(
        &app,
        &sam,
        "steam",
        json!({ "steamId": "gabelogannewell", "apiKey": "nope" }),
    )
    .await;
    assert!(
        bad.json()["error"].as_str().unwrap().contains("refused the API key"),
        "{}",
        bad.text()
    );
    let ok = put_account(
        &app,
        &sam,
        "steam",
        json!({ "steamId": "https://steamcommunity.com/id/gabelogannewell/", "apiKey": "k" }),
    )
    .await;
    assert_eq!(ok.json()["games"], 2, "{}", ok.text());
    assert!(
        calls
            .lock()
            .unwrap()
            .contains(&"steamcommunity.com/id/gabelogannewell/".to_string()),
        "custom URL names are resolved to the 64-bit id"
    );
    let list = app.get("/api/store-games?addon=steam", &sam).await.json();
    assert_eq!(
        pick(&list, &["title", "launchUrl", "playtimeSeconds", "storeUrl"]),
        vec![
            vec![
                json!("Hades"),
                json!("steam://rungameid/1145360"),
                Value::Null,
                json!("https://store.steampowered.com/app/1145360")
            ],
            vec![
                json!("Portal 2"),
                json!("steam://rungameid/620"),
                json!(50400),
                json!("https://store.steampowered.com/app/620")
            ],
        ]
    );
    assert!(
        list[1]["coverUrl"]
            .as_str()
            .unwrap()
            .ends_with("620/library_600x900.jpg")
    );
    assert_eq!(list[1]["lastPlayedAt"], "2025-10-09T08:53:20.000Z");

    *games.lock().unwrap() = None;
    let private = app.req(Method::POST, "/api/addons/steam/sync").auth(&sam).send().await;
    assert!(
        private.json()["error"]
            .as_str()
            .unwrap()
            .contains("Game details to Public"),
        "{}",
        private.text()
    );
    assert_eq!(
        app.get("/api/store-games?addon=steam", &sam)
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        2,
        "a failed sync keeps the last list"
    );
}

#[tokio::test]
async fn gog_signs_in_with_a_pasted_code_keeps_the_refreshed_token_and_pages_games() {
    assert_eq!(
        stores::gog_code("https://embed.gog.com/on_login_success?origin=client&code=abc123"),
        "abc123"
    );
    let issued = Arc::new(Mutex::new(0));
    let refresh_used = Arc::new(Mutex::new(Vec::<String>::new()));
    let (n, used) = (issued.clone(), refresh_used.clone());
    let net = FakeNet::new(move |req| {
        let u = url::Url::parse(&req.url).unwrap();
        if u.host_str() == Some("auth.gog.com") {
            let grant = param(&req.url, "grant_type");
            if grant.as_deref() == Some("authorization_code") && param(&req.url, "code").as_deref() != Some("abc123") {
                return json_resp(400, json!({ "error_description": "bad code" }));
            }
            if grant.as_deref() == Some("refresh_token") {
                used.lock().unwrap().push(param(&req.url, "refresh_token").unwrap());
            }
            let mut i = n.lock().unwrap();
            *i += 1;
            return json_resp(
                200,
                json!({ "access_token": format!("at{i}"), "refresh_token": format!("rt{i}") }),
            );
        }
        let auth = req_header(req, "authorization").unwrap_or("");
        assert!(auth.starts_with("Bearer at"), "{auth}");
        let page: i64 = param(&req.url, "page").unwrap().parse().unwrap();
        let products = if page == 1 {
            json!([
                { "id": 1, "title": "Dredge", "image": "//images.gog-statics.com/abc", "url": "/en/game/dredge" },
                { "id": 9, "title": "Soundtrack", "isGame": false }
            ])
        } else {
            json!([{ "id": 2, "title": "Hades", "image": "//images.gog-statics.com/def", "url": "/en/game/hades" }])
        };
        json_resp(200, json!({ "totalPages": 2, "products": products }))
    });
    let (app, _root) = app_with(Some(net), vec![Arc::new(stores::gog())]).await;
    let sam = app.person("sam", Role::User).await;

    assert!(
        put_account(&app, &sam, "gog", json!({})).await.json()["error"]
            .as_str()
            .unwrap()
            .contains("Sign in to GOG")
    );
    assert!(
        put_account(&app, &sam, "gog", json!({ "code": "old" })).await.json()["error"]
            .as_str()
            .unwrap()
            .contains("didn't accept that code")
    );
    let ok = put_account(
        &app,
        &sam,
        "gog",
        json!({ "code": "https://embed.gog.com/on_login_success?origin=client&code=abc123" }),
    )
    .await
    .json();
    assert_eq!(ok["games"], 2);
    assert_eq!(
        ok["addons"][0]["account"]["config"],
        json!({ "code": "" }),
        "the used code isn't kept or shown"
    );
    let raw: String = app
        .state
        .with_db(|c, _| Ok(c.query_row("SELECT config FROM addon_accounts", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert!(
        raw.starts_with("enc:v1:") && !raw.contains("rt1"),
        "the token is encrypted in the database"
    );
    let stored: Value = serde_json::from_str(&app.state.vault.decrypt(&raw).unwrap()).unwrap();
    assert_eq!(stored, json!({ "code": "", "refreshToken": "rt1" }));

    // Sync and Save (with the code left empty) use the refresh token, and keep the new one.
    app.req(Method::POST, "/api/addons/gog/sync").auth(&sam).send().await;
    put_account(&app, &sam, "gog", json!({ "code": "" })).await;
    assert_eq!(
        *refresh_used.lock().unwrap(),
        vec!["rt1".to_string(), "rt2".to_string()]
    );
    let games = app.get("/api/store-games?addon=gog", &sam).await.json();
    assert_eq!(
        pick(&games, &["title", "coverUrl", "storeUrl", "launchUrl"]),
        vec![
            vec![
                json!("Dredge"),
                json!("https://images.gog-statics.com/abc_392.jpg"),
                json!("https://www.gog.com/en/game/dredge"),
                json!("goggalaxy://openGameView/1")
            ],
            vec![
                json!("Hades"),
                json!("https://images.gog-statics.com/def_392.jpg"),
                json!("https://www.gog.com/en/game/hades"),
                json!("goggalaxy://openGameView/2")
            ],
        ]
    );
}

#[tokio::test]
async fn epic_signs_in_with_the_pasted_code_pages_the_library_and_keeps_only_games() {
    assert_eq!(
        stores::epic_code(
            r#"{"redirectUrl":"https://localhost/launcher/authorized?code=xyz","authorizationCode":"xyz","sid":null}"#
        ),
        "xyz"
    );
    let forms = Arc::new(Mutex::new(Vec::<String>::new()));
    let f2 = forms.clone();
    let net = FakeNet::new(move |req| {
        let u = url::Url::parse(&req.url).unwrap();
        if u.path().ends_with("/oauth/token") {
            let body = String::from_utf8(req.body.clone().unwrap_or_default()).unwrap();
            f2.lock().unwrap().push(body.clone());
            assert!(req_header(req, "authorization").unwrap_or("").starts_with("Basic "));
            let form = format!("https://x/?{body}");
            if param(&form, "grant_type").as_deref() == Some("authorization_code")
                && param(&form, "code").as_deref() != Some("xyz")
            {
                return json_resp(400, json!({ "errorCode": "invalid" }));
            }
            let n = f2.lock().unwrap().len();
            return json_resp(200, json!({ "access_token": "at", "refresh_token": format!("rt{n}") }));
        }
        let host = u.host_str().unwrap();
        if host.starts_with("library-service") {
            let second = param(&req.url, "cursor").as_deref() == Some("next");
            return json_resp(
                200,
                if second {
                    json!({ "records": [
                        { "namespace": "ue", "catalogItemId": "asset", "appName": "UEAsset" },
                        { "namespace": "fn", "catalogItemId": "dlc", "appName": "FnDlc" }
                    ], "responseMetadata": {} })
                } else {
                    json!({ "records": [
                        { "namespace": "sugar", "catalogItemId": "c1", "appName": "Sugar" },
                        { "namespace": "fn", "catalogItemId": "c2", "appName": "Fortnite" }
                    ], "responseMetadata": { "nextCursor": "next" } })
                },
            );
        }
        if host.starts_with("catalog") {
            let ns = u.path().split('/').nth(6).unwrap_or("").to_string();
            assert_ne!(ns, "ue", "Unreal assets aren't looked up");
            let all = json!({
                "c1": { "title": "Hades", "keyImages": [
                    { "type": "DieselGameBox", "url": "https://cdn/wide.jpg" },
                    { "type": "DieselGameBoxTall", "url": "https://cdn/tall.jpg" }
                ], "customAttributes": { "com.epicgames.app.productSlug": { "value": "hades" } } },
                "c2": { "title": "Fortnite", "keyImages": [] },
                "dlc": { "title": "Fortnite Pack", "mainGameItem": { "id": "c2" } }
            });
            let out: serde_json::Map<String, Value> = harness::params(&req.url, "id")
                .into_iter()
                .map(|id| (id.clone(), all[&id].clone()))
                .collect();
            return json_resp(200, Value::Object(out));
        }
        raw_resp(404, &[], "?")
    });
    let (app, _root) = app_with(Some(net), vec![Arc::new(stores::epic())]).await;
    let sam = app.person("sam", Role::User).await;
    assert!(
        put_account(&app, &sam, "epic", json!({ "code": "nope" })).await.json()["error"]
            .as_str()
            .unwrap()
            .contains("didn't accept that code")
    );
    let ok = put_account(&app, &sam, "epic", json!({ "code": r#"{"authorizationCode":"xyz"}"# })).await;
    assert_eq!(ok.json()["games"], 2, "{}", ok.text());
    let games = app.get("/api/store-games?addon=epic", &sam).await.json();
    assert_eq!(
        pick(&games, &["title", "externalId", "coverUrl", "storeUrl", "launchUrl"]),
        vec![
            vec![
                json!("Fortnite"),
                json!("Fortnite"),
                Value::Null,
                Value::Null,
                json!("com.epicgames.launcher://apps/fn%3Ac2%3AFortnite?action=launch&silent=true")
            ],
            vec![
                json!("Hades"),
                json!("Sugar"),
                json!("https://cdn/tall.jpg"),
                json!("https://store.epicgames.com/p/hades"),
                json!("com.epicgames.launcher://apps/sugar%3Ac1%3ASugar?action=launch&silent=true")
            ],
        ]
    );
    app.req(Method::POST, "/api/addons/epic/sync").auth(&sam).send().await;
    let last = format!("https://x/?{}", forms.lock().unwrap().last().unwrap());
    assert_eq!(
        (param(&last, "grant_type"), param(&last, "refresh_token")),
        (Some("refresh_token".into()), Some("rt2".into())),
        "later syncs use the kept refresh token"
    );
}

fn xbox_net(titles: Value) -> Arc<FakeNet> {
    FakeNet::new(move |req| {
        if req_header(req, "x-authorization") != Some("key") {
            return raw_resp(401, &[], "no");
        }
        json_resp(200, json!({ "xuid": "1", "titles": titles.clone() }))
    })
}

#[tokio::test]
async fn xbox_lists_played_games_not_apps() {
    let net = xbox_net(json!([
        { "titleId": "1324021490", "name": "Starfield", "type": "Game", "devices": ["PC", "XboxSeries"], "displayImage": "http://store-images.s-microsoft.com/a.png", "bingId": "9NCJSXWZTP88", "titleHistory": { "lastTimePlayed": "2026-10-01T10:00:00Z" } },
        { "titleId": "2", "name": "Halo 3", "type": "Game", "devices": ["Xbox360"] },
        { "titleId": "3", "name": "Netflix", "type": "App", "devices": ["XboxOne"] }
    ]));
    let (app, _root) = app_with(Some(net), vec![Arc::new(stores::xbox())]).await;
    let sam = app.person("sam", Role::User).await;
    let bad = put_account(&app, &sam, "xbox", json!({ "apiKey": "bad" })).await;
    assert!(
        bad.json()["error"].as_str().unwrap().contains("refused the key"),
        "{}",
        bad.text()
    );
    assert_eq!(
        put_account(&app, &sam, "xbox", json!({ "apiKey": "key" })).await.json()["games"],
        2
    );
    let games = app.get("/api/store-games?addon=xbox", &sam).await.json();
    assert_eq!(
        pick(&games, &["title", "coverUrl", "storeUrl", "launchUrl", "lastPlayedAt"]),
        vec![
            vec![json!("Halo 3"), Value::Null, Value::Null, Value::Null, Value::Null],
            vec![
                json!("Starfield"),
                json!("https://store-images.s-microsoft.com/a.png"),
                json!("https://www.xbox.com/games/store/x/9NCJSXWZTP88"),
                json!("msxbox://game/?productId=9NCJSXWZTP88"),
                json!("2026-10-01T10:00:00Z")
            ],
        ]
    );
}

#[tokio::test]
async fn xbox_console_lists_only_games_played_on_a_console_with_play_remotely() {
    let net = xbox_net(json!([
        { "titleId": "1", "name": "Starfield", "type": "Game", "devices": ["PC", "XboxSeries"], "displayImage": "http://store-images.s-microsoft.com/a.png", "bingId": "9NCJSXWZTP88", "titleHistory": { "lastTimePlayed": "2026-10-01T10:00:00Z" } },
        { "titleId": "2", "name": "Halo 3", "type": "Game", "devices": ["Xbox360"] },
        { "titleId": "3", "name": "Netflix", "type": "App", "devices": ["XboxOne"] },
        { "titleId": "4", "name": "Candy Crush", "type": "Game", "devices": ["Mobile", "PC"] }
    ]));
    let (app, _root) = app_with(Some(net), vec![Arc::new(consoles::xbox_console())]).await;
    let sam = app.person("sam", Role::User).await;
    let connect = |config: Value| put_account(&app, &sam, "xbox-console", config);
    assert!(
        connect(json!({ "apiKey": "bad" })).await.json()["error"]
            .as_str()
            .unwrap()
            .contains("refused the key")
    );
    assert!(
        connect(json!({ "apiKey": "key", "consoleId": "my xbox" })).await.json()["error"]
            .as_str()
            .unwrap()
            .contains("16 characters")
    );
    // Without a console id, Play remotely opens the console list; a game only played on a phone or a PC is left out.
    assert_eq!(
        connect(json!({ "apiKey": "key", "consoleId": "" })).await.json()["games"],
        2
    );
    let games = app.get("/api/store-games?addon=xbox-console", &sam).await.json();
    assert_eq!(
        pick(&games, &["title", "launchUrl"]),
        vec![
            vec![json!("Halo 3"), json!("https://www.xbox.com/play/consoles")],
            vec![json!("Starfield"), json!("https://www.xbox.com/play/consoles")],
        ]
    );
    assert_eq!(
        connect(json!({ "apiKey": "key", "consoleId": "f4001a2b3c4d5e6f" }))
            .await
            .json()["games"],
        2
    );
    let games = app.get("/api/store-games?addon=xbox-console", &sam).await.json();
    let launch = "https://www.xbox.com/play/consoles/launch/F4001A2B3C4D5E6F";
    assert_eq!(
        pick(&games, &["title", "launchUrl", "coverUrl", "storeUrl"]),
        vec![
            vec![json!("Halo 3"), json!(launch), Value::Null, Value::Null],
            vec![
                json!("Starfield"),
                json!(launch),
                json!("https://store-images.s-microsoft.com/a.png"),
                json!("https://www.xbox.com/games/store/x/9NCJSXWZTP88")
            ],
        ]
    );
}

async fn console_games(titles: Value) -> Result<Vec<OwnedGame>, String> {
    let net = FakeNet::new(move |_| json_resp(200, json!({ "content": { "titles": titles.clone() } })));
    let ctx = AddonCtx::new(Config::from([("apiKey".to_string(), "key".to_string())]), net);
    consoles::xbox_console().games(&ctx).await
}

#[tokio::test]
async fn xbox_console_keeps_titles_with_no_device_list_and_says_why_when_nothing_is_left() {
    let games = console_games(json!([
        { "titleId": "1", "name": "Grand Theft Auto VI", "type": "Game" },
        { "titleId": "2", "name": "Forza", "type": "Game", "devices": ["Scarlett"] },
        { "titleId": "3", "name": "Solitaire", "type": "Game", "devices": ["Win32"] }
    ]))
    .await
    .unwrap();
    assert_eq!(
        games.iter().map(|g| g.title.as_str()).collect::<Vec<_>>(),
        ["Grand Theft Auto VI", "Forza"]
    );
    assert!(
        console_games(json!([]))
            .await
            .unwrap_err()
            .contains("empty game history")
    );
    let err =
        console_games(json!([{ "titleId": "3", "name": "Solitaire", "type": "Game", "devices": ["Win32", "PC"] }]))
            .await
            .unwrap_err();
    assert!(
        err.contains("none played on an Xbox (devices it named: Win32, PC)"),
        "{err}"
    );
}

#[tokio::test]
async fn reads_openxbl_title_history_falling_back_to_the_old_address() {
    let game = json!({ "titleId": "1", "name": "Halo", "type": "Game", "devices": ["XboxSeries"] });
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let reply = |by_url: Value, seen: Arc<Mutex<Vec<String>>>| {
        FakeNet::new(move |req| {
            seen.lock().unwrap().push(req.url.clone());
            json_resp(200, by_url.get(&req.url).cloned().unwrap_or(json!({})))
        })
    };
    let net = reply(
        json!({ "https://api.xbl.io/v2/titles": { "content": { "titles": [game.clone()] }, "code": 200 } }),
        seen.clone(),
    );
    assert_eq!(
        stores::open_xbl_titles("key", net.as_ref()).await.unwrap(),
        vec![game.clone()]
    );
    assert_eq!(*seen.lock().unwrap(), vec!["https://api.xbl.io/v2/titles".to_string()]);
    seen.lock().unwrap().clear();
    let net = reply(
        json!({ "https://xbl.io/api/v2/player/titleHistory": { "titles": [game.clone()] } }),
        seen.clone(),
    );
    assert_eq!(stores::open_xbl_titles("key", net.as_ref()).await.unwrap(), vec![game]);
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            "https://api.xbl.io/v2/titles".to_string(),
            "https://xbl.io/api/v2/player/titleHistory".to_string()
        ]
    );
    let refused = FakeNet::new(|_| raw_resp(401, &[], "no"));
    assert!(
        stores::open_xbl_titles("bad", refused.as_ref())
            .await
            .unwrap_err()
            .contains("refused the key")
    );
}

#[tokio::test]
async fn itch_pages_through_owned_keys_and_keeps_only_games() {
    let net = FakeNet::new(|req| {
        let u = url::Url::parse(&req.url).unwrap();
        if !u.path().starts_with("/api/1/good/") {
            return json_resp(403, json!({ "errors": ["invalid key"] }));
        }
        let page: i64 = param(&req.url, "page").unwrap().parse().unwrap();
        let key = |id: i64, title: &str, class: &str| json!({ "game_id": id, "game": { "id": id, "title": title, "classification": class, "cover_url": format!("https://img.itch.zone/{id}.png"), "url": format!("https://dev.itch.io/{id}") } });
        let keys = match page {
            1 => json!([key(1, "Celeste Classic", "game"), key(2, "OST", "soundtrack")]),
            2 => json!([key(3, "Baba Is You", "game")]),
            _ => json!([]),
        };
        json_resp(200, json!({ "per_page": 2, "page": page, "owned_keys": keys }))
    });
    let (app, _root) = app_with(Some(net), vec![Arc::new(stores::itch())]).await;
    let sam = app.person("sam", Role::User).await;
    let bad = put_account(&app, &sam, "itch", json!({ "apiKey": "bad" })).await;
    assert!(
        bad.json()["error"].as_str().unwrap().contains("refused the API key"),
        "{}",
        bad.text()
    );
    assert_eq!(
        put_account(&app, &sam, "itch", json!({ "apiKey": "good" }))
            .await
            .json()["games"],
        2
    );
    let games = app.get("/api/store-games?addon=itch", &sam).await.json();
    assert_eq!(
        pick(&games, &["title", "launchUrl"]),
        vec![
            vec![json!("Baba Is You"), json!("itch://games/3")],
            vec![json!("Celeste Classic"), json!("itch://games/1")],
        ]
    );
}
