//! PS3 games in ARMSX3 (a port of the TS Android app's `Ps3Licences.kt`, `Ps3Pkg` and the ARMSX3
//! part of `Emulators.kt`). Licence files (.rap) an admin uploaded are kept in the game's
//! `licences/` folder and handed to ARMSX3's installer, which copies them into its own exdata
//! folder (its storage is private to it). A PKG goes to the same installer the first time, then
//! starts by its title id.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use fancy_regex::Regex;
use lootden_client::Client;
use lootden_client::engine::downloader::{Download, download_file};
use lootden_shared::licences::{GameLicence, RAP_BYTES};

use crate::emulators::{Extra, Launch, MAIN};

pub const FOLDER: &str = "licences";
/// ARMSX3's package installer.
pub const INSTALL_ACTION: &str = "com.armsx3.action.INSTALL";
const INSTALL_ACTIVITY: &str = "com.armsx2.packages.ExternalInstallActivity";

/// <CONTENT_ID>.rap, as RPCS3 and ARMSX3 look for it.
static CONTENT_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Z]{2}[0-9]{4}-[A-Z]{4}[0-9]{5}_[0-9]{2}-[A-Z0-9_]{16}").unwrap());
static PKG_TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z]{2}[0-9]{4}-([A-Z]{4}[0-9]{5})_").unwrap());

const CONTENT_ID_AT: usize = 0x30;
const CONTENT_ID_LENGTH: usize = 36;

/// "BLUS30001" from a PKG header whose content id is "UP0001-BLUS30001_00-…".
pub fn title_id_in(head: &[u8]) -> Option<String> {
    if head.len() < CONTENT_ID_AT + CONTENT_ID_LENGTH || &head[..4] != b"\x7fPKG" {
        return None;
    }
    let id = std::str::from_utf8(&head[CONTENT_ID_AT..CONTENT_ID_AT + CONTENT_ID_LENGTH]).ok()?;
    PKG_TITLE.captures(id).ok()??.get(1).map(|m| m.as_str().to_string())
}

pub fn title_id(pkg: &Path) -> Option<String> {
    let mut head = vec![0u8; CONTENT_ID_AT + CONTENT_ID_LENGTH];
    std::fs::File::open(pkg).ok()?.read_exact(&mut head).ok()?;
    title_id_in(&head)
}

fn is_licence(name: &str, len: u64) -> bool {
    name.to_lowercase().ends_with(".rap")
        && len == RAP_BYTES as u64
        && CONTENT_ID.is_match(&name.to_uppercase()).unwrap_or(false)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

/// Every licence in an installed game: the server's and any that came with the game's files.
pub fn in_folder(game_dir: &Path) -> Vec<PathBuf> {
    let mut all = Vec::new();
    walk(game_dir, &mut all);
    let mut out: Vec<PathBuf> = all
        .into_iter()
        .filter(|p| {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            is_licence(&name, std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
        })
        .collect();
    out.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    out
}

/// Changes when the file does, so a replaced licence goes to ARMSX3 again.
pub fn key(file: &Path) -> String {
    let m = std::fs::metadata(file).ok();
    let len = m.as_ref().map_or(0, |m| m.len());
    let modified = m
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis());
    format!("{}|{len}|{modified}", file.display())
}

/// Fetches the game's licences from the server into `<game_dir>/licences`; answers the names
/// that changed.
pub async fn pull(client: &Client, game_id: &str, game_dir: &Path) -> Result<Vec<String>, String> {
    let enc = lootden_client::encode_component(game_id);
    let list = client
        .get_json(&format!("/api/games/{enc}/licences"))
        .await
        .map_err(|e| e.message())?;
    let list: Vec<GameLicence> = serde_json::from_value(list).map_err(|e| e.to_string())?;
    let dir = game_dir.join(FOLDER);
    let mut changed = Vec::new();
    for l in list {
        if !is_licence(&l.name, RAP_BYTES as u64) || l.name.contains(['/', '\\']) {
            continue;
        }
        let _ = std::fs::create_dir_all(&dir);
        let tmp = dir.join(format!("{}.new", l.name));
        let _ = std::fs::remove_file(&tmp);
        download_file(
            &Download {
                client,
                url: client.url(&format!(
                    "/api/games/{enc}/licences/{}",
                    lootden_client::encode_component(&l.name)
                )),
                dest: &tmp,
                expected_size: RAP_BYTES as u64,
                signal: None,
                limiter: None,
            },
            &mut |_, _| {},
        )
        .await
        .map_err(|e| e.to_string())?;
        let dest = dir.join(&l.name);
        let new = std::fs::read(&tmp).map_err(|e| e.to_string())?;
        if std::fs::read(&dest).ok().as_deref() == Some(&new[..]) {
            let _ = std::fs::remove_file(&tmp);
            continue;
        }
        std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
        changed.push(l.name);
    }
    Ok(changed)
}

/// What ARMSX3 has been given already, kept in the settings file.
pub trait Sent {
    fn package_sent(&self, path: &str) -> bool;
    fn set_package_sent(&mut self, path: &str, sent: bool);
    fn licence_sent(&self, key: &str) -> bool;
    fn set_licences_sent(&mut self, keys: &[String], sent: bool);
}

impl Sent for (BTreeSet<String>, BTreeSet<String>) {
    fn package_sent(&self, path: &str) -> bool {
        self.0.contains(path)
    }
    fn set_package_sent(&mut self, path: &str, sent: bool) {
        if sent {
            self.0.insert(path.into())
        } else {
            self.0.remove(path)
        };
    }
    fn licence_sent(&self, key: &str) -> bool {
        self.1.contains(key)
    }
    fn set_licences_sent(&mut self, keys: &[String], sent: bool) {
        for k in keys {
            if sent {
                self.1.insert(k.clone())
            } else {
                self.1.remove(k)
            };
        }
    }
}

fn install_files(pkg: &str, files: &[PathBuf]) -> Launch {
    let all: Vec<String> = files.iter().map(|f| f.to_string_lossy().into_owned()).collect();
    Launch {
        action: INSTALL_ACTION.into(),
        package: Some(pkg.into()),
        activities: vec![INSTALL_ACTIVITY.into()],
        data_file: all.first().cloned(),
        more_files: all.iter().skip(1).cloned().collect(),
        ..Default::default()
    }
}

/// How ARMSX3 gets a PS3 game: the installer for a PKG the first time and for licences it
/// hasn't had; a PKG by title id after; a folder game by its EBOOT.BIN's path; a disc image as
/// a link. `launch` is what [`crate::emulators::launch_for`] made for it (the last two cases).
pub fn armsx3(pkg: &str, rom: &Path, game_dir: &Path, launch: Launch, sent: &mut impl Sent) -> Launch {
    let rom_s = rom.to_string_lossy().into_owned();
    let licences = in_folder(game_dir);
    let keys: Vec<String> = licences.iter().map(|l| key(l)).collect();
    let name = rom
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let title = name.ends_with(".pkg").then(|| title_id(rom)).flatten();
    if name.ends_with(".pkg") && (title.is_none() || !sent.package_sent(&rom_s)) {
        // The package, with its updates, DLC and licences beside it; the installer asks first.
        sent.set_package_sent(&rom_s, true);
        sent.set_licences_sent(&keys, true);
        let mut all = Vec::new();
        walk(rom.parent().unwrap_or(game_dir), &mut all);
        let mut pkgs: Vec<PathBuf> = all
            .iter()
            .filter(|f| **f != rom && f.to_string_lossy().to_lowercase().ends_with(".pkg"))
            .cloned()
            .collect();
        pkgs.sort_by_key(|p| p.to_string_lossy().to_lowercase());
        let mut lic: Vec<PathBuf> = all
            .iter()
            .filter(|f| {
                let n = f.to_string_lossy().to_lowercase();
                n.ends_with(".rap") || n.ends_with(".edat")
            })
            .cloned()
            .chain(licences.iter().cloned())
            .collect();
        lic.sort_by_key(|p| p.to_string_lossy().to_lowercase());
        lic.dedup();
        let files: Vec<PathBuf> = std::iter::once(rom.to_path_buf()).chain(pkgs).chain(lic).collect();
        return install_files(pkg, &files);
    }
    // A licence that hasn't been to ARMSX3 yet (added since, or a disc or folder game's).
    let pending: Vec<(PathBuf, String)> = licences
        .into_iter()
        .zip(keys)
        .filter(|(_, k)| !sent.licence_sent(k))
        .collect();
    if !pending.is_empty() {
        let keys: Vec<String> = pending.iter().map(|(_, k)| k.clone()).collect();
        sent.set_licences_sent(&keys, true);
        let files: Vec<PathBuf> = pending.into_iter().map(|(f, _)| f).collect();
        return install_files(pkg, &files);
    }
    if let Some(t) = title {
        return Launch {
            action: MAIN.into(),
            package: Some(pkg.into()),
            activities: launch.activities,
            single_top: true,
            extras: vec![("title_id".into(), Extra::Text(t))],
            ..Default::default()
        };
    }
    launch
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkg_header(content_id: &str) -> Vec<u8> {
        let mut h = vec![0u8; CONTENT_ID_AT + CONTENT_ID_LENGTH];
        h[..4].copy_from_slice(b"\x7fPKG");
        h[CONTENT_ID_AT..CONTENT_ID_AT + content_id.len()].copy_from_slice(content_id.as_bytes());
        h
    }

    #[test]
    fn title_ids_come_from_the_pkg_header() {
        assert_eq!(
            title_id_in(&pkg_header("UP0001-BLUS30001_00-0000000000000001")).as_deref(),
            Some("BLUS30001")
        );
        let mut bad = pkg_header("UP0001-BLUS30001_00-0000000000000001");
        bad[0] = 0;
        assert_eq!(title_id_in(&bad), None);
        assert_eq!(title_id_in(b"short"), None);
    }

    const RAP: &str = "UP0001-BLUS30001_00-0000000000000001.rap";

    #[test]
    fn a_pkg_goes_to_the_installer_once_then_starts_by_title_id() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("Game");
        std::fs::create_dir_all(dir.join(FOLDER)).unwrap();
        let rom = dir.join("Game.pkg");
        let mut h = pkg_header("UP0001-BLUS30001_00-0000000000000001");
        h.extend_from_slice(&[0u8; 64]);
        std::fs::write(&rom, &h).unwrap();
        std::fs::write(dir.join("Update.pkg"), b"u").unwrap();
        std::fs::write(dir.join(FOLDER).join(RAP), [1u8; 16]).unwrap();
        let base = Launch {
            activities: vec!["com.armsx2.Main".into()],
            ..Default::default()
        };
        let mut sent = (BTreeSet::new(), BTreeSet::new());
        let first = armsx3("com.armsx3", &rom, &dir, base.clone(), &mut sent);
        assert_eq!(first.action, INSTALL_ACTION);
        assert_eq!(first.data_file.as_deref(), Some(rom.to_string_lossy().as_ref()));
        assert_eq!(first.more_files.len(), 2, "{:?}", first.more_files);
        assert!(first.more_files[0].ends_with("Update.pkg"));
        assert!(first.more_files[1].ends_with(".rap"));
        let next = armsx3("com.armsx3", &rom, &dir, base, &mut sent);
        assert_eq!(next.action, MAIN);
        assert_eq!(next.extras, vec![("title_id".into(), Extra::Text("BLUS30001".into()))]);
        assert!(next.single_top);
    }

    #[test]
    fn new_licences_go_to_the_installer_before_a_disc_game_starts() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("Game");
        std::fs::create_dir_all(dir.join(FOLDER)).unwrap();
        let rom = dir.join("Game.iso");
        std::fs::write(&rom, b"iso").unwrap();
        // Not a licence: wrong size, or no content id.
        std::fs::write(dir.join(FOLDER).join("other.rap"), [1u8; 16]).unwrap();
        std::fs::write(dir.join(FOLDER).join(RAP), [1u8; 15]).unwrap();
        let base = Launch {
            action: crate::emulators::VIEW.into(),
            data_file: Some(rom.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let mut sent = (BTreeSet::new(), BTreeSet::new());
        assert_eq!(armsx3("com.armsx3", &rom, &dir, base.clone(), &mut sent), base);
        std::fs::write(dir.join(FOLDER).join(RAP), [1u8; 16]).unwrap();
        let l = armsx3("com.armsx3", &rom, &dir, base.clone(), &mut sent);
        assert_eq!(l.action, INSTALL_ACTION);
        assert!(l.data_file.unwrap().ends_with(RAP));
        assert_eq!(armsx3("com.armsx3", &rom, &dir, base.clone(), &mut sent), base);
    }
}
