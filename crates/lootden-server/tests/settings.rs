//! Settings, Integrations: ported from the settings parts of the TS server's
//! test/retro-metadata.test.ts ("masks the new secrets", the source order) plus the
//! environment fallback and admin-only rules of settings/integrations.ts.

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
};
use http_body_util::BodyExt;
use lootden_server::{AppState, Config, app, db};
use serde_json::{Value, json};
use tower::ServiceExt;

struct T {
    router: Router,
    state: AppState,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

async fn make_app(tweak: impl FnOnce(&mut Config)) -> T {
    make_app_with(db::open_in_memory().unwrap(), tweak).await
}

async fn make_app_with(conn: rusqlite::Connection, tweak: impl FnOnce(&mut Config)) -> T {
    let (games, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut config = Config {
        games_dir: games.path().to_path_buf(),
        data_dir: data.path().to_path_buf(),
        api_token: "svc".into(),
        metadata_auto: false,
        ..Config::from_lookup(|_| None)
    };
    tweak(&mut config);
    let state = AppState::new(conn, &config).unwrap();
    T {
        router: app(state.clone(), None),
        state,
        _dirs: (games, data),
    }
}

impl T {
    async fn call(
        &self,
        method: Method,
        uri: &str,
        auth: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value, axum::http::HeaderMap) {
        let req = Request::builder().method(method).uri(uri).header("authorization", auth);
        let req = match body {
            Some(b) => req
                .header("content-type", "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), headers)
    }

    async fn put(&self, body: Value) -> (StatusCode, Value) {
        let (s, v, _) = self
            .call(Method::PUT, "/api/settings/integrations", "Bearer svc", Some(body))
            .await;
        (s, v)
    }
}

const SS_CREDS: fn() -> Value =
    || json!({ "devId": "dev", "devPassword": "devpw", "username": "me", "password": "mypw" });

#[tokio::test]
async fn masks_the_new_secrets() {
    let t = make_app(|_| {}).await;
    let (status, view) = t
        .put(json!({ "screenscraper": SS_CREDS(), "thegamesdb": { "apiKey": "tgdb-key" } }))
        .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let s = &view["settings"];
    assert_eq!(s["screenscraper"]["devId"], "dev");
    assert_eq!(s["screenscraper"]["devPassword"], "********");
    assert_eq!(s["screenscraper"]["password"], "********");
    assert_eq!(s["thegamesdb"]["apiKey"], "********");
    assert_eq!(s["rawg"]["apiKey"], "", "unset secrets stay empty, not masked");

    // Sending the mask back keeps the stored secret; the live config has the real one.
    let (_, again) = t
        .put(json!({ "screenscraper": { "devPassword": "********", "username": "other" } }))
        .await;
    assert_eq!(again["settings"]["screenscraper"]["username"], "other");
    let live = t.state.settings.get();
    assert_eq!(live.keys.screenscraper_dev_password, "devpw");
    assert_eq!(live.keys.thegamesdb_api_key, "tgdb-key");
    assert!(again["ready"].as_array().unwrap().iter().any(|r| r == "screenscraper"));

    // The stored row is the TS server's JSON, unmasked.
    let raw: String = t
        .state
        .with_db(|c, _| {
            Ok(
                c.query_row("SELECT value FROM settings WHERE key = 'integrations'", [], |r| {
                    r.get(0)
                })?,
            )
        })
        .await
        .unwrap();
    let stored: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(stored["screenscraper"]["devPassword"], "devpw");
    assert_eq!(stored["metadataOrder"]["pc"][0], json!({ "id": "igdb", "on": true }));

    // Testing a source: the local checks run; the services themselves aren't ported yet.
    let (status, body, _) = t
        .call(
            Method::POST,
            "/api/settings/integrations/launchbox/test",
            "Bearer svc",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body["error"], "Turn on the LaunchBox games database first");
    let (status, _, _) = t
        .call(Method::POST, "/api/settings/integrations/nope/test", "Bearer svc", None)
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn follows_the_admins_source_order() {
    let t = make_app(|c| {
        c.keys.screenscraper_dev_id = "dev".into();
        c.keys.screenscraper_dev_password = "devpw".into();
        c.keys.thegamesdb_api_key = "tgdb-key".into();
        c.keys.launchbox = true;
    })
    .await;
    let (status, view) = t
        .put(json!({ "metadataOrder": { "emulated": [
            { "id": "thegamesdb", "on": true },
            { "id": "launchbox", "on": true },
            { "id": "screenscraper", "on": false },
        ] } }))
        .await;
    assert_eq!(status, StatusCode::OK);
    let order: Vec<String> = view["settings"]["metadataOrder"]["emulated"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| format!("{}:{}", e["id"].as_str().unwrap(), e["on"]))
        .collect();
    assert_eq!(
        order,
        [
            "thegamesdb:true",
            "launchbox:true",
            "screenscraper:false",
            "igdb:true",
            "rawg:true",
            "steam:false"
        ],
        "missing sources are appended with their defaults"
    );
    let ready: Vec<&str> = view["ready"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_str().unwrap())
        .collect();
    assert!(ready.contains(&"screenscraper") && ready.contains(&"launchbox") && !ready.contains(&"igdb"));
    assert_eq!(
        view["fromEnvironment"],
        json!(["screenscraper", "thegamesdb", "launchbox"])
    );
    assert_eq!(
        t.state.settings.get().metadata_order_emulated,
        ["thegamesdb", "launchbox", "igdb", "rawg"]
    );
}

#[tokio::test]
async fn ui_values_win_and_empty_ones_fall_back_to_the_environment() {
    let t = make_app(|c| {
        c.public_url = "http://lan:8080".into();
        c.keys.rawg_api_key = "env-rawg".into();
    })
    .await;
    assert_eq!(t.state.settings.get().keys.rawg_api_key, "env-rawg");
    let (_, view) = t
        .put(json!({ "rawg": { "apiKey": "ui-rawg" }, "publicUrl": " https://games.example.com/ " }))
        .await;
    assert_eq!(view["settings"]["publicUrl"], "https://games.example.com");
    assert_eq!(view["callbackUrl"], "https://games.example.com/api/auth/oidc/callback");
    assert_eq!(t.state.settings.get().keys.rawg_api_key, "ui-rawg");
    // https now: session cookies are marked Secure.
    let (_, _, h) = t
        .call(
            Method::POST,
            "/api/auth/setup",
            "",
            Some(json!({ "username": "admin", "password": "password123" })),
        )
        .await;
    assert!(h["set-cookie"].to_str().unwrap().ends_with("; Secure"));

    let (_, cleared) = t.put(json!({ "rawg": { "apiKey": "" }, "publicUrl": "" })).await;
    assert_eq!(cleared["settings"]["rawg"]["apiKey"], "");
    assert_eq!(cleared["callbackUrl"], "http://lan:8080/api/auth/oidc/callback");
    assert_eq!(t.state.settings.get().keys.rawg_api_key, "env-rawg");

    let (status, err) = t.put(json!({ "publicUrl": "games.example.com" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(err["error"], "The public address must start with http:// or https://");
    let (status, err) = t.put(json!({ "oidc": { "issuer": "auth.example.com" } })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(err["error"], "The OIDC issuer must start with http:// or https://");
}

#[tokio::test]
async fn reads_settings_the_ts_server_saved_and_names_its_oidc_button() {
    let conn = db::open_in_memory().unwrap();
    // A row as the TS server writes it, from before ScreenScraper existed.
    let row = json!({
        "publicUrl": "",
        "igdb": { "clientId": "id", "clientSecret": "secret" },
        "metadataOrder": { "pc": [{ "id": "steam", "on": true }, { "id": "igdb", "on": false }] },
        "oidc": { "issuer": "https://auth.example.com", "clientId": "lootden", "clientSecret": "s", "name": "Authentik", "adminGroup": "admins", "autoCreate": false }
    });
    conn.execute(
        "INSERT INTO settings (key, value) VALUES ('integrations', ?)",
        [row.to_string()],
    )
    .unwrap();
    let t = make_app_with(conn, |_| {}).await;
    let live = t.state.settings.get();
    assert_eq!(live.keys.igdb_client_secret, "secret");
    assert_eq!(live.metadata_order_pc[..2], ["steam".to_string(), "rawg".to_string()]);
    assert_eq!(live.oidc.name, "Authentik");
    assert!(!live.oidc.auto_create);
    let (_, providers, _) = t.call(Method::GET, "/api/auth/providers", "", None).await;
    assert_eq!(providers["oidc"]["name"], "Authentik");
    let (_, view, _) = t
        .call(Method::GET, "/api/settings/integrations", "Bearer svc", None)
        .await;
    assert_eq!(view["settings"]["igdb"]["clientSecret"], "********");
    assert_eq!(view["settings"]["screenscraper"]["devId"], "");
}

#[tokio::test]
async fn only_admins_see_or_change_settings() {
    let t = make_app(|_| {}).await;
    let user = t
        .state
        .create_user(
            lootden_server::users::NewUser {
                username: "sam".into(),
                ..Default::default()
            },
            Some("password1".into()),
            false,
        )
        .await
        .unwrap();
    let token = t
        .state
        .with_db(move |c, _| Ok(lootden_server::auth::create_api_token(c, user.id, "t")?))
        .await
        .unwrap()
        .token;
    let bearer = format!("Bearer {token}");
    for (m, uri) in [
        (Method::GET, "/api/settings/integrations"),
        (Method::PUT, "/api/settings/integrations"),
        (Method::POST, "/api/settings/integrations/igdb/test"),
    ] {
        let (status, _, _) = t.call(m, uri, &bearer, Some(json!({}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }
    let (status, _, _) = t.call(Method::GET, "/api/settings/integrations", "", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
