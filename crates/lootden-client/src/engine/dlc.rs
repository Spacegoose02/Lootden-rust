//! DLC installed outside LootDen (TS `dlc.ts`): a household PC ran the store's own DLC
//! installer (GOG's, for a DRM-free game the family owns) over a LootDen game. LootDen finds it
//! from the game's own files, and can tell the server which files it added so the other PCs
//! get it too. Nothing here unlocks content: only DLC files already on the PC are copied.
//! Uploading the files waits for the server's share-dlc and prepared-upload routes.

use std::path::{Path, PathBuf};

use lootden_shared::dlc::package_names_dlc;
use lootden_shared::{GameDetail, GameSummary, PackageKind};
use serde::{Deserialize, Serialize};

use super::installed::InstalledGame;
use super::verify::{changes_since_record, read_record};
use super::{Error, Result};

/// DLC found in a game's folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundDlc {
    /// "gog:<product id>".
    pub key: String,
    pub name: String,
    /// The file that says it's there, relative to the game's folder.
    pub file: String,
}

struct Info {
    id: String,
    file: String,
    root: Option<String>,
    name: String,
    plays: bool,
}

fn gog_id(name: &str) -> Option<&str> {
    let lower = name.to_ascii_lowercase();
    let id = lower.strip_prefix("goggame-")?.strip_suffix(".info")?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then(|| &name[8..8 + id.len()])
}

fn value_text(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

/// GOG writes a goggame-<product id>.info for the game and one for each DLC installed into its
/// folder; a DLC's names the game as its rootGameId. Looked for in the folder and one level down
/// (a game kept in a wrapper folder).
pub fn find_gog_dlc(dir: &Path) -> Vec<FoundDlc> {
    let mut infos: Vec<Info> = Vec::new();
    let look = |rel: &str, infos: &mut Vec<Info>| {
        let Ok(rd) = std::fs::read_dir(dir.join(rel)) else {
            return;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(fid) = gog_id(&name) else { continue };
            let file = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let Ok(text) = std::fs::read_to_string(e.path()) else {
                continue;
            };
            // A damaged info file says nothing either way.
            let Ok(j) = serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}')) else {
                continue;
            };
            let id = j.get("gameId").and_then(value_text).unwrap_or_else(|| fid.to_string());
            let name = j
                .get("name")
                .and_then(value_text)
                .unwrap_or_default()
                .trim()
                .to_string();
            infos.push(Info {
                file,
                root: j.get("rootGameId").and_then(value_text).filter(|r| !r.is_empty()),
                name: if name.is_empty() { format!("DLC {id}") } else { name },
                plays: j
                    .get("playTasks")
                    .and_then(|p| p.as_array())
                    .is_some_and(|a| !a.is_empty()),
                id,
            });
        }
    };
    look("", &mut infos);
    if infos.is_empty()
        && let Ok(rd) = std::fs::read_dir(dir)
    {
        let mut dirs: Vec<_> = rd
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .collect();
        dirs.sort_by_key(|e| e.file_name());
        for d in dirs {
            let n = d.file_name().to_string_lossy().into_owned();
            if !n.starts_with('.') {
                look(&n, &mut infos);
            }
        }
    }
    // Older installs have no rootGameId: then the one that can be played is the game.
    let rootless = infos.iter().all(|i| i.root.is_none());
    let count = infos.len();
    let mut out: Vec<FoundDlc> = infos
        .into_iter()
        .filter(|i| {
            if rootless {
                count > 1 && !i.plays
            } else {
                i.root.as_deref() != Some(i.id.as_str())
            }
        })
        .map(|i| FoundDlc {
            key: format!("gog:{}", i.id),
            name: i.name,
            file: i.file,
        })
        .collect();
    out.sort_by(|a, b| lootden_shared::collate::locale_compare(&a.name, &b.name));
    out
}

fn target_of(game: &InstalledGame) -> PathBuf {
    game.installed_dir
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| game.dir.clone())
}

/// DLC on this copy that LootDen didn't put there: found in the folder, but not among the files
/// the game was installed with. Shareable when that list exists, since it says which files the
/// DLC added.
pub fn local_dlc(game: &InstalledGame) -> (Vec<FoundDlc>, bool) {
    let target = target_of(game);
    let found = find_gog_dlc(&target);
    if found.is_empty() {
        return (vec![], false);
    }
    // A setup program's own folder has no file list from LootDen.
    let same = std::path::absolute(&target).ok() == std::path::absolute(&game.dir).ok();
    let Some(record) = same.then(|| read_record(&game.dir)).flatten() else {
        return (found, false);
    };
    let known: std::collections::HashSet<String> = record.into_iter().map(|f| f.path).collect();
    (found.into_iter().filter(|f| !known.contains(&f.file)).collect(), true)
}

/// One game's DLC in what the desktop app reports to the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PcDlc {
    pub game_id: String,
    pub items: Vec<PcDlcItem>,
    pub shareable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcDlcItem {
    pub key: String,
    pub name: String,
}

/// What the desktop app tells the server about DLC on its LootDen games.
pub fn dlc_report(games: &[InstalledGame]) -> Vec<PcDlc> {
    let mut out = Vec::new();
    for g in games {
        let unrun_setup = g.needs_setup.flatten().is_some() && g.installed_dir.is_none();
        if g.platform != "pc" || unrun_setup {
            continue;
        }
        let (items, shareable) = local_dlc(g);
        if !items.is_empty() {
            out.push(PcDlc {
                game_id: g.game_id.clone(),
                items: items
                    .into_iter()
                    .map(|i| PcDlcItem {
                        key: i.key,
                        name: i.name,
                    })
                    .collect(),
                shareable,
            });
        }
    }
    out
}

/// Crash dumps, logs and saves land in game folders too; they aren't part of any DLC.
fn not_dlc(rel: &str) -> bool {
    let lower = rel.to_lowercase();
    let folders = [
        "save",
        "saves",
        "savegame",
        "savegames",
        "log",
        "logs",
        "crash",
        "crashes",
        "crashdumps",
    ];
    let parts: Vec<&str> = lower.split('/').collect();
    if parts[..parts.len().saturating_sub(1)]
        .iter()
        .any(|p| folders.contains(p))
    {
        return true;
    }
    [".log", ".dmp", ".mdmp", ".sav", ".save", ".tmp", ".bak"]
        .iter()
        .any(|e| lower.ends_with(e))
}

/// The files the DLC added or changed since the game's file list was made.
pub fn dlc_files(game: &InstalledGame) -> Result<Vec<String>> {
    let Some((added, changed)) = changes_since_record(&game.dir)? else {
        return Err(Error::failed(
            "LootDen has no list of the files this game was installed with, so it can't tell which files are the DLC. Use Upload to server to upload the whole copy instead.",
        ));
    };
    let mut files: Vec<String> = added.into_iter().chain(changed).filter(|f| !not_dlc(f)).collect();
    files.sort();
    Ok(files)
}

/// DLC packages on the server for an installed game that this copy doesn't have yet: not added
/// from LootDen, and not already in the folder from the store's own installer.
pub fn dlc_to_add(game: &InstalledGame, server: &GameDetail) -> Vec<GameSummary> {
    let have: std::collections::HashSet<&str> = game.updates.iter().map(|u| u.id.as_str()).collect();
    let local = find_gog_dlc(&target_of(game));
    server
        .addons
        .iter()
        .filter(|a| {
            a.kind == PackageKind::Dlc
                && !have.contains(a.id.as_str())
                && !local
                    .iter()
                    .any(|d| package_names_dlc(&a.title, &d.name, &server.summary.title))
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::installed::{MANIFEST_NAME, list_installed};
    use crate::engine::verify::record_files;
    use serde_json::json;

    fn info(game_id: &str, root: &str, name: &str, plays: bool) -> String {
        let tasks = if plays { json!([{ "path": "x.exe" }]) } else { json!([]) };
        json!({ "gameId": game_id, "rootGameId": root, "name": name, "playTasks": tasks }).to_string()
    }

    #[test]
    fn reads_gogs_info_files_the_games_own_is_not_dlc() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path().join("find");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("goggame-100.info"), info("100", "100", "Gloomhaven", true)).unwrap();
        std::fs::write(
            dir.join("goggame-101.info"),
            format!("\u{feff}{}", info("101", "100", "Gloomhaven - Jaws of the Lion", false)),
        )
        .unwrap();
        std::fs::write(dir.join("goggame-102.info"), "{broken").unwrap();
        assert_eq!(
            find_gog_dlc(&dir),
            [FoundDlc {
                key: "gog:101".into(),
                name: "Gloomhaven - Jaws of the Lion".into(),
                file: "goggame-101.info".into()
            }]
        );

        let old = work.path().join("find-old/Game");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(
            old.join("goggame-200.info"),
            json!({ "gameId": "200", "name": "Old Game", "playTasks": [{}] }).to_string(),
        )
        .unwrap();
        std::fs::write(
            old.join("goggame-201.info"),
            json!({ "gameId": "201", "name": "Old Game Soundtrack" }).to_string(),
        )
        .unwrap();
        assert_eq!(
            find_gog_dlc(old.parent().unwrap()),
            [FoundDlc {
                key: "gog:201".into(),
                name: "Old Game Soundtrack".into(),
                file: "Game/goggame-201.info".into()
            }],
            "inside a wrapper folder, without rootGameId"
        );
    }

    #[test]
    fn reports_dlc_the_stores_installer_added_and_which_files_are_its() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path().join("pc/Gloomhaven");
        std::fs::create_dir_all(dir.join("Data")).unwrap();
        std::fs::write(dir.join("Gloomhaven.exe"), "game").unwrap();
        std::fs::write(dir.join("goggame-100.info"), info("100", "100", "Gloomhaven", true)).unwrap();
        std::fs::write(dir.join("Data/base.pak"), "base").unwrap();
        std::fs::write(
            dir.join(MANIFEST_NAME),
            json!({ "gameId": "g1", "title": "Gloomhaven", "platform": "pc", "needsSetup": null }).to_string(),
        )
        .unwrap();
        record_files(&dir).unwrap();
        let g = list_installed(&[work.path().join("pc")]).remove(0);
        assert!(local_dlc(&g).0.is_empty(), "nothing but the game yet");

        std::fs::write(
            dir.join("goggame-101.info"),
            info("101", "100", "Gloomhaven - Jaws of the Lion", false),
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("DLC/JotL")).unwrap();
        std::fs::write(dir.join("DLC/JotL/jotl.pak"), "jaws of the lion").unwrap();
        std::fs::write(dir.join("Data/base.pak"), "base, patched by the DLC").unwrap();
        std::fs::write(dir.join("player.log"), "noise").unwrap();
        let g = list_installed(&[work.path().join("pc")]).remove(0);
        assert_eq!(
            dlc_report(std::slice::from_ref(&g)),
            [PcDlc {
                game_id: "g1".into(),
                shareable: true,
                items: vec![PcDlcItem {
                    key: "gog:101".into(),
                    name: "Gloomhaven - Jaws of the Lion".into()
                }],
            }]
        );
        assert_eq!(
            dlc_files(&g).unwrap(),
            ["DLC/JotL/jotl.pak", "Data/base.pak", "goggame-101.info"],
            "logs aren't DLC"
        );
    }
}
