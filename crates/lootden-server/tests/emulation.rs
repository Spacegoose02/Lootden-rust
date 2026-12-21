//! Emulation, ported from the TS server's test/{romcheck,arcade,recomps,ps2-browser,licences,bios}.test.ts.

mod harness;

use axum::http::{Method, StatusCode};
use harness::{Options, TestApp, make_library, put};
use lootden_shared::Role;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

fn sha1_hex(b: &[u8]) -> String {
    Sha1::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// A stored (uncompressed) one-file zip.
fn zip(name: &str, data: &[u8], crc: u32) -> Vec<u8> {
    let n = name.as_bytes();
    let mut local = vec![0u8; 30];
    local[0..4].copy_from_slice(&0x0403_4b50u32.to_le_bytes());
    local[14..18].copy_from_slice(&crc.to_le_bytes());
    local[18..22].copy_from_slice(&(data.len() as u32).to_le_bytes());
    local[22..26].copy_from_slice(&(data.len() as u32).to_le_bytes());
    local[26..28].copy_from_slice(&(n.len() as u16).to_le_bytes());
    let mut central = vec![0u8; 46];
    central[0..4].copy_from_slice(&0x0201_4b50u32.to_le_bytes());
    central[16..20].copy_from_slice(&crc.to_le_bytes());
    central[20..24].copy_from_slice(&(data.len() as u32).to_le_bytes());
    central[24..28].copy_from_slice(&(data.len() as u32).to_le_bytes());
    central[28..30].copy_from_slice(&(n.len() as u16).to_le_bytes());
    let mut end = vec![0u8; 22];
    end[0..4].copy_from_slice(&0x0605_4b50u32.to_le_bytes());
    end[8..10].copy_from_slice(&1u16.to_le_bytes());
    end[10..12].copy_from_slice(&1u16.to_le_bytes());
    end[12..16].copy_from_slice(&(46 + n.len() as u32).to_le_bytes());
    end[16..20].copy_from_slice(&(30 + n.len() as u32 + data.len() as u32).to_le_bytes());
    [local, n.to_vec(), data.to_vec(), central, n.to_vec(), end].concat()
}

#[tokio::test]
async fn checks_games_against_uploaded_dats() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let rom = vec![7u8; 4096];
    let nes_body = vec![3u8; 8192];
    put(root.path(), "Emulation/snes/Test Game (USA).sfc", &rom);
    put(root.path(), "Emulation/snes/My Hack.sfc", vec![9u8; 4096]);
    put(root.path(), "Emulation/snes/Zipped.zip", zip("z.sfc", b"hello", 0xabcd));
    // An iNES header No-Intro's headerless DAT doesn't count.
    put(
        root.path(),
        "Emulation/nes/Plumber.nes",
        [b"NES\x1a".to_vec(), vec![0u8; 12], nes_body.clone()].concat(),
    );
    let dat = format!(
        r#"<?xml version="1.0"?>
<datafile>
  <header><name>Nintendo - Super Nintendo Entertainment System</name><version>20261101</version></header>
  <game name="Test Game (USA)"><rom name="Test Game (USA).sfc" size="4096" crc="00000000" sha1="{}"/></game>
  <game name="Zipped &amp; Fine (Europe)"><rom name="z.sfc" size="5" crc="0000abcd"/></game>
  <game name="Plumber (Japan)"><rom name="p.nes" size="8192" crc="ffffffff" sha1="{}"/></game>
</datafile>"#,
        sha1_hex(&rom),
        sha1_hex(&nes_body)
    );
    let app = TestApp::new(root.path(), Options::default()).await;
    let boss = app.person("boss", Role::Admin).await;
    let id = |t: &'static str| {
        let app = &app;
        async move { app.game(|g| g.title.starts_with(t)).await.id }
    };

    let test_game = id("Test Game").await;
    assert_eq!(
        app.req(Method::POST, &format!("/api/games/{test_game}/rom-check"))
            .auth(&boss)
            .send()
            .await
            .status,
        StatusCode::BAD_REQUEST,
        "no DAT yet"
    );
    let up = app
        .req(Method::POST, "/api/emulation/dats")
        .auth(&boss)
        .bytes("text/xml", dat.clone())
        .send()
        .await;
    assert_eq!(up.status, StatusCode::OK, "{}", up.text());
    assert_eq!(up.json()["games"], 3);

    let check = |t: &'static str| {
        let (app, boss) = (&app, &boss);
        async move {
            let g = app.game(|g| g.title.starts_with(t)).await.id;
            app.req(Method::POST, &format!("/api/games/{g}/rom-check"))
                .auth(boss)
                .send()
                .await
                .json()
        }
    };
    let good = check("Test Game").await;
    assert_eq!(good["status"], "verified");
    assert_eq!(good["matched"], "Test Game (USA)");
    assert_eq!(check("My Hack").await["status"], "unknown");
    assert_eq!(check("Zipped").await["status"], "verified");
    assert_eq!(check("Plumber").await["matched"], "Plumber (Japan)");
    let saved = app.get(&format!("/api/games/{test_game}/rom-check"), &boss).await;
    assert_eq!(saved.json()["status"], "verified");

    // Upload again: replaced, not doubled.
    app.req(Method::POST, "/api/emulation/dats")
        .auth(&boss)
        .bytes("application/octet-stream", dat)
        .send()
        .await;
    let list = app.get("/api/emulation/dats", &boss).await.json();
    assert_eq!(list["dats"].as_array().unwrap().len(), 1);
    assert_eq!(list["progress"]["running"], false);
    let dat_id = list["dats"][0]["id"].as_i64().unwrap();
    assert_eq!(
        app.req(Method::DELETE, &format!("/api/emulation/dats/{dat_id}"))
            .auth(&boss)
            .send()
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        app.req(Method::POST, "/api/emulation/dats")
            .auth(&boss)
            .bytes("application/octet-stream", b"PK\x03\x04rest".to_vec())
            .send()
            .await
            .json()["error"],
        "Unzip the DAT first and upload the .dat file inside"
    );
}

#[tokio::test]
async fn arcade_games_gather_pcs_for_a_linked_race() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    put(root.path(), "Emulation/arcade/Daytona3.teknoparrot/Daytona.exe", "exe");
    put(root.path(), "Emulation/TeknoParrot/Outrun 2 SP SDX/game.exe", "exe");
    let app = TestApp::new(root.path(), Options::default()).await;
    let mut arcade: Vec<String> = app
        .games()
        .await
        .into_iter()
        .filter(|g| g.platform == "arcade")
        .map(|g| g.title)
        .collect();
    arcade.sort();
    assert_eq!(arcade, ["Daytona Championship USA", "Outrun 2 SP SDX"]);

    let dad = app.person("dad", Role::User).await;
    let kid = app.person("kid", Role::User).await;
    let daytona = app.game(|g| g.title == "Daytona Championship USA").await;
    let url = format!("/api/arcade/link/{}", daytona.id);

    let empty = app.get(&url, &dad).await.json();
    assert_eq!(empty["members"], json!([]));
    assert_eq!(empty["profile"], "Daytona3");
    assert_eq!(empty["maxCabinets"], 8);

    let join = |who: &str, body: Value| {
        app.req(Method::POST, &format!("{url}/join"))
            .auth(who)
            .json(body)
            .send()
    };
    join(&dad, json!({"device": "DEN-PC", "address": "192.168.1.20"})).await;
    let both = join(&kid, json!({"device": "KID-PC", "address": "not an ip; rm -rf"}))
        .await
        .json();
    let rows: Vec<Value> = both["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| json!([m["cabinet"], m["device"], m["name"], m["address"]]))
        .collect();
    assert_eq!(
        rows,
        [
            json!([1, "DEN-PC", "Dad", "192.168.1.20"]),
            json!([2, "KID-PC", "Kid", null])
        ]
    );

    // Joining again keeps the cabinet number; leaving moves the next PC up.
    let again = join(&dad, json!({"device": "den-pc"})).await.json();
    assert_eq!(again["members"].as_array().unwrap().len(), 2);
    assert_eq!(again["members"][0]["address"], "192.168.1.20");
    let left = app
        .req(Method::POST, &format!("{url}/leave"))
        .auth(&dad)
        .json(json!({"device": "DEN-PC"}))
        .send()
        .await
        .json();
    assert_eq!(left["members"].as_array().unwrap().len(), 1);
    assert_eq!(left["members"][0]["cabinet"], 1);
    assert_eq!(left["members"][0]["device"], "KID-PC");

    assert_eq!(join(&kid, json!({})).await.status, StatusCode::BAD_REQUEST);
    let pc = app.game(|g| g.platform == "pc").await;
    assert_eq!(
        app.get(&format!("/api/arcade/link/{}", pc.id), &kid).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(app.get(&url, "").await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn only_admins_add_and_remove_recomps() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(root.path(), Options::default()).await;
    let admin = app.person("boss", Role::Admin).await;
    let kid = app.person("kid", Role::User).await;
    let body = json!({"repo": "https://github.com/luckvj/streetball-revival", "platform": "ps2", "titles": ["NBA Street Vol. 2"]});
    let post = |who: &str, b: Value| app.req(Method::POST, "/api/recomps").auth(who).json(b).send();

    assert_eq!(app.get("/api/recomps", "").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(post(&kid, body.clone()).await.status, StatusCode::FORBIDDEN);
    let mut pc = body.clone();
    pc["platform"] = json!("pc");
    assert_eq!(post(&admin, pc).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(post(&admin, body.clone()).await.status, StatusCode::OK);
    // Adding the same repo again replaces it rather than listing it twice.
    let mut named = body.clone();
    named["name"] = json!("Streetball Revival");
    post(&admin, named).await;
    let list = app.get("/api/recomps", &kid).await.json();
    let names: Vec<&str> = list["added"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Streetball Revival"]);
    assert_eq!(list["added"][0]["custom"], true);
    assert!(list["builtIn"].as_array().unwrap().len() >= 2);

    let del = |who: &str| {
        app.req(Method::DELETE, "/api/recomps/streetballrevival")
            .auth(who)
            .send()
    };
    assert_eq!(del(&kid).await.status, StatusCode::FORBIDDEN);
    assert_eq!(del(&admin).await.status, StatusCode::OK);
    assert_eq!(del(&admin).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        app.get("/api/recomps/nope/release", &kid).await.json()["error"],
        "No such recomp"
    );
}

#[tokio::test]
async fn ps2_in_the_browser_follows_the_admins_switch() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    put(root.path(), "Emulation/ps2/Okami (USA).iso", "0123456789");
    let site = tempfile::tempdir().unwrap();
    put(
        site.path(),
        "ps2/index.html",
        "<!doctype html><title>TabStationToo</title>",
    );
    put(site.path(), "ps2/pcsx2-wasm.js", "// emulator");
    put(site.path(), "web/index.html", "<!doctype html><title>LootDen</title>");
    let ps2_dir = site.path().join("ps2");
    let app = TestApp::new(
        root.path(),
        Options {
            web_dir: Some(site.path().join("web")),
            configure: Some(Box::new(move |c| c.emulation.ps2_dir = Some(ps2_dir))),
            ..Default::default()
        },
    )
    .await;
    let admin = app.person("boss", Role::Admin).await;
    let kid = app.person("kid", Role::User).await;
    let okami = app.game(|g| g.platform == "ps2").await;
    let status = || {
        let (app, kid) = (&app, &kid);
        async move { app.get("/api/emulation/ps2-browser", kid).await.json() }
    };

    // The emulator's files: cross-origin isolated, so its threads can share memory.
    let page = app.get("/emulators/ps2/index.html", "").await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.header("cross-origin-opener-policy"), Some("same-origin"));
    assert_eq!(page.header("cross-origin-embedder-policy"), Some("require-corp"));
    assert_eq!(page.header("cross-origin-resource-policy"), Some("same-origin"));
    assert_eq!(page.header("content-security-policy"), None);
    assert_eq!(
        app.get("/emulators/ps2/pcsx2-wasm.js", "")
            .await
            .header("cross-origin-embedder-policy"),
        Some("require-corp")
    );

    // No BIOS yet: the play route says what's missing.
    assert_eq!(
        status().await,
        json!({"enabled": true, "installed": true, "bios": null, "available": false, "reason": "An admin needs to upload a PS2 BIOS under Emulation, Emulators and BIOS."})
    );
    let no_bios = app.get(&format!("/api/games/{}/play", okami.id), &kid).await;
    assert_eq!(no_bios.status, StatusCode::BAD_REQUEST);
    assert!(no_bios.json()["error"].as_str().unwrap().contains("PS2 BIOS"));

    let upload = |name: &'static str, bytes: usize| {
        app.req(Method::PUT, &format!("/api/emulation/bios/{name}"))
            .auth(&admin)
            .bytes("application/octet-stream", vec![1u8; bytes])
            .send()
    };
    // A PS1 BIOS fits the name pattern but not the size.
    assert_eq!(upload("scph5501.bin", 512 * 1024).await.status, StatusCode::OK);
    assert_eq!(status().await["available"], false);
    // SCPH-39001.bin reads as a PS1 BIOS by name; its 4 MB says PS2.
    let up = upload("SCPH-39001.bin", 4 * 1024 * 1024).await;
    assert_eq!(up.status, StatusCode::OK, "{}", up.text());
    assert_eq!(status().await["bios"], "SCPH-39001.bin");
    assert_eq!(status().await["available"], true);
    assert_eq!(
        app.get("/api/emulation/bios", &kid)
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Play: TabStationToo's page with this server's BIOS and disc, which streams in byte ranges.
    let play = app.get(&format!("/api/games/{}/play", okami.id), &kid).await;
    assert_eq!(play.status, StatusCode::FOUND);
    let location = play.header("location").unwrap().to_string();
    let (path, query) = location.split_once('?').unwrap();
    assert_eq!(path, "/emulators/ps2/index.html");
    let params: Vec<(String, String)> = query
        .split('&')
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap();
            (k.into(), lootden_server::http::decoded_path(&v.replace('+', " ")))
        })
        .collect();
    assert_eq!(params[0], ("bios".into(), "/api/emulation/bios/SCPH-39001.bin".into()));
    assert_eq!(
        params[1],
        (
            "disc".into(),
            format!("/api/games/{}/files/0/Okami%20(USA).iso", okami.id)
        )
    );
    let range = app
        .req(Method::GET, &params[1].1)
        .auth(&kid)
        .header("range", "bytes=2-5")
        .send()
        .await;
    assert_eq!(range.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(range.text(), "2345");

    // LootDen's play page around it is isolated too, but only for PS2 games.
    let shell = app.get(&format!("/play/{}", okami.id), &kid).await;
    assert_eq!(shell.status, StatusCode::OK);
    assert_eq!(shell.header("cross-origin-opener-policy"), Some("same-origin"));
    assert_eq!(shell.header("cross-origin-embedder-policy"), Some("credentialless"));
    let pc = app.game(|g| g.platform == "pc").await;
    assert_eq!(
        app.get(&format!("/play/{}", pc.id), &kid)
            .await
            .header("cross-origin-embedder-policy"),
        None
    );
    assert_eq!(
        app.get("/library", &kid).await.header("cross-origin-embedder-policy"),
        None
    );

    // Only admins flip the switch; off, the status, the play route and the files all say no.
    let set = |who: &str, v: Value| {
        app.req(Method::PUT, "/api/emulation/settings")
            .auth(who)
            .json(json!({ "ps2Browser": v }))
            .send()
    };
    assert_eq!(set(&kid, json!(false)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(set(&admin, json!("no")).await.status, StatusCode::BAD_REQUEST);
    let off = set(&admin, json!(false)).await;
    assert_eq!(off.status, StatusCode::OK);
    assert_eq!(off.json()["enabled"], false);
    assert_eq!(status().await["available"], false);
    assert_eq!(
        app.get(&format!("/api/games/{}/play", okami.id), &kid).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/emulators/ps2/index.html", "").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get(&format!("/play/{}", okami.id), &kid)
            .await
            .header("cross-origin-embedder-policy"),
        None
    );
    assert_eq!(
        app.get("/api/emulation", &admin).await.json()["ps2Browser"]["enabled"],
        false
    );
    set(&admin, json!(true)).await;
    assert_eq!(status().await["available"], true);

    // The overview: the TS tables as they are, the library's systems and the BIOS files.
    let all = app.get("/api/emulation", &kid).await.json();
    assert_eq!(all["platforms"][0]["id"], "pc");
    assert_eq!(all["emulators"][0]["id"], "retroarch");
    assert!(
        all["library"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["platform"] == "ps2" || p["id"] == "ps2")
    );
    assert_eq!(all["bios"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn says_so_when_the_server_has_no_ps2_emulator() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    put(root.path(), "Emulation/ps2/Okami (USA).iso", "0123456789");
    put(root.path(), "Emulation/snes/Mario.sfc", "rom");
    let app = TestApp::new(root.path(), Options::default()).await;
    let kid = app.person("kid", Role::User).await;
    let okami = app.game(|g| g.platform == "ps2").await;
    let s = app.get("/api/emulation/ps2-browser", &kid).await.json();
    assert_eq!(s["installed"], false);
    assert_eq!(s["available"], false);
    assert_eq!(
        app.get(&format!("/api/games/{}/play", okami.id), &kid).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/emulators/ps2/index.html", "").await.status,
        StatusCode::NOT_FOUND
    );

    // Other systems play through EmulatorJS on LootDen's own page.
    let mario = app.game(|g| g.platform == "snes").await;
    let page = app.get(&format!("/api/games/{}/play", mario.id), &kid).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.header("cache-control"), Some("no-store"));
    let html = page.text();
    assert!(html.contains(r#"window.EJS_core = "snes";"#), "{html}");
    assert!(html.contains(&format!(
        r#"window.EJS_gameUrl = "/api/games/{}/files/0/Mario.sfc";"#,
        mario.id
    )));
    assert!(html.contains(r#""savePath":"saves/Mario.srm""#));
    assert!(html.contains(r#"<script src="https://cdn.emulatorjs.org/stable/data/loader.js"></script>"#));
    let pc = app.game(|g| g.platform == "pc").await;
    assert_eq!(
        app.get(&format!("/api/games/{}/play", pc.id), &kid).await.json()["error"],
        "This game can't be played in the browser"
    );

    // Play time limits and a grown-up's pause count in the browser too. (TS checks
    // `limited && !canPlay`, so a paused kid with no limits set still plays there; the Rust
    // server blocks them as every other launcher does.)
    let boss = app.person("boss", Role::Admin).await;
    let kid_id = app.get("/api/me", &kid).await.json()["user"]["id"].as_i64().unwrap();
    let pause = |on: bool| {
        let (app, boss) = (&app, &boss);
        async move {
            app.req(Method::PUT, &format!("/api/users/{kid_id}/paused"))
                .auth(boss)
                .json(json!({ "paused": on }))
                .send()
                .await
                .status
        }
    };
    assert_eq!(pause(true).await, StatusCode::OK);
    let paused = app.get(&format!("/api/games/{}/play", mario.id), &kid).await;
    assert_eq!(paused.status, StatusCode::FORBIDDEN);
    assert_eq!(paused.json()["error"], "A grown-up paused games for now.");
    assert_eq!(pause(false).await, StatusCode::OK);
    let limits = app
        .req(Method::PUT, &format!("/api/users/{kid_id}/limits"))
        .auth(&boss)
        .json(json!({ "weekdayMinutes": 0, "weekendMinutes": 0 }))
        .send()
        .await;
    assert_eq!(limits.status, StatusCode::OK, "{}", limits.text());
    let out = app.get(&format!("/api/games/{}/play", mario.id), &kid).await;
    assert_eq!(out.status, StatusCode::FORBIDDEN);
    assert!(out.json()["error"].as_str().is_some_and(|e| !e.is_empty()));
}

/// The start of a PS3 package: magic, then its content id at 0x30.
fn pkg_head(content_id: &str) -> Vec<u8> {
    let mut h = vec![0u8; 0x100];
    h[..4].copy_from_slice(b"\x7fPKG");
    h[0x30..0x30 + content_id.len()].copy_from_slice(content_id.as_bytes());
    h
}

#[tokio::test]
async fn admins_upload_ps3_licences_and_players_fetch_them() {
    const ID: &str = "UP0001-NPUB30001_00-ABCDEF0123456789";
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    put(root.path(), "Emulation/ps3/Flower/Flower.pkg", pkg_head(ID));
    put(root.path(), "Emulation/ps2/Okami.iso", "0123456789");
    let app = TestApp::new(root.path(), Options::default()).await;
    let admin = app.person("boss", Role::Admin).await;
    let player = app.person("player", Role::User).await;
    let flower = app.game(|g| g.platform == "ps3").await.id;
    let okami = app.game(|g| g.platform == "ps2").await.id;
    let key = b"0123456789abcdef".to_vec();
    let upload = |game: &str, name: &str, data: Vec<u8>, who: &str| {
        app.req(
            Method::PUT,
            &format!(
                "/api/games/{game}/licences/{}",
                lootden_server::http::uri_component(name)
            ),
        )
        .auth(who)
        .bytes("application/octet-stream", data)
        .send()
    };
    let list = || {
        let (app, player, flower) = (&app, &player, &flower);
        async move { app.get(&format!("/api/games/{flower}/licences"), player).await.json() }
    };
    let err = |r: harness::Res| r.json()["error"].as_str().unwrap_or("").to_string();

    assert_eq!(list().await, json!([]));
    assert_eq!(
        upload(&flower, &format!("{ID}.rap"), key.clone(), &player).await.status,
        StatusCode::FORBIDDEN
    );
    assert!(err(upload(&flower, &format!("{ID}.rap"), vec![0; 20], &admin).await).contains("16 bytes"));
    assert!(err(upload(&okami, &format!("{ID}.rap"), key.clone(), &admin).await).contains("PS3 games"));
    assert!(err(upload(&flower, &format!("{ID}.edat"), key.clone(), &admin).await).contains(".rap"));

    // A licence saved under another name takes its content id from the game's package.
    let up = upload(&flower, "license(1).rap", key.clone(), &admin).await;
    assert_eq!(up.status, StatusCode::OK, "{}", up.text());
    assert_eq!(up.json()["name"], format!("{ID}.rap"));

    let l = list().await;
    assert_eq!(l.as_array().unwrap().len(), 1);
    assert_eq!(l[0]["name"], format!("{ID}.rap"));
    assert_eq!(l[0]["contentId"], ID);
    assert_eq!(l[0]["size"], 16);
    let file = app
        .get(&format!("/api/games/{flower}/licences/{ID}.rap"), &player)
        .await;
    assert_eq!(file.status, StatusCode::OK);
    assert_eq!(file.body, key);
    assert_eq!(
        app.get(&format!("/api/games/{flower}/licences/..%2F..%2Fsecret.key"), &player)
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    // A second licence (DLC) by its own name, then deleting.
    let dlc = "UP0001-NPUB30001_00-DLC0000000000001";
    assert_eq!(
        upload(&flower, &format!("{}.rap", dlc.to_lowercase()), key.clone(), &admin)
            .await
            .json()["name"],
        format!("{dlc}.rap")
    );
    assert_eq!(list().await.as_array().unwrap().len(), 2);
    let del = |who: &str| {
        app.req(Method::DELETE, &format!("/api/games/{flower}/licences/{dlc}.rap"))
            .auth(who)
            .send()
    };
    assert_eq!(del(&player).await.status, StatusCode::FORBIDDEN);
    assert_eq!(del(&admin).await.status, StatusCode::OK);
    assert_eq!(list().await.as_array().unwrap().len(), 1);
}

/// GitHub as the recomp cache sees it: one release with a Windows and a Linux file.
struct FakeGitHub {
    file: Vec<u8>,
    digest: String,
    downloads: std::sync::atomic::AtomicUsize,
}

impl lootden_server::metadata::http::Fetch for FakeGitHub {
    fn fetch(
        &self,
        req: lootden_server::metadata::http::Req,
    ) -> lootden_server::metadata::http::BoxFuture<'_, Result<lootden_server::metadata::http::Resp, String>> {
        use lootden_server::metadata::http::Resp;
        let r = if req
            .url
            .starts_with("https://api.github.com/repos/Zelda64Recomp/Zelda64Recomp/releases")
        {
            Resp {
                status: 200,
                headers: vec![],
                body: json!([
                    {"tag_name": "v2.0-beta", "prerelease": true, "draft": false, "assets": []},
                    {"tag_name": "v1.2", "prerelease": false, "draft": false, "assets": [
                        {"name": "Zelda64Recompiled-v1.2-Windows-x64.zip", "browser_download_url": "https://dl/win.zip", "digest": self.digest},
                        {"name": "Zelda64Recompiled-v1.2-Linux-x64.AppImage", "browser_download_url": "https://dl/linux", "digest": null}
                    ]}
                ])
                .to_string()
                .into_bytes(),
            }
        } else if req.url == "https://dl/win.zip" {
            self.downloads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Resp {
                status: 200,
                headers: vec![("content-length".into(), self.file.len().to_string())],
                body: self.file.clone(),
            }
        } else {
            Resp {
                status: 404,
                headers: vec![],
                body: vec![],
            }
        };
        Box::pin(async move { Ok(r) })
    }

    fn rate_limited(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn recomp_downloads_come_from_github_once_then_from_the_server() {
    use sha2::Digest as _;
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let file = b"PK recomp release".to_vec();
    let sum: String = sha2::Sha256::digest(&file).iter().map(|b| format!("{b:02x}")).collect();
    let github = std::sync::Arc::new(FakeGitHub {
        file: file.clone(),
        digest: format!("sha256:{sum}"),
        downloads: Default::default(),
    });
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(github.clone()),
            ..Default::default()
        },
    )
    .await;
    let kid = app.person("kid", Role::User).await;

    let release = app.get("/api/recomps/zelda64recomp/release", &kid).await.json();
    assert_eq!(
        release,
        json!({
            "version": "v1.2",
            "fileName": "Zelda64Recompiled-v1.2-Windows-x64.zip",
            "sha256": sum,
            "cached": false,
            "download": "/api/recomps/zelda64recomp/file?os=win32&arch=x64",
        })
    );
    // ?prepare=1 starts the download and says so; asking again finds it cached.
    let mut prepared = app
        .get("/api/recomps/zelda64recomp/release?prepare=1", &kid)
        .await
        .json();
    for _ in 0..50 {
        if prepared["cached"] == true {
            break;
        }
        assert_eq!(prepared["preparing"], true);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        prepared = app
            .get("/api/recomps/zelda64recomp/release?prepare=1", &kid)
            .await
            .json();
    }
    assert_eq!(prepared["cached"], true);
    assert_eq!(prepared["preparing"], false);

    let got = app.get("/api/recomps/zelda64recomp/file?os=win32&arch=x64", &kid).await;
    assert_eq!(got.status, StatusCode::OK);
    assert_eq!(got.body, file);
    assert_eq!(got.header("x-recomp-version"), Some("v1.2"));
    assert_eq!(got.header("x-recomp-sha256"), Some(sum.as_str()));
    assert_eq!(github.downloads.load(std::sync::atomic::Ordering::SeqCst), 1);

    // No file for that kind of PC: GitHub's answer is passed on as a 502.
    let arm = app
        .get("/api/recomps/zelda64recomp/release?os=win32&arch=arm64", &kid)
        .await;
    assert_eq!(arm.status, StatusCode::BAD_GATEWAY);
    assert!(
        arm.json()["error"]
            .as_str()
            .unwrap()
            .contains("No download for that computer")
    );
}
