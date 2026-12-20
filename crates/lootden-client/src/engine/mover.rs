//! Moves an installed game to another folder or drive. New in the Rust client (the TS app has
//! no move): a game's folder holds everything LootDen knows about it (manifest, file list for
//! Verify, update backups, all with paths relative to the folder), so moving the folder moves the
//! install. Only absolute paths in the manifest (an installer's `installedDir`, an absolute
//! `executable`) that point inside the old folder are rewritten.
//!
//! On the same drive the folder is renamed, which is instant. Across drives it is copied into a
//! hidden folder next to where it is going, renamed into place once every file is there, and
//! only then is the old folder deleted, so a failure or a cancel part way leaves the game where
//! it was and working.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value};

use super::installed::{
    InstalledGame, LEGACY_MANIFEST_NAME, MANIFEST_NAME, read_manifest, remove_if_there, save_manifest,
};
use super::{Error, Result, Signal};

/// How far a move has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveProgress {
    pub done: u64,
    pub total: u64,
    pub files: u64,
    pub total_files: u64,
}

#[derive(Default, Clone)]
pub struct MoveOptions {
    pub on_progress: Option<Arc<dyn Fn(MoveProgress) + Send + Sync>>,
    pub signal: Option<Signal>,
}

/// Where a game would go: `<dest_root>/<its folder's name>`.
pub fn move_target(dir: &Path, dest_root: &Path) -> Result<PathBuf> {
    let name = dir
        .file_name()
        .ok_or_else(|| Error::failed(format!("{} is not a game folder", dir.display())))?;
    Ok(dest_root.join(name))
}

fn absolute(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Paths compare without case on Windows, where C:\Games and c:\games are the same folder.
fn key(p: &Path) -> String {
    let s = absolute(p).to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/').to_string();
    if cfg!(windows) { s.to_lowercase() } else { s }
}

fn is_inside(child: &Path, parent: &Path) -> bool {
    let (c, p) = (key(child), key(parent));
    c == p || c.starts_with(&format!("{p}/"))
}

/// A path the manifest holds, moved along with the folder when it pointed inside it.
fn rebase(path: &str, from: &Path, to: &Path) -> Option<String> {
    let p = Path::new(path);
    if !p.is_absolute() {
        return None;
    }
    let (p, from) = (absolute(p), absolute(from));
    let (pc, fc): (Vec<_>, Vec<_>) = (p.components().collect(), from.components().collect());
    let same = |a: &std::path::Component, b: &std::path::Component| {
        let (a, b) = (a.as_os_str().to_string_lossy(), b.as_os_str().to_string_lossy());
        if cfg!(windows) {
            a.to_lowercase() == b.to_lowercase()
        } else {
            a == b
        }
    };
    if pc.len() < fc.len() || !pc.iter().zip(&fc).all(|(a, b)| same(a, b)) {
        return None;
    }
    let mut out = to.to_path_buf();
    out.extend(&pc[fc.len()..]);
    Some(out.to_string_lossy().into_owned())
}

/// The manifest's absolute paths that pointed into `from`, pointed into `to` instead.
fn rebased_paths(manifest: &Map<String, Value>, from: &Path, to: &Path) -> Map<String, Value> {
    let mut patch = Map::new();
    for k in ["installedDir", "executable"] {
        if let Some(new) = manifest
            .get(k)
            .and_then(Value::as_str)
            .and_then(|p| rebase(p, from, to))
        {
            patch.insert(k.into(), Value::String(new));
        }
    }
    patch
}

fn is_cross_device(e: &std::io::Error) -> bool {
    // EXDEV on Linux and macOS, ERROR_NOT_SAME_DEVICE on Windows.
    e.kind() == std::io::ErrorKind::CrossesDevices || e.raw_os_error() == Some(if cfg!(windows) { 17 } else { 18 })
}

fn walk(dir: &Path, out: &mut Vec<(PathBuf, u64)>, dirs: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let p = e.path();
        // metadata() follows links, so a linked file is copied as a file.
        let m = std::fs::metadata(&p)?;
        if m.is_dir() {
            dirs.push(p.clone());
            walk(&p, out, dirs)?;
        } else {
            out.push((p, m.len()));
        }
    }
    Ok(())
}

/// Free space where `dir` would be made: its nearest folder that already exists.
fn free_space(dir: &Path) -> Option<u64> {
    let mut p = absolute(dir);
    loop {
        if p.exists() {
            return fs4::available_space(&p).ok();
        }
        p = p.parent()?.to_path_buf();
    }
}

/// Copies a file and keeps its modified time: Verify and the exe-changed check compare against
/// it, and a fresh time would look like the game was updated outside LootDen.
fn copy_file(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::copy(from, to)?;
    if let Ok(t) = std::fs::metadata(from).and_then(|m| m.modified()) {
        let f = std::fs::OpenOptions::new().write(true).open(to)?;
        f.set_modified(t)?;
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path, opts: &MoveOptions) -> Result<()> {
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    walk(from, &mut files, &mut dirs)?;
    let total: u64 = files.iter().map(|f| f.1).sum();
    if let Some(free) = free_space(to)
        && free < total
    {
        return Err(Error::failed(format!(
            "Not enough space: the game needs {} and {} has {} free",
            super::rate::format_size(total as f64),
            to.parent().unwrap_or(to).display(),
            super::rate::format_size(free as f64)
        )));
    }
    std::fs::create_dir_all(to)?;
    for d in &dirs {
        std::fs::create_dir_all(to.join(d.strip_prefix(from).unwrap_or(d)))?;
    }
    let mut p = MoveProgress {
        done: 0,
        total,
        files: 0,
        total_files: files.len() as u64,
    };
    let report = |p: MoveProgress| {
        if let Some(f) = &opts.on_progress {
            f(p)
        }
    };
    report(p);
    for (file, size) in files {
        if let Some(s) = &opts.signal {
            s.check()?;
        }
        copy_file(&file, &to.join(file.strip_prefix(from).unwrap_or(&file)))?;
        p.done += size;
        p.files += 1;
        report(p);
    }
    Ok(())
}

/// Moves an installed game into `dest_root` (its folder keeps its name) and returns it as it is
/// now. Refuses a folder without LootDen's manifest, a destination that's already taken, and a
/// game folder that is in use (Windows won't rename a folder while the game is running).
pub async fn move_game(dir: &Path, dest_root: &Path, opts: MoveOptions) -> Result<InstalledGame> {
    let dir = absolute(dir);
    let dest_root = absolute(dest_root);
    let target = move_target(&dir, &dest_root)?;
    if read_manifest(&dir).is_none() {
        return Err(Error::failed(format!(
            "{} is not a LootDen install; not moving it",
            dir.display()
        )));
    }
    if key(&target) == key(&dir) {
        return Err(Error::failed(format!(
            "{} is already in {}",
            dir.display(),
            dest_root.display()
        )));
    }
    if is_inside(&dest_root, &dir) {
        return Err(Error::failed("A game can't be moved into its own folder"));
    }
    if target.exists() {
        return Err(Error::failed(format!(
            "{} already exists; pick another folder or remove it first",
            target.display()
        )));
    }
    tokio::task::spawn_blocking(move || move_blocking(&dir, &dest_root, &target, &opts))
        .await
        .map_err(|e| Error::failed(e.to_string()))?
}

fn in_use(dir: &Path, e: std::io::Error) -> Error {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        Error::failed(format!(
            "{} is in use; close the game (and any window open in its folder) and try again",
            dir.display()
        ))
    } else {
        e.into()
    }
}

fn move_blocking(dir: &Path, dest_root: &Path, target: &Path, opts: &MoveOptions) -> Result<InstalledGame> {
    std::fs::create_dir_all(dest_root)?;
    let manifest = read_manifest_map(dir);
    match std::fs::rename(dir, target) {
        Ok(()) => {}
        Err(e) if is_cross_device(&e) => copy_across(dir, dest_root, target, &manifest, opts)?,
        Err(e) => return Err(in_use(dir, e)),
    }
    fix_manifest(&manifest, dir, target)?;
    read_manifest(target).ok_or_else(|| Error::failed("Could not read the manifest back"))
}

fn copy_across(
    dir: &Path,
    dest_root: &Path,
    target: &Path,
    manifest: &Map<String, Value>,
    opts: &MoveOptions,
) -> Result<()> {
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // Renamed aside on its own drive first: that fails while the game is running (Windows),
    // before anything is copied, and nobody can start the game from the old place meanwhile.
    let aside = dir.with_file_name(format!(".lootden-moving-{name}"));
    std::fs::rename(dir, &aside).map_err(|e| in_use(dir, e))?;
    let staging = dest_root.join(format!(".lootden-moving-{name}"));
    let _ = std::fs::remove_dir_all(&staging);
    if let Err(e) = copy_tree(&aside, &staging, opts).and_then(|()| Ok(std::fs::rename(&staging, target)?)) {
        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::rename(&aside, dir);
        return Err(e);
    }
    if let Err(e) = std::fs::remove_dir_all(&aside) {
        // The copy is complete and in place; only the old one is left behind. Take its manifest
        // away so it isn't listed as a second install.
        let _ = remove_if_there(&aside.join(MANIFEST_NAME));
        let _ = remove_if_there(&aside.join(LEGACY_MANIFEST_NAME));
        fix_manifest(manifest, dir, target)?;
        return Err(Error::failed(format!(
            "{name} was moved to {}, but the old copy in {} could not be deleted ({e}); delete it by hand",
            target.display(),
            aside.display()
        )));
    }
    Ok(())
}

fn read_manifest_map(dir: &Path) -> Map<String, Value> {
    [MANIFEST_NAME, LEGACY_MANIFEST_NAME]
        .iter()
        .find_map(|n| std::fs::read_to_string(dir.join(n)).ok())
        .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default()
}

fn fix_manifest(manifest: &Map<String, Value>, from: &Path, to: &Path) -> Result<()> {
    let patch = rebased_paths(manifest, from, to);
    if !patch.is_empty() {
        save_manifest(to, Value::Object(patch))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::installed::list_installed;
    use crate::engine::{Abort, Signal};
    use serde_json::json;
    use std::sync::Mutex;
    use std::time::{Duration, SystemTime};

    fn game(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("bin/data")).unwrap();
        std::fs::write(dir.join("bin/game.exe"), vec![1u8; 2000]).unwrap();
        std::fs::write(dir.join("bin/data/pak0.bin"), vec![2u8; 5000]).unwrap();
        std::fs::write(
            dir.join(MANIFEST_NAME),
            json!({
                "gameId": "g1", "title": name, "platform": "pc", "executable": "bin/game.exe",
                "installedDir": dir.join("bin").to_string_lossy(),
            })
            .to_string(),
        )
        .unwrap();
        dir
    }

    #[tokio::test]
    async fn moves_a_game_and_points_its_paths_at_the_new_folder() {
        let work = tempfile::tempdir().unwrap();
        let dir = game(&work.path().join("C"), "Hades");
        let dest = work.path().join("D").join("Games");
        let moved = move_game(&dir, &dest, MoveOptions::default()).await.unwrap();
        assert!(!dir.exists());
        assert_eq!(moved.dir, dest.join("Hades"));
        assert_eq!(moved.executable.as_deref(), Some("bin/game.exe"));
        assert_eq!(
            moved.installed_dir,
            Some(dest.join("Hades").join("bin").to_string_lossy().into_owned())
        );
        assert_eq!(
            std::fs::read(dest.join("Hades/bin/data/pak0.bin")).unwrap(),
            vec![2u8; 5000]
        );
        let listed = list_installed(&[&dest]);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].game_id, "g1");
    }

    #[tokio::test]
    async fn copies_across_drives_with_progress_and_keeps_modified_times() {
        let work = tempfile::tempdir().unwrap();
        let dir = game(work.path(), "Celeste");
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        std::fs::File::options()
            .write(true)
            .open(dir.join("bin/game.exe"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let to = work.path().join("Other");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        let opts = MoveOptions {
            on_progress: Some(Arc::new(move |p| s.lock().unwrap().push(p))),
            signal: None,
        };
        let target = to.join("Celeste");
        copy_tree(&dir, &target, &opts).unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].done, 0);
        let last = *seen.last().unwrap();
        assert_eq!((last.files, last.total_files), (3, 3));
        assert_eq!(last.done, last.total);
        assert!(last.total >= 7000);
        let m = std::fs::metadata(target.join("bin/game.exe")).unwrap();
        assert_eq!(m.modified().unwrap(), old);
        assert!(target.join(MANIFEST_NAME).is_file());
    }

    #[test]
    fn the_copy_path_moves_the_folder_and_leaves_nothing_behind() {
        let work = tempfile::tempdir().unwrap();
        let dir = game(&work.path().join("C"), "Hades");
        let dest = work.path().join("D");
        std::fs::create_dir_all(&dest).unwrap();
        let target = dest.join("Hades");
        let manifest = read_manifest_map(&dir);
        copy_across(&dir, &dest, &target, &manifest, &MoveOptions::default()).unwrap();
        fix_manifest(&manifest, &dir, &target).unwrap();
        let names = |p: &Path| -> Vec<String> {
            std::fs::read_dir(p)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        };
        assert!(
            names(&work.path().join("C")).is_empty(),
            "no old copy or hidden folder left"
        );
        assert_eq!(names(&dest), ["Hades"]);
        let g = read_manifest(&target).unwrap();
        assert_eq!(g.installed_dir, Some(target.join("bin").to_string_lossy().into_owned()));
    }

    #[tokio::test]
    async fn a_cancelled_copy_stops_before_the_next_file() {
        let work = tempfile::tempdir().unwrap();
        let dir = game(work.path(), "Celeste");
        let signal = Signal::new();
        signal.abort(Abort::Cancelled);
        let opts = MoveOptions {
            on_progress: None,
            signal: Some(signal),
        };
        let err = copy_tree(&dir, &work.path().join("x/Celeste"), &opts).unwrap_err();
        assert_eq!(err.abort(), Some(Abort::Cancelled));
        assert!(dir.join("bin/game.exe").is_file(), "the game stays where it was");
    }

    #[tokio::test]
    async fn refuses_folders_it_did_not_install_taken_targets_and_its_own_folder() {
        let work = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(work.path().join("C/Not Ours")).unwrap();
        let err = move_game(
            &work.path().join("C/Not Ours"),
            &work.path().join("D"),
            MoveOptions::default(),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("not a LootDen install"), "{err}");

        let dir = game(&work.path().join("C"), "Hades");
        std::fs::create_dir_all(work.path().join("D/Hades")).unwrap();
        let err = move_game(&dir, &work.path().join("D"), MoveOptions::default())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
        let err = move_game(&dir, &dir.join("sub"), MoveOptions::default())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("its own folder"), "{err}");
        let err = move_game(&dir, &work.path().join("C"), MoveOptions::default())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("is already in"), "{err}");
        assert!(dir.join(MANIFEST_NAME).is_file());
    }

    #[test]
    fn only_absolute_paths_inside_the_old_folder_are_rewritten() {
        let from = absolute(Path::new("/games/Hades"));
        let to = absolute(Path::new("/mnt/d/Hades"));
        let inside = from.join("x64").to_string_lossy().into_owned();
        let m: Map<String, Value> = serde_json::from_value(json!({
            "installedDir": inside,
            "executable": "x64/Hades.exe",
        }))
        .unwrap();
        let patch = rebased_paths(&m, &from, &to);
        assert_eq!(patch.len(), 1);
        assert_eq!(patch["installedDir"], to.join("x64").to_string_lossy().as_ref());
        let elsewhere = absolute(Path::new("/opt/Hades")).to_string_lossy().into_owned();
        let sibling = absolute(Path::new("/games/Hades 2")).to_string_lossy().into_owned();
        assert_eq!(rebase(&elsewhere, &from, &to), None);
        assert_eq!(
            rebase(&sibling, &from, &to),
            None,
            "a folder that only starts with the same name"
        );
    }
}
