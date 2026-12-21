//! Android games from the server: APKs in Emulation/android. A port of the file side of the TS
//! Android app's `AndroidApps.kt` (finishInstall, copyObbs and the installer's answers); the
//! parts that need Android itself (reading an APK's package, the package installer) are in
//! `android.rs` and `MainActivity.kt`.

use std::path::{Path, PathBuf};

use crate::install::unzip;
use crate::platforms::Platform;

/// The library's platform id for Android games.
pub const PLATFORM: &str = "android";

/// The Android platform as the installer sees it (no emulator: the files are APKs).
pub const APK_PLATFORM: Platform = Platform {
    id: PLATFORM,
    name: "Android",
    extensions: &["apk", "xapk", "apks"],
};

/// Bundles that are zips of the APKs (an XAPK also holds the game's Android/obb data).
const BUNDLES: &[&str] = &["xapk", "apks"];

fn has_ext(p: &Path, exts: &[&str]) -> bool {
    p.extension()
        .is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

fn files_with(dir: &Path, exts: &[&str]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if has_ext(&p, exts) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// The .xapk and .apks bundles in the game's folder.
pub fn bundles_in(game_dir: &Path) -> Vec<PathBuf> {
    files_with(game_dir, BUNDLES)
}

/// Unpacks a bundle into a folder named after it, and removes the bundle.
pub fn unpack_bundle(bundle: &Path) -> Result<(), String> {
    let stem = bundle.file_stem().unwrap_or_default();
    let into = bundle.parent().unwrap_or(Path::new(".")).join(stem);
    std::fs::create_dir_all(&into).map_err(|e| e.to_string())?;
    unzip(bundle, &into)?;
    let _ = std::fs::remove_file(bundle);
    Ok(())
}

/// The game's APKs (a split APK has several).
pub fn apks_in(game_dir: &Path) -> Vec<PathBuf> {
    files_with(game_dir, &["apk"])
}

/// The one package all the APKs install. A folder of different apps isn't one game.
pub fn one_package(parsed: &[(PathBuf, String)], first: Option<&Path>) -> Result<String, String> {
    let Some((_, pkg)) = parsed.first() else {
        let name = first
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        return Err(format!("Android can't read {name}. Is it a complete APK?"));
    };
    let mut all: Vec<&str> = parsed.iter().map(|(_, p)| p.as_str()).collect();
    all.sort();
    all.dedup();
    if all.len() > 1 {
        return Err(format!(
            "The folder has APKs for different apps ({}). Put one game per folder.",
            all.join(", ")
        ));
    }
    Ok(pkg.clone())
}

/// The base APK, the one the library records: base.apk, else the biggest that isn't a split
/// part, else the biggest.
pub fn base_apk(apks: &[PathBuf]) -> Option<PathBuf> {
    let name = |p: &PathBuf| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let size = |p: &&PathBuf| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    apks.iter()
        .find(|p| name(p).eq_ignore_ascii_case("base.apk"))
        .or_else(|| {
            apks.iter()
                .filter(|p| !name(p).starts_with("split_") && !name(p).starts_with("config."))
                .max_by_key(size)
        })
        .or_else(|| apks.iter().max_by_key(size))
        .cloned()
}

/// .obb files go to `Android/obb/<package>`, where the game reads its data from. A copy of the
/// same size is already there.
pub fn copy_obbs(game_dir: &Path, sdcard: &Path, pkg: &str) -> Result<(), String> {
    let obbs = files_with(game_dir, &["obb"]);
    if obbs.is_empty() {
        return Ok(());
    }
    let dest = sdcard.join("Android/obb").join(pkg);
    let copy = || -> std::io::Result<()> {
        std::fs::create_dir_all(&dest)?;
        for f in &obbs {
            let to = dest.join(f.file_name().unwrap_or_default());
            let same = std::fs::metadata(&to)
                .is_ok_and(|m| m.is_file() && Some(m.len()) == std::fs::metadata(f).ok().map(|m| m.len()));
            if !same {
                std::fs::copy(f, &to)?;
            }
        }
        Ok(())
    };
    copy().map_err(|e| {
        format!(
            "Couldn't copy the game's data to {} ({e}). Copy the .obb files there with a file manager.",
            dest.display()
        )
    })
}

/// Android's package installer statuses (PackageInstaller.STATUS_*).
pub const STATUS_SUCCESS: i32 = 0;
const STATUS_FAILURE_ABORTED: i32 = 3;
const STATUS_FAILURE_CONFLICT: i32 = 5;
const STATUS_FAILURE_STORAGE: i32 = 6;
const STATUS_FAILURE_INCOMPATIBLE: i32 = 7;

/// What to tell the player when the installer says no. Aborted is the player's own Cancel.
pub fn installer_error(status: i32, message: &str) -> String {
    match status {
        STATUS_FAILURE_ABORTED => "Cancelled".into(),
        STATUS_FAILURE_CONFLICT => {
            "A different copy of this game is already installed (signed by someone else). Uninstall it first.".into()
        }
        STATUS_FAILURE_INCOMPATIBLE => format!(
            "This game doesn't run on this handheld: {}",
            if message.is_empty() {
                "it's built for another kind of device"
            } else {
                message
            }
        ),
        STATUS_FAILURE_STORAGE => "Not enough space to install it".into(),
        _ => format!(
            "Android couldn't install it: {}",
            if message.is_empty() { "unknown error" } else { message }
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lootden-apk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn picks_the_base_apk() {
        let d = tmp("base");
        for (n, size) in [
            ("split_config.arm64.apk", 900),
            ("game.apk", 500),
            ("config.en.apk", 10),
        ] {
            std::fs::write(d.join(n), vec![0u8; size]).unwrap();
        }
        let apks = apks_in(&d);
        assert_eq!(base_apk(&apks).unwrap(), d.join("game.apk"));
        std::fs::write(d.join("base.apk"), b"x").unwrap();
        assert_eq!(base_apk(&apks_in(&d)).unwrap(), d.join("base.apk"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn one_game_per_folder() {
        let a = |p: &str| (PathBuf::from(p), "com.game".to_string());
        assert_eq!(one_package(&[a("base.apk"), a("split.apk")], None).unwrap(), "com.game");
        let mixed = [a("a.apk"), (PathBuf::from("b.apk"), "com.other".into())];
        assert!(one_package(&mixed, None).unwrap_err().contains("com.game, com.other"));
        assert!(
            one_package(&[], Some(Path::new("/x/broken.apk")))
                .unwrap_err()
                .contains("broken.apk")
        );
    }

    #[test]
    fn unpacks_an_xapk_and_copies_its_obb() {
        let d = tmp("xapk");
        let game = d.join("android/Game");
        std::fs::create_dir_all(&game).unwrap();
        let mut z = zip::ZipWriter::new(std::fs::File::create(game.join("Game.xapk")).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file("com.game.apk", opts).unwrap();
        z.write_all(b"apk").unwrap();
        z.start_file("Android/obb/com.game/main.1.com.game.obb", opts).unwrap();
        z.write_all(b"data").unwrap();
        z.finish().unwrap();

        let bundles = bundles_in(&game);
        assert_eq!(bundles, [game.join("Game.xapk")]);
        unpack_bundle(&bundles[0]).unwrap();
        assert!(!game.join("Game.xapk").exists());
        assert_eq!(apks_in(&game), [game.join("Game/com.game.apk")]);

        let sdcard = d.join("sdcard");
        copy_obbs(&game, &sdcard, "com.game").unwrap();
        let obb = sdcard.join("Android/obb/com.game/main.1.com.game.obb");
        assert_eq!(std::fs::read(&obb).unwrap(), b"data");
        // Again: the same size is left alone.
        copy_obbs(&game, &sdcard, "com.game").unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn installer_answers() {
        assert_eq!(installer_error(3, ""), "Cancelled");
        assert!(installer_error(7, "").ends_with("another kind of device"));
        assert_eq!(installer_error(1, "boom"), "Android couldn't install it: boom");
    }
}
