//! Save sync, ported from the TS server's test/saves.test.ts, the Ludusavi part of
//! integrations.test.ts and the browser save-state case of romcheck.test.ts.

mod harness;

use axum::http::{Method, StatusCode};
use harness::{Options, TestApp, make_library, put};
use lootden_server::metadata::http::{BoxFuture, Fetch, Req, Resp};
use lootden_server::saves::ludusavi::{LudusaviManifest, manifest_path_to_template, parse_game_block};
use lootden_server::saves::store::KEEP_SAVES;
use lootden_shared::Role;
use serde_json::{Value, json};

const MANIFEST: &str = include_str!("fixtures/ludusavi-manifest.yaml");

#[tokio::test]
async fn keeps_each_players_backups_private_and_prunes_old_ones() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(root.path(), Options::default()).await;
    let game = app.games().await.remove(0);
    let alice = app.person("alice", Role::User).await;
    let bob = app.person("bob", Role::User).await;
    let admin = app.person("boss", Role::Admin).await;
    let url = format!("/api/games/{}/saves", game.id);
    let upload = |who: &str, body: &str, runner: Option<&str>| {
        let q = runner
            .map(|r| format!("&runner={}", lootden_server::http::uri_component(r)))
            .unwrap_or_default();
        app.req(Method::POST, &format!("{url}?device=Ally{q}"))
            .auth(who)
            .bytes("application/octet-stream", body.as_bytes().to_vec())
            .send()
    };

    let first = upload(&alice, "PK-save-1", None).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.text());
    let first = first.json();
    assert_eq!(first["device"], "Ally");
    assert_eq!(first["size"], 9);
    assert_eq!(first["runner"], Value::Null);
    let first_url = format!("{url}/{}", first["id"]);

    let got = app.get(&first_url, &alice).await;
    assert_eq!(got.text(), "PK-save-1");
    assert_eq!(got.header("content-type"), Some("application/zip"));

    // Bob can't see or delete Alice's saves.
    assert_eq!(app.get(&url, &bob).await.json(), json!([]));
    assert_eq!(app.get(&first_url, &bob).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        app.req(Method::DELETE, &first_url).auth(&bob).send().await.status,
        StatusCode::NOT_FOUND
    );

    assert_eq!(upload(&alice, "", None).await.status, StatusCode::BAD_REQUEST);
    for i in 2..=KEEP_SAVES + 2 {
        upload(&alice, &format!("PK-save-{i}"), None).await;
    }
    assert_eq!(
        app.get(&url, &alice).await.json().as_array().unwrap().len(),
        KEEP_SAVES as usize
    );
    assert_eq!(app.get(&first_url, &alice).await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.get("/api/saves", &alice).await.json().as_array().unwrap().len(), 1);

    // A recomp's saves are marked and pruned on their own, so they never push out the emulator's.
    assert_eq!(
        upload(&alice, "PK-recomp", Some("../../etc")).await.status,
        StatusCode::BAD_REQUEST
    );
    for i in 1..=KEEP_SAVES + 1 {
        assert_eq!(
            upload(&alice, &format!("PK-recomp-{i}"), Some("recomp:zelda64recomp"))
                .await
                .json()["runner"],
            "recomp:zelda64recomp"
        );
    }
    let both = app.get(&url, &alice).await.json();
    let count = |r: Value| both.as_array().unwrap().iter().filter(|b| b["runner"] == r).count();
    assert_eq!(count(json!("recomp:zelda64recomp")), KEEP_SAVES as usize);
    assert_eq!(count(Value::Null), KEEP_SAVES as usize);

    // Save locations are set by admins.
    let set = |who: &str, path: &str| {
        app.req(Method::PUT, &format!("/api/games/{}/save-path", game.id))
            .auth(who)
            .json(json!({ "path": path }))
            .send()
    };
    assert_eq!(set(&alice, "%APPDATA%/Studio/Game").await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        set(&admin, "%APPDATA%/Studio/Game").await.json()["savePath"],
        "%APPDATA%/Studio/Game"
    );
    assert_eq!(set(&admin, "saves").await.status, StatusCode::BAD_REQUEST);
    assert_eq!(set(&admin, "").await.json()["savePath"], Value::Null);
}

#[tokio::test]
async fn keeps_browser_save_states_apart_from_in_game_saves() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    put(root.path(), "Emulation/snes/Test Game (USA).sfc", vec![7u8; 4096]);
    let app = TestApp::new(root.path(), Options::default()).await;
    let kid = app.person("kid", Role::User).await;
    let id = app.game(|g| g.title.starts_with("Test Game")).await.id;
    let post = |runner: Option<&str>| {
        let q = runner.map(|r| format!("&runner={r}")).unwrap_or_default();
        app.req(Method::POST, &format!("/api/games/{id}/saves?device=Browser{q}"))
            .auth(&kid)
            .bytes("application/octet-stream", b"PK zip".to_vec())
            .send()
    };
    assert_eq!(post(None).await.status, StatusCode::OK);
    let state = post(Some("state:browser")).await;
    assert_eq!(state.status, StatusCode::OK, "{}", state.text());
    assert_eq!(state.json()["runner"], "state:browser");
    assert_eq!(post(Some("state:evil")).await.status, StatusCode::BAD_REQUEST);
    let latest = app.get("/api/saves", &kid).await.json();
    let runners: Vec<&Value> = latest.as_array().unwrap().iter().map(|s| &s["runner"]).collect();
    assert_eq!(runners, [&Value::Null], "the newest save per game is never a state");
}

#[test]
fn turns_ludusavi_placeholders_into_lootdens() {
    assert_eq!(
        manifest_path_to_template("<winAppData>/Foo/Saves/").as_deref(),
        Some("%APPDATA%/Foo/Saves")
    );
    assert_eq!(
        manifest_path_to_template("<base>/saves/*.sav").as_deref(),
        Some("{game}/saves/*.sav")
    );
    assert_eq!(manifest_path_to_template("<root>/x"), None);
    assert_eq!(manifest_path_to_template("<xdgConfig>/x"), None);
    let block = parse_game_block("X:\n  files:\n    \"<base>/a\": {}\n", None);
    assert_eq!(block.len(), 1);
    assert_eq!(block[0].template, "{game}/a");
    assert!(block[0].tags.is_empty());
}

struct Offline;
impl Fetch for Offline {
    fn fetch(&self, req: Req) -> BoxFuture<'_, Result<Resp, String>> {
        let r = if req.url.contains("ludusavi-manifest") {
            Resp {
                status: 200,
                headers: vec![],
                body: MANIFEST.as_bytes().to_vec(),
            }
        } else {
            Resp {
                status: 404,
                headers: vec![],
                body: b"{}".to_vec(),
            }
        };
        Box::pin(async move { Ok(r) })
    }
    fn rate_limited(&self) -> bool {
        false
    }
}

#[test]
fn finds_games_by_steam_id_gog_id_or_title() {
    let m = LudusaviManifest::new(std::path::Path::new("/tmp/unused"), std::sync::Arc::new(Offline));
    m.index(MANIFEST.to_string());
    assert_eq!(m.size(), 3);
    let stardew = m.find("whatever", Some("413150"), None, Some("steam")).unwrap();
    assert_eq!(
        serde_json::to_value(&stardew.locations).unwrap(),
        json!([{ "template": "%APPDATA%/StardewValley/Saves", "tags": ["save"] }])
    );
    assert_eq!(
        m.find("x", None, Some("1453375253"), None).unwrap().name,
        "Stardew Valley"
    );
    let gta = m
        .find("Grand Theft Auto V: \"Special\"", None, None, Some("rockstar"))
        .unwrap();
    assert_eq!(
        gta.locations.iter().map(|l| l.template.as_str()).collect::<Vec<_>>(),
        ["%DOCUMENTS%/Rockstar Games/GTA V/Profiles/*"],
        "the Steam-only file is left out for Rockstar's copy"
    );
    assert_eq!(
        m.find("Grand Theft Auto V: \"Special\"", None, None, Some("steam"))
            .unwrap()
            .locations
            .len(),
        2
    );
    assert_eq!(
        m.find("Hollow Knight™", None, None, None).unwrap().locations[0].template,
        "%USERPROFILE%/AppData/LocalLow/Team Cherry/Hollow Knight/*.dat"
    );
    assert!(m.find("Not A Game", None, None, None).is_none());
}

#[tokio::test]
async fn serves_a_store_games_save_places_and_keeps_its_backups_apart() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(std::sync::Arc::new(Offline)),
            ..Default::default()
        },
    )
    .await;
    let me = app.person("boss", Role::Admin).await;
    let r = app
        .get("/api/store-games/steam/413150/save-paths?title=Stardew%20Valley", &me)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["locations"][0]["template"], "%APPDATA%/StardewValley/Saves");
    let up = app
        .req(Method::POST, "/api/store-games/steam/413150/saves?device=PC")
        .auth(&me)
        .bytes("application/octet-stream", b"PK zip bytes".to_vec())
        .send()
        .await;
    assert_eq!(up.status, StatusCode::OK, "{}", up.text());
    let up = up.json();
    assert_eq!(up["gameId"], "store:steam:413150");
    assert_eq!(
        app.get("/api/store-games/steam/413150/saves", &me)
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(app.get("/api/store-games/gog/1/saves", &me).await.json(), json!([]));
    assert_eq!(
        app.req(Method::DELETE, &format!("/api/store-games/gog/1/saves/{}", up["id"]))
            .auth(&me)
            .send()
            .await
            .status,
        StatusCode::NOT_FOUND,
        "can't delete it through another game"
    );
    let dl = app
        .get(
            &format!("/api/store-games/steam/413150/saves/{}?title=Stardew", up["id"]),
            &me,
        )
        .await;
    assert_eq!(dl.text(), "PK zip bytes");
    assert!(dl.header("content-disposition").unwrap().contains("Stardew%20save%20"));
}
