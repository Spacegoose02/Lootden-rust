//! Games installed on this PC, found by their manifest (TS `installed.ts`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use lootden_shared::packages::effective_version;
use lootden_shared::{SetupKind, safe_folder_name, setup_kind_of};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::exeversion::exe_version;
use super::{Error, Result, hostname, now_iso, pretty_json};

pub const MANIFEST_NAME: &str = ".lootden.json";
/// The manifest's name before the rename to LootDen; still read, and replaced on the next write.
pub const LEGACY_MANIFEST_NAME: &str = ".game-manager.json";

pub fn is_manifest(name: &str) -> bool {
    name == MANIFEST_NAME || name == LEGACY_MANIFEST_NAME
}

/// An update or DLC applied to an installed copy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppliedUpdate {
    pub id: String,
    pub title: String,
    /// "update" or "dlc".
    pub kind: String,
    /// The version the game was at before, to put back on undo.
    pub previous_version: Option<String>,
    pub version: Option<String>,
    /// "files": copied over the game, with a backup. "installer": its setup program was run.
    pub mode: String,
    pub applied_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default)]
    pub replaced: u64,
    #[serde(default)]
    pub added: u64,
}

/// Which computer last set the version, when, and how.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionTag {
    /// "install", "update", "undo" or "backfill".
    pub how: String,
    pub device: String,
    pub at: String,
}

/// A tag for a version LootDen is writing now, on this computer.
pub fn version_tag(how: &str) -> VersionTag {
    VersionTag {
        how: how.into(),
        device: hostname(),
        at: now_iso(),
    }
}

/// The executable's size and modified time when LootDen last wrote or checked it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExeStamp {
    pub size: u64,
    pub mtime_ms: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledGame {
    pub game_id: String,
    pub title: String,
    pub dir: PathBuf,
    pub installed_at: String,
    /// Executable chosen to launch the game, relative to dir (or absolute), once known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executable: Option<String>,
    /// "pc", or the emulated system.
    pub platform: String,
    /// The game's file or folder name on the server, to find the copy again if its id changes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The download is still a disc image or installer. Outer None: not checked yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_setup: Option<Option<SetupKind>>,
    /// Where the installer put the game, once it has been run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_dir: Option<String>,
    pub version: Option<String>,
    pub updates: Vec<AppliedUpdate>,
    pub version_set_by: Option<VersionTag>,
    pub exe_stamp: Option<ExeStamp>,
    /// The version stamped on the exe, read only when the exe changed since LootDen last saw it.
    #[serde(default)]
    pub exe_version: Option<String>,
}

/// The version LootDen knows a copy is at: the manifest's, or the newest an applied update recorded.
pub fn known_version(g: &InstalledGame) -> Option<String> {
    g.version
        .clone()
        .or_else(|| g.updates.iter().rev().find_map(|u| u.version.clone()))
}

fn exe_path(g: &InstalledGame) -> Option<PathBuf> {
    let e = g.executable.as_deref()?;
    let p = Path::new(e);
    Some(if p.is_absolute() {
        p.to_path_buf()
    } else {
        g.dir.join(e)
    })
}

/// The game's executable as it is now, or None when it has none (yet).
pub fn exe_stamp_of(g: &InstalledGame) -> Option<ExeStamp> {
    let m = std::fs::metadata(exe_path(g)?).ok().filter(|m| m.is_file())?;
    let mtime = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs_f64() * 1000.0;
    Some(ExeStamp {
        size: m.len(),
        mtime_ms: mtime.round(),
    })
}

/// The manifest file's contents: .lootden.json, or .game-manager.json from before the rename.
fn read_manifest_file(dir: &Path) -> Option<Map<String, Value>> {
    for name in [MANIFEST_NAME, LEGACY_MANIFEST_NAME] {
        if let Ok(text) = std::fs::read_to_string(dir.join(name)) {
            return match serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) {
                Ok(Value::Object(m)) => Some(m),
                _ => None,
            };
        }
    }
    None
}

fn str_of(m: &Map<String, Value>, k: &str) -> Option<String> {
    m.get(k).and_then(Value::as_str).map(String::from)
}

pub(crate) fn read_manifest(dir: &Path) -> Option<InstalledGame> {
    let m = read_manifest_file(dir)?;
    let game_id = str_of(&m, "gameId")?;
    let needs_setup = m
        .get("needsSetup")
        .map(|v| serde_json::from_value::<Option<SetupKind>>(v.clone()).ok().flatten());
    Some(InstalledGame {
        game_id,
        title: str_of(&m, "title").unwrap_or_else(|| {
            dir.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        }),
        dir: dir.to_path_buf(),
        installed_at: str_of(&m, "installedAt").unwrap_or_default(),
        executable: str_of(&m, "executable"),
        platform: str_of(&m, "platform").unwrap_or_else(|| "pc".into()),
        source: str_of(&m, "source"),
        needs_setup,
        installed_dir: str_of(&m, "installedDir"),
        version: str_of(&m, "version"),
        updates: m
            .get("updates")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default(),
        version_set_by: m
            .get("versionSetBy")
            .and_then(|v| serde_json::from_value(v.clone()).ok()),
        exe_stamp: m.get("exeStamp").and_then(|v| serde_json::from_value(v.clone()).ok()),
        exe_version: None,
    })
}

/// Merges fields into a game's install manifest.
pub fn save_manifest(dir: &Path, patch: Value) -> Result<()> {
    let mut m = read_manifest_file(dir).unwrap_or_default();
    if let Value::Object(p) = patch {
        m.extend(p);
    }
    std::fs::write(dir.join(MANIFEST_NAME), pretty_json(&Value::Object(m)))?;
    // Written under the new name now, so the old file can go.
    remove_if_there(&dir.join(LEGACY_MANIFEST_NAME))?;
    Ok(())
}

pub(crate) fn remove_if_there(p: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn list_files(dir: &Path, depth: u32, rel: &str, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir.join(rel)) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() && depth > 0 {
            list_files(dir, depth - 1, &r, out);
        } else if t.is_file() && !is_manifest(&name) {
            out.push(r);
        }
    }
}

/// Whether a downloaded folder is still a disc image or installer rather than the game itself.
pub fn detect_setup(dir: &Path) -> Option<SetupKind> {
    let mut files = Vec::new();
    list_files(dir, 3, "", &mut files);
    setup_kind_of(&files)
}

/// Installs from older apps whose manifest doesn't say whether they need setting up are
/// checked once and the answer saved.
fn with_setup_known(mut g: InstalledGame) -> InstalledGame {
    if g.needs_setup.is_some() || g.platform != "pc" || g.executable.is_some() {
        return g;
    }
    let needs = detect_setup(&g.dir);
    let _ = save_manifest(&g.dir, json!({ "needsSetup": needs }));
    g.needs_setup = Some(needs);
    g
}

/// Fills in the version of an install from an older app from the newest update applied to it.
fn with_version_known(mut g: InstalledGame) -> InstalledGame {
    if g.version.as_deref().is_some_and(|v| !v.is_empty()) {
        return g;
    }
    let Some(version) = known_version(&g) else { return g };
    let tag = version_tag("backfill");
    let _ = save_manifest(&g.dir, json!({ "version": version, "versionSetBy": tag }));
    g.version = Some(version);
    g.version_set_by = Some(tag);
    g
}

/// Reads the exe's version only when the exe changed since LootDen last wrote or checked it,
/// the sign the game was updated outside LootDen. An install from an older app has no stamp
/// yet: it's saved now, unless the exe already reads newer than what LootDen knows.
fn with_exe_version(mut g: InstalledGame) -> InstalledGame {
    if g.platform != "pc" {
        return g;
    }
    let Some(stamp) = exe_stamp_of(&g) else { return g };
    if g.exe_stamp == Some(stamp) {
        g.exe_version = None;
        return g;
    }
    g.exe_version = exe_path(&g).and_then(|p| exe_version(&p));
    if g.exe_stamp.is_none() {
        let applied: Vec<Option<&str>> = g.updates.iter().map(|u| u.version.as_deref()).collect();
        let (_, from_exe) = effective_version(g.version.as_deref(), g.exe_version.as_deref(), &applied, None);
        if !from_exe {
            let _ = save_manifest(&g.dir, json!({ "exeStamp": stamp }));
            g.exe_stamp = Some(stamp);
            g.exe_version = None;
        }
    }
    g
}

/// Finds installed games by their manifest in each install folder (one level deep).
pub fn list_installed<P: AsRef<Path>>(install_dirs: &[P]) -> Vec<InstalledGame> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for root in install_dirs {
        let Ok(entries) = std::fs::read_dir(root.as_ref()) else {
            continue;
        };
        let mut names: Vec<_> = entries.flatten().map(|e| e.file_name()).collect();
        names.sort();
        for name in names {
            let dir = root.as_ref().join(&name);
            let key = std::path::absolute(&dir)
                .unwrap_or(dir.clone())
                .to_string_lossy()
                .to_lowercase();
            if let Some(m) = read_manifest(&dir)
                && seen.insert(key)
            {
                out.push(with_exe_version(with_version_known(with_setup_known(m))));
            }
        }
    }
    out.sort_by(|a, b| lootden_shared::collate::locale_compare(&a.title, &b.title));
    out
}

/// What [`find_copies`] needs to know about a game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameRef {
    pub id: String,
    pub title: String,
    pub source: String,
    pub platform: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Copies {
    pub installed: Option<InstalledGame>,
    /// The copy was found under another id and now carries this one.
    pub relinked: bool,
    /// Folders named after the game with files but no manifest.
    pub loose: Vec<PathBuf>,
}

fn same(a: Option<&str>, b: &str) -> bool {
    a.is_some_and(|a| !a.is_empty() && a.to_lowercase() == b.to_lowercase())
}

/// Looks for copies of a game already on this computer, so it never gets downloaded twice:
/// an install whose manifest has its id, or the same server file or title (the id changes when
/// an admin replaces an installer with the installed game), and folders named after the game
/// that have files but no manifest (a copy made by hand, or an install from before).
pub fn find_copies<P: AsRef<Path>>(install_dirs: &[P], game: &GameRef) -> Result<Copies> {
    let all = list_installed(install_dirs);
    if let Some(g) = all.iter().find(|g| g.game_id == game.id) {
        return Ok(Copies {
            installed: Some(g.clone()),
            relinked: false,
            loose: vec![],
        });
    }
    if let Some(other) = all.iter().find(|g| {
        g.platform == game.platform && (same(g.source.as_deref(), &game.source) || same(Some(&g.title), &game.title))
    }) {
        save_manifest(
            &other.dir,
            json!({ "gameId": game.id, "title": game.title, "source": game.source }),
        )?;
        let mut g = other.clone();
        g.game_id = game.id.clone();
        g.title = game.title.clone();
        g.source = Some(game.source.clone());
        return Ok(Copies {
            installed: Some(g),
            relinked: true,
            loose: vec![],
        });
    }
    let mut loose = Vec::new();
    let folder = safe_folder_name(&game.title);
    let mut roots: Vec<PathBuf> = Vec::new();
    for d in install_dirs {
        let r = std::path::absolute(d.as_ref()).unwrap_or(d.as_ref().to_path_buf());
        if !roots.contains(&r) {
            roots.push(r);
        }
    }
    for root in roots {
        let dir = root.join(&folder);
        let names: Vec<String> = std::fs::read_dir(&dir)
            .map(|r| {
                r.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        if !names.is_empty() && !names.iter().any(|n| is_manifest(n)) {
            loose.push(dir);
        }
    }
    Ok(Copies {
        installed: None,
        relinked: false,
        loose,
    })
}

/// Marks a folder the user already has as this game's install, without downloading anything.
pub fn adopt_folder(dir: &Path, game: &GameRef) -> Result<InstalledGame> {
    if !dir.is_dir() {
        return Err(Error::failed(format!("{} is not a folder", dir.display())));
    }
    let needs = if game.platform == "pc" { detect_setup(dir) } else { None };
    remove_if_there(&dir.join(LEGACY_MANIFEST_NAME))?;
    let m = json!({
        "gameId": game.id, "title": game.title, "source": game.source, "platform": game.platform,
        "needsSetup": needs, "installedAt": now_iso(), "adopted": true,
    });
    std::fs::write(dir.join(MANIFEST_NAME), pretty_json(&m))?;
    read_manifest(dir).ok_or_else(|| Error::failed("Could not read the manifest back"))
}

/// How far an uninstall has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeleteProgress {
    pub done: u64,
    pub total: u64,
    pub files: u64,
    pub total_files: u64,
}

/// Deletes an installed game folder. Refuses any folder without our manifest, so a wrong path
/// can never wipe something the app did not install.
pub async fn uninstall_game(
    dir: &Path,
    on_progress: Option<Arc<dyn Fn(DeleteProgress) + Send + Sync>>,
) -> Result<InstalledGame> {
    let Some(m) = read_manifest(dir) else {
        return Err(Error::failed(format!(
            "{} is not a LootDen install (no {MANIFEST_NAME}); not deleting it",
            dir.display()
        )));
    };
    if !dir.is_dir() {
        return Err(Error::failed(format!("{} is not a folder", dir.display())));
    }
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        if let Some(f) = on_progress {
            delete_files_counting(&dir, &*f);
        }
        match std::fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    })
    .await
    .map_err(|e| Error::failed(e.to_string()))??;
    Ok(m)
}

/// Deletes a folder's files one by one, reporting bytes and files gone, so a big game's
/// uninstall shows how far it has got. Folders (and anything that fails) are left for the
/// final recursive delete.
fn delete_files_counting(dir: &Path, on_progress: &(dyn Fn(DeleteProgress) + Send + Sync)) {
    let mut files: Vec<(PathBuf, u64)> = Vec::new();
    fn walk(d: &Path, out: &mut Vec<(PathBuf, u64)>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() => walk(&p, out),
                Ok(t) => {
                    let size = if t.is_file() {
                        e.metadata().map(|m| m.len()).unwrap_or(0)
                    } else {
                        0
                    };
                    out.push((p, size));
                }
                Err(_) => {}
            }
        }
    }
    walk(dir, &mut files);
    let total = files.iter().map(|f| f.1).sum();
    let total_files = files.len() as u64;
    let mut p = DeleteProgress {
        done: 0,
        total,
        files: 0,
        total_files,
    };
    on_progress(p);
    for (path, size) in files {
        let _ = std::fs::remove_file(&path);
        p.done += size;
        p.files += 1;
        on_progress(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn fake_install(root: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = root.join(name);
        for (rel, content) in files {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, content).unwrap();
        }
        let id: String = name.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
        std::fs::write(
            dir.join(MANIFEST_NAME),
            json!({ "gameId": id, "title": name, "installedAt": "2026-10-13" }).to_string(),
        )
        .unwrap();
        dir
    }

    fn manifest(dir: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(dir.join(MANIFEST_NAME)).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn lists_installs_by_manifest_and_only_deletes_folders_it_installed() {
        let root = tempfile::tempdir().unwrap();
        let dir = fake_install(root.path(), "Stardew Valley", &[("Stardew Valley.exe", "x")]);
        std::fs::create_dir_all(root.path().join("Not Ours")).unwrap();
        let titles: Vec<String> = list_installed(&[root.path().to_path_buf(), root.path().join("missing")])
            .into_iter()
            .map(|g| g.title)
            .collect();
        assert!(titles.contains(&"Stardew Valley".to_string()));
        assert!(!titles.contains(&"Not Ours".to_string()));
        let err = uninstall_game(&root.path().join("Not Ours"), None).await.unwrap_err();
        assert!(err.to_string().contains("not a LootDen install"), "{err}");
        assert!(root.path().join("Not Ours").is_dir());
        let removed = uninstall_game(&dir, None).await.unwrap();
        assert_eq!(removed.title, "Stardew Valley");
        assert!(!dir.join(MANIFEST_NAME).exists());
    }

    #[tokio::test]
    async fn counts_files_down_while_uninstalling() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path().join("Installed Game");
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join(MANIFEST_NAME), r#"{"gameId":"g1","title":"Installed Game"}"#).unwrap();
        std::fs::write(dir.join("a/one.bin"), vec![0u8; 1000]).unwrap();
        std::fs::write(dir.join("a/b/two.bin"), vec![0u8; 3000]).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        uninstall_game(&dir, Some(Arc::new(move |p| s.lock().unwrap().push(p))))
            .await
            .unwrap();
        assert!(!dir.exists());
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].done, 0);
        let last = *seen.last().unwrap();
        assert_eq!(
            last,
            DeleteProgress {
                done: last.total,
                total: last.total,
                files: 3,
                total_files: 3
            }
        );
    }

    #[test]
    fn checks_installs_from_older_apps_once_and_remembers_the_answer() {
        let work = tempfile::tempdir().unwrap();
        let root = work.path().join("old");
        std::fs::create_dir_all(root.join("Repack")).unwrap();
        std::fs::write(root.join("Repack/setup.exe"), "x").unwrap();
        std::fs::write(root.join("Repack/data-1.bin"), "x").unwrap();
        std::fs::write(
            root.join("Repack").join(MANIFEST_NAME),
            r#"{"gameId":"g1","title":"Repack","platform":"pc"}"#,
        )
        .unwrap();
        std::fs::create_dir_all(root.join("Normal")).unwrap();
        std::fs::write(root.join("Normal/Normal.exe"), "x").unwrap();
        std::fs::write(
            root.join("Normal").join(MANIFEST_NAME),
            r#"{"gameId":"g2","title":"Normal","platform":"pc"}"#,
        )
        .unwrap();
        let list = list_installed(&[&root]);
        let by = |id: &str| list.iter().find(|g| g.game_id == id).unwrap().needs_setup;
        assert_eq!(by("g1"), Some(Some(SetupKind::Installer)));
        assert_eq!(by("g2"), Some(None));
        assert_eq!(manifest(&root.join("Repack"))["needsSetup"], "installer");
    }

    #[test]
    fn finds_an_install_under_its_old_id_and_folders_without_a_manifest() {
        let work = tempfile::tempdir().unwrap();
        let root = work.path().join("lib");
        std::fs::create_dir_all(root.join("Hades")).unwrap();
        std::fs::write(root.join("Hades/Hades.exe"), "x").unwrap();
        std::fs::write(
            root.join("Hades").join(MANIFEST_NAME),
            r#"{"gameId":"old-id","title":"Hades","source":"Hades","platform":"pc"}"#,
        )
        .unwrap();
        let r = |id: &str, title: &str, source: &str| GameRef {
            id: id.into(),
            title: title.into(),
            source: source.into(),
            platform: "pc".into(),
        };
        let hades = r("new-id", "Hades", "Hades.zip");
        let found = find_copies(&[root.clone(), work.path().join("missing")], &hades).unwrap();
        assert!(found.relinked);
        assert_eq!(found.installed.unwrap().dir, root.join("Hades"));
        assert_eq!(manifest(&root.join("Hades"))["gameId"], "new-id");
        assert!(
            !find_copies(&[&root], &hades).unwrap().relinked,
            "linked now, found by id"
        );

        std::fs::create_dir_all(root.join("Celeste")).unwrap();
        std::fs::write(root.join("Celeste/Celeste.exe"), "x").unwrap();
        let celeste = r("c1", "Celeste", "Celeste");
        let loose = find_copies(&[&root], &celeste).unwrap();
        assert_eq!(loose.installed, None);
        assert_eq!(loose.loose, vec![std::path::absolute(root.join("Celeste")).unwrap()]);
        let adopted = adopt_folder(&loose.loose[0], &celeste).unwrap();
        assert_eq!(adopted.game_id, "c1");
        assert_eq!(adopted.needs_setup, Some(None));
        assert!(find_copies(&[&root], &celeste).unwrap().installed.is_some());
    }

    #[test]
    fn still_finds_installs_made_before_the_rename_and_moves_them_to_the_new_manifest_name() {
        let work = tempfile::tempdir().unwrap();
        let root = work.path().join("legacy");
        std::fs::create_dir_all(root.join("Portal")).unwrap();
        std::fs::write(root.join("Portal/portal.exe"), "x").unwrap();
        std::fs::write(
            root.join("Portal").join(LEGACY_MANIFEST_NAME),
            r#"{"gameId":"p1","title":"Portal","platform":"pc","executable":"portal.exe"}"#,
        )
        .unwrap();
        let found = list_installed(&[&root]).remove(0);
        assert_eq!(found.game_id, "p1");
        assert_eq!(found.executable.as_deref(), Some("portal.exe"));
        let portal = GameRef {
            id: "p1".into(),
            title: "Portal".into(),
            source: "Portal".into(),
            platform: "pc".into(),
        };
        assert!(find_copies(&[&root], &portal).unwrap().loose.is_empty());
        save_manifest(&root.join("Portal"), json!({ "executable": "bin/portal.exe" })).unwrap();
        let mut names: Vec<String> = std::fs::read_dir(root.join("Portal"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, [MANIFEST_NAME, "portal.exe"]);
        assert_eq!(manifest(&root.join("Portal"))["gameId"], "p1");
    }
}
