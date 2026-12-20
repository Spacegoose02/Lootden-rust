//! The client engine against a real server on a socket: ports install.test.ts, the
//! "verify and repair" half of downloads-control.test.ts and the install half of copies.test.ts.
//! Tests that need 7-Zip skip (with a note) when it isn't installed.

use std::path::{Path, PathBuf};

use lootden_client::Client;
use lootden_client::engine::extractor::{SevenZip, find_seven_zip};
use lootden_client::engine::installed::{MANIFEST_NAME, list_installed};
use lootden_client::engine::installer::{InstallOptions, install_game, pick_game};
use lootden_client::engine::throttle::RateLimiter;
use lootden_client::engine::verify::{FILES_NAME, RepairOptions, VerifyResult, repair_game, verify_game};
use lootden_server::{AppState, Config, app, db};

struct Server {
    url: String,
    _data: tempfile::TempDir,
}

async fn serve(games: &Path) -> Server {
    let data = tempfile::tempdir().unwrap();
    let config = Config {
        games_dir: games.to_path_buf(),
        data_dir: data.path().to_path_buf(),
        api_token: "t0ken".into(),
        metadata_auto: false,
        ..Config::from_lookup(|_| None)
    };
    let state = AppState::new(db::open_in_memory().unwrap(), &config).unwrap();
    state.rescan().await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app(state, None);
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    Server {
        url: format!("http://{addr}"),
        _data: data,
    }
}

fn seven_zip() -> Option<SevenZip> {
    let s = find_seven_zip("").unwrap();
    if s.is_none() {
        eprintln!("7-Zip is not installed; skipping");
    }
    s
}

fn write(p: impl AsRef<Path>, content: impl AsRef<[u8]>) {
    let p = p.as_ref();
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// `7z a <args...>`, quietly.
fn seven(s: &SevenZip, args: &[&std::ffi::OsStr]) {
    let ok = std::process::Command::new(&s.path)
        .arg("a")
        .args(args)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(ok, "7-Zip failed");
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn all_files(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(d: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            if e.file_type().unwrap().is_dir() {
                walk(&e.path(), out);
            } else {
                out.push(e.path().to_string_lossy().into_owned());
            }
        }
    }
    walk(dir, &mut out);
    out
}

fn opts(dir: PathBuf) -> InstallOptions {
    InstallOptions::new(dir)
}

#[tokio::test]
async fn install_end_to_end() {
    let Some(sz) = seven_zip() else { return };
    let work = tempfile::tempdir().unwrap();
    let w = work.path();
    let games = w.join("games");
    let staging = w.join("staging").join("Sims Repack");
    write(staging.join("Game/TS4.exe"), "pretend exe");
    write(staging.join("readme.txt"), "hello");
    write(games.join("Loose Game/bin/game.exe"), "x".repeat(200_000));
    // A root-level zip whose contents sit in one wrapper folder, like most repacks.
    seven(
        &sz,
        &[
            "-tzip".as_ref(),
            games.join("The Sims 4.zip").as_os_str(),
            staging.as_os_str(),
        ],
    );
    // A folder game holding a split 7z archive.
    std::fs::create_dir_all(games.join("Split Game")).unwrap();
    seven(
        &sz,
        &[
            "-t7z".as_ref(),
            "-v1k".as_ref(),
            "-mx0".as_ref(),
            games.join("Split Game/data.7z").as_os_str(),
            games.join("Loose Game").as_os_str(),
        ],
    );
    // What a broken import left behind: a folder holding an empty archive.
    write(games.join("Empty Game/Empty.Game.rar"), "");

    let server = serve(&games).await;
    let api = Client::new(&server.url).with_token("t0ken");
    let list = api.games().await.unwrap();

    // Downloads a zip, unpacks it, removes the archive and flattens the wrapper folder.
    let game = pick_game(&list, "sims").unwrap();
    let dir = install_game(&api, &game.id, &opts(w.join("client"))).await.unwrap();
    assert_eq!(dir.file_name().unwrap(), "The Sims 4");
    let mut expect = vec![
        FILES_NAME.to_string(),
        MANIFEST_NAME.into(),
        "Game".into(),
        "readme.txt".into(),
    ];
    expect.sort();
    assert_eq!(names(&dir), expect);
    assert_eq!(
        std::fs::read_to_string(dir.join("Game/TS4.exe")).unwrap(),
        "pretend exe"
    );
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join(MANIFEST_NAME)).unwrap()).unwrap();
    assert_eq!(manifest["gameId"], game.id.as_str());

    // Refuses a game whose archive is empty on the server, before downloading anything.
    let empty = pick_game(&list, "Empty Game").unwrap();
    let err = install_game(&api, &empty.id, &opts(w.join("client3")))
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("Empty.Game.rar is empty (0 bytes) on the server"),
        "{err}"
    );

    // Unpacks split 7z volumes once and deletes every volume.
    let split = pick_game(&list, "Split Game").unwrap();
    assert!(
        api.game(&split.id).await.unwrap().summary.file_count > 1,
        "expected several volumes"
    );
    let dir = install_game(&api, &split.id, &opts(w.join("client"))).await.unwrap();
    let left = all_files(&dir);
    assert!(
        !left.iter().any(|f| f.contains(".7z.0")),
        "volumes left behind: {left:?}"
    );
    assert_eq!(std::fs::read(dir.join("bin/game.exe")).unwrap().len(), 200_000);

    // Keeps archives when asked and resumes a partial download.
    let loose = pick_game(&list, "Loose Game").unwrap();
    let target = w.join("client2/Loose Game/bin");
    write(target.join("game.exe.part"), "x".repeat(50_000));
    let mut o = opts(w.join("client2"));
    o.keep_archives = true;
    let dir = install_game(&api, &loose.id, &o).await.unwrap();
    assert_eq!(std::fs::read(dir.join("bin/game.exe")).unwrap().len(), 200_000);
    assert!(!names(&target).contains(&"game.exe.part".to_string()));

    // Signs in with a password and reports the install to the player's profile.
    let anon = Client::new(&server.url);
    anon.setup("player1", "password1").await.unwrap();
    let login = anon.login("player1", "password1", "Ally", None).await.unwrap();
    let mine = Client::new(&server.url).with_token(&login.token);
    let sims = pick_game(&mine.games().await.unwrap(), "sims").unwrap().id.clone();
    let mut o = opts(w.join("client3"));
    o.device = Some("Ally".into());
    let dir = install_game(&mine, &sims, &o).await.unwrap();
    let states: serde_json::Value = reqwest::Client::new()
        .get(format!("{}/api/me/games", server.url))
        .bearer_auth(&login.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(states[0]["gameId"], sims.as_str());
    assert_eq!(states[0]["device"], "Ally");
    assert_eq!(states[0]["installPath"], dir.to_string_lossy().as_ref());

    // Rejects requests without the token.
    let err = Client::new(&server.url).games().await.unwrap_err();
    assert_eq!(err.status(), Some(401));
}

#[tokio::test]
async fn verify_and_repair() {
    let Some(sz) = seven_zip() else { return };
    let work = tempfile::tempdir().unwrap();
    let w = work.path();
    let games = w.join("games");
    write(games.join("Folder Game/bin/game.exe"), "x".repeat(300_000));
    write(games.join("Folder Game/data.pak"), "pak".repeat(1000));
    write(games.join("Folder Game/settings.ini"), "volume=5");
    let staging = w.join("staging/Packed Game");
    write(staging.join("Packed.exe"), "y".repeat(100_000));
    write(staging.join("Data/level1.bin"), "level one");
    seven(
        &sz,
        &[
            "-tzip".as_ref(),
            games.join("Packed Game.zip").as_os_str(),
            staging.as_os_str(),
        ],
    );
    let server = serve(&games).await;
    let api = Client::new(&server.url).with_token("t0ken");
    let list = api.games().await.unwrap();
    let none = &mut |_: usize, _: usize| {};
    let clean = |checked| VerifyResult {
        basis: "install",
        checked,
        missing: vec![],
        changed: vec![],
    };

    // Finds missing and damaged files in a folder game and downloads just those again, under a
    // speed limit.
    let game = pick_game(&list, "Folder Game").unwrap();
    let dir = install_game(&api, &game.id, &opts(w.join("pc"))).await.unwrap();
    assert_eq!(verify_game(Some(&api), &game.id, &dir, none).await.unwrap(), clean(3));
    std::fs::remove_file(dir.join("data.pak")).unwrap();
    std::fs::write(dir.join("bin/game.exe"), "z".repeat(300_000)).unwrap();
    std::fs::write(dir.join("settings.ini"), "volume=10 and more settings").unwrap();
    let found = verify_game(Some(&api), &game.id, &dir, none).await.unwrap();
    assert_eq!(found.missing, ["data.pak"]);
    assert_eq!(found.changed, ["bin/game.exe"], "settings files may change");
    let limiter = RateLimiter::new(|| 50.0 * 1024.0 * 1024.0);
    let broken: Vec<String> = found.missing.iter().chain(&found.changed).cloned().collect();
    let fixed = repair_game(
        &api,
        &game.id,
        &dir,
        &broken,
        &RepairOptions {
            limiter: Some(&limiter),
            ..Default::default()
        },
        &mut |_, _, _| {},
    )
    .await
    .unwrap();
    assert_eq!(fixed, 2);
    assert_eq!(
        std::fs::read_to_string(dir.join("bin/game.exe")).unwrap(),
        "x".repeat(300_000)
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("settings.ini")).unwrap(),
        "volume=10 and more settings",
        "left alone"
    );
    assert!(
        verify_game(Some(&api), &game.id, &dir, none)
            .await
            .unwrap()
            .changed
            .is_empty()
    );

    // Repairs a game that came as an archive by unpacking to one side.
    let packed = pick_game(&list, "Packed Game").unwrap();
    let dir = install_game(&api, &packed.id, &opts(w.join("pc"))).await.unwrap();
    std::fs::remove_file(dir.join("Data/level1.bin")).unwrap();
    std::fs::write(dir.join("mod.txt"), "my own mod").unwrap();
    let found = verify_game(Some(&api), &packed.id, &dir, none).await.unwrap();
    assert_eq!(found.missing, ["Data/level1.bin"]);
    let n = repair_game(
        &api,
        &packed.id,
        &dir,
        &found.missing,
        &RepairOptions::default(),
        &mut |_, _, _| {},
    )
    .await
    .unwrap();
    assert_eq!(n, 1);
    assert_eq!(
        std::fs::read_to_string(dir.join("Data/level1.bin")).unwrap(),
        "level one"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("mod.txt")).unwrap(),
        "my own mod",
        "the person's own files stay"
    );
    assert_eq!(verify_game(Some(&api), &packed.id, &dir, none).await.unwrap(), clean(3));

    // Checks older folder-game installs against the server.
    let old = w.join("old/Folder Game");
    write(old.join("bin/game.exe"), "x".repeat(300_000));
    let r = verify_game(Some(&api), &game.id, &old, none).await.unwrap();
    assert_eq!(r.basis, "server");
    let mut missing = r.missing;
    missing.sort();
    assert_eq!(missing, ["data.pak", "settings.ini"]);
}

#[tokio::test]
async fn spots_an_installer_that_was_zipped_up_once_its_unpacked() {
    let Some(sz) = seven_zip() else { return };
    let work = tempfile::tempdir().unwrap();
    let w = work.path();
    let games = w.join("games");
    let staging = w.join("staging/Occupy Mars");
    for f in ["setup.exe", "fg-01.bin", "fg-02.bin"] {
        write(staging.join(f), f);
    }
    std::fs::create_dir_all(&games).unwrap();
    seven(
        &sz,
        &[
            "-tzip".as_ref(),
            games.join("Occupy Mars.zip").as_os_str(),
            staging.as_os_str(),
        ],
    );
    let server = serve(&games).await;
    let api = Client::new(&server.url).with_token("t0ken");
    let game = api.games().await.unwrap().remove(0);
    assert_eq!(game.needs_setup, None, "the server only sees the zip");
    let mut o = opts(w.join("pc"));
    o.report = false;
    let dir = install_game(&api, &game.id, &o).await.unwrap();
    let m: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join(MANIFEST_NAME)).unwrap()).unwrap();
    assert_eq!(m["needsSetup"], "installer");
    assert_eq!(
        list_installed(&[w.join("pc")])[0].needs_setup,
        Some(Some(lootden_shared::SetupKind::Installer))
    );
}
