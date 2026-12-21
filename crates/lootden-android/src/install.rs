//! Console games on the handheld: a port of the TS Android app's `Installer.kt` and
//! `Library.kt`. A game downloads into `<install folder>/<platform>/<game>` (so a frontend's
//! ROMs folder layout works too), zips the emulator can't open are unpacked, and the game is
//! recorded in `installed.json` with the file its emulator opens. Partly downloaded files carry
//! on where they stopped (lootden-client's downloader).

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use lootden_client::engine::Signal;
use lootden_client::engine::downloader::{Download, download_file};
use lootden_client::{Activity, Client};
use lootden_shared::ArchiveKind;
use lootden_shared::archives::safe_folder_name;
use lootden_shared::packages::PackageKind;
use serde::{Deserialize, Serialize};

use crate::apk;
use crate::platforms::{pick_rom, platform_by_id};

/// A game installed on this handheld, as the TS app kept it (the desktop app's InstalledGame
/// plus the file to open).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    pub game_id: String,
    pub title: String,
    pub dir: String,
    pub installed_at: String,
    pub platform: String,
    #[serde(default)]
    pub version: Option<String>,
    /// The file the emulator opens (an Android game's base APK).
    pub rom: String,
    /// An Android game's package, to open and uninstall it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
}

/// `installed.json` in the app's files folder.
pub struct Library {
    file: PathBuf,
}

impl Library {
    pub fn new(files_dir: &Path) -> Self {
        Self {
            file: files_dir.join("installed.json"),
        }
    }

    pub fn all(&self) -> Vec<Installed> {
        std::fs::read_to_string(&self.file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn get(&self, game_id: &str) -> Option<Installed> {
        self.all().into_iter().find(|g| g.game_id == game_id)
    }

    pub fn put(&self, game: Installed) -> std::io::Result<()> {
        let mut all: Vec<Installed> = self.all().into_iter().filter(|g| g.game_id != game.game_id).collect();
        all.push(game);
        self.save(&all)
    }

    pub fn remove(&self, game_id: &str) -> std::io::Result<()> {
        let all: Vec<Installed> = self.all().into_iter().filter(|g| g.game_id != game_id).collect();
        self.save(&all)
    }

    fn save(&self, all: &[Installed]) -> std::io::Result<()> {
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(all).map_err(std::io::Error::other)?)?;
        std::fs::rename(&tmp, &self.file)
    }
}

/// How far an install has got.
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    Start {
        game_dir: PathBuf,
        total: u64,
    },
    /// Bytes of the whole game so far.
    Download {
        file: String,
        done: u64,
        total: u64,
    },
    Extract {
        archive: String,
    },
    Warning(String),
}

pub type Result<T> = std::result::Result<T, String>;

/// A path from the server, kept inside the game's folder.
pub fn inside(dir: &Path, rel: &str) -> Result<PathBuf> {
    let p = Path::new(rel);
    let safe = !rel.is_empty() && p.components().all(|c| matches!(c, Component::Normal(_)));
    if !safe {
        return Err(format!("Unsafe file name in the game: {rel}"));
    }
    Ok(dir.join(p))
}

/// Unpacks a zip next to it, every entry kept inside `into`.
pub fn unzip(zip: &Path, into: &Path) -> Result<()> {
    let f = std::fs::File::open(zip).map_err(|e| format!("Couldn't open {}: {e}", zip.display()))?;
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(f))
        .map_err(|e| format!("{} isn't a zip LootDen can read: {e}", zip.display()))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().replace('\\', "/");
        let out = inside(into, name.trim_end_matches('/'))?;
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut w = std::fs::File::create(&out).map_err(|e| format!("Couldn't write {}: {e}", out.display()))?;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = entry.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            std::io::Write::write_all(&mut w, &buf[..n]).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn files_under(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, d: &Path, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(root, &p, out);
            } else if !p.to_string_lossy().ends_with(".part")
                && let Ok(rel) = p.strip_prefix(root)
            {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn archive_ext(kind: ArchiveKind) -> &'static str {
    match kind {
        ArchiveKind::Zip => "zip",
        ArchiveKind::SevenZ => "7z",
        ArchiveKind::Rar => "rar",
    }
}

/// Downloads and records one console game. `device` is the name the server shows for this
/// handheld. Cancelling (`signal`) keeps the partly downloaded file for the next try.
pub async fn install(
    client: &Client,
    game_id: &str,
    install_dir: &Path,
    device: &str,
    signal: &Signal,
    on: &(dyn Fn(Progress) + Send + Sync),
) -> Result<Installed> {
    let game = client.game(game_id).await.map_err(|e| e.message())?;
    let s = &game.summary;
    if s.platform == "pc" {
        return Err(
            "PC games can't run on Android. Use Stream to play it from a PC with Moonlight, or Send to PC.".into(),
        );
    }
    if s.kind != PackageKind::Game {
        return Err("Updates and DLC are for PC games".into());
    }
    let android = s.platform == apk::PLATFORM;
    let platform = (if android {
        Some(&apk::APK_PLATFORM)
    } else {
        platform_by_id(&s.platform)
    })
    .ok_or_else(|| format!("LootDen can't play {} games on Android yet", s.platform.to_uppercase()))?;

    let game_dir = install_dir.join(platform.id).join(safe_folder_name(&s.title));
    std::fs::create_dir_all(&game_dir).map_err(|e| {
        format!(
            "Can't make the folder {}: {e}. Check LootDen may manage files (Android settings, Apps, LootDen).",
            game_dir.display()
        )
    })?;
    let total: u64 = game.files.iter().map(|f| f.size).sum();
    if let Ok(free) = fs4::available_space(&game_dir)
        && free > 0
        && free < total
    {
        return Err(format!(
            "Not enough space: {} needed, {} free",
            format_bytes(total),
            format_bytes(free)
        ));
    }
    on(Progress::Start {
        game_dir: game_dir.clone(),
        total,
    });

    let mut before = 0u64;
    for f in &game.files {
        let dest = inside(&game_dir, &f.path)?;
        let name = f.path.clone();
        download_file(
            &Download {
                client,
                url: client.file_url(&s.id, f.index),
                dest: &dest,
                expected_size: f.size,
                signal: Some(signal),
                limiter: None,
            },
            &mut |received, _| {
                on(Progress::Download {
                    file: name.clone(),
                    done: before + received,
                    total,
                })
            },
        )
        .await
        .map_err(|e| match e.abort() {
            Some(_) => "Cancelled".to_string(),
            None => e.to_string(),
        })?;
        before += f.size;
    }

    // Zips the emulator can't open: unpack them and remove the zip. 7z and rar stay as they are.
    for f in &game.files {
        let Some(kind) = f.archive else { continue };
        let ext = archive_ext(kind);
        if platform.extensions.contains(&ext) {
            continue;
        }
        if kind != ArchiveKind::Zip {
            on(Progress::Warning(format!(
                "{} is a {ext} archive, which the Android app can't unpack yet. Ask an admin for a zip or the unpacked game.",
                f.path
            )));
            continue;
        }
        signal.check().map_err(|_| "Cancelled".to_string())?;
        on(Progress::Extract {
            archive: f.path.clone(),
        });
        let zip = inside(&game_dir, &f.path)?;
        let into = zip.parent().unwrap_or(&game_dir).to_path_buf();
        let z = zip.clone();
        tokio::task::spawn_blocking(move || unzip(&z, &into))
            .await
            .map_err(|e| e.to_string())??;
        let _ = std::fs::remove_file(&zip);
    }

    // An Android game: its APKs, with the bundles unpacked. Android's package installer
    // finishes the install (the worker's job, as it needs Android), then reports it.
    if android {
        for bundle in apk::bundles_in(&game_dir) {
            signal.check().map_err(|_| "Cancelled".to_string())?;
            on(Progress::Extract {
                archive: bundle.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            });
            tokio::task::spawn_blocking(move || apk::unpack_bundle(&bundle))
                .await
                .map_err(|e| e.to_string())??;
        }
        let base = apk::base_apk(&apk::apks_in(&game_dir)).ok_or("The download has no .apk in it")?;
        return Ok(Installed {
            game_id: s.id.clone(),
            title: s.title.clone(),
            dir: game_dir.to_string_lossy().into_owned(),
            installed_at: lootden_client::engine::now_iso(),
            platform: platform.id.to_string(),
            version: s.version.clone(),
            rom: base.to_string_lossy().into_owned(),
            package: None,
        });
    }
    let files = files_under(&game_dir);
    let rom = pick_rom(&files, platform)
        .or_else(|| {
            files
                .iter()
                .max_by_key(|f| std::fs::metadata(game_dir.join(f)).map(|m| m.len()).unwrap_or(0))
                .cloned()
        })
        .ok_or("The download has no game file in it")?;
    let record = Installed {
        game_id: s.id.clone(),
        title: s.title.clone(),
        dir: game_dir.to_string_lossy().into_owned(),
        installed_at: lootden_client::engine::now_iso(),
        platform: platform.id.to_string(),
        version: s.version.clone(),
        rom: game_dir.join(&rom).to_string_lossy().into_owned(),
        package: None,
    };
    report_installed(client, &record, device).await;
    Ok(record)
}

/// Tells the server this handheld has the game (its Installed on list).
pub async fn report_installed(client: &Client, record: &Installed, device: &str) {
    client
        .report_activity(&Activity {
            game_id: record.game_id.clone(),
            device: device.to_string(),
            event: "installed".into(),
            install_path: Some(record.dir.clone()),
            seconds: None,
            ended_at: None,
            moved: false,
        })
        .await;
}

/// Removes the game's own folder (never a ROMs folder someone pointed the record at).
pub fn remove_files(g: &Installed) -> Result<()> {
    let dir = Path::new(&g.dir);
    let own = dir
        .parent()
        .and_then(|p| p.file_name())
        .is_some_and(|n| n.to_string_lossy() == g.platform);
    if own && dir.is_dir() {
        std::fs::remove_dir_all(dir).map_err(|e| format!("Couldn't delete {}: {e}", dir.display()))?;
    }
    Ok(())
}

pub fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_paths_stay_inside_the_game_folder() {
        let d = Path::new("/roms/snes/Game");
        assert_eq!(inside(d, "a/b.sfc").unwrap(), d.join("a/b.sfc"));
        assert!(inside(d, "../x").is_err());
        assert!(inside(d, "/etc/passwd").is_err());
        assert!(inside(d, "").is_err());
    }

    #[test]
    fn library_keeps_one_record_per_game() {
        let dir = std::env::temp_dir().join(format!("lootden-android-lib-{}", std::process::id()));
        let lib = Library::new(&dir);
        assert!(lib.all().is_empty());
        let g = Installed {
            game_id: "abc".into(),
            title: "Mario".into(),
            dir: "/roms/snes/Mario".into(),
            installed_at: "2026-12-21T00:00:00.000Z".into(),
            platform: "snes".into(),
            version: None,
            rom: "/roms/snes/Mario/Mario.sfc".into(),
            package: None,
        };
        lib.put(g.clone()).unwrap();
        lib.put(Installed {
            title: "Mario World".into(),
            ..g.clone()
        })
        .unwrap();
        assert_eq!(lib.all().len(), 1);
        assert_eq!(lib.get("abc").unwrap().title, "Mario World");
        // The TS app's field names.
        let raw = std::fs::read_to_string(dir.join("installed.json")).unwrap();
        assert!(raw.contains("\"gameId\":\"abc\"") && raw.contains("\"installedAt\""));
        lib.remove("abc").unwrap();
        assert!(lib.get("abc").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_games_own_folder_is_removed() {
        let root = std::env::temp_dir().join(format!("lootden-android-rm-{}", std::process::id()));
        let game = root.join("snes").join("Mario");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(game.join("Mario.sfc"), b"x").unwrap();
        let mut g = Installed {
            game_id: "a".into(),
            title: "Mario".into(),
            dir: root.join("snes").to_string_lossy().into_owned(),
            installed_at: String::new(),
            platform: "snes".into(),
            version: None,
            rom: String::new(),
            package: None,
        };
        // A record pointing at the platform folder itself: left alone.
        remove_files(&g).unwrap();
        assert!(game.exists());
        g.dir = game.to_string_lossy().into_owned();
        remove_files(&g).unwrap();
        assert!(!game.exists() && root.join("snes").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sizes_read_like_the_ts_app() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
    }
}
