//! Sends Prowlarr results to the download clients, follows them, and copies or moves finished
//! downloads into the games folder: port of connectors/manager.ts. Tables `downloads` and
//! `folder_imports` are the TS server's.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use super::clients::{ActiveDownload, Client, Deluge, Prowlarr, QBittorrent, Sabnzbd, Transmission};
use super::settings::{self, ConnectorSettings, PathMapping, TidyOptions};
use super::tidy::{self, ImportProgress, find_innoextract, find_seven_zip, incomplete_download, tidy_download};
use super::torrent::{Judged, SearchResult, judge_release, resolve_torrent};
use crate::scanner::{iso_time, now};
use crate::{AppError, AppState};

/// Imports from the downloads folder get ids above this; downloads LootDen sent use their row id.
const FOLDER_ID_BASE: u64 = 1_000_000_000;
/// How long a SABnzbd job may be missing from SABnzbd before we call it gone.
const STALE: Duration = Duration::from_secs(30 * 60);

/// Maps a client-side path (e.g. /data/torrents/games/X) to this server's view of it.
pub fn map_path(p: &str, mappings: &[PathMapping]) -> String {
    let norm = p.replace('\\', "/");
    let mut sorted: Vec<&PathMapping> = mappings.iter().collect();
    sorted.sort_by_key(|m| std::cmp::Reverse(m.from.len()));
    let hit = sorted.into_iter().find(|m| {
        let from = m.from.trim_end_matches('/');
        norm == m.from || norm.starts_with(&format!("{from}/"))
    });
    match hit {
        Some(m) => {
            let rest = &norm[m.from.trim_end_matches('/').len()..];
            posix_join(&m.to, rest)
        }
        None => norm,
    }
}

/// `path.posix.join(a, b)`: one slash between, `.`/`..` folded.
fn posix_join(a: &str, b: &str) -> String {
    let joined = format!("{a}/{b}");
    let abs = joined.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for p in joined.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            x => parts.push(x),
        }
    }
    let s = parts.join("/");
    if abs { format!("/{s}") } else { s }
}

/// The same id every time for one folder entry, so a retry finds an earlier try's staging copy.
pub fn folder_import_id(name: &str) -> u64 {
    let mut h: u32 = 0x811c_9dc5;
    for b in name.as_bytes() {
        h = (h ^ u32::from(*b)).wrapping_mul(0x0100_0193);
    }
    FOLDER_ID_BASE + u64::from(h) % FOLDER_ID_BASE
}

fn ms_of(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Milliseconds since 1970 for "2026-12-19T15:49:58.123Z" (what `now()` writes); None if not that.
pub fn parse_iso_ms(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (
        num(0..4)?,
        num(5..7)?,
        num(8..10)?,
        num(11..13)?,
        num(14..16)?,
        num(17..19)?,
    );
    let ms = if b.get(19) == Some(&b'.') {
        num(20..23).unwrap_or(0)
    } else {
        0
    };
    // Days from civil (Howard Hinnant).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let total = ((days * 86_400 + h * 3600 + mi * 60 + se) * 1000) + ms;
    u64::try_from(total).ok()
}

/// Total size and newest change time (ms) of a file or folder.
pub fn folder_size(p: &Path) -> (u64, u64) {
    fn go(p: &Path, depth: u32) -> (u64, u64) {
        let Ok(m) = std::fs::metadata(p) else { return (0, 0) };
        let modified = m.modified().map(ms_of).unwrap_or(0);
        if !m.is_dir() || depth > 32 {
            return (m.len(), modified);
        }
        let mut size = 0;
        let mut newest = modified;
        for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
            let (s, t) = go(&e.path(), depth + 1);
            size += s;
            newest = newest.max(t);
        }
        (size, newest)
    }
    go(p, 0)
}

fn format_bytes(n: f64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let (mut n, mut i) = (n, 0);
    while n >= 1024.0 && i < units.len() - 1 {
        n /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n:.0} {}", units[i])
    } else {
        format!("{n:.1} {}", units[i])
    }
}

/// A file or folder name that is safe on every system.
fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if "<>:\"/\\|?*".contains(c) || (c as u32) < 0x20 {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_end_matches(['.', ' ']).to_string();
    if trimmed.is_empty() { "download".into() } else { trimmed }
}

/// File operations, swappable in tests to act like separate mounts or a busy share.
pub trait FsOps: Send + Sync {
    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()>;
    /// Recursive, forced delete with a few retries.
    fn rm(&self, p: &Path) -> std::io::Result<()>;
}

pub struct RealFs;

impl FsOps for RealFs {
    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::rename(from, to)
    }

    fn rm(&self, p: &Path) -> std::io::Result<()> {
        tidy::remove_retry(p)
    }
}

/// One download LootDen sent, as the API shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadRecord {
    pub id: i64,
    pub client: String,
    pub external_id: Option<String>,
    pub name: String,
    pub added_at: String,
    pub status: String,
    pub imported_path: Option<String>,
    pub imported_at: Option<String>,
    pub error: Option<String>,
    pub platform: Option<String>,
    pub progress: Option<ImportProgress>,
    pub live: Option<ActiveDownload>,
}

#[derive(Debug, Clone)]
struct Row {
    id: i64,
    client: String,
    external_id: Option<String>,
    name: String,
    added_at: String,
    status: String,
    imported_path: Option<String>,
    imported_at: Option<String>,
    error: Option<String>,
    platform: Option<String>,
}

fn row_of(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get("id")?,
        client: r.get("client")?,
        external_id: r.get("external_id")?,
        name: r.get("name")?,
        added_at: r.get("added_at")?,
        status: r.get("status")?,
        imported_path: r.get("imported_path")?,
        imported_at: r.get("imported_at")?,
        error: r.get("error")?,
        platform: r.get("platform")?,
    })
}

/// An entry of the downloads folder.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderItem {
    pub name: String,
    pub size_bytes: u64,
    pub modified_at: String,
    pub settling: bool,
    pub incomplete: Option<String>,
    pub status: String,
    pub target: Option<String>,
    pub error: Option<String>,
    pub progress: Option<ImportProgress>,
}

/// Imports in flight and the file operations, shared by every request.
pub struct DownloadManager {
    progress: Arc<Mutex<HashMap<String, ImportProgress>>>,
    active_staging: Arc<Mutex<HashSet<PathBuf>>>,
    reconciling: tokio::sync::Mutex<()>,
    fs: RwLock<Arc<dyn FsOps>>,
}

impl Default for DownloadManager {
    fn default() -> Self {
        Self {
            progress: Default::default(),
            active_staging: Default::default(),
            reconciling: tokio::sync::Mutex::new(()),
            fs: RwLock::new(Arc::new(RealFs)),
        }
    }
}

impl DownloadManager {
    /// Tests: act like separate mounts or a busy share.
    pub fn set_fs(&self, fs: Arc<dyn FsOps>) {
        *self.fs.write().unwrap_or_else(|e| e.into_inner()) = fs;
    }

    fn fs(&self) -> Arc<dyn FsOps> {
        self.fs.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn progress_of(&self, key: &str) -> Option<ImportProgress> {
        self.progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
    }
}

/// Everything a blocking import needs.
#[derive(Clone)]
struct ImportCtx {
    games_dir: PathBuf,
    folder: String,
    fs: Arc<dyn FsOps>,
    active: Arc<Mutex<HashSet<PathBuf>>>,
    progress: Arc<Mutex<HashMap<String, ImportProgress>>>,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Copies a file or folder, reporting bytes as they go. Symlinks inside are skipped, never copied.
fn copy_tree(source: &Path, target: &Path, on_bytes: &mut dyn FnMut(u64), top: bool) -> std::io::Result<()> {
    let m = if top {
        std::fs::metadata(source)?
    } else {
        std::fs::symlink_metadata(source)?
    };
    if m.is_dir() {
        std::fs::create_dir_all(target)?;
        let mut entries: Vec<_> = std::fs::read_dir(source)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            copy_tree(&e.path(), &target.join(e.file_name()), on_bytes, false)?;
        }
    } else if m.is_file() {
        use std::io::{Read, Write};
        let mut from = std::fs::File::open(source)?;
        let mut to = std::fs::OpenOptions::new().write(true).create_new(true).open(target)?;
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = from.read(&mut buf)?;
            if n == 0 {
                break;
            }
            to.write_all(&buf[..n])?;
            on_bytes(n as u64);
        }
        drop(to);
        if let Ok(t) = m.modified() {
            let _ = std::fs::File::options()
                .write(true)
                .open(target)
                .and_then(|f| f.set_modified(t));
        }
    }
    Ok(())
}

impl ImportCtx {
    fn report(&self, key: &str) -> impl Fn(ImportProgress) + Send + Sync + use<> {
        let (map, key) = (self.progress.clone(), key.to_string());
        move |p| {
            map.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone(), p);
        }
    }

    /// Deletes what was moved out of the downloads folder; failing here doesn't fail the import.
    fn remove_source(&self, source: &Path) {
        if let Err(e) = self.fs.rm(source) {
            tracing::warn!(
                "Imported, but couldn't remove the original {} from the downloads folder; delete what's left of it by hand: {e}",
                source.display()
            );
        }
    }

    /// Moves or copies one file or folder to target, through a temporary name so half-copied
    /// games never show up.
    fn place(
        &self,
        source: &Path,
        target: &Path,
        mode: &str,
        report: &dyn Fn(ImportProgress),
    ) -> Result<PathBuf, String> {
        if target.exists() {
            return Err(format!("{} already exists in the games folder", tidy_name_of(target)));
        }
        if mode == "move" {
            match self.fs.rename(source, target) {
                Ok(()) => return Ok(target.into()),
                Err(e)
                    if e.kind() == std::io::ErrorKind::CrossesDevices
                        || e.raw_os_error() == Some(17)
                        || e.raw_os_error() == Some(18) => {}
                Err(e) => return Err(err(e)),
            }
        }
        let temp = PathBuf::from(format!("{}.importing", target.display()));
        let _ = self.fs.rm(&temp);
        let (size, _) = folder_size(source);
        let mut copied = 0u64;
        report(ImportProgress {
            stage: "copying",
            percent: Some(0),
        });
        let r = copy_tree(
            source,
            &temp,
            &mut |n| {
                copied += n;
                let pct = (copied * 100).checked_div(size).map(|p| p.min(100) as u32);
                report(ImportProgress {
                    stage: "copying",
                    percent: pct,
                });
            },
            true,
        );
        if let Err(e) = r {
            let _ = self.fs.rm(&temp);
            return Err(err(e));
        }
        self.fs.rename(&temp, target).map_err(err)?;
        if mode == "move" {
            self.remove_source(source);
        }
        Ok(target.into())
    }

    // The TS signature, one argument per thing an import needs.
    #[allow(clippy::too_many_arguments)]
    fn import_with_progress(
        &self,
        source: &Path,
        mode: &str,
        release: &str,
        tidy_opts: &TidyOptions,
        id: u64,
        platform: Option<&str>,
        report: &(dyn Fn(ImportProgress) + Send + Sync),
    ) -> Result<PathBuf, String> {
        // Emulated games go to their system's folder as plain files.
        let target_dir = match platform {
            Some(p) => self.games_dir.join("Emulation").join(p),
            None => self.games_dir.clone(),
        };
        // Work on a private copy in the games folder (hidden from scans), so seeding torrents stay intact.
        let staging = self.games_dir.join(format!(".import-{id}"));
        let has_data = folder_size(source).0 > 0;
        let resume = staging.is_dir() && !has_data;
        let meta = std::fs::metadata(source).ok();
        if meta.is_none() && !resume {
            let more = if self.folder.is_empty() {
                String::new()
            } else {
                format!(" or in the downloads folder ({})", self.folder)
            };
            return Err(format!(
                "Finished download not found at {}{more}; check the path mappings",
                source.display()
            ));
        }
        if !resume && let Some(why) = incomplete_download(source) {
            return Err(format!(
                "The download isn't complete: {why}. Nothing was added to the library; let it finish (or download the missing parts) and import it again"
            ));
        }
        let mut tidy_opts = tidy_opts.clone();
        if platform.is_some() {
            std::fs::create_dir_all(&target_dir).map_err(err)?;
            tidy_opts.repack = "folder".into();
        }
        let tidy_on = tidy_opts.strip_junk || tidy_opts.extract || tidy_opts.repack == "zip";
        let lone_rom = platform.is_some()
            && meta.as_ref().is_some_and(|m| m.is_file())
            && !["zip", "7z", "rar"]
                .iter()
                .any(|e| source.to_string_lossy().to_lowercase().ends_with(&format!(".{e}")));
        // A lone ROM or disc image needs no tidying; it sits next to the system's other games.
        if !resume && (!tidy_on || lone_rom) {
            let name = sanitize(&tidy_name_of(source));
            return self.place(source, &target_dir.join(name), mode, report);
        }
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(staging.clone());
        let out = (|| {
            if resume {
                tracing::info!(
                    "Resuming an import of {release} from the copy an earlier try left in {}",
                    staging.display()
                );
                if meta.is_some() {
                    self.remove_source(source);
                }
            } else {
                let _ = self.fs.rm(&staging);
                if meta.as_ref().is_some_and(|m| m.is_dir()) {
                    self.place(source, &staging, mode, report)?;
                } else {
                    std::fs::create_dir_all(&staging).map_err(err)?;
                    self.place(source, &staging.join(tidy_name_of(source)), mode, report)?;
                }
            }
            let seven = find_seven_zip();
            let inno = if platform.is_some() { None } else { find_innoextract() };
            let name = if release.is_empty() {
                tidy_name_of(source)
            } else {
                release.to_string()
            };
            match tidy_download(
                &staging,
                &name,
                &target_dir,
                &tidy_opts,
                seven.as_ref(),
                report,
                inno.as_deref(),
            ) {
                Ok(t) => {
                    tracing::info!(
                        "Tidied download {release}: removed {:?}, extracted {:?}, warnings {:?}",
                        t.removed,
                        t.extracted,
                        t.warnings
                    );
                    Ok(t.target)
                }
                Err(e) => {
                    let _ = self.fs.rm(&PathBuf::from(format!("{}.installed", staging.display())));
                    // Copied: the original is still there, so staging can go. Moved: staging holds
                    // the only copy, so it stays for the next try.
                    if mode == "copy" {
                        let _ = self.fs.rm(&staging);
                    } else {
                        tracing::warn!(
                            "Import of {release} failed after moving; the files are kept in {} for the next try",
                            staging.display()
                        );
                    }
                    Err(e)
                }
            }
        })();
        self.active.lock().unwrap_or_else(|e| e.into_inner()).remove(&staging);
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn import_path(
        &self,
        source: &Path,
        mode: &str,
        release: &str,
        tidy_opts: &TidyOptions,
        id: u64,
        platform: Option<&str>,
        key: &str,
    ) -> Result<PathBuf, String> {
        let report = self.report(key);
        let r = self.import_with_progress(source, mode, release, tidy_opts, id, platform, &report);
        self.progress.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
        r
    }

    /// Finds the staging folder an older failed move left behind (random id) and renames it to
    /// this entry's staging name, when exactly one fits.
    fn adopt_legacy_staging(&self, source: &Path, id: u64, failed_at: &str) {
        let staging = self.games_dir.join(format!(".import-{id}"));
        if staging.exists() || folder_size(source).0 > 0 {
            return;
        }
        let Some(failed) = parse_iso_ms(failed_at) else { return };
        let mut candidates = Vec::new();
        for e in std::fs::read_dir(&self.games_dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(n) = name.strip_prefix(".import-").and_then(|n| n.parse::<u64>().ok()) else {
                continue;
            };
            if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) || n < FOLDER_ID_BASE || n == id {
                continue;
            }
            let full = e.path();
            if self.active.lock().unwrap_or_else(|e| e.into_inner()).contains(&full) {
                continue;
            }
            let Ok(m) = std::fs::metadata(&full) else { continue };
            let changed = m
                .modified()
                .map(ms_of)
                .unwrap_or(0)
                .max(m.created().map(ms_of).unwrap_or(0));
            if changed <= failed + 5 * 60_000 && changed + 6 * 3_600_000 >= failed && folder_size(&full).0 > 0 {
                candidates.push(full);
            }
        }
        if candidates.len() != 1 {
            if candidates.len() > 1 {
                tracing::warn!(
                    "Several leftover imports could belong to {}; not guessing",
                    source.display()
                );
            }
            return;
        }
        if self.fs.rename(&candidates[0], &staging).is_ok() {
            tracing::info!(
                "Found the files of an earlier failed import of {} in {}",
                source.display(),
                candidates[0].display()
            );
        }
    }
}

fn tidy_name_of(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The clients in the TS order.
fn clients(s: &ConnectorSettings, f: &Arc<dyn crate::metadata::http::Fetch>) -> Vec<Client> {
    vec![
        Client::QBittorrent(QBittorrent::new(s.qbittorrent.clone(), f.clone())),
        Client::Transmission(Transmission::new(s.transmission.clone(), f.clone())),
        Client::Deluge(Deluge::new(s.deluge.clone(), f.clone())),
        Client::Sabnzbd(Sabnzbd::new(s.sabnzbd.clone(), f.clone())),
    ]
}

fn client_named(
    s: &ConnectorSettings,
    f: &Arc<dyn crate::metadata::http::Fetch>,
    name: &str,
) -> Result<Client, String> {
    clients(s, f)
        .into_iter()
        .find(|c| c.name() == name && c.configured())
        .ok_or_else(|| format!("{name} is not set up"))
}

fn torrent_client(s: &ConnectorSettings, f: &Arc<dyn crate::metadata::http::Fetch>) -> Result<Client, String> {
    let name = s.torrent_client.as_str();
    clients(s, f)
        .into_iter()
        .find(|c| c.name() == name && c.configured())
        .ok_or_else(|| {
            let label = match name {
                "qbittorrent" => "qBittorrent",
                "transmission" => "Transmission",
                _ => "Deluge",
            };
            format!("{label} is not set up; add it under Settings, Download clients")
        })
}

/// Finds the client's entry for one of our rows: by id or our tag, or SABnzbd by job name.
fn find_live<'a>(r: &Row, live: &'a [ActiveDownload]) -> Option<&'a ActiveDownload> {
    if let Some(ext) = &r.external_id {
        let id = ext.to_lowercase();
        if let Some(d) = live.iter().find(|d| {
            d.client == r.client
                && (d.id.to_lowercase() == id
                    || d.tags
                        .as_deref()
                        .unwrap_or("")
                        .split(',')
                        .map(str::trim)
                        .any(|t| t == ext))
        }) {
            return Some(d);
        }
        return None;
    }
    if r.client != "sabnzbd" {
        return None;
    }
    let name = r.name.trim().to_lowercase();
    live.iter()
        .find(|d| d.client == "sabnzbd" && d.name.trim().to_lowercase() == name)
}

/// Releases with how the rules judged them; the best allowed one is marked.
#[derive(Debug, Clone, Serialize)]
pub struct Judgement {
    #[serde(flatten)]
    pub result: SearchResult,
    #[serde(flatten)]
    pub judged: Judged,
    pub best: bool,
}

/// `searchQuery`: "Halo: Campaign Evolved (2026)" -> "Halo Campaign Evolved".
pub fn search_query(title: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in title.chars() {
        match c {
            '(' | '[' | '{' => {
                depth += 1;
                out.push(' ');
            }
            ')' | ']' | '}' if depth > 0 => {
                depth -= 1;
                out.push(' ');
            }
            _ if depth > 0 => {}
            ':' | '™' | '®' | '©' => out.push(' '),
            c => out.push(c),
        }
    }
    let q = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if q.is_empty() { title.trim().to_string() } else { q }
}

impl AppState {
    async fn connector_settings(&self) -> Result<ConnectorSettings, AppError> {
        self.with_db(|c, _| Ok(settings::load(c)?)).await
    }

    fn import_ctx(&self, s: &ConnectorSettings) -> ImportCtx {
        ImportCtx {
            games_dir: self.library.games_dir().to_path_buf(),
            folder: s.import.folder.clone(),
            fs: self.downloads.fs(),
            active: self.downloads.active_staging.clone(),
            progress: self.downloads.progress.clone(),
        }
    }

    /// A download the server fetched itself (the Download Manager): moved in and tidied like a
    /// finished torrent, then the library rescans. `key` names its progress (see
    /// [`AppState::import_progress`]). TS `importDownloaded`.
    pub async fn import_downloaded(
        &self,
        source: PathBuf,
        name: String,
        platform: Option<String>,
        id: u64,
        key: String,
    ) -> Result<PathBuf, String> {
        let s = self.connector_settings().await.map_err(|e| e.message())?;
        let ctx = self.import_ctx(&s);
        let tidy = s.import.tidy.clone();
        let name_for_scan = name.clone();
        let target = tokio::task::spawn_blocking(move || {
            ctx.import_path(&source, "move", &name, &tidy, id, platform.as_deref(), &key)
        })
        .await
        .map_err(err)??;
        let Some(target) = self.after_import(&target, &name_for_scan).await? else {
            return Err("Held for review: the virus scan flagged it (see Downloads, Held for review)".into());
        };
        self.rescan().await.map_err(|e| e.message())?;
        Ok(target)
    }

    /// How far an import under this key has got.
    pub fn import_progress(&self, key: &str) -> Option<ImportProgress> {
        self.downloads.progress_of(key)
    }

    pub async fn connector_test(&self, which: &str) -> Result<String, String> {
        let s = self.connector_settings().await.map_err(|e| format!("{e:?}"))?;
        let f = self.metadata.fetch.clone();
        if which == "prowlarr" {
            return Prowlarr::new(s.prowlarr, f).test().await;
        }
        client_named(&s, &f, which)?.test().await
    }

    /// Prowlarr results, each judged by the release rules.
    pub async fn download_search(&self, q: &str) -> Result<Vec<Judgement>, String> {
        self.download_search_for(q, None).await
    }

    /// Like [`Self::download_search`]; with `wanted`, a release must also be that game
    /// ("Hades" doesn't take "Hades II"), as the wanted list searches.
    pub async fn download_search_for(&self, q: &str, wanted: Option<&str>) -> Result<Vec<Judgement>, String> {
        let s = self.connector_settings().await.map_err(|e| format!("{e:?}"))?;
        let p = Prowlarr::new(s.prowlarr.clone(), self.metadata.fetch.clone());
        if !p.configured() {
            return Err("Prowlarr is not set up".into());
        }
        let results = p.search(&search_query(q)).await?;
        let judged: Vec<(SearchResult, Judged)> = results
            .into_iter()
            .map(|r| {
                let mut j = judge_release(&r, &s.rules);
                if let Some(w) = wanted
                    && j.allowed
                    && crate::titles::title_key(&crate::titles::clean_title(&r.title).0)
                        != crate::titles::title_key(&crate::titles::clean_title(w).0)
                {
                    j = Judged {
                        allowed: false,
                        reason: Some(format!("Not \"{w}\"")),
                        score: 0.0,
                    };
                }
                (r, j)
            })
            .collect();
        // The first of the best scores, as a stable sort keeps it.
        let mut best: Option<usize> = None;
        for (i, (_, j)) in judged.iter().enumerate() {
            if j.allowed && best.is_none_or(|b| j.score > judged[b].1.score) {
                best = Some(i);
            }
        }
        Ok(judged
            .into_iter()
            .enumerate()
            .map(|(i, (result, judged))| Judgement {
                result,
                judged,
                best: Some(i) == best,
            })
            .collect())
    }

    /// Whether a torrent client is set up (release sources only offer magnets then).
    pub async fn torrent_client_ready(&self) -> bool {
        let Ok(s) = self.connector_settings().await else {
            return false;
        };
        torrent_client(&s, &self.metadata.fetch).is_ok()
    }

    /// Sends a link to the matching client and starts tracking it.
    pub async fn download_grab(
        &self,
        url: &str,
        title: &str,
        protocol: &str,
        platform: Option<&str>,
        user: Option<i64>,
    ) -> Result<DownloadRecord, String> {
        let s = self.connector_settings().await.map_err(|e| format!("{e:?}"))?;
        let f = self.metadata.fetch.clone();
        let client = if protocol == "usenet" {
            client_named(&s, &f, "sabnzbd")?
        } else {
            torrent_client(&s, &f)?
        };
        let platform = platform
            .filter(|p| !p.is_empty() && *p != "pc")
            .map(lootden_shared::platforms::platform_for);
        let (name, url_s, title_s, plat) = (client.name(), url.to_string(), title.to_string(), platform.clone());
        let id = self
            .with_db(move |c, _| {
                c.execute(
                    "INSERT INTO downloads (client, name, source_url, added_by, added_at, platform) VALUES (?, ?, ?, ?, ?, ?)",
                    params![name, title_s, url_s, user, now(), plat],
                )?;
                Ok(c.last_insert_rowid())
            })
            .await
            .map_err(|e| format!("{e:?}"))?;
        let verify = Duration::from_millis(self.config.torrent_verify_ms);
        let added: Result<Option<String>, String> = async {
            if protocol == "torrent" {
                let payload = resolve_torrent(url, f.as_ref()).await?;
                Ok(Some(client.add_torrent(&payload, &format!("gm-{id}"), verify).await?))
            } else {
                match &client {
                    Client::Sabnzbd(sab) => sab.add(url, Some(title)).await,
                    _ => Err("Not a usenet client".into()),
                }
            }
        }
        .await;
        match added {
            Ok(ext) => {
                self.with_db(move |c, _| {
                    Ok(c.execute("UPDATE downloads SET external_id = ? WHERE id = ?", params![ext, id])?)
                })
                .await
                .map_err(|e| format!("{e:?}"))?;
            }
            Err(e) => {
                let msg = e.clone();
                let _ = self
                    .with_db(move |c, _| {
                        Ok(c.execute(
                            "UPDATE downloads SET status = 'failed', error = ? WHERE id = ?",
                            params![msg, id],
                        )?)
                    })
                    .await;
                return Err(e);
            }
        }
        self.download_get(id).await.ok_or_else(|| "The download is gone".into())
    }

    pub async fn download_get(&self, id: i64) -> Option<DownloadRecord> {
        let row = self
            .with_db(move |c, _| {
                Ok(c.query_row("SELECT * FROM downloads WHERE id = ?", [id], row_of)
                    .optional()?)
            })
            .await
            .ok()
            .flatten()?;
        Some(self.record(row, None))
    }

    fn record(&self, r: Row, live: Option<ActiveDownload>) -> DownloadRecord {
        DownloadRecord {
            progress: self.downloads.progress_of(&r.id.to_string()),
            id: r.id,
            client: r.client,
            external_id: r.external_id,
            name: r.name,
            added_at: r.added_at,
            status: r.status,
            imported_path: r.imported_path,
            imported_at: r.imported_at,
            error: r.error,
            platform: r.platform,
            live,
        }
    }

    async fn rows(&self) -> Result<Vec<Row>, AppError> {
        self.with_db(|c, _| {
            Ok(
                c.prepare("SELECT * FROM downloads WHERE status != 'removed' ORDER BY id DESC LIMIT 200")?
                    .query_map([], row_of)?
                    .collect::<rusqlite::Result<_>>()?,
            )
        })
        .await
    }

    /// Everything the configured clients report, and which of them answered.
    async fn live_all(&self, s: &ConnectorSettings) -> (Vec<ActiveDownload>, HashSet<&'static str>) {
        let mut out = Vec::new();
        let mut read = HashSet::new();
        for c in clients(s, &self.metadata.fetch).into_iter().filter(Client::configured) {
            match c.list().await {
                Ok(l) => {
                    out.extend(l);
                    read.insert(c.name());
                }
                Err(e) => tracing::warn!("Could not read download client {}: {e}", c.name()),
            }
        }
        (out, read)
    }

    /// Our downloads with live progress, plus anything else in the clients' game category.
    pub async fn download_list(&self) -> Result<serde_json::Value, AppError> {
        let s = self.connector_settings().await?;
        let (live, _) = self.live_all(&s).await;
        let mut used = HashSet::new();
        let downloads: Vec<DownloadRecord> = self
            .rows()
            .await?
            .into_iter()
            .map(|r| {
                let l = find_live(&r, &live);
                if let Some(l) = l {
                    used.insert((l.client, l.id.clone()));
                }
                let l = l.cloned();
                self.record(r, l)
            })
            .collect();
        let other: Vec<&ActiveDownload> = live
            .iter()
            .filter(|l| !used.contains(&(l.client, l.id.clone())) && !l.outside_category)
            .collect();
        Ok(serde_json::json!({ "downloads": downloads, "other": other }))
    }

    pub async fn download_control(&self, id: i64, action: &str, delete_files: bool) -> Result<(), String> {
        let row = self
            .with_db(move |c, _| {
                Ok(c.query_row("SELECT * FROM downloads WHERE id = ?", [id], row_of)
                    .optional()?)
            })
            .await
            .map_err(|e| format!("{e:?}"))?
            .ok_or("No such download")?;
        let s = self.connector_settings().await.map_err(|e| format!("{e:?}"))?;
        let (live, _) = self.live_all(&s).await;
        let l = find_live(&row, &live).cloned();
        let client = client_named(&s, &self.metadata.fetch, &row.client)?;
        if action == "remove" {
            if let Some(l) = &l {
                client.remove(&l.id, delete_files).await?;
            }
            self.with_db(move |c, _| Ok(c.execute("UPDATE downloads SET status = 'removed' WHERE id = ?", [id])?))
                .await
                .map_err(|e| format!("{e:?}"))?;
            return Ok(());
        }
        let l = l.ok_or("The download client no longer has this download")?;
        if action == "pause" {
            client.pause(&l.id).await
        } else {
            client.resume(&l.id).await
        }
    }

    // ---- The downloads folder ----------------------------------------------------------

    /// Entries in the downloads folder, with whether each was imported. Newest first.
    pub async fn folder_items(&self) -> Result<Vec<FolderItem>, String> {
        let s = self.connector_settings().await.map_err(|e| format!("{e:?}"))?;
        if s.import.folder.is_empty() {
            return Ok(Vec::new());
        }
        let done: HashMap<String, (String, Option<String>, Option<String>)> = self
            .with_db(|c, _| {
                Ok(c.prepare("SELECT name, status, target, error FROM folder_imports")?
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))?
                    .collect::<rusqlite::Result<_>>()?)
            })
            .await
            .map_err(|e| format!("{e:?}"))?;
        let dir = PathBuf::from(&s.import.folder);
        let mut items = tokio::task::spawn_blocking(move || -> Result<Vec<FolderItem>, String> {
            let entries = std::fs::read_dir(&dir)
                .map_err(|e| format!("Can't read the downloads folder {}: {e}", dir.display()))?;
            static SKIP: std::sync::LazyLock<fancy_regex::Regex> = std::sync::LazyLock::new(|| {
                fancy_regex::Regex::new(r"(?i)\.(part|!qb|crdownload|tmp)$|^(_unpack|_failed|incomplete)").unwrap()
            });
            let mut out = Vec::new();
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || SKIP.is_match(&name).unwrap_or(false) {
                    continue;
                }
                let Ok(ft) = e.file_type() else { continue };
                if !ft.is_dir() && !ft.is_file() {
                    continue;
                }
                let (size, modified) = folder_size(&e.path());
                out.push(FolderItem {
                    incomplete: incomplete_download(&e.path()),
                    modified_at: iso_time(UNIX_EPOCH + Duration::from_millis(modified)),
                    settling: ms_of(SystemTime::now()).saturating_sub(modified) < 120_000,
                    name,
                    size_bytes: size,
                    status: String::new(),
                    target: None,
                    error: None,
                    progress: None,
                });
            }
            Ok(out)
        })
        .await
        .map_err(err)??;
        for it in &mut items {
            let rec = done.get(&it.name);
            it.status = rec.map(|r| r.0.clone()).unwrap_or_else(|| "new".into());
            it.target = rec.and_then(|r| r.1.clone());
            it.error = rec.and_then(|r| r.2.clone());
            it.progress = self.downloads.progress_of(&format!("folder:{}", it.name));
        }
        items.sort_by(|a, b| b.modified_at.cmp(&a.modified_at));
        Ok(items)
    }

    async fn record_folder(&self, name: &str, status: &str, target: Option<String>, error: Option<String>) {
        let name = name.to_string();
        let status = status.to_string();
        let _ = self
            .with_db(move |c, _| {
                c.execute(
                    "INSERT INTO folder_imports (name, status, target, error, at) VALUES (?, ?, ?, ?, ?) ON CONFLICT(name) DO UPDATE SET status = excluded.status, target = excluded.target, error = excluded.error, at = excluded.at",
                    params![name, status, target, error, now()],
                )?;
                Ok(())
            })
            .await;
    }

    /// Imports one entry of the downloads folder with the usual clean-up.
    pub async fn import_from_folder(&self, name: &str, platform: Option<&str>) -> Result<String, String> {
        let s = self.connector_settings().await.map_err(|e| format!("{e:?}"))?;
        if s.import.folder.is_empty() {
            return Err("Set the downloads folder first".into());
        }
        if name.contains('/') || name.contains('\\') || name.starts_with('.') {
            return Err("Bad name".into());
        }
        let source = Path::new(&s.import.folder).join(name);
        let sys = platform
            .filter(|p| !p.is_empty() && *p != "pc")
            .map(lootden_shared::platforms::platform_for);
        // Copy unless the admin chose move: the client may still be seeding it.
        let mode = if s.import.mode == "move" { "move" } else { "copy" };
        let key = format!("folder:{name}");
        {
            let mut p = self.downloads.progress.lock().unwrap_or_else(|e| e.into_inner());
            if p.contains_key(&key) {
                return Err(format!("{name} is already being imported"));
            }
            p.insert(
                key.clone(),
                ImportProgress {
                    stage: "copying",
                    percent: None,
                },
            );
        }
        let id = folder_import_id(name);
        let n = name.to_string();
        let previous: Option<(String, String)> = self
            .with_db(move |c, _| {
                Ok(
                    c.query_row("SELECT status, at FROM folder_imports WHERE name = ?", [n], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .optional()?,
                )
            })
            .await
            .ok()
            .flatten();
        self.record_folder(name, "importing", None, None).await;
        let ctx = self.import_ctx(&s);
        let (src, release, tidy_opts, k) = (source.clone(), name.to_string(), s.import.tidy.clone(), key.clone());
        let result = tokio::task::spawn_blocking(move || {
            // An earlier try that failed after moving the files left them in a staging folder
            // under a random id: give that folder this entry's id, so the import picks up there.
            if let Some((status, at)) = previous
                && status == "failed"
            {
                ctx.adopt_legacy_staging(&src, id, &at);
            }
            ctx.import_path(&src, mode, &release, &tidy_opts, id, sys.as_deref(), &k)
        })
        .await
        .map_err(err)
        .and_then(|r| r);
        self.downloads
            .progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        // The virus scan, before it counts as in the library.
        let result = match result {
            Ok(placed) => match self.after_import(&placed, name).await {
                Ok(Some(target)) => Ok(target),
                Ok(None) => {
                    let t = placed.to_string_lossy().into_owned();
                    self.record_folder(
                        name,
                        "failed",
                        Some(t),
                        Some("Held for review: the virus scan flagged it (see Downloads, Held for review)".into()),
                    )
                    .await;
                    return Err(
                        "The virus scan flagged this download; it's held for review on the Downloads page".into(),
                    );
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        };
        match result {
            Ok(target) => {
                let t = target.to_string_lossy().into_owned();
                self.record_folder(name, "imported", Some(t.clone()), None).await;
                tracing::info!("Imported {name} from the downloads folder to {t}");
                let me = self.clone();
                tokio::spawn(async move {
                    let _ = me.rescan().await;
                });
                Ok(t)
            }
            Err(e) => {
                self.record_folder(name, "failed", None, Some(e.clone())).await;
                Err(e)
            }
        }
    }

    pub async fn skip_folder_item(&self, name: &str) -> Result<(), AppError> {
        let n = name.to_string();
        self.with_db(move |c, _| {
            c.execute(
                "INSERT INTO folder_imports (name, status, at) VALUES (?, 'skipped', ?) ON CONFLICT(name) DO UPDATE SET status = 'skipped', at = excluded.at",
                params![n, now()],
            )?;
            Ok(())
        })
        .await
    }

    /// This server's path for a path the client reported: the path mappings, else the same name
    /// in the downloads folder (the last part of the path, then the last two...).
    fn resolve_source(s: &ConnectorSettings, games_dir: &Path, client_path: &str) -> PathBuf {
        let mapped = PathBuf::from(map_path(client_path, &s.import.path_mappings));
        if s.import.folder.is_empty() || mapped.exists() {
            return mapped;
        }
        let norm = client_path.replace('\\', "/");
        let parts: Vec<&str> = norm.split('/').filter(|p| !p.is_empty()).collect();
        for k in 1..=parts.len().min(4) {
            let mut c = PathBuf::from(&s.import.folder);
            for p in &parts[parts.len() - k..] {
                c.push(p);
            }
            if c.exists() {
                return c;
            }
        }
        // Moved out by a downloads-folder import that then failed: its files wait in staging.
        if let Some(name) = parts.last()
            && games_dir.join(format!(".import-{}", folder_import_id(name))).exists()
        {
            return Path::new(&s.import.folder).join(name);
        }
        mapped
    }

    /// The downloads-folder entry a finished download lives in, when it's in that folder.
    fn folder_entry(s: &ConnectorSettings, source: &Path) -> Option<String> {
        if s.import.folder.is_empty() {
            return None;
        }
        let rel = source.strip_prefix(&s.import.folder).ok()?;
        rel.components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .filter(|c| !c.is_empty())
    }

    /// Imports finished downloads (and new downloads-folder entries). Runs on a timer and after
    /// each list in the UI; overlapping calls share one run.
    pub async fn reconcile(&self) -> Result<(), AppError> {
        let Ok(_guard) = self.downloads.reconciling.try_lock() else {
            // Someone else is reconciling: wait for them.
            let _ = self.downloads.reconciling.lock().await;
            return Ok(());
        };
        self.do_reconcile().await
    }

    async fn set_row(&self, id: i64, sql: &'static str, values: Vec<rusqlite::types::Value>) {
        let _ = self
            .with_db(move |c, _| {
                let mut v = values;
                v.push(rusqlite::types::Value::Integer(id));
                c.execute(sql, rusqlite::params_from_iter(v))?;
                Ok(())
            })
            .await;
    }

    async fn do_reconcile(&self) -> Result<(), AppError> {
        use rusqlite::types::Value as V;
        let t = |s: &str| V::Text(s.to_string());
        let s = self.connector_settings().await?;
        let rows = self.rows().await?;
        let pending: Vec<&Row> = rows.iter().filter(|r| r.status == "downloading").collect();
        let (live, read) = if rows
            .iter()
            .any(|r| r.status == "downloading" || r.status == "importing")
        {
            self.live_all(&s).await
        } else {
            (Vec::new(), HashSet::new())
        };
        let games_dir = self.library.games_dir().to_path_buf();
        // Folder entries that belong to our own downloads; the folder auto-import leaves them alone.
        let mut claimed = HashSet::new();
        let mut sources: HashMap<i64, PathBuf> = HashMap::new();
        for r in &rows {
            if r.status != "downloading" {
                continue;
            }
            let Some(path) = find_live(r, &live).and_then(|l| l.path.clone()) else {
                continue;
            };
            let source = Self::resolve_source(&s, &games_dir, &path);
            if let Some(e) = Self::folder_entry(&s, &source) {
                claimed.insert(e);
            }
            sources.insert(r.id, source);
        }
        // Auto-import of the downloads folder.
        if !s.import.folder.is_empty() && s.import.auto_import_folder {
            for item in self.folder_items().await.unwrap_or_default() {
                // A stalled download looks settled, so parts still missing hold it back too.
                if item.status != "new" || item.settling || item.incomplete.is_some() || claimed.contains(&item.name) {
                    continue;
                }
                if let Err(e) = self.import_from_folder(&item.name, None).await {
                    tracing::warn!("Folder import of {} failed: {e}", item.name);
                }
            }
        }
        if pending.is_empty() {
            return Ok(());
        }
        let mut imported_any = false;
        for r in pending {
            let Some(l) = find_live(r, &live) else {
                // SABnzbd answered and has no trace of it: deleted there, or long gone from its history.
                let age = parse_iso_ms(&r.added_at).map(|a| ms_of(SystemTime::now()).saturating_sub(a));
                if r.client == "sabnzbd"
                    && read.contains("sabnzbd")
                    && age.is_some_and(|a| a > STALE.as_millis() as u64)
                {
                    self.set_row(
                        r.id,
                        "UPDATE downloads SET status = 'failed', error = ? WHERE id = ?",
                        vec![t(
                            "SABnzbd no longer has this download (deleted there, or gone from its history)",
                        )],
                    )
                    .await;
                }
                continue;
            };
            let source = sources.get(&r.id).cloned();
            // Moved into the library already (from the downloads folder, or a run before this one).
            if let Some(src) = &source
                && !src.exists()
            {
                let entry = Self::folder_entry(&s, src).unwrap_or_else(|| tidy_name_of(src));
                let earlier: Option<Option<String>> = self
                    .with_db(move |c, _| {
                        Ok(c.query_row(
                            "SELECT target FROM folder_imports WHERE name = ? AND status = 'imported'",
                            [entry],
                            |r| r.get(0),
                        )
                        .optional()?)
                    })
                    .await
                    .ok()
                    .flatten();
                if let Some(target) = earlier {
                    let target = target.filter(|t| !t.is_empty()).map(V::Text).unwrap_or(V::Null);
                    self.set_row(r.id, "UPDATE downloads SET status = 'imported', imported_path = ?, imported_at = ?, error = NULL WHERE id = ?", vec![target, t(&now())]).await;
                    continue;
                }
            }
            if l.state == "failed" {
                self.set_row(
                    r.id,
                    "UPDATE downloads SET status = 'failed', error = ? WHERE id = ?",
                    vec![t("The download client reported a failure")],
                )
                .await;
                continue;
            }
            let finished = l.progress >= 1.0 && (l.state == "completed" || l.state == "seeding");
            let Some(source) = source.filter(|_| finished && s.import.mode != "off") else {
                continue;
            };
            // Much less on disk than the client reports means the path led elsewhere, or files are
            // still on their way. Torrent clients only (SABnzbd's count includes repair files).
            let expected = l.wanted_bytes.unwrap_or(0.0);
            let on_disk = if expected > 0.0 {
                folder_size(&source).0 as f64
            } else {
                0.0
            };
            if expected > 0.0 && on_disk > 0.0 && on_disk < expected * 0.9 {
                let msg = format!(
                    "Waiting for the whole download: {} of {} is at {} so far. If it stays like this, check the path mappings",
                    format_bytes(on_disk),
                    format_bytes(expected),
                    source.display()
                );
                self.set_row(r.id, "UPDATE downloads SET error = ? WHERE id = ?", vec![V::Text(msg)])
                    .await;
                continue;
            }
            self.set_row(r.id, "UPDATE downloads SET status = 'importing' WHERE id = ?", vec![])
                .await;
            let client = client_named(&s, &self.metadata.fetch, &r.client).ok();
            // Sitting right in the downloads folder: import it the way that list does.
            let own = Self::folder_entry(&s, &source);
            let result = match own.filter(|o| Path::new(&s.import.folder).join(o) == source) {
                Some(entry) => self.import_from_folder(&entry, r.platform.as_deref()).await,
                None => {
                    let ctx = self.import_ctx(&s);
                    let (src, mode, name, tidy_opts, id, plat) = (
                        source.clone(),
                        s.import.mode.clone(),
                        r.name.clone(),
                        s.import.tidy.clone(),
                        r.id as u64,
                        r.platform.clone(),
                    );
                    let res = tokio::task::spawn_blocking(move || {
                        ctx.import_path(&src, &mode, &name, &tidy_opts, id, plat.as_deref(), &id.to_string())
                    })
                    .await
                    .map_err(err)
                    .and_then(|r| r);
                    // The virus scan, before it counts as in the library.
                    let res = match res {
                        Ok(placed) => match self.after_import(&placed, &r.name).await {
                            Ok(Some(target)) => Ok(target.to_string_lossy().into_owned()),
                            Ok(None) => {
                                self.set_row(
                                    r.id,
                                    "UPDATE downloads SET status = 'failed', error = ? WHERE id = ?",
                                    vec![t("Held for review: the virus scan flagged it")],
                                )
                                .await;
                                continue;
                            }
                            Err(e) => Err(e),
                        },
                        Err(e) => Err(e),
                    };
                    if let (Ok(target), Some(entry)) = (&res, Self::folder_entry(&s, &source)) {
                        // The downloads folder list shows it as imported too.
                        self.record_folder(&entry, "imported", Some(target.clone()), None).await;
                    }
                    if res.is_ok() {
                        imported_any = true;
                    }
                    res
                }
            };
            match result {
                Ok(target) => {
                    self.set_row(r.id, "UPDATE downloads SET status = 'imported', imported_path = ?, imported_at = ?, error = NULL WHERE id = ?", vec![V::Text(target.clone()), t(&now())]).await;
                    tracing::info!("Imported download {} into the library at {target}", r.name);
                    // Moved: drop it from the client too.
                    if s.import.mode == "move"
                        && let Some(c) = &client
                        && let Err(e) = c.remove(&l.id, true).await
                    {
                        tracing::warn!("Couldn't remove the imported download {} from its client: {e}", r.name);
                    }
                }
                Err(e) => {
                    let msg = if e.contains("Read-only file system")
                        || e.contains("Permission denied")
                        || e.contains("Access is denied")
                    {
                        "The games folder is read-only; mount it read-write to import downloads".to_string()
                    } else {
                        e
                    };
                    tracing::warn!("Import of {} failed: {msg}", r.name);
                    self.set_row(
                        r.id,
                        "UPDATE downloads SET status = 'downloading', error = ? WHERE id = ?",
                        vec![V::Text(msg)],
                    )
                    .await;
                }
            }
        }
        if imported_any {
            self.rescan().await?;
        }
        Ok(())
    }
}

/// For tests and the routes: the connector settings row.
pub fn load_settings(c: &Connection) -> rusqlite::Result<ConnectorSettings> {
    settings::load(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_client_paths_into_this_server() {
        let m = vec![
            PathMapping {
                from: "/data".into(),
                to: "/mnt/a".into(),
            },
            PathMapping {
                from: "/data/torrents".into(),
                to: "/downloads".into(),
            },
        ];
        assert_eq!(map_path("/data/torrents/games/X", &m), "/downloads/games/X");
        assert_eq!(map_path("/data/usenet/X", &m), "/mnt/a/usenet/X");
        assert_eq!(map_path("/elsewhere/X", &m), "/elsewhere/X");
        assert_eq!(
            map_path(
                "D:\\Downloads\\X",
                &[PathMapping {
                    from: "D:/Downloads".into(),
                    to: "/dl".into()
                }]
            ),
            "/dl/X"
        );
    }

    #[test]
    fn ids_times_and_names() {
        // FNV-1a like the TS folderImportId.
        assert!(folder_import_id("Broken Game") >= FOLDER_ID_BASE);
        assert_eq!(folder_import_id("a"), folder_import_id("a"));
        assert_eq!(parse_iso_ms("1970-01-01T00:00:01.500Z"), Some(1500));
        assert_eq!(
            parse_iso_ms(&iso_time(UNIX_EPOCH + Duration::from_millis(1_766_000_000_123))),
            Some(1_766_000_000_123)
        );
        assert_eq!(format_bytes(4.0), "4 B");
        assert_eq!(format_bytes(4000.0), "3.9 KB");
        assert_eq!(sanitize("a:b?."), "a b");
        assert_eq!(search_query("Halo: Campaign Evolved (2026)"), "Halo Campaign Evolved");
    }
}
