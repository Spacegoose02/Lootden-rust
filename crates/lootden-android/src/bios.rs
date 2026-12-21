//! The BIOS and firmware files an admin uploaded to the server, on this handheld (a port of the
//! TS Android app's `Bios.kt`). Android keeps each emulator's own folders private, so they go to
//! one BIOS folder beside the games (`<install folder>/bios`) that DuckStation, ARMSX2,
//! NetherSX2, ARMSX3, Eden and the rest can be pointed at once. RetroArch's files also go
//! straight into its system folder when LootDen can reach it.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use lootden_client::Client;
use lootden_client::engine::downloader::{Download, download_file};
use lootden_shared::emulation::ServerBiosFile;
use serde::Serialize;
use sha1::{Digest, Sha1};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pulled {
    pub added: Vec<String>,
    pub already: Vec<String>,
    pub problems: Vec<(String, String)>,
    pub folder: String,
    /// What to do in each emulator, once, so it finds the files.
    pub notes: Vec<String>,
}

pub fn sha1_of(f: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(f)?;
    let mut h = Sha1::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn same_file(f: &Path, size: u64, sha1: &str) -> bool {
    let Ok(m) = std::fs::metadata(f) else { return false };
    if !m.is_file() || m.len() != size {
        return false;
    }
    sha1.is_empty() || sha1_of(f).is_ok_and(|h| h.eq_ignore_ascii_case(sha1))
}

/// RetroArch's system folders LootDen can write to: the one its settings name, and the usual
/// ones. `package` is the RetroArch installed, if any.
pub fn retroarch_system_dirs(sdcard: &Path, package: Option<&str>) -> Vec<PathBuf> {
    let Some(pkg) = package else { return Vec::new() };
    let mut out: Vec<PathBuf> = Vec::new();
    let cfg = sdcard.join(format!("Android/data/{pkg}/files/retroarch.cfg"));
    if let Ok(text) = std::fs::read_to_string(&cfg)
        && let Some(line) = text.lines().find(|l| l.trim_start().starts_with("system_directory"))
        && let Some((_, v)) = line.split_once('=')
    {
        let v = v.trim().trim_matches('"');
        if !v.is_empty() && v != "default" {
            out.push(PathBuf::from(v.replace('~', &sdcard.to_string_lossy())));
        }
    }
    out.push(sdcard.join("RetroArch/system"));
    out.push(sdcard.join(format!("Android/data/{pkg}/files/system")));
    let mut seen = BTreeSet::new();
    out.retain(|d| seen.insert(d.clone()));
    out.into_iter()
        .filter(|d| d.is_dir() || (d.parent().is_some_and(Path::is_dir) && std::fs::create_dir_all(d).is_ok()))
        .collect()
}

/// What to do in each emulator, once, so it finds the files.
pub fn notes(emulators: &BTreeSet<String>, folder: &Path, sdcard: &Path, retroarch: &[PathBuf]) -> Vec<String> {
    let shown = folder
        .strip_prefix(sdcard)
        .map(|p| p.to_string_lossy().into_owned())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| folder.to_string_lossy().into_owned());
    let has = |e: &str| emulators.contains(e);
    let mut out = Vec::new();
    if has("duckstation") {
        out.push(format!("PS1: in DuckStation, Settings, BIOS, pick the {shown} folder as the BIOS directory (RetroArch's PS1 core finds it in its system folder)."));
    }
    if has("pcsx2") {
        out.push(format!(
            "PS2: in ARMSX2 or NetherSX2, Settings, BIOS, pick the {shown} folder and choose the BIOS there."
        ));
    }
    if has("rpcs3") {
        out.push(format!(
            "PS3: in ARMSX3, install the firmware from its menu and pick PS3UPDAT.PUP in {shown}. That's needed once."
        ));
    }
    if has("eden") {
        out.push(format!("Switch: in Eden or Citron, Settings, install the keys (prod.keys in {shown}), then Install firmware with the firmware zip there. That's needed once."));
    }
    if has("retroarch") {
        out.push(if retroarch.is_empty() {
            format!("RetroArch: set its System/BIOS directory (Settings, Directory) to {shown}.")
        } else {
            "RetroArch: copied into its system folder too.".to_string()
        });
    }
    out
}

/// Fetches every BIOS file the server has into `folder`, and RetroArch's into `retroarch`.
pub async fn pull(client: &Client, folder: &Path, sdcard: &Path, retroarch: &[PathBuf]) -> Result<Pulled, String> {
    let list = client.get_json("/api/emulation/bios").await.map_err(|e| e.message())?;
    let files: Vec<ServerBiosFile> = serde_json::from_value(list).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(folder).map_err(|e| {
        format!(
            "Can't make the folder {}: {e}. Check LootDen may manage files (Android settings, Apps, LootDen).",
            folder.display()
        )
    })?;
    let mut out = Pulled {
        folder: folder.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let mut emulators = BTreeSet::new();
    for f in files {
        let name = Path::new(&f.name)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let dest = folder.join(&name);
        let same = same_file(&dest, f.size, &f.sha1);
        let got = if same {
            Ok(())
        } else {
            let _ = std::fs::remove_file(&dest);
            download_file(
                &Download {
                    client,
                    url: client.url(&format!(
                        "/api/emulation/bios/{}",
                        lootden_client::encode_component(&name)
                    )),
                    dest: &dest,
                    expected_size: f.size,
                    signal: None,
                    limiter: None,
                },
                &mut |_, _| {},
            )
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
        };
        match got {
            Ok(()) => {
                // RetroArch looks in its system folder (Dreamcast files in system/dc).
                if f.emulator == "retroarch" {
                    let sub = if name.to_lowercase().starts_with("dc_") {
                        "dc"
                    } else {
                        ""
                    };
                    for sys in retroarch {
                        let target = if sub.is_empty() {
                            sys.join(&name)
                        } else {
                            sys.join(sub).join(&name)
                        };
                        if !same_file(&target, f.size, &f.sha1) {
                            if let Some(d) = target.parent() {
                                let _ = std::fs::create_dir_all(d);
                            }
                            let _ = std::fs::copy(&dest, &target);
                        }
                    }
                }
                emulators.insert(f.emulator.clone());
                if same { &mut out.already } else { &mut out.added }.push(name);
            }
            Err(e) => out.problems.push((name, e)),
        }
    }
    out.notes = notes(&emulators, folder, sdcard, retroarch);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retroarch_system_folder_comes_from_its_settings() {
        let t = tempfile::tempdir().unwrap();
        let sd = t.path();
        assert!(retroarch_system_dirs(sd, None).is_empty());
        let pkg = "com.retroarch.aarch64";
        let files = sd.join(format!("Android/data/{pkg}/files"));
        std::fs::create_dir_all(&files).unwrap();
        std::fs::create_dir_all(sd.join("Custom")).unwrap();
        std::fs::write(files.join("retroarch.cfg"), "system_directory = \"~/Custom/system\"\n").unwrap();
        let dirs = retroarch_system_dirs(sd, Some(pkg));
        assert_eq!(dirs[0], sd.join("Custom/system"));
        assert!(dirs.contains(&files.join("system")));
        // RetroArch/ doesn't exist, so its system folder isn't made.
        assert!(!dirs.contains(&sd.join("RetroArch/system")));
    }

    #[test]
    fn notes_name_the_folder_on_shared_storage() {
        let sd = Path::new("/storage/emulated/0");
        let set: BTreeSet<String> = ["duckstation", "retroarch"].iter().map(|s| s.to_string()).collect();
        let n = notes(&set, &sd.join("ROMs/bios"), sd, &[]);
        assert!(n[0].contains("pick the ROMs/bios folder"));
        assert!(n[1].starts_with("RetroArch: set its System/BIOS directory"));
    }

    #[test]
    fn files_match_by_size_and_hash() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("scph1001.bin");
        std::fs::write(&f, b"abc").unwrap();
        assert_eq!(sha1_of(&f).unwrap(), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert!(same_file(&f, 3, "A9993E364706816ABA3E25717850C26C9CD0D89D"));
        assert!(same_file(&f, 3, ""));
        assert!(!same_file(&f, 4, ""));
        assert!(!same_file(&f, 3, "00"));
    }
}
