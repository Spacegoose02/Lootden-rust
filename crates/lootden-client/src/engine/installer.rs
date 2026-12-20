//! Installing a game from the server: download, unpack, tidy, record (TS `installer.ts`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lootden_shared::{GameDetail, GameSummary, SetupOverride, group_archive_sets, safe_folder_name, version_from_name};
use serde_json::json;

use super::downloader::{Download, download_file};
use super::extractor::{extract_archive, find_seven_zip};
use super::installed::{LEGACY_MANIFEST_NAME, MANIFEST_NAME, detect_setup, is_manifest, remove_if_there};
use super::throttle::RateLimiter;
use super::verify::record_files;
use super::{Error, Result, Signal, hostname, now_iso, pretty_json};
use crate::{Activity, Client};

/// What an install is doing, for a front end to show.
#[derive(Debug, Clone)]
pub enum InstallEvent {
    Start {
        game: Box<GameDetail>,
        game_dir: PathBuf,
    },
    Download {
        file: String,
        index: usize,
        count: usize,
        received: u64,
        total: u64,
    },
    Downloaded {
        file: String,
        skipped: bool,
    },
    Extract {
        archive: String,
    },
    Removed {
        files: Vec<String>,
    },
    Warning {
        message: String,
    },
    Done {
        game_dir: PathBuf,
    },
}

pub type OnEvent = Arc<dyn Fn(InstallEvent) + Send + Sync>;

#[derive(Clone)]
pub struct InstallOptions {
    /// Parent folder; the game goes in its own subfolder. Lets the user pick a drive per install.
    pub install_dir: PathBuf,
    pub keep_archives: bool,
    pub seven_zip_path: String,
    /// Name reported to the server for play tracking; defaults to the computer name.
    pub device: Option<String>,
    /// Aborting stops the download; the .part file stays so the next install resumes.
    pub signal: Option<Signal>,
    pub on_event: Option<OnEvent>,
    /// False for scratch downloads (preparing a disc game) that shouldn't count as an install.
    pub report: bool,
    /// False keeps a single wrapper folder as it is instead of lifting its contents up.
    pub hoist: bool,
    /// The PC's download speed limit.
    pub limiter: Option<RateLimiter>,
}

impl InstallOptions {
    pub fn new(install_dir: impl Into<PathBuf>) -> Self {
        Self {
            install_dir: install_dir.into(),
            keep_archives: false,
            seven_zip_path: String::new(),
            device: None,
            signal: None,
            on_event: None,
            report: true,
            hoist: true,
            limiter: None,
        }
    }

    fn emit(&self, e: InstallEvent) {
        if let Some(f) = &self.on_event {
            f(e);
        }
    }
}

/// Resolves a person's argument to one game: exact id, exact title, then a unique partial title match.
pub fn pick_game<'a>(games: &'a [GameSummary], query: &str) -> Result<&'a GameSummary> {
    let q = query.trim().to_lowercase();
    if let Some(g) = games
        .iter()
        .find(|g| g.id == query || g.title.to_lowercase() == q || g.source.to_lowercase() == q)
    {
        return Ok(g);
    }
    let partial: Vec<&GameSummary> = games.iter().filter(|g| g.title.to_lowercase().contains(&q)).collect();
    match partial.len() {
        1 => Ok(partial[0]),
        0 => Err(Error::failed(format!("No game matches \"{query}\""))),
        n => {
            let names: Vec<&str> = partial.iter().take(8).map(|g| g.title.as_str()).collect();
            Err(Error::failed(format!(
                "\"{query}\" matches {n} games: {}{}",
                names.join(", "),
                if n > 8 { ", ..." } else { "" }
            )))
        }
    }
}

/// A path the server sent, inside the game's folder, or an error for one that would leave it.
fn local_path(game_dir: &Path, rel: &str) -> Result<PathBuf> {
    let bad = rel.is_empty()
        || rel.split(['/', '\\']).any(|s| s == ".." || s.is_empty())
        || Path::new(rel).is_absolute()
        || rel.contains(':');
    if bad {
        return Err(Error::failed(format!("Refusing unsafe path from server: {rel}")));
    }
    let mut p = game_dir.to_path_buf();
    p.extend(rel.split('/'));
    Ok(p)
}

/// Errors Windows gives while another program (antivirus, the search indexer) has a file open.
fn locked(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ResourceBusy
    ) || matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// Renames, retrying for a while when the source is locked. Freshly unpacked files are often
/// still being scanned by antivirus, and Windows won't move a folder with an open file in it.
pub async fn rename_retrying(from: &Path, to: &Path) -> std::io::Result<()> {
    const WAITS: [u64; 6] = [100, 250, 500, 1000, 2000, 4000];
    let mut i = 0;
    loop {
        match tokio::fs::rename(from, to).await {
            Err(e) if i < WAITS.len() && locked(&e) => {
                tokio::time::sleep(Duration::from_millis(WAITS[i])).await;
                i += 1;
            }
            r => return r,
        }
    }
}

fn os_code(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => "EPERM".into(),
        std::io::ErrorKind::ResourceBusy => "EBUSY".into(),
        _ => e.to_string(),
    }
}

/// Repacks often wrap everything in one folder; lift its contents up so the game isn't nested
/// twice. It's only tidying, so when Windows keeps the folder locked the game stays nested (and
/// still works) rather than failing the install. Answers a warning when that happens.
pub async fn hoist_single_folder(game_dir: &Path) -> Result<Option<String>> {
    let entries: Vec<_> = std::fs::read_dir(game_dir)?
        .flatten()
        .filter(|e| !is_manifest(&e.file_name().to_string_lossy()))
        .collect();
    if entries.len() != 1 || !entries[0].file_type()?.is_dir() {
        return Ok(None);
    }
    let name = entries[0].file_name().to_string_lossy().into_owned();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let wrapper = game_dir.join(format!(".gm-hoist-{stamp}"));
    if let Err(e) = rename_retrying(&game_dir.join(&name), &wrapper).await {
        return Ok(Some(format!(
            "Left the files inside \"{name}\" because Windows kept the folder locked ({}). The game works from there.",
            os_code(&e)
        )));
    }
    let mut moved: Vec<std::ffi::OsString> = Vec::new();
    let mut failure = None;
    for child in std::fs::read_dir(&wrapper)?.flatten() {
        let n = child.file_name();
        if let Err(e) = rename_retrying(&wrapper.join(&n), &game_dir.join(&n)).await {
            failure = Some(e);
            break;
        }
        moved.push(n);
    }
    if let Some(e) = failure {
        // Put back what was already lifted, so the files aren't split across two folders.
        for n in &moved {
            let _ = rename_retrying(&game_dir.join(n), &wrapper.join(n)).await;
        }
        let _ = rename_retrying(&wrapper, &game_dir.join(&name)).await;
        return Ok(Some(format!(
            "Left the files inside \"{name}\" because Windows kept a file locked ({}). The game works from there.",
            os_code(&e)
        )));
    }
    let _ = std::fs::remove_dir_all(&wrapper);
    Ok(None)
}

/// Downloads a game, unpacks its archives (removing them unless kept), lifts a lone wrapper
/// folder, and records the install. Answers the game's folder.
pub async fn install_game(client: &Client, game_id: &str, opts: &InstallOptions) -> Result<PathBuf> {
    let game = client.game(game_id).await?;
    if let Some(empty) = game.files.iter().find(|f| f.archive.is_some() && f.size == 0) {
        return Err(Error::failed(format!(
            "{} is empty (0 bytes) on the server, so there's nothing to unpack. Delete it from the library and download it again.",
            empty.path
        )));
    }
    // Find 7-Zip before spending hours downloading.
    let seven = if game.summary.packed {
        find_seven_zip(&opts.seven_zip_path)?
    } else {
        None
    };
    if game.summary.packed && seven.is_none() {
        return Err(Error::failed(
            "This game is packed but 7-Zip was not found. Install 7-Zip or set sevenZipPath.",
        ));
    }
    if game
        .files
        .iter()
        .any(|f| f.archive == Some(lootden_shared::ArchiveKind::Rar))
        && seven.as_ref().is_some_and(|s| !s.supports_rar)
    {
        return Err(Error::failed(
            "This game contains RAR archives, which need a full 7-Zip install (only the bundled 7za was found).",
        ));
    }

    let game_dir = opts.install_dir.join(safe_folder_name(&game.summary.title));
    std::fs::create_dir_all(&game_dir)?;
    opts.emit(InstallEvent::Start {
        game: Box::new(game.clone()),
        game_dir: game_dir.clone(),
    });

    // Downloading packed games temporarily needs room for the archive and the unpacked files.
    if let Ok(free) = fs4::available_space(&game_dir) {
        let need = game.summary.size_bytes;
        if free < need {
            return Err(Error::failed(format!(
                "Not enough space in {}: need {need} bytes, {free} free",
                opts.install_dir.display()
            )));
        }
        if game.summary.packed && free < need.saturating_mul(2) {
            opts.emit(InstallEvent::Warning {
                message: "Free space may run out while unpacking (archive and files exist side by side for a while)."
                    .into(),
            });
        }
    }

    let count = game.files.len();
    for file in &game.files {
        let dest = local_path(&game_dir, &file.path)?;
        let fetched = download_file(
            &Download {
                client,
                url: client.file_url(&game.summary.id, file.index),
                dest: &dest,
                expected_size: file.size,
                signal: opts.signal.as_ref(),
                limiter: opts.limiter.as_ref(),
            },
            &mut |received, total| {
                opts.emit(InstallEvent::Download {
                    file: file.path.clone(),
                    index: file.index,
                    count,
                    received,
                    total,
                })
            },
        )
        .await?;
        opts.emit(InstallEvent::Downloaded {
            file: file.path.clone(),
            skipped: !fetched,
        });
    }

    let archives: Vec<&str> = game
        .files
        .iter()
        .filter(|f| f.archive.is_some())
        .map(|f| f.path.as_str())
        .collect();
    for set in group_archive_sets(&archives) {
        if let Some(s) = &opts.signal {
            s.check()?;
        }
        let first = local_path(&game_dir, &set.first)?;
        opts.emit(InstallEvent::Extract {
            archive: set.first.clone(),
        });
        let out = first.parent().unwrap_or(&game_dir).to_path_buf();
        let seven = seven
            .as_ref()
            .ok_or_else(|| Error::failed("7-Zip is needed to unpack this game"))?;
        extract_archive(seven, set.kind, &first, &out, opts.signal.as_ref()).await?;
        if !opts.keep_archives {
            // Only reached when 7-Zip reported success, so a failed unpack never loses the download.
            for v in &set.volumes {
                remove_if_there(&local_path(&game_dir, v)?)?;
            }
            opts.emit(InstallEvent::Removed {
                files: set.volumes.clone(),
            });
        }
    }
    if !archives.is_empty()
        && !opts.keep_archives
        && opts.hoist
        && let Some(message) = hoist_single_folder(&game_dir).await?
    {
        opts.emit(InstallEvent::Warning { message });
    }

    finish_install(client, &game, &game_dir, opts).await?;
    opts.emit(InstallEvent::Done {
        game_dir: game_dir.clone(),
    });
    Ok(game_dir)
}

/// The last steps of any install (from the server or another PC): the manifest, the file list
/// for Verify, and telling the server.
pub async fn finish_install(client: &Client, game: &GameDetail, game_dir: &Path, opts: &InstallOptions) -> Result<()> {
    let g = &game.summary;
    // An installer inside an archive only shows once it's unpacked, so check the files we ended
    // up with too. An admin's "ready to play" stands, whatever the files look like.
    let needs_setup = if g.platform != "pc" {
        None
    } else if g.needs_setup.is_some() {
        g.needs_setup
    } else if game.package_overrides.setup == Some(SetupOverride::None) {
        None
    } else {
        detect_setup(game_dir)
    };
    // The list Verify files checks against later. Not for scratch downloads.
    if opts.report
        && let Err(e) = record_files(game_dir)
    {
        opts.emit(InstallEvent::Warning {
            message: format!("Couldn't record the game's files for Verify: {e}"),
        });
    }
    remove_if_there(&game_dir.join(LEGACY_MANIFEST_NAME))?;
    let device = opts.device.clone().unwrap_or_else(hostname);
    let version = g
        .version
        .clone()
        .or_else(|| version_from_name(&g.title))
        .or_else(|| version_from_name(&g.source));
    let now = now_iso();
    let manifest = json!({
        "gameId": g.id,
        "title": g.title,
        "source": g.source,
        "platform": g.platform,
        "needsSetup": needs_setup,
        "version": version,
        "versionSetBy": { "how": "install", "device": device, "at": now },
        "serverModifiedAt": g.modified_at,
        "installedAt": now,
    });
    std::fs::write(game_dir.join(MANIFEST_NAME), pretty_json(&manifest))?;
    // PS3 licences (.rap) come with the emulation workstream's licences port.
    if opts.report {
        client
            .report_activity(&Activity {
                game_id: g.id.clone(),
                device,
                event: "installed".into(),
                install_path: Some(game_dir.to_string_lossy().into_owned()),
                seconds: None,
                ended_at: None,
                moved: false,
            })
            .await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_paths_that_leave_the_game_folder() {
        let d = Path::new("games");
        assert!(local_path(d, "bin/game.exe").is_ok());
        for bad in ["../x", "a/../../x", "/etc/passwd", "C:/Windows", "a//b", ""] {
            assert!(local_path(d, bad).is_err(), "{bad}");
        }
    }
}
