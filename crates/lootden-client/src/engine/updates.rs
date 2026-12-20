//! Applying updates and DLC to an installed game, with a backup so they can be undone
//! (TS `updates.ts`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use lootden_shared::packages::effective_version;
use lootden_shared::{
    GameDetail, PackageKind, SetupKind, archive_kind_of, compare_version, group_archive_sets, setup_kind_of,
    version_from_name,
};
use serde_json::json;

use super::extractor::{extract_archive, find_seven_zip};
use super::installed::{
    AppliedUpdate, InstalledGame, exe_stamp_of, is_manifest, known_version, save_manifest, version_tag,
};
use super::installer::{InstallOptions, OnEvent, install_game};
use super::prepare::{RunInstaller, find_setup, installer_args};
use super::verify::{read_record, record_files};
use super::{Error, Result, Signal, now_iso};
use crate::Client;

/// Kept in each game's folder: copies of the files an update replaced, so it can be undone.
pub const BACKUP_FOLDER: &str = ".lootden-backup";

/// Called once an update is downloaded: (mode, target).
pub type OnApply = std::sync::Arc<dyn Fn(&str, &Path) + Send + Sync>;

#[derive(Clone)]
pub struct ApplyUpdateOptions {
    /// Scratch folder for the download; it's deleted afterwards.
    pub work_dir: PathBuf,
    pub seven_zip_path: String,
    /// Apply even when the versions don't line up, or it was applied before.
    pub force: bool,
    pub signal: Option<Signal>,
    pub on_event: Option<OnEvent>,
    /// Called once the update is downloaded: (mode, target).
    pub on_apply: Option<OnApply>,
    /// Runs an update's setup program and resolves when it closes. Without it, such updates are refused.
    pub run_installer: Option<RunInstaller>,
}

impl ApplyUpdateOptions {
    pub fn new(work_dir: impl Into<PathBuf>) -> Self {
        Self {
            work_dir: work_dir.into(),
            seven_zip_path: String::new(),
            force: false,
            signal: None,
            on_event: None,
            on_apply: None,
            run_installer: None,
        }
    }
}

fn list_files(dir: &Path, rel: &str, out: &mut Vec<String>) -> std::io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir.join(rel))?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        let t = e.file_type()?;
        if t.is_dir() {
            list_files(dir, &r, out)?;
        } else if t.is_file() && !(rel.is_empty() && is_manifest(&name)) {
            out.push(r);
        }
    }
    Ok(())
}

fn files_of(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut out = Vec::new();
    list_files(dir, "", &mut out)?;
    Ok(out)
}

fn full(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    p.extend(rel.split('/'));
    p
}

/// Whether more of `dir`'s top-level names exist in `matching` than in `other`.
fn shares_more(dir: &Path, matching: &Path, other: &Path) -> bool {
    let (mut a, mut b) = (0, 0);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let n = e.file_name();
        if matching.join(&n).exists() {
            a += 1;
        }
        if other.join(&n).exists() {
            b += 1;
        }
    }
    a >= b
}

/// Where the update's files start. Patches are often wrapped in a folder named after the game
/// or the patch; a wrapper that doesn't exist in the installed game is skipped, so the files
/// land on the ones they replace.
fn overlay_root(staged: &Path, target: &Path) -> std::io::Result<PathBuf> {
    let mut root = staged.to_path_buf();
    for _ in 0..3 {
        let entries: Vec<_> = std::fs::read_dir(&root)?
            .flatten()
            .filter(|e| !is_manifest(&e.file_name().to_string_lossy()))
            .collect();
        if entries.len() != 1 || !entries[0].file_type()?.is_dir() {
            break;
        }
        let name = entries[0].file_name();
        let inner = root.join(&name);
        // A folder of the same name in the game is only a real match if it shares files with
        // the wrapper; one left by a hand-extracted copy of the patch shouldn't swallow the update.
        if target.join(&name).exists() && shares_more(&inner, &target.join(&name), target) {
            break;
        }
        root = inner;
    }
    Ok(root)
}

/// Unpacks an update that is still nothing but archives once downloaded (a .rar the server
/// zipped up without unpacking). Archives among other files are left alone: they can be the
/// game's own data.
async fn unpack_leftovers(staged: &Path, seven_zip_path: &str, signal: Option<&Signal>) -> Result<()> {
    for _ in 0..3 {
        let files = files_of(staged)?;
        if files.is_empty() || !files.iter().all(|f| archive_kind_of(f).is_some()) {
            return Ok(());
        }
        let sets = group_archive_sets(&files);
        if sets.is_empty() {
            return Ok(());
        }
        let seven = find_seven_zip(seven_zip_path)?.ok_or_else(|| {
            Error::failed("This update is packed but 7-Zip was not found. Install 7-Zip or set sevenZipPath.")
        })?;
        for set in sets {
            if let Some(s) = signal {
                s.check()?;
            }
            let first = full(staged, &set.first);
            let out = first.parent().unwrap_or(staged).to_path_buf();
            extract_archive(&seven, set.kind, &first, &out, signal).await?;
            for v in &set.volumes {
                super::installed::remove_if_there(&full(staged, v))?;
            }
        }
    }
    Ok(())
}

fn locked(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ResourceBusy
    ) || matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// Copies a file over another one. Windows refuses to overwrite a read-only file, and one that
/// antivirus or the game's launcher briefly has open, so the read-only flag is cleared and the
/// copy retried for a while before giving up with a message that says what to do.
pub async fn copy_over(from: &Path, to: &Path) -> Result<()> {
    const WAITS: [u64; 5] = [100, 250, 500, 1000, 2000];
    let mut i = 0;
    loop {
        match std::fs::copy(from, to) {
            Ok(_) => return Ok(()),
            Err(e) if locked(&e) => {
                if i >= WAITS.len() {
                    return Err(Error::failed(format!(
                        "Windows wouldn't let LootDen replace {} (EPERM). Close the game and its launcher, then try again.",
                        to.display()
                    )));
                }
                if let Ok(m) = std::fs::metadata(to) {
                    let mut p = m.permissions();
                    #[allow(clippy::permissions_set_readonly_false)]
                    p.set_readonly(false);
                    let _ = std::fs::set_permissions(to, p);
                }
                tokio::time::sleep(Duration::from_millis(WAITS[i])).await;
                i += 1;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Why an update shouldn't go on this copy, or None when it fits.
pub fn update_problem(update: &GameDetail, installed: &InstalledGame) -> Option<String> {
    let u = &update.summary;
    if installed.updates.iter().any(|x| x.id == u.id) {
        return Some(format!("{} is already applied", u.title));
    }
    if u.kind != PackageKind::Update {
        return None;
    }
    let applied: Vec<Option<&str>> = installed.updates.iter().map(|x| x.version.as_deref()).collect();
    let (have, from_exe) = effective_version(
        installed.version.as_deref(),
        installed.exe_version.as_deref(),
        &applied,
        Some((u.version.as_deref(), u.from_version.as_deref())),
    );
    let outside = if from_exe {
        " (the game was updated outside LootDen)"
    } else {
        ""
    };
    let have = have?;
    // Checked first: a game updated past this one also no longer matches its from version.
    if let Some(v) = &u.version
        && compare_version(v, &have).is_le()
    {
        return Some(format!(
            "Version {have} is installed{outside}, which is already {v} or newer"
        ));
    }
    if let Some(f) = &u.from_version
        && compare_version(&have, f).is_ne()
    {
        return Some(format!(
            "This update is for version {f}, but version {have} is installed{outside}"
        ));
    }
    None
}

fn write_changes(backup: &Path, target: &Path, replaced: &[String], added: &[String]) -> std::io::Result<()> {
    std::fs::create_dir_all(backup)?;
    let text = serde_json::to_string_pretty(&json!({ "target": target, "replaced": replaced, "added": added }))
        .unwrap_or_else(|_| "{}".into());
    std::fs::write(backup.join("changes.json"), text)
}

fn unsafe_rel(rel: &str) -> bool {
    rel.split('/').any(|s| s == ".." || s.is_empty()) || rel.contains(':') || rel.starts_with('/')
}

/// The error an update that doesn't fit gets (TS `UpdateMismatchError`); `force` applies it anyway.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct UpdateMismatch(pub String);

/// Applies an update or DLC package to an installed game: downloads it, then either copies its
/// files over the game (keeping the files it replaces so it can be undone) or, when it's a
/// setup program, runs it against the game's folder. The new version is recorded.
pub async fn apply_update(
    client: &Client,
    update_id: &str,
    installed: &InstalledGame,
    opts: &ApplyUpdateOptions,
) -> std::result::Result<AppliedUpdate, ApplyError> {
    let update = client.game(update_id).await.map_err(Error::from)?;
    let u = &update.summary;
    if u.kind == PackageKind::Game {
        return Err(Error::failed(format!("{} is a full game, not an update", u.title)).into());
    }
    if let Some(base) = &u.base_game_id
        && base != &installed.game_id
    {
        let other = update
            .base_game
            .as_ref()
            .map(|b| b.title.clone())
            .unwrap_or_else(|| "another game".into());
        return Err(Error::failed(format!("{} is for {other}, not {}", u.title, installed.title)).into());
    }
    if let Some(problem) = update_problem(&update, installed)
        && !opts.force
    {
        return Err(ApplyError::Mismatch(UpdateMismatch(problem)));
    }
    let target = installed
        .installed_dir
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| installed.dir.clone());
    if !target.exists() {
        return Err(Error::failed(format!("{} is missing", target.display())).into());
    }
    let work = opts.work_dir.join(format!("update-{}", u.id));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(Error::from)?;
    let result = apply_in(client, &update, installed, &target, &work, opts).await;
    // A scratch folder that's still locked is left for next time, rather than turning a
    // finished update into an error.
    for _ in 0..5 {
        if std::fs::remove_dir_all(&work).is_ok() || !work.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    result.map_err(ApplyError::from)
}

/// What can stop an update.
#[derive(Debug, thiserror::Error)]
pub enum ApplyError {
    /// It doesn't fit this copy; `force` applies it anyway.
    #[error(transparent)]
    Mismatch(UpdateMismatch),
    #[error(transparent)]
    Other(#[from] Error),
}

async fn apply_in(
    client: &Client,
    update: &GameDetail,
    installed: &InstalledGame,
    target: &Path,
    work: &Path,
    opts: &ApplyUpdateOptions,
) -> Result<AppliedUpdate> {
    let u = &update.summary;
    // No hoisting: overlay_root already looks past a wrapper folder, and moving a freshly
    // unpacked folder is what Windows refuses while antivirus is still scanning it.
    let mut io = InstallOptions::new(work);
    io.seven_zip_path = opts.seven_zip_path.clone();
    io.signal = opts.signal.clone();
    io.on_event = opts.on_event.clone();
    io.report = false;
    io.hoist = false;
    let staged = install_game(client, &u.id, &io).await?;
    unpack_leftovers(&staged, &opts.seven_zip_path, opts.signal.as_ref()).await?;
    let files = files_of(&staged)?;
    if files.is_empty() {
        return Err(Error::failed(format!("{} has no files", u.title)));
    }
    // A setup program (or a single patcher .exe) is run against the game; anything else is copied over it.
    let lone_exe = files.len() == 1 && {
        let f = files[0].to_lowercase();
        f.ends_with(".exe") || f.ends_with(".msi")
    };
    let setup = if setup_kind_of(&files) == Some(SetupKind::Installer) || lone_exe {
        Some(find_setup(&staged).unwrap_or_else(|| full(&staged, &files[0])))
    } else {
        None
    };
    let previous = known_version(installed);
    let is_update = u.kind == PackageKind::Update;
    let mut record = AppliedUpdate {
        id: u.id.clone(),
        title: u.title.clone(),
        kind: if is_update { "update".into() } else { "dlc".into() },
        previous_version: previous.clone(),
        // Always recorded, so the next update can be checked against it.
        version: if is_update {
            u.version
                .clone()
                .or_else(|| version_from_name(&u.title))
                .or(previous.clone())
        } else {
            previous.clone()
        },
        mode: if setup.is_some() {
            "installer".into()
        } else {
            "files".into()
        },
        applied_at: now_iso(),
        device: Some(version_tag("update").device),
        replaced: 0,
        added: 0,
    };
    if let Some(f) = &opts.on_apply {
        f(&record.mode, target);
    }
    if let Some(setup) = setup {
        let Some(run) = &opts.run_installer else {
            return Err(Error::failed(format!(
                "{} is a setup program; run it from the desktop app",
                u.title
            )));
        };
        let args = installer_args(&setup, target);
        run(setup, target.to_path_buf(), args).await?;
    } else {
        let root = overlay_root(&staged, target)?;
        let backup = installed.dir.join(BACKUP_FOLDER).join(&u.id);
        let _ = std::fs::remove_dir_all(&backup);
        let (mut replaced, mut added) = (Vec::new(), Vec::new());
        for rel in files_of(&root)? {
            if unsafe_rel(&rel) {
                return Err(Error::failed(format!("Refusing unsafe path in update: {rel}")));
            }
            let dest = full(target, &rel);
            if dest.exists() {
                let keep = full(&backup.join("files"), &rel);
                if let Some(d) = keep.parent() {
                    std::fs::create_dir_all(d)?;
                }
                std::fs::copy(&dest, &keep)?;
                replaced.push(rel.clone());
            } else {
                added.push(rel.clone());
            }
            // The list is written as we go, so an interrupted update can still be undone.
            if let Some(d) = dest.parent() {
                std::fs::create_dir_all(d)?;
            }
            copy_over(&full(&root, &rel), &dest).await?;
            if (replaced.len() + added.len()).is_multiple_of(200) {
                write_changes(&backup, target, &replaced, &added)?;
            }
        }
        write_changes(&backup, target, &replaced, &added)?;
        record.replaced = replaced.len() as u64;
        record.added = added.len() as u64;
    }
    let mut updates: Vec<AppliedUpdate> = installed.updates.iter().filter(|x| x.id != u.id).cloned().collect();
    updates.push(record.clone());
    save_manifest(
        &installed.dir,
        json!({
            "version": record.version,
            "versionSetBy": version_tag("update"),
            // The exe as this update left it, so only a later change from outside counts as one.
            "exeStamp": exe_stamp_of(installed),
            "updates": updates,
        }),
    )?;
    // The updated files are the new normal for Verify files.
    if read_record(&installed.dir).is_some() {
        let _ = record_files(&installed.dir);
    }
    Ok(record)
}

/// Undoes an update that was copied over the game: removes the files it added and puts back the
/// ones it replaced. Only the most recent update can be undone, so files stay consistent.
pub async fn undo_update(installed: &InstalledGame, update_id: &str) -> Result<AppliedUpdate> {
    let updates = &installed.updates;
    let record = updates
        .iter()
        .find(|u| u.id == update_id)
        .ok_or_else(|| Error::failed("That update isn't applied to this copy"))?
        .clone();
    let last = updates.last().expect("found one");
    if last.id != update_id {
        return Err(Error::failed(format!(
            "Undo {} first; it was applied after this one",
            last.title
        )));
    }
    if record.mode != "files" {
        return Err(Error::failed(format!(
            "{} was a setup program; use the game's own uninstaller or reinstall the game",
            record.title
        )));
    }
    let backup = installed.dir.join(BACKUP_FOLDER).join(update_id);
    #[derive(serde::Deserialize)]
    struct Changes {
        replaced: Vec<String>,
        added: Vec<String>,
    }
    let text = std::fs::read_to_string(backup.join("changes.json"))?;
    let changes: Changes = serde_json::from_str(&text).map_err(|e| Error::failed(e.to_string()))?;
    let target = installed
        .installed_dir
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| installed.dir.clone());
    let inside = |rel: &str| {
        if unsafe_rel(rel) {
            Err(Error::failed(format!("Refusing unsafe path: {rel}")))
        } else {
            Ok(full(&target, rel))
        }
    };
    for rel in &changes.added {
        super::installed::remove_if_there(&inside(rel)?)?;
    }
    for rel in &changes.replaced {
        copy_over(&full(&backup.join("files"), rel), &inside(rel)?).await?;
    }
    let _ = std::fs::remove_dir_all(&backup);
    let rest: Vec<&AppliedUpdate> = updates.iter().filter(|u| u.id != update_id).collect();
    save_manifest(
        &installed.dir,
        json!({
            "version": record.previous_version,
            "versionSetBy": version_tag("undo"),
            "exeStamp": exe_stamp_of(installed),
            "updates": rest,
        }),
    )?;
    if read_record(&installed.dir).is_some() {
        let _ = record_files(&installed.dir);
    }
    Ok(record)
}
