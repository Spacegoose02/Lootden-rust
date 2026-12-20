//! Updates and DLC against a real server on a socket: ports updates.test.ts.

use std::path::Path;
use std::sync::{Arc, Mutex};

use lootden_client::Client;
use lootden_client::engine::installed::list_installed;
use lootden_client::engine::installer::{InstallOptions, install_game};
use lootden_client::engine::updates::{ApplyError, ApplyUpdateOptions, BACKUP_FOLDER, apply_update, undo_update};

mod common;
use common::{serve, seven, seven_zip, write};

fn read(p: impl AsRef<Path>) -> String {
    std::fs::read_to_string(p).unwrap()
}

#[tokio::test]
async fn copies_an_update_over_the_game_with_a_backup_refuses_a_second_go_and_undoes_it() {
    let Some(sz) = seven_zip() else { return };
    let work = tempfile::tempdir().unwrap();
    let w = work.path();
    let games = w.join("games");
    write(games.join("Hades v1.0/Hades.exe"), "old exe");
    write(games.join("Hades v1.0/content/a.txt"), "a1");
    // The game is much bigger than its updates, or they'd be taken for full copies of it.
    write(games.join("Hades v1.0/content/big.pak"), "x".repeat(10_000));
    // The update is wrapped in its own folder, as patches often are.
    let patch = w.join("src/Hades Update v1.1");
    write(patch.join("Hades.exe"), "new exe");
    write(patch.join("content/a.txt"), "a2");
    write(patch.join("content/b.txt"), "b");
    seven(
        &sz,
        &[
            "-tzip".as_ref(),
            games.join("Hades Update v1.1.zip").as_os_str(),
            patch.as_os_str(),
        ],
    );
    write(games.join("Updates/Hades v1.5 to v1.6 Patch/Hades.exe"), "1.6 exe");
    write(games.join("Updates/hades_patch_v1.2.exe"), "patcher");

    let server = serve(&games).await;
    let api = Client::new(&server.url).with_token("t0ken");
    let hades = api.games().await.unwrap().remove(0);
    let updates = api.games_where(&[("kind", "update")]).await.unwrap();
    assert!(
        updates
            .iter()
            .all(|u| u.base_game_id.as_deref() == Some(hades.id.as_str())),
        "all three updates belong to Hades"
    );
    let by_title = |t: &str| updates.iter().find(|u| u.title == t).unwrap().id.clone();

    let pc = w.join("pc");
    let mut o = InstallOptions::new(&pc);
    o.report = false;
    let dir = install_game(&api, &hades.id, &o).await.unwrap();
    let installed = list_installed(&[&pc]).remove(0);
    assert_eq!(installed.version.as_deref(), Some("1.0"));

    let opts = ApplyUpdateOptions::new(w.join("tmp"));
    let applied = apply_update(&api, &by_title("Hades Update v1.1"), &installed, &opts)
        .await
        .unwrap();
    assert_eq!(
        (applied.mode.as_str(), applied.replaced, applied.added),
        ("files", 2, 1)
    );
    assert_eq!(read(dir.join("Hades.exe")), "new exe", "the wrapper folder was skipped");
    assert_eq!(read(dir.join("content/a.txt")), "a2");
    assert_eq!(read(dir.join("content/b.txt")), "b");
    assert_eq!(
        read(dir.join(BACKUP_FOLDER).join(&applied.id).join("files/Hades.exe")),
        "old exe"
    );
    assert!(
        !w.join("tmp").join(format!("update-{}", applied.id)).exists(),
        "the download is cleaned up"
    );
    let installed = list_installed(&[&pc]).remove(0);
    assert_eq!(installed.version.as_deref(), Some("1.1"));
    assert_eq!(installed.updates.len(), 1);

    let again = apply_update(&api, &applied.id, &installed, &opts).await.unwrap_err();
    assert!(matches!(again, ApplyError::Mismatch(_)), "already applied: {again}");
    // Made for 1.5, and this copy is 1.1.
    let wrong = apply_update(&api, &by_title("Hades v1.5 to v1.6 Patch"), &installed, &opts)
        .await
        .unwrap_err();
    assert!(
        wrong.to_string().contains("for version 1.5, but version 1.1"),
        "{wrong}"
    );

    undo_update(&installed, &applied.id).await.unwrap();
    assert_eq!(read(dir.join("Hades.exe")), "old exe");
    assert_eq!(read(dir.join("content/a.txt")), "a1");
    assert!(!dir.join("content/b.txt").exists());
    assert!(!dir.join(BACKUP_FOLDER).join(&applied.id).exists());
    let installed = list_installed(&[&pc]).remove(0);
    assert_eq!(installed.version.as_deref(), Some("1.0"));
    assert!(installed.updates.is_empty());

    // A patcher program is run against the game's folder instead of being copied in.
    let patcher = by_title("hades patch v1.2");
    let err = apply_update(&api, &patcher, &installed, &opts).await.unwrap_err();
    assert!(err.to_string().contains("setup program"), "{err}");
    let runs = Arc::new(Mutex::new(Vec::new()));
    let r = runs.clone();
    let mut with_runner = opts.clone();
    with_runner.run_installer = Some(Arc::new(move |setup, target, _args| {
        r.lock().unwrap().push((setup, target));
        Box::pin(async { Ok(()) })
    }));
    let ran = apply_update(&api, &patcher, &installed, &with_runner).await.unwrap();
    assert_eq!(ran.mode, "installer");
    let runs = runs.lock().unwrap().clone();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].1, dir);
    assert_eq!(runs[0].0.file_name().unwrap(), "hades_patch_v1.2.exe");
    let installed = list_installed(&[&pc]).remove(0);
    assert_eq!(installed.version.as_deref(), Some("1.2"));
    let err = undo_update(&installed, &ran.id).await.unwrap_err();
    assert!(err.to_string().contains("setup program"), "{err}");
}

#[tokio::test]
async fn unpacks_an_update_that_is_still_an_archive_inside_its_zip() {
    let Some(sz) = seven_zip() else { return };
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    let games = root.join("games");
    write(games.join("Celeste v1.0/Celeste.exe"), "old exe");
    write(games.join("Celeste v1.0/Data/level.bin"), "old level");
    write(games.join("Celeste v1.0/Data/big.pak"), "x".repeat(10_000));
    // What the server made of a .rar it couldn't unpack: a zip holding just the archive, whose
    // files sit in a folder named after the patch.
    let patch = root.join("src/Update Celeste 1.0 to 1.1");
    write(patch.join("Celeste.exe"), "new exe");
    write(patch.join("Data/level.bin"), "new level");
    write(patch.join("Data/extra.bin"), "extra");
    let inner = root.join("src/Update Celeste 1.0 to 1.1.7z");
    seven(&sz, &["-t7z".as_ref(), inner.as_os_str(), patch.as_os_str()]);
    seven(
        &sz,
        &[
            "-tzip".as_ref(),
            games.join("Celeste Update v1.1.zip").as_os_str(),
            inner.as_os_str(),
        ],
    );

    let server = serve(&games).await;
    let api = Client::new(&server.url).with_token("t0ken");
    let celeste = api.games().await.unwrap().remove(0);
    let update = api.games_where(&[("kind", "update")]).await.unwrap().remove(0);
    let pc = root.join("pc");
    let mut o = InstallOptions::new(&pc);
    o.report = false;
    let dir = install_game(&api, &celeste.id, &o).await.unwrap();
    let installed = list_installed(&[&pc]).remove(0);
    // A copy of the patch extracted into the game by hand doesn't pull the update into it.
    write(dir.join("Update Celeste 1.0 to 1.1/Celeste.exe"), "stray");

    let applied = apply_update(&api, &update.id, &installed, &ApplyUpdateOptions::new(root.join("tmp")))
        .await
        .unwrap();
    assert_eq!(
        (applied.mode.as_str(), applied.replaced, applied.added),
        ("files", 2, 1)
    );
    assert_eq!(
        read(dir.join("Celeste.exe")),
        "new exe",
        "files land where they belong, not in the patch's folder"
    );
    assert_eq!(read(dir.join("Data/level.bin")), "new level");
    assert_eq!(read(dir.join("Data/extra.bin")), "extra");
    assert!(
        !dir.join("Update Celeste 1.0 to 1.1.7z").exists(),
        "the archive itself is never copied into the game"
    );
    assert_eq!(read(dir.join("Update Celeste 1.0 to 1.1/Celeste.exe")), "stray");
}
