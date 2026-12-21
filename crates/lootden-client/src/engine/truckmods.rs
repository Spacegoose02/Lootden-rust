//! Mods for American Truck Simulator and Euro Truck Simulator 2 on this PC (TS `truckmods.ts`,
//! the install, list and remove parts). The games load every .scs (or .zip) in the "mod" folder
//! of their Documents folder; LootDen keeps a list of the files it put there
//! (`.lootden-mods.json`) so it only ever removes its own.

use std::path::{Path, PathBuf};

use lootden_shared::archives::ArchiveKind;
use lootden_shared::truckmods::{TruckGame, truck_mod_file_name, truck_mod_type};
use serde::{Deserialize, Serialize};

use super::extractor::{SevenZip, extract_archive};
use super::{Error, Result};

pub const TRUCK_MODS_LIST: &str = ".lootden-mods.json";

/// A mod LootDen put in the mod folder (TS `InstalledTruckMod`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledTruckMod {
    pub server_id: Option<i64>,
    pub title: String,
    pub files: Vec<String>,
    pub installed_at: String,
    pub source_url: Option<String>,
    pub file_name: Option<String>,
}

/// The game's folder name under Documents (Windows) or ~/.local/share (Linux).
pub fn game_folder(game: TruckGame) -> &'static str {
    match game {
        TruckGame::Ats => "American Truck Simulator",
        TruckGame::Ets2 => "Euro Truck Simulator 2",
    }
}

/// The game's mod folder: Documents\<game>\mod on Windows, ~/.local/share/<game>/mod on Linux.
/// A set folder (a custom -homedir) wins.
pub fn truck_mods_folder(game: TruckGame, custom: Option<&str>) -> PathBuf {
    if let Some(c) = custom.map(str::trim).filter(|c| !c.is_empty()) {
        return PathBuf::from(c);
    }
    if cfg!(windows) {
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default();
        home.join("Documents").join(game_folder(game)).join("mod")
    } else {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        home.join(".local/share").join(game_folder(game)).join("mod")
    }
}

fn read_list(dir: &Path) -> Vec<InstalledTruckMod> {
    #[derive(Deserialize)]
    struct F {
        mods: Option<Vec<InstalledTruckMod>>,
    }
    std::fs::read_to_string(dir.join(TRUCK_MODS_LIST))
        .ok()
        .and_then(|t| serde_json::from_str::<F>(&t).ok())
        .and_then(|f| f.mods)
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m.files.iter().all(|f| !f.is_empty() && !f.contains(['/', '\\'])))
        .collect()
}

fn write_list(dir: &Path, mods: &[InstalledTruckMod]) -> Result<()> {
    let file = dir.join(TRUCK_MODS_LIST);
    let tmp = dir.join(format!("{TRUCK_MODS_LIST}.tmp"));
    std::fs::write(
        &tmp,
        serde_json::to_string_pretty(&serde_json::json!({ "mods": mods })).unwrap_or_default(),
    )?;
    std::fs::rename(tmp, file)?;
    Ok(())
}

/// One key per installed mod: the server's id, or its first file for one only on this PC.
pub fn installed_truck_mod_key(m: &InstalledTruckMod) -> String {
    match m.server_id {
        Some(id) => format!("server:{id}"),
        None => format!("file:{}", m.files.first().map(String::as_str).unwrap_or("")),
    }
}

/// The mods LootDen put in the folder whose files are still there, newest first.
pub fn list_truck_mods(dir: &Path) -> Vec<InstalledTruckMod> {
    let mut mods: Vec<_> = read_list(dir)
        .into_iter()
        .filter(|m| m.files.iter().any(|f| dir.join(f).exists()))
        .collect();
    mods.sort_by(|a, b| b.installed_at.cmp(&a.installed_at));
    mods
}

/// Every .scs under a folder, at any depth (to 4 down).
fn mod_files_in(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 4 {
        return;
    }
    let mut entries: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            mod_files_in(&p, depth + 1, out);
        } else if e.file_name().to_string_lossy().to_lowercase().ends_with(".scs") {
            out.push(p);
        }
    }
}

/// What a mod is, for [`install_truck_mod`].
pub struct TruckModInfo<'a> {
    pub server_id: Option<i64>,
    pub title: &'a str,
    pub file_name: &'a str,
    pub source_url: Option<&'a str>,
}

/// Puts a downloaded mod in the game's mod folder: a .scs as it is, an archive unpacked to the
/// .scs files inside it. A .zip with no .scs inside but a manifest.sii is a mod itself (the games
/// load zipped mods too). Installing the same mod again (same server id or file name) replaces it.
pub async fn install_truck_mod(
    downloaded: &Path,
    dir: &Path,
    info: TruckModInfo<'_>,
    seven: Option<&SevenZip>,
) -> Result<InstalledTruckMod> {
    let file_name = truck_mod_file_name(info.file_name).map_err(Error::failed)?;
    let kind = truck_mod_type(&file_name).unwrap_or("scs");
    std::fs::create_dir_all(dir)?;
    let list = read_list(dir);
    let same = |m: &InstalledTruckMod| {
        (info.server_id.is_some() && m.server_id == info.server_id)
            || m.file_name
                .as_deref()
                .is_some_and(|f| f.eq_ignore_ascii_case(&file_name))
    };
    let previous: Vec<InstalledTruckMod> = list.iter().filter(|m| same(m)).cloned().collect();

    let mut sources: Vec<(PathBuf, String)> = Vec::new();
    let work = std::env::temp_dir().join(format!(
        "lootden-truckmod-{}-{}",
        std::process::id(),
        super::now_iso().replace([':', '.'], "-")
    ));
    let result: Result<()> = async {
        if kind == "scs" {
            sources.push((downloaded.to_path_buf(), file_name.clone()));
        } else {
            let seven = seven.ok_or_else(|| Error::failed("7-Zip is needed to unpack mod archives"))?;
            let archive_kind = match kind {
                "zip" => ArchiveKind::Zip,
                "7z" => ArchiveKind::SevenZ,
                _ => ArchiveKind::Rar,
            };
            std::fs::create_dir_all(&work)?;
            extract_archive(seven, archive_kind, downloaded, &work, None).await?;
            let mut found = Vec::new();
            mod_files_in(&work, 0, &mut found);
            if !found.is_empty() {
                let mut seen: Vec<String> = Vec::new();
                for f in found {
                    let base = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let mut name = base.clone();
                    // Two .scs with one name in different folders: keep both.
                    let mut i = 2;
                    while seen.contains(&name.to_lowercase()) {
                        let stem = &base[..base.len() - 4];
                        name = format!("{stem} ({i}).scs");
                        i += 1;
                    }
                    seen.push(name.to_lowercase());
                    sources.push((f, name));
                }
            } else if kind == "zip" && work.join("manifest.sii").exists() {
                sources.push((downloaded.to_path_buf(), file_name.clone()));
            } else {
                return Err(Error::failed(format!("There's no mod (.scs file) inside {file_name}")));
            }
        }
        // Out with the old version's files, then in with the new.
        for m in &previous {
            for f in &m.files {
                let _ = std::fs::remove_file(dir.join(f));
            }
        }
        for (from, name) in &sources {
            std::fs::copy(from, dir.join(name))?;
        }
        Ok(())
    }
    .await;
    let _ = std::fs::remove_dir_all(&work);
    result?;

    let m = InstalledTruckMod {
        server_id: info.server_id,
        title: if info.title.is_empty() {
            file_name.clone()
        } else {
            info.title.chars().take(200).collect()
        },
        files: sources.iter().map(|(_, n)| n.clone()).collect(),
        installed_at: super::now_iso(),
        source_url: info.source_url.map(String::from),
        file_name: Some(file_name.clone()),
    };
    // Another mod that claimed one of these file names no longer owns it.
    let taken: Vec<String> = m.files.iter().map(|f| f.to_lowercase()).collect();
    let mut rest: Vec<InstalledTruckMod> = list
        .into_iter()
        .filter(|x| !same(x))
        .map(|mut x| {
            x.files.retain(|f| !taken.contains(&f.to_lowercase()));
            x
        })
        .filter(|x| !x.files.is_empty())
        .collect();
    let mut all = vec![m.clone()];
    all.append(&mut rest);
    write_list(dir, &all)?;
    Ok(m)
}

/// Takes a mod LootDen installed out of the mod folder (by [`installed_truck_mod_key`]).
pub fn remove_truck_mod(dir: &Path, key: &str) -> Result<()> {
    let list = read_list(dir);
    let Some(m) = list.iter().find(|m| installed_truck_mod_key(m) == key).cloned() else {
        return Err(Error::failed("LootDen didn't install that mod"));
    };
    for f in &m.files {
        let _ = std::fs::remove_file(dir.join(f));
    }
    write_list(dir, &list.into_iter().filter(|x| *x != m).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn installs_replaces_and_removes_scs_mods() {
        let root = std::env::temp_dir().join(format!("lootden-truck-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("mod");
        std::fs::create_dir_all(&root).unwrap();
        let dl = root.join("download.scs");
        std::fs::write(&dl, b"v1").unwrap();
        // A mod put there by hand is never touched.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mine.scs"), b"x").unwrap();
        let info = || TruckModInfo {
            server_id: Some(7),
            title: "Real Lights",
            file_name: "real_lights.scs",
            source_url: None,
        };
        let m = install_truck_mod(&dl, &dir, info(), None).await.unwrap();
        assert_eq!(m.files, ["real_lights.scs"]);
        std::fs::write(&dl, b"v2").unwrap();
        install_truck_mod(&dl, &dir, info(), None).await.unwrap();
        assert_eq!(std::fs::read(dir.join("real_lights.scs")).unwrap(), b"v2");
        assert_eq!(list_truck_mods(&dir).len(), 1);
        remove_truck_mod(&dir, "server:7").unwrap();
        assert!(!dir.join("real_lights.scs").exists());
        assert!(dir.join("mine.scs").exists());
        assert!(remove_truck_mod(&dir, "server:7").is_err());
        let zip = root.join("pack.zip");
        std::fs::write(&zip, b"not really").unwrap();
        let err = install_truck_mod(
            &zip,
            &dir,
            TruckModInfo {
                server_id: None,
                title: "",
                file_name: "pack.zip",
                source_url: None,
            },
            None,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("7-Zip"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mod_folders_are_in_documents() {
        let p = truck_mods_folder(TruckGame::Ets2, None);
        assert!(p.ends_with(Path::new("Euro Truck Simulator 2").join("mod")));
        assert_eq!(
            truck_mods_folder(TruckGame::Ats, Some(" D:/ATS/mod ")),
            PathBuf::from("D:/ATS/mod")
        );
    }
}
