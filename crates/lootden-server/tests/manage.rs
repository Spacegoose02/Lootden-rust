//! Library management: uploading installed copies of disc and installer games (whole or in
//! parts), deleting games, archive peeks, refreshing a library copy from a PC and sharing DLC from
//! a PC. Ported from the TS server's test/prepare.test.ts, refresh.test.ts and dlcshare.test.ts
//! (`setupKindOf` and the DLC names are tested in lootden-shared).

mod harness;

use axum::http::Method;
use harness::{Options, TestApp, put};
use lootden_shared::{Role, SetupKind};
use serde_json::{Value, json};

const SVC: &str = "Bearer svc";

fn parked(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let n = e.unwrap().file_name().to_string_lossy().into_owned();
            n.split_once('-').map(|(_, rest)| rest.to_string()).unwrap_or(n)
        })
        .collect();
    names.sort();
    names
}

fn top(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

async fn app(dir: &std::path::Path) -> TestApp {
    TestApp::new(dir, Options::default()).await
}

#[tokio::test]
async fn replaces_a_disc_game_with_the_uploaded_install_and_keeps_its_data() {
    let root = tempfile::tempdir().unwrap();
    put(root.path(), "Old Game (Disc)/OLDGAME.iso", "iso");
    put(root.path(), "Repack Game/setup.exe", "exe");
    put(root.path(), "Repack Game/data-01.bin", "bin");
    let t = app(root.path()).await;
    let disc = t.game(|g| g.needs_setup == Some(SetupKind::Disc)).await;
    let repack = t.game(|g| g.source == "Repack Game").await;
    assert_eq!(repack.needs_setup, Some(SetupKind::Installer));
    let r = t
        .req(Method::PATCH, &format!("/api/games/{}", disc.id))
        .auth(SVC)
        .json(json!({ "title": "Old Game" }))
        .send()
        .await;
    assert_eq!(r.status, 200);
    let player = t.person("player", Role::User).await;
    let upload = |who: String| {
        t.req(Method::PUT, &format!("/api/games/{}/prepared?version=1.1", disc.id))
            .auth(&who)
            .bytes("application/octet-stream", b"PK-installed".to_vec())
            .send()
    };
    assert_eq!(upload(player).await.status, 403);
    let res = upload(SVC.into()).await;
    assert_eq!(res.status, 200, "{}", res.text());
    let game = res.json();
    assert_eq!(game["source"], "Old Game v1.1.zip");
    assert_eq!(game["title"], "Old Game", "title override carried over");
    assert_eq!(game["needsSetup"], Value::Null);
    assert_eq!(t.get(&format!("/api/games/{}", disc.id), SVC).await.status, 404);
    assert_eq!(parked(&root.path().join(".replaced")), ["Old Game (Disc)"]);
    assert_eq!(upload(SVC.into()).await.status, 404, "the old id is gone");
}

#[tokio::test]
async fn appends_parts_in_order_resumes_after_a_lost_part_and_swaps_the_game_in() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "Big Game/setup.exe", "exe");
    put(dir.path(), "Big Game/data-01.bin", "bin");
    // Left behind by an earlier try that failed after the zip landed.
    put(dir.path(), "Big Game.zip", "PK-old");
    let t = app(dir.path()).await;
    let game = t.game(|g| g.source == "Big Game").await;
    let url = format!("/api/games/{}/prepared/parts/upload-1234", game.id);
    let part = |offset: u64, body: &'static str| {
        t.req(Method::PUT, &format!("{url}?offset={offset}"))
            .auth(SVC)
            .bytes("application/octet-stream", body.as_bytes().to_vec())
            .send()
    };
    assert_eq!(part(0, "PK-ins").await.json()["size"], 6);
    assert_eq!(part(10, "lost").await.status, 409, "a gap is refused");
    assert_eq!(t.get(&url, SVC).await.json()["size"], 6);
    assert_eq!(part(6, "talled").await.json()["size"], 12);
    let bad = t
        .req(
            Method::PUT,
            &format!("/api/games/{}/prepared/parts/x?offset=0", game.id),
        )
        .auth(SVC)
        .bytes("application/octet-stream", b"x".to_vec())
        .send()
        .await;
    assert_eq!(bad.status, 400, "bad upload ids are refused");

    let res = t.req(Method::POST, &format!("{url}/finish")).auth(SVC).send().await;
    assert_eq!(res.status, 200, "{}", res.text());
    assert_eq!(
        res.json()["source"],
        "Big Game (2).zip",
        "the taken name gets a number instead of failing"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("Big Game (2).zip")).unwrap(),
        "PK-installed"
    );
    assert!(
        !top(dir.path()).iter().any(|n| n.ends_with(".part")),
        "no part file left behind"
    );
}

#[tokio::test]
async fn deletes_to_dot_deleted_or_for_good_and_only_for_admins() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["Keep Me", "Bin Me", "Gone For Good"] {
        put(dir.path(), &format!("{name}/game.exe"), "exe");
    }
    let t = app(dir.path()).await;
    let tr = &t;
    let id = move |source: &'static str| async move { tr.game(|g| g.source == source).await.id };
    let player = t.person("player", Role::User).await;
    let del = |id: String, who: String, permanent: bool| {
        let q = if permanent { "?permanent=true" } else { "" };
        t.req(Method::DELETE, &format!("/api/games/{id}{q}")).auth(&who).send()
    };
    let binned = id("Bin Me").await;
    assert_eq!(del(binned.clone(), player, false).await.status, 403);
    let r = del(binned.clone(), SVC.into(), false).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.json(), json!({ "deleted": binned }));
    assert_eq!(t.get(&format!("/api/games/{binned}"), SVC).await.status, 404);
    assert_eq!(parked(&dir.path().join(".deleted")), ["Bin Me"]);

    let gone = id("Gone For Good").await;
    assert_eq!(del(gone, SVC.into(), true).await.status, 200);
    assert_eq!(top(dir.path()), [".deleted", "Keep Me"]);
    assert_eq!(del(binned, SVC.into(), false).await.status, 404);
    let left: Vec<String> = t.games().await.into_iter().map(|g| g.source).collect();
    assert_eq!(left, ["Keep Me"]);
}

#[tokio::test]
async fn marks_an_archive_holding_a_setup_program_as_an_installer_before_anyone_unpacks_it() {
    if lootden_server::downloads::tidy::find_seven_zip().is_none() {
        eprintln!("7-Zip isn't installed; skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    put(
        dir.path(),
        "Packed.Repack.zip",
        harness::make_zip(&[("Packed Repack/setup.exe", "exe"), ("Packed Repack/fg-01.bin", "bin")]),
    );
    put(
        dir.path(),
        "Portable Game/portable.zip",
        harness::make_zip(&[("Portable Game/bin/game.exe", "exe")]),
    );
    let t = app(dir.path()).await;
    t.state.archives_checked().await;
    let tr = &t;
    let setup = move |source: &'static str| async move { tr.game(|g| g.source == source).await.needs_setup };
    assert_eq!(setup("Packed.Repack.zip").await, Some(SetupKind::Installer));
    assert_eq!(setup("Portable Game").await, None);
    // A rescan remembers what was inside without listing it again.
    t.state.rescan().await.unwrap();
    assert_eq!(setup("Packed.Repack.zip").await, Some(SetupKind::Installer));
    t.state.archives_checked().await;
}

async fn beat(t: &TestApp, who: &str, device: &str, pc: Value) -> Value {
    let r = t
        .req(Method::POST, "/api/me/presence")
        .auth(who)
        .json(json!({ "device": device, "playing": [], "pc": pc }))
        .send()
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    r.json()
}

fn command(answer: &Value, kind: &str) -> Value {
    answer["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["kind"] == kind)
        .cloned()
        .unwrap_or(Value::Null)
}

#[tokio::test]
async fn refreshes_the_library_copy_from_a_pc_with_a_one_time_ticket() {
    let root = tempfile::tempdir().unwrap();
    put(root.path(), "Stardew Valley v1.5/Stardew Valley.exe", vec![0u8; 20_000]);
    put(root.path(), "Updates/Stardew Valley Update v1.6.zip", vec![0u8; 500]);
    put(root.path(), "Updates/Stardew Valley Update v1.7.zip", vec![0u8; 500]);
    put(root.path(), "DLC/Stardew Valley DLC Soundtrack.zip", vec![0u8; 500]);
    put(root.path(), "Celeste v1.0/Celeste.exe", vec![0u8; 20_000]);
    let t = app(root.path()).await;
    let player = t.person("player", Role::User).await;
    let stardew = t
        .game(|g| g.title.starts_with("Stardew") && g.kind.as_str() == "game")
        .await;
    let celeste = t.game(|g| g.title.starts_with("Celeste")).await;
    assert_eq!(stardew.latest_version.as_deref(), Some("1.7"));

    // Behind the newest update, and level with the library: nothing to refresh.
    beat(
        &t,
        &player,
        "KIDS-PC",
        json!({ "copies": [{ "gameId": stardew.id, "version": "1.6" }, { "gameId": celeste.id, "version": "1.0" }] }),
    )
    .await;
    assert_eq!(t.get("/api/library/refresh", SVC).await.json()["candidates"], json!([]));

    let copies = json!({ "copies": [{ "gameId": stardew.id, "version": "1.7.1", "fromExe": true }, { "gameId": celeste.id, "version": "1.0" }] });
    beat(&t, &player, "KIDS-PC", copies).await;
    assert_eq!(t.get("/api/library/refresh", &player).await.status, 403);
    let list = t.get("/api/library/refresh", SVC).await.json();
    let candidates = list["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0]["gameId"], json!(stardew.id));
    assert_eq!(
        candidates[0]["pcs"],
        json!([{ "device": "KIDS-PC", "version": "1.7.1", "fromExe": true, "online": true }])
    );
    let mut versions: Vec<String> = candidates[0]["updates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["version"].as_str().unwrap().to_string())
        .collect();
    versions.sort();
    assert_eq!(versions, ["1.6", "1.7"]);

    let start = |device: &'static str| {
        t.req(Method::POST, &format!("/api/games/{}/refresh", stardew.id))
            .auth(SVC)
            .json(json!({ "device": device }))
            .send()
    };
    assert_eq!(start("OTHER-PC").await.status, 400);
    let started = start("KIDS-PC").await;
    assert_eq!(started.status, 200, "{}", started.text());
    assert_eq!(start("KIDS-PC").await.status, 400, "one at a time");

    // The PC hears about it with its next heartbeat.
    let answer = beat(
        &t,
        &player,
        "KIDS-PC",
        json!({ "copies": [{ "gameId": stardew.id, "version": "1.7.1", "fromExe": true }] }),
    )
    .await;
    let cmd = command(&answer, "refresh-copy");
    assert_eq!(cmd["version"], "1.7.1");
    let ticket = cmd["ticket"].as_str().unwrap().to_string();

    let part = |ticket: Option<String>, upload: &'static str| {
        let mut call = t
            .req(
                Method::PUT,
                &format!("/api/games/{}/prepared/parts/{upload}?offset=0", stardew.id),
            )
            .auth(&player)
            .bytes("application/octet-stream", vec![b'P'; 20_000]);
        if let Some(tk) = ticket {
            call = call.header("x-lootden-ticket", &tk);
        }
        call.send()
    };
    assert_eq!(part(None, "upload-1234").await.status, 403, "a player needs the ticket");
    assert_eq!(part(Some("wrong".into()), "upload-1234").await.status, 403);
    assert_eq!(part(Some(ticket.clone()), "upload-1234").await.status, 200);
    assert_eq!(
        t.get("/api/library/refresh", SVC).await.json()["jobs"][0]["state"],
        "uploading"
    );
    let done = t
        .req(
            Method::POST,
            &format!("/api/games/{}/prepared/parts/upload-1234/finish?version=9", stardew.id),
        )
        .auth(&player)
        .header("x-lootden-ticket", &ticket)
        .send()
        .await;
    assert_eq!(done.status, 200, "{}", done.text());
    let game = done.json();
    assert_eq!(
        game["source"], "Stardew Valley v1.7.1.zip",
        "the ticket's version, not the query's"
    );
    assert_eq!(game["version"], "1.7.1");
    let kinds: Vec<&str> = game["addons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["dlc"], "DLC stays, the updates are gone");

    assert_eq!(
        parked(&root.path().join(".replaced")),
        [
            "Stardew Valley v1.5",
            "Updates - Stardew Valley Update v1.6.zip",
            "Updates - Stardew Valley Update v1.7.zip"
        ]
    );
    let after = t.get("/api/library/refresh", SVC).await.json();
    assert_eq!(after["jobs"][0]["state"], "done");
    assert_eq!(after["jobs"][0]["newGameId"], game["id"]);
    assert_eq!(after["candidates"], json!([]));
    assert_eq!(
        part(Some(ticket), "upload-5678").await.status,
        403,
        "the ticket works once"
    );
}

#[tokio::test]
async fn takes_the_admins_word_for_the_version_when_the_pc_cant_tell() {
    let dir = tempfile::tempdir().unwrap();
    put(
        dir.path(),
        "Above the Snow (v1.3) (2026)/Above the Snow.exe",
        vec![0u8; 1000],
    );
    let t = app(dir.path()).await;
    let snow = t.games().await.remove(0);
    assert_eq!(snow.version.as_deref(), Some("1.3"));
    let player = t.person("p3", Role::User).await;
    // The game updated itself, but its exe carries the engine's version: LootDen still reads 1.3.
    let copies = json!({ "copies": [{ "gameId": snow.id, "version": "1.3" }] });
    beat(&t, &player, "DEN-PC", copies.clone()).await;
    assert_eq!(t.get("/api/library/refresh", SVC).await.json()["candidates"], json!([]));
    let ask = |version: &'static str, device: &'static str, who: &str| {
        t.req(Method::POST, &format!("/api/games/{}/refresh", snow.id))
            .auth(who)
            .json(json!({ "device": device, "version": version }))
            .send()
    };
    assert_eq!(ask("1.4", "NOWHERE-PC", SVC).await.status, 400, "an unknown PC");
    let same = ask("1.3", "DEN-PC", SVC).await;
    assert!(same.text().contains("isn't newer"), "{}", same.text());
    assert_eq!(ask("latest", "DEN-PC", SVC).await.status, 400);
    assert_eq!(ask("1.4", "DEN-PC", &player).await.status, 403);
    let start = ask("v1.4", "DEN-PC", SVC).await;
    assert_eq!(start.status, 200, "{}", start.text());
    assert_eq!(start.json()["version"], "1.4");
    let cmd = command(&beat(&t, &player, "DEN-PC", copies).await, "refresh-copy");
    assert_eq!(cmd["version"], "1.4");
}

#[tokio::test]
async fn records_a_pc_that_couldnt_refresh() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "Hades v1.0/Hades.exe", vec![0u8; 1000]);
    let t = app(dir.path()).await;
    let hades = t.games().await.remove(0);
    let player = t.person("p2", Role::User).await;
    beat(
        &t,
        &player,
        "DEN-PC",
        json!({ "copies": [{ "gameId": hades.id, "version": "1.1" }] }),
    )
    .await;
    let job = t
        .req(Method::POST, &format!("/api/games/{}/refresh", hades.id))
        .auth(SVC)
        .json(json!({ "device": "DEN-PC" }))
        .send()
        .await
        .json();
    let r = t
        .req(
            Method::POST,
            &format!("/api/library/refresh/{}/fail", job["ticket"].as_str().unwrap()),
        )
        .auth(&player)
        .json(json!({ "message": "Hades is being played on this PC." }))
        .send()
        .await;
    assert_eq!(r.json(), json!({ "ok": true }));
    let jobs = t.get("/api/library/refresh", SVC).await.json()["jobs"].clone();
    assert_eq!(jobs[0]["state"], "failed");
    assert_eq!(jobs[0]["message"], "Hades is being played on this PC.");
}

#[tokio::test]
async fn shares_dlc_a_pc_has_that_the_server_doesnt() {
    let root = tempfile::tempdir().unwrap();
    put(root.path(), "The Witcher 3 Wild Hunt/witcher3.exe", vec![0u8; 20_000]);
    put(
        root.path(),
        "DLC/The Witcher 3 Wild Hunt DLC Hearts of Stone.zip",
        vec![0u8; 500],
    );
    put(root.path(), "Hades/Hades.exe", vec![0u8; 20_000]);
    let t = app(root.path()).await;
    let player = t.person("player", Role::User).await;
    let witcher = t
        .game(|g| g.title.starts_with("The Witcher") && g.kind.as_str() == "game")
        .await;
    let hades = t.game(|g| g.title == "Hades").await;
    let dlc = json!({ "dlc": [
        { "gameId": witcher.id, "shareable": true, "items": [
            { "key": "gog:1", "name": "The Witcher 3: Wild Hunt - Hearts of Stone" },
            { "key": "gog:2", "name": "The Witcher 3: Wild Hunt - Blood and Wine" },
        ] },
        { "gameId": hades.id, "shareable": false, "items": [{ "key": "gog:3", "name": "Hades Soundtrack" }] },
    ] });
    beat(&t, &player, "KIDS-PC", dlc.clone()).await;
    assert_eq!(t.get("/api/library/dlc", &player).await.status, 403);
    let list = t.get("/api/library/dlc", SVC).await.json();
    let summary: Vec<(String, Vec<String>)> = list["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["title"].as_str().unwrap().to_string(),
                c["dlc"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|d| d["name"].as_str().unwrap().to_string())
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("Hades".to_string(), vec!["Hades Soundtrack".to_string()]),
            (
                "The Witcher 3 Wild Hunt".to_string(),
                vec!["The Witcher 3: Wild Hunt - Blood and Wine".to_string()]
            ),
        ],
        "Hearts of Stone is already on the server"
    );

    let ask = |id: String, device: &'static str| {
        t.req(Method::POST, &format!("/api/games/{id}/share-dlc"))
            .auth(SVC)
            .json(json!({ "device": device }))
            .send()
    };
    assert!(
        ask(hades.id.clone(), "KIDS-PC")
            .await
            .text()
            .contains("can't tell which files")
    );
    assert_eq!(ask(witcher.id.clone(), "OTHER-PC").await.status, 400);
    let start = ask(witcher.id.clone(), "KIDS-PC").await;
    assert_eq!(start.status, 200, "{}", start.text());
    assert_eq!(ask(witcher.id.clone(), "KIDS-PC").await.status, 400, "one at a time");

    let cmd = command(&beat(&t, &player, "KIDS-PC", dlc).await, "share-dlc");
    assert_eq!(cmd["names"], json!(["The Witcher 3: Wild Hunt - Blood and Wine"]));
    let ticket = cmd["ticket"].as_str().unwrap().to_string();

    let part = |ticket: Option<String>, upload: &'static str| {
        let mut call = t
            .req(
                Method::PUT,
                &format!("/api/games/{}/prepared/parts/{upload}?offset=0", witcher.id),
            )
            .auth(&player)
            .bytes("application/octet-stream", vec![b'P'; 2_000]);
        if let Some(tk) = ticket {
            call = call.header("x-lootden-ticket", &tk);
        }
        call.send()
    };
    assert_eq!(part(None, "upload-1234").await.status, 403, "a player needs the ticket");
    assert_eq!(part(Some(ticket.clone()), "upload-1234").await.status, 200);
    assert_eq!(
        t.get("/api/library/dlc", SVC).await.json()["jobs"][0]["state"],
        "uploading"
    );
    let done = t
        .req(
            Method::POST,
            &format!("/api/games/{}/prepared/parts/upload-1234/finish", witcher.id),
        )
        .auth(&player)
        .header("x-lootden-ticket", &ticket)
        .send()
        .await;
    assert_eq!(done.status, 200, "{}", done.text());
    let pkg = done.json();
    assert_eq!(pkg["kind"], "dlc");
    assert_eq!(pkg["baseGameId"], json!(witcher.id));
    let name = "The Witcher 3 Wild Hunt DLC - The Witcher 3 Wild Hunt - Blood and Wine.zip";
    assert_eq!(pkg["source"], format!("DLC/{name}"));
    assert!(top(&root.path().join("DLC")).contains(&name.to_string()));
    // The game lists it, so other PCs get Add to game; the game itself is untouched.
    let game = t.get(&format!("/api/games/{}", witcher.id), SVC).await;
    assert_eq!(game.status, 200);
    assert!(
        game.json()["addons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == pkg["id"])
    );
    let after = t.get("/api/library/dlc", SVC).await.json();
    assert_eq!(after["jobs"][0]["state"], "done");
    assert_eq!(after["jobs"][0]["packageId"], pkg["id"]);
    let left: Vec<&str> = after["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["title"].as_str().unwrap())
        .collect();
    assert_eq!(left, ["Hades"]);
    assert_eq!(
        part(Some(ticket), "upload-5678").await.status,
        403,
        "the ticket works once"
    );
}

#[tokio::test]
async fn records_a_pc_that_couldnt_share_dlc() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "Hades/Hades.exe", vec![0u8; 1000]);
    let t = app(dir.path()).await;
    let hades = t.games().await.remove(0);
    let player = t.person("p2", Role::User).await;
    beat(
        &t,
        &player,
        "DEN-PC",
        json!({ "dlc": [{ "gameId": hades.id, "shareable": true, "items": [{ "key": "gog:9", "name": "Hades Soundtrack" }] }] }),
    )
    .await;
    let job = t
        .req(Method::POST, &format!("/api/games/{}/share-dlc", hades.id))
        .auth(SVC)
        .json(json!({ "device": "DEN-PC" }))
        .send()
        .await
        .json();
    t.req(
        Method::POST,
        &format!("/api/library/dlc/{}/fail", job["ticket"].as_str().unwrap()),
    )
    .auth(&player)
    .json(json!({ "message": "Hades is being played on this PC." }))
    .send()
    .await;
    let jobs = t.get("/api/library/dlc", SVC).await.json()["jobs"].clone();
    assert_eq!(jobs[0]["state"], "failed");
    assert_eq!(jobs[0]["message"], "Hades is being played on this PC.");
}
