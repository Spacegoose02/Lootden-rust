//! API tests, ported from the TS server's test/server.test.ts and test/packages.test.ts.

use std::path::Path;

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
};
use http_body_util::BodyExt;
use lootden_server::{AppState, Config, app, db, scanner};
use serde_json::{Value, json};
use tower::ServiceExt;

/// A small library: a folder game, a split-RAR folder game, a root archive, and noise to ignore.
fn make_library(root: &Path) {
    std::fs::create_dir_all(root.join("The.Sims.4/Data")).unwrap();
    std::fs::write(root.join("The.Sims.4/setup.exe"), "exe").unwrap();
    std::fs::write(root.join("The.Sims.4/Data/assets.bin"), "0123456789").unwrap();
    std::fs::create_dir_all(root.join("Grand Theft Auto V")).unwrap();
    std::fs::write(root.join("Grand Theft Auto V/gta.part1.rar"), "a").unwrap();
    std::fs::write(root.join("Grand Theft Auto V/gta.part2.rar"), "b").unwrap();
    std::fs::write(root.join("Portal_2.7z"), "7z").unwrap();
    std::fs::write(root.join("notes.txt"), "ignored: loose non-archive file").unwrap();
    std::fs::create_dir_all(root.join("Empty Folder")).unwrap();
    std::fs::write(root.join(".DS_Store"), "").unwrap();
}

struct TestApp {
    router: Router,
    state: AppState,
    _data: tempfile::TempDir,
}

async fn make_app(games: &Path) -> TestApp {
    let data = tempfile::tempdir().unwrap();
    let config = Config {
        games_dir: games.to_path_buf(),
        data_dir: data.path().to_path_buf(),
        // The TS tests sign in with the service token: `makeApp(root, { apiToken: "svc" })`.
        api_token: "svc".into(),
        metadata_auto: false,
        ..Config::from_lookup(|_| None)
    };
    let state = AppState::new(db::open_in_memory().unwrap(), &config).unwrap();
    state.rescan().await.unwrap();
    TestApp {
        router: app(state.clone(), None),
        state,
        _data: data,
    }
}

impl TestApp {
    async fn call(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", "Bearer svc");
        let req = match body {
            Some(b) => req
                .header("content-type", "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// A raw answer: status, headers and body bytes (file downloads).
    async fn raw(&self, uri: &str, headers: &[(&str, &str)]) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let mut req = Request::builder().uri(uri).header("authorization", "Bearer svc");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let res = self
            .router
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes().to_vec();
        (status, headers, bytes)
    }

    async fn get(&self, uri: &str) -> Value {
        let (status, body) = self.call(Method::GET, uri, None).await;
        assert_eq!(status, StatusCode::OK, "GET {uri}: {body}");
        body
    }
}

fn titles(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|g| g["title"].as_str().unwrap().to_string())
        .collect()
}

fn find<'a>(list: &'a Value, title: &str) -> &'a Value {
    list.as_array()
        .unwrap()
        .iter()
        .find(|g| g["title"] == title)
        .unwrap_or_else(|| panic!("no {title} in {list}"))
}

#[test]
fn migrations_run_once_and_reopen_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("nested").join("lootden.db");
    let conn = db::open(&file).unwrap();
    assert_eq!(db::schema_version(&conn).unwrap() as usize, db::MIGRATIONS.len());
    conn.execute("INSERT INTO games (id, source, added_at) VALUES ('a', 'A', 'now')", [])
        .unwrap();
    drop(conn);
    let conn = db::open(&file).unwrap();
    let n: i64 = conn.query_row("SELECT count(*) FROM games", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1, "reopening must not re-run migrations");
    conn.query_row("SELECT setup_override, version_override FROM games", [], |_| Ok(()))
        .unwrap();
}

#[test]
fn scanner_treats_each_folder_and_each_root_archive_as_one_game() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let games = scanner::scan_library(root.path()).unwrap();
    assert_eq!(
        games.iter().map(|g| g.title.as_str()).collect::<Vec<_>>(),
        ["Grand Theft Auto V", "Portal 2", "The Sims 4"]
    );
    let sims = games.iter().find(|g| g.source == "The.Sims.4").unwrap();
    assert_eq!(sims.layout, lootden_shared::Layout::Folder);
    assert_eq!(sims.size_bytes, 13);
    assert_eq!(
        sims.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        ["Data/assets.bin", "setup.exe"]
    );
    assert!(!sims.packed);
    assert!(games.iter().find(|g| g.source == "Grand Theft Auto V").unwrap().packed);
    assert_eq!(
        games.iter().find(|g| g.source == "Portal_2.7z").unwrap().layout,
        lootden_shared::Layout::Archive
    );
    // Ids stay the same between scans.
    let again = scanner::scan_library(root.path()).unwrap();
    assert_eq!(
        games.iter().map(|g| &g.id).collect::<Vec<_>>(),
        again.iter().map(|g| &g.id).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn health_reports_the_schema_version() {
    let root = tempfile::tempdir().unwrap();
    let app = make_app(root.path()).await;
    let h = app.get("/api/health").await;
    assert_eq!(h["status"], "ok");
    assert_eq!(h["apiVersion"], 1);
    assert_eq!(h["schemaVersion"].as_u64().unwrap() as usize, db::MIGRATIONS.len());
}

#[tokio::test]
async fn catalog_lists_and_searches() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = make_app(root.path()).await;
    let all = app.get("/api/games").await;
    assert_eq!(all.as_array().unwrap().len(), 3);
    assert!(
        all.as_array()
            .unwrap()
            .iter()
            .all(|g| g["addedAt"].is_string() && g["coverUrl"].is_null() && g["kidSafe"].is_null())
    );
    let found = app.get("/api/games?search=sims").await;
    assert_eq!(titles(&found), ["The Sims 4"]);
    let id = found[0]["id"].as_str().unwrap();
    let detail = app.get(&format!("/api/games/{id}")).await;
    assert_eq!(detail["files"][0]["path"], "Data/assets.bin");
    assert_eq!(detail["layout"], "folder");
    assert_eq!(detail["sizeBytes"], 13);
    assert_eq!(detail["kind"], "game");
    assert_eq!(
        detail["needsSetup"], "installer",
        "a setup.exe with nothing else to play"
    );
    let (status, body) = app.call(Method::GET, "/api/games/nope", None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::NOT_FOUND, Some("Game not found"))
    );
    let (status, _) = app.call(Method::GET, "/api/nothing/here", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// server.test.ts "lists, searches and serves files with ranges", the files half, plus what a
/// resuming client relies on.
#[tokio::test]
async fn serves_files_with_ranges() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = make_app(root.path()).await;
    let id = app.get("/api/games?search=sims").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let detail = app.get(&format!("/api/games/{id}")).await;
    let asset = detail["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "Data/assets.bin")
        .unwrap()["index"]
        .as_u64()
        .unwrap();
    let url = format!("/api/games/{id}/files/{asset}");

    let (status, h, body) = app.raw(&url, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"0123456789");
    assert_eq!(h["accept-ranges"], "bytes");
    assert_eq!(h["content-length"], "10");
    assert_eq!(h["content-type"], "application/octet-stream");
    assert_eq!(h["content-disposition"], "attachment; filename*=UTF-8''assets.bin");

    let (status, h, body) = app.raw(&url, &[("range", "bytes=4-")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, b"456789");
    assert_eq!(h["content-range"], "bytes 4-9/10");
    assert_eq!(h["content-length"], "6");

    // If-Range: the same version resumes; a replaced file comes whole.
    let etag = app.raw(&url, &[]).await.1["etag"].to_str().unwrap().to_string();
    assert!(
        etag.starts_with('"') && etag.ends_with('"') && etag.trim_matches('"').split_once('-').is_some(),
        "{etag}"
    );
    let (status, _, body) = app.raw(&url, &[("range", "bytes=4-"), ("if-range", &etag)]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, b"456789");
    let (status, _, body) = app.raw(&url, &[("range", "bytes=4-"), ("if-range", "\"a-1\"")]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"0123456789");

    // A client resuming in pieces gets back exactly the file.
    let mut joined = Vec::new();
    for r in ["bytes=0-2", "bytes=3-6", "bytes=7-"] {
        let (status, _, part) = app.raw(&url, &[("range", r)]).await;
        assert_eq!(status, StatusCode::PARTIAL_CONTENT, "{r}");
        joined.extend(part);
    }
    assert_eq!(joined, b"0123456789");

    let (status, h, body) = app.raw(&url, &[("range", "bytes=10-")]).await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(h["content-range"], "bytes */10");
    assert!(body.is_empty());

    // The /{name} form, for emulators that look at the extension.
    let (status, _, body) = app.raw(&format!("{url}/assets.bin"), &[("range", "bytes=-3")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, b"789");

    assert_eq!(
        app.raw(&format!("/api/games/{id}/files/99"), &[]).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(app.raw("/api/games/nope/files/0", &[]).await.0, StatusCode::NOT_FOUND);

    // A file deleted since the last scan.
    std::fs::remove_file(root.path().join("The.Sims.4/Data/assets.bin")).unwrap();
    let (status, _, body) = app.raw(&url, &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let err: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(err["error"], "File is gone from disk; rescan the library");

    // ?token= works where a client can't set a header.
    let req = Request::builder()
        .uri("/api/games?token=svc")
        .body(Body::empty())
        .unwrap();
    assert_eq!(app.router.clone().oneshot(req).await.unwrap().status(), StatusCode::OK);
}

#[tokio::test]
async fn serves_files_inside_archive_games() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = make_app(root.path()).await;
    let id = app.get("/api/games?search=portal").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, h, body) = app.raw(&format!("/api/games/{id}/files/0"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"7z");
    assert_eq!(h["content-disposition"], "attachment; filename*=UTF-8''Portal_2.7z");
}

#[tokio::test]
async fn catalog_sorts_filters_and_applies_admin_overrides() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = make_app(root.path()).await;
    let gta = app.get("/api/games?search=grand").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, patched) = app
        .call(
            Method::PATCH,
            &format!("/api/games/{gta}"),
            Some(json!({ "title": "GTA V", "kidSafe": false, "controllerSupport": "full" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(patched["title"], "GTA V");
    assert_eq!(titles(&app.get("/api/games?controller=full").await), ["GTA V"]);
    let sims = app.get("/api/games?search=sims").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    app.call(
        Method::PATCH,
        &format!("/api/games/{sims}"),
        Some(json!({ "controllerSupport": "partial" })),
    )
    .await;
    assert_eq!(titles(&app.get("/api/games?controller=partial").await), ["The Sims 4"]);
    let mut any = titles(&app.get("/api/games?controller=any").await);
    any.sort();
    assert_eq!(any, ["GTA V", "The Sims 4"]);
    assert_eq!(
        app.get("/api/games?sort=size&order=desc").await[0]["title"],
        "The Sims 4"
    );
    let (status, body) = app
        .call(
            Method::PATCH,
            &format!("/api/games/{sims}"),
            Some(json!({ "controllerSupport": "sometimes" })),
        )
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("controllerSupport is full, partial, none or null")
        )
    );
}

#[tokio::test]
async fn shows_a_version_found_inside_the_folder_and_one_an_admin_types_in() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("Critter Cove")).unwrap();
    std::fs::write(
        root.path()
            .join("Critter Cove/setup_critter_cove_1.2.3_(64bit)_(78123).exe"),
        "x",
    )
    .unwrap();
    std::fs::create_dir_all(root.path().join("Occupy Mars The Game")).unwrap();
    std::fs::write(root.path().join("Occupy Mars The Game/OccupyMars.exe"), "x").unwrap();
    let app = make_app(root.path()).await;
    let games = app.get("/api/games").await;
    let critter = find(&games, "Critter Cove");
    assert_eq!(
        (critter["version"].as_str(), critter["latestVersion"].as_str()),
        (Some("1.2.3"), Some("1.2.3"))
    );
    let mars = find(&games, "Occupy Mars The Game");
    assert!(mars["version"].is_null());
    let id = mars["id"].as_str().unwrap();

    let (status, set) = app
        .call(
            Method::PATCH,
            &format!("/api/games/{id}"),
            Some(json!({ "version": " v1.0.2 " })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        [&set["version"], &set["latestVersion"], &set["overrides"]["version"]],
        [&json!("1.0.2"); 3]
    );
    assert_eq!(
        find(&app.get("/api/games").await, "Occupy Mars The Game")["version"],
        "1.0.2"
    );
    let (_, reset) = app
        .call(
            Method::PATCH,
            &format!("/api/games/{id}"),
            Some(json!({ "version": "" })),
        )
        .await;
    assert!(reset["version"].is_null() && reset["overrides"]["version"].is_null());
}

#[tokio::test]
async fn keeps_updates_out_of_the_library_and_matches_them_to_their_game() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let write = |p: &str, data: &str| {
        let path = root.join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    };
    write("Cyberpunk 2077/Cyberpunk2077.exe", &"x".repeat(1000));
    write("Cyberpunk.2077.Update.v2.1-GOG.zip", "zip");
    write("Stardew Valley v1.5.zip", &"x".repeat(1000));
    // Called an update, but as big as the game: the full game.
    write("Cyberpunk.2077.v2.2.Update-GOG.zip", &"x".repeat(950));
    // Named and sized like a patch, with a patch program in it.
    write(
        "Updates/Cyberpunk 2077 Hotfix v2.21/patch_cyberpunk_2.21.exe",
        &"x".repeat(50),
    );
    // A full installer dropped in the Updates folder.
    write(
        "Updates/Stardew Valley v1.6.9/setup_stardew_valley_1.6.9_(123).exe",
        &"x".repeat(40),
    );
    write(
        "Updates/Stardew Valley v1.6.9/setup_stardew_valley_1.6.9_(123)-1.bin",
        &"x".repeat(40),
    );
    write("Updates/Stardew Valley v1.5 to v1.6 Patch.zip", "zip");
    write("Updates/patch_stardew_valley_1.6.1.exe", "exe");
    write("DLC/Hollow Knight Godmaster.zip", "zip");
    let app = make_app(root).await;

    let games = app.get("/api/games").await;
    let mut shown = titles(&games);
    shown.sort();
    assert_eq!(
        shown,
        [
            "Cyberpunk 2077",
            "Cyberpunk 2077 v2.2",
            "Stardew Valley v1 5",
            "Stardew Valley v1.6.9"
        ]
    );
    let by_size = find(&games, "Cyberpunk 2077 v2.2");
    assert_eq!(
        by_size["kindReason"]["by"], "size",
        "as big as the game, so it's the full game"
    );
    assert_eq!(by_size["kindReason"]["confidence"], "high");
    assert!(
        by_size["kindReason"]["note"]
            .as_str()
            .unwrap()
            .contains("95% of Cyberpunk 2077"),
        "{}",
        by_size["kindReason"]
    );
    assert_eq!(find(&games, "Stardew Valley v1.6.9")["kindReason"]["by"], "content");
    assert!(find(&games, "Cyberpunk 2077")["kindReason"].is_null());

    let addons = app.get("/api/games?kind=addon").await;
    let cyberpunk = find(&games, "Cyberpunk 2077")["id"].clone();
    let stardew = find(&games, "Stardew Valley v1 5")["id"].clone();
    assert_eq!(find(&addons, "Cyberpunk 2077 Update v2.1")["baseGameId"], cyberpunk);
    // Covers say whether an update is waiting: the newest version among the game and its updates.
    assert_eq!(find(&games, "Cyberpunk 2077")["latestVersion"], "2.21");
    assert_eq!(find(&games, "Stardew Valley v1 5")["version"], "1.5");
    assert!(
        find(&games, "Stardew Valley v1 5")["latestVersion"]
            .as_str()
            .unwrap()
            .starts_with("1.6")
    );
    assert_eq!(
        find(&games, "Stardew Valley v1.6.9")["latestVersion"],
        "1.6.9",
        "no updates: its own version"
    );
    let patch = find(&addons, "Stardew Valley v1.5 to v1.6 Patch");
    assert_eq!(patch["baseGameId"], stardew);
    assert_eq!(
        (patch["fromVersion"].as_str(), patch["version"].as_str()),
        (Some("1.5"), Some("1.6"))
    );
    assert_eq!(
        find(&addons, "patch stardew valley 1.6.1")["kind"],
        "update",
        "a loose setup program in Updates counts"
    );
    let dlc = find(&addons, "Hollow Knight Godmaster");
    assert_eq!(dlc["kind"], "dlc");
    assert!(dlc["baseGameId"].is_null(), "no Hollow Knight on the server: DLC only");
    let hotfix = find(&addons, "Cyberpunk 2077 Hotfix v2.21");
    assert_eq!(
        [
            &hotfix["kind"],
            &hotfix["baseGameId"],
            &hotfix["kindReason"]["by"],
            &hotfix["kindReason"]["confidence"]
        ],
        [&json!("update"), &cyberpunk, &json!("content"), &json!("high")]
    );
    assert_eq!(find(&addons, "Cyberpunk 2077 Update v2.1")["kindReason"]["by"], "name");

    // The game page lists its updates; the update page names its game.
    let detail = app.get(&format!("/api/games/{}", stardew.as_str().unwrap())).await;
    assert!(
        detail["addons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["title"] == "Stardew Valley v1.5 to v1.6 Patch")
    );
    let patch_id = patch["id"].as_str().unwrap().to_string();
    assert_eq!(
        app.get(&format!("/api/games/{patch_id}")).await["baseGame"]["id"],
        stardew
    );

    // An admin can fix a wrong match, and turn a misread entry back into a game...
    let dlc_id = dlc["id"].as_str().unwrap().to_string();
    let (status, fixed) = app
        .call(
            Method::PUT,
            &format!("/api/games/{dlc_id}/package"),
            Some(json!({ "baseGameId": cyberpunk })),
        )
        .await;
    assert_eq!((status, &fixed["baseGameId"]), (StatusCode::OK, &cyberpunk));
    // ...and say a full-size package really is an update.
    let by_size_id = by_size["id"].as_str().unwrap();
    let (_, as_update) = app
        .call(
            Method::PUT,
            &format!("/api/games/{by_size_id}/package"),
            Some(json!({ "kind": "update" })),
        )
        .await;
    assert_eq!(
        [
            &as_update["kind"],
            &as_update["baseGameId"],
            &as_update["kindReason"]["by"]
        ],
        [&json!("update"), &cyberpunk, &json!("admin")]
    );
    let (_, as_game) = app
        .call(
            Method::PUT,
            &format!("/api/games/{dlc_id}/package"),
            Some(json!({ "kind": "game" })),
        )
        .await;
    assert_eq!(as_game["kind"], "game");
    assert!(titles(&app.get("/api/games").await).contains(&"Hollow Knight Godmaster".to_string()));
    let (status, _) = app
        .call(
            Method::PUT,
            &format!("/api/games/{patch_id}/package"),
            Some(json!({ "baseGameId": "nope" })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // ...and say whether a PC game needs setting up, whatever its files look like.
    let stardew = stardew.as_str().unwrap();
    let (_, ready) = app
        .call(
            Method::PUT,
            &format!("/api/games/{stardew}/package"),
            Some(json!({ "setup": "disc" })),
        )
        .await;
    assert_eq!(
        [&ready["needsSetup"], &ready["packageOverrides"]["setup"]],
        [&json!("disc"); 2]
    );
    let (_, none) = app
        .call(
            Method::PUT,
            &format!("/api/games/{stardew}/package"),
            Some(json!({ "setup": "none" })),
        )
        .await;
    assert!(none["needsSetup"].is_null());
    let (_, auto) = app
        .call(
            Method::PUT,
            &format!("/api/games/{stardew}/package"),
            Some(json!({ "setup": null })),
        )
        .await;
    assert!(auto["packageOverrides"]["setup"].is_null());
    let (status, _) = app
        .call(
            Method::PUT,
            &format!("/api/games/{stardew}/package"),
            Some(json!({ "setup": "maybe" })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn console_games_android_and_rescans() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("Emulation/psx/Crash Bandicoot (USA)")).unwrap();
    std::fs::write(
        root.join("Emulation/psx/Crash Bandicoot (USA)/Crash Bandicoot (USA).cue"),
        "c",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("Emulation/snes")).unwrap();
    std::fs::write(root.join("Emulation/snes/Super Mario World (USA).sfc"), "s").unwrap();
    std::fs::create_dir_all(root.join("Emulation/bios")).unwrap();
    std::fs::write(root.join("Emulation/bios/scph1001.bin"), "b").unwrap();
    std::fs::create_dir_all(root.join("Android")).unwrap();
    std::fs::write(root.join("Android/Stardew Valley.apk"), "apk").unwrap();
    let app = make_app(root).await;
    let games = app.get("/api/games").await;
    assert_eq!(find(&games, "Crash Bandicoot")["platform"], "ps1");
    assert_eq!(
        find(&games, "Crash Bandicoot")["needsSetup"],
        Value::Null,
        "emulators play disc images as they are"
    );
    assert_eq!(find(&games, "Super Mario World")["layout"], "file");
    assert_eq!(find(&games, "Stardew Valley")["platform"], "android");
    assert_eq!(games.as_array().unwrap().len(), 3, "BIOS folders aren't a system");
    // Everything but PC, Android included, as in TS.
    assert_eq!(titles(&app.get("/api/games?platform=emulated").await).len(), 3);
    let platforms = app.get("/api/platforms").await;
    assert_eq!(platforms[0]["id"], "ps1");

    // A new game shows up after a rescan; a removed one goes.
    std::fs::write(root.join("Denizen.zip"), "zip").unwrap();
    std::fs::remove_file(root.join("Android/Stardew Valley.apk")).unwrap();
    app.state.rescan().await.unwrap();
    let games = app.get("/api/games").await;
    assert!(titles(&games).contains(&"Denizen".to_string()));
    assert!(!titles(&games).contains(&"Stardew Valley".to_string()));
    let stats = app.get("/api/library/stats").await;
    assert_eq!(stats["gameCount"], 3);
}
