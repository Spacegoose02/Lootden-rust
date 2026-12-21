//! Installing console games onto the handheld, against a real server on a socket.

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use lootden_android::install::{Progress, install};
use lootden_client::Client;
use lootden_client::engine::Signal;
mod common;
use common::{serve, write};

fn zip_of(p: &Path, files: &[(&str, &[u8])]) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut z = zip::ZipWriter::new(std::fs::File::create(p).unwrap());
    for (name, data) in files {
        z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(data).unwrap();
    }
    z.finish().unwrap();
}

#[tokio::test]
async fn console_games_install_to_their_platform_folder() {
    let work = tempfile::tempdir().unwrap();
    let w = work.path();
    let games = w.join("games");
    write(games.join("Emulation/snes/Super Mario World.sfc"), "x".repeat(4096));
    // A PS1 game zipped: emulators can't open a zip of a cue sheet, so it's unpacked.
    zip_of(
        &games.join("Emulation/ps1/Crash Bandicoot.zip"),
        &[
            ("Crash Bandicoot.cue", b"FILE \"Crash Bandicoot.bin\" BINARY"),
            ("Crash Bandicoot.bin", &[7u8; 2048]),
        ],
    );
    // An Android game as an XAPK: unpacked to its APK and data, for Android's installer.
    zip_of(
        &games.join("Emulation/android/Pocket Racer.xapk"),
        &[
            ("com.pocket.racer.apk", &[1u8; 1024]),
            ("config.arm64_v8a.apk", &[2u8; 64]),
            ("Android/obb/com.pocket.racer/main.1.com.pocket.racer.obb", b"data"),
        ],
    );
    write(games.join("Half-Life/hl.exe"), "pc game");
    std::fs::create_dir_all(w.join("data")).unwrap();
    let url = serve(&games, &w.join("data")).await;
    let client = Client::new(&url).with_token("t0ken");
    let list = client.games().await.unwrap();
    let id = |title: &str| {
        list.iter()
            .find(|g| g.title.contains(title))
            .unwrap_or_else(|| panic!("{title} missing: {list:?}"))
            .id
            .clone()
    };
    let roms = w.join("ROMs");
    let events = Arc::new(Mutex::new(Vec::new()));
    let ev = events.clone();
    let on = move |p: Progress| ev.lock().unwrap().push(p);

    let mario = install(&client, &id("Mario"), &roms, "Retroid", &Signal::new(), &on)
        .await
        .unwrap();
    assert_eq!(mario.platform, "snes");
    assert_eq!(Path::new(&mario.dir), roms.join("snes").join(&mario.title));
    assert!(mario.rom.ends_with(".sfc"), "{}", mario.rom);
    assert_eq!(std::fs::metadata(&mario.rom).unwrap().len(), 4096);
    {
        let e = events.lock().unwrap();
        assert!(matches!(e.first(), Some(Progress::Start { total: 4096, .. })));
        assert!(e.iter().any(|p| matches!(
            p,
            Progress::Download {
                done: 4096,
                total: 4096,
                ..
            }
        )));
    }

    let crash = install(&client, &id("Crash"), &roms, "Retroid", &Signal::new(), &on)
        .await
        .unwrap();
    assert_eq!(crash.platform, "ps1");
    assert!(crash.rom.ends_with("Crash Bandicoot.cue"), "{}", crash.rom);
    let dir = Path::new(&crash.dir);
    assert!(dir.join("Crash Bandicoot.bin").is_file());
    assert!(
        !dir.join("Crash Bandicoot.zip").exists(),
        "the zip is removed once unpacked"
    );

    // Installing again finds the files there and keeps them.
    install(&client, &id("Mario"), &roms, "Retroid", &Signal::new(), &on)
        .await
        .unwrap();

    let racer = install(&client, &id("Pocket Racer"), &roms, "Retroid", &Signal::new(), &on)
        .await
        .unwrap();
    assert_eq!(racer.platform, "android");
    assert!(racer.rom.ends_with("com.pocket.racer.apk"), "{}", racer.rom);
    assert!(racer.package.is_none(), "Android's installer reads the package");
    let apks = lootden_android::apk::apks_in(Path::new(&racer.dir));
    assert_eq!(apks.len(), 2);
    assert!(!Path::new(&racer.dir).join("Pocket Racer.xapk").exists());

    let err = install(&client, &id("Half-Life"), &roms, "Retroid", &Signal::new(), &on)
        .await
        .unwrap_err();
    assert!(err.contains("PC games can't run on Android"), "{err}");

    // Cancelled before it starts: nothing recorded, and it says so.
    let stop = Signal::new();
    stop.abort(lootden_client::engine::Abort::Cancelled);
    let _ = std::fs::remove_dir_all(roms.join("snes"));
    let err = install(&client, &id("Mario"), &roms, "Retroid", &stop, &on)
        .await
        .unwrap_err();
    assert_eq!(err, "Cancelled");
}
