//! Checking an installed game's files, and repairing them (TS `verify.ts`).

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use lootden_shared::group_archive_sets;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use super::downloader::{Download, download_file};
use super::extractor::{extract_archive, find_seven_zip};
use super::installed::is_manifest;
use super::throttle::RateLimiter;
use super::{Error, Result, Signal, now_iso};
use crate::Client;

/// Progress of a repair: (step, received, total).
pub type RepairProgress<'a> = &'a mut (dyn FnMut(&str, Option<u64>, Option<u64>) + Send);

/// The list of files an install put down, kept beside the manifest so it can be checked later.
pub const FILES_NAME: &str = ".lootden-files.json";
const REPAIR_DIR: &str = ".lootden-repair";
/// Folders the app keeps its own things in: never part of the game's files.
const OWN: [&str; 4] = [FILES_NAME, REPAIR_DIR, ".lootden-backup", ".lootden-updates"];
const SAMPLE: u64 = 64 * 1024;

/// Files games rewrite as they run (settings, logs): checked to exist, not for their contents.
const CHANGING: [&str; 17] = [
    "ini", "cfg", "conf", "config", "json", "xml", "txt", "log", "dat", "sav", "save", "yaml", "yml", "toml", "lua",
    "bak", "tmp",
];

fn changing(rel: &str) -> bool {
    rel.rsplit_once('.')
        .is_some_and(|(_, ext)| CHANGING.iter().any(|c| c.eq_ignore_ascii_case(ext)))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    pub path: String,
    pub size: u64,
    /// SHA-1 of the first and last 64 KB: catches damaged files without reading whole games.
    pub sample: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VerifyResult {
    /// "install": against the list made when it was installed; "server": against the server's files.
    pub basis: &'static str,
    pub checked: usize,
    pub missing: Vec<String>,
    pub changed: Vec<String>,
}

fn sample_of(full: &Path, size: u64) -> std::io::Result<String> {
    let mut h = Sha1::new();
    let mut f = std::fs::File::open(full)?;
    let mut head = vec![0u8; SAMPLE.min(size) as usize];
    f.read_exact(&mut head)?;
    h.update(&head);
    if size > SAMPLE {
        let len = SAMPLE.min(size - SAMPLE);
        let mut tail = vec![0u8; len as usize];
        f.seek(SeekFrom::Start(size - len))?;
        f.read_exact(&mut tail)?;
        h.update(&tail);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn walk(root: &Path, rel: &str, out: &mut Vec<String>) -> std::io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(root.join(rel))?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        if rel.is_empty() && (OWN.contains(&name.as_str()) || is_manifest(&name)) {
            continue;
        }
        let r = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        let t = e.file_type()?;
        if t.is_dir() {
            walk(root, &r, out)?;
        } else if t.is_file() {
            out.push(r);
        }
    }
    Ok(())
}

fn files_of(root: &Path) -> std::io::Result<Vec<String>> {
    let mut out = Vec::new();
    walk(root, "", &mut out)?;
    Ok(out)
}

fn full(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    p.extend(rel.split('/'));
    p
}

/// Records every file in a freshly installed game, for Verify files later.
pub fn record_files(game_dir: &Path) -> Result<usize> {
    let mut files = Vec::new();
    for rel in files_of(game_dir)? {
        let f = full(game_dir, &rel);
        let size = std::fs::metadata(&f)?.len();
        files.push(FileRecord {
            sample: sample_of(&f, size)?,
            path: rel,
            size,
        });
    }
    let n = files.len();
    let text = serde_json::to_string(&serde_json::json!({ "recordedAt": now_iso(), "files": files }))
        .map_err(|e| Error::failed(e.to_string()))?;
    std::fs::write(game_dir.join(FILES_NAME), text + "\n")?;
    Ok(n)
}

pub fn read_record(game_dir: &Path) -> Option<Vec<FileRecord>> {
    #[derive(Deserialize)]
    struct Record {
        files: Option<Vec<FileRecord>>,
    }
    let text = std::fs::read_to_string(game_dir.join(FILES_NAME)).ok()?;
    serde_json::from_str::<Record>(&text).ok()?.files
}

/// A game's own files with their sizes: the install's list when there is one, else every file.
pub fn list_game_files(game_dir: &Path) -> Result<Vec<(String, u64)>> {
    if let Some(record) = read_record(game_dir) {
        return Ok(record
            .into_iter()
            .filter_map(|f| {
                std::fs::metadata(full(game_dir, &f.path))
                    .ok()
                    .map(|m| (f.path, m.len()))
            })
            .collect());
    }
    let mut out = Vec::new();
    for rel in files_of(game_dir)? {
        let size = std::fs::metadata(full(game_dir, &rel))?.len();
        out.push((rel, size));
    }
    Ok(out)
}

/// Files added to or changed in a game's folder since its file list was made (DLC or mods put
/// in by hand). Files games rewrite as they run don't count as changed. None without a list.
pub fn changes_since_record(game_dir: &Path) -> Result<Option<(Vec<String>, Vec<String>)>> {
    let Some(record) = read_record(game_dir) else {
        return Ok(None);
    };
    let known: HashMap<&str, &FileRecord> = record.iter().map(|f| (f.path.as_str(), f)).collect();
    let (mut added, mut changed) = (Vec::new(), Vec::new());
    for rel in files_of(game_dir)? {
        let Some(f) = known.get(rel.as_str()) else {
            added.push(rel);
            continue;
        };
        if changing(&rel) {
            continue;
        }
        let p = full(game_dir, &rel);
        let size = std::fs::metadata(&p)?.len();
        if size != f.size || sample_of(&p, size)? != f.sample {
            changed.push(rel);
        }
    }
    Ok(Some((added, changed)))
}

fn check(
    game_dir: &Path,
    expected: &[(String, u64, Option<String>)],
    on_progress: &mut dyn FnMut(usize, usize),
) -> (Vec<String>, Vec<String>) {
    let (mut missing, mut changed) = (Vec::new(), Vec::new());
    for (i, (rel, size, sample)) in expected.iter().enumerate() {
        on_progress(i, expected.len());
        if rel.split('/').any(|s| s == ".." || s.is_empty()) || Path::new(rel).is_absolute() {
            continue;
        }
        let p = full(game_dir, rel);
        let Ok(m) = std::fs::metadata(&p) else {
            missing.push(rel.clone());
            continue;
        };
        if changing(rel) {
            continue;
        }
        let differs = m.len() != *size
            || sample
                .as_ref()
                .is_some_and(|s| sample_of(&p, m.len()).map(|x| &x != s).unwrap_or(true));
        if differs {
            changed.push(rel.clone());
        }
    }
    on_progress(expected.len(), expected.len());
    (missing, changed)
}

/// Checks an installed game: against the list made when it was installed, or (installs from
/// before that list, unpacked games only) against the server's own files.
pub async fn verify_game(
    client: Option<&Client>,
    game_id: &str,
    game_dir: &Path,
    on_progress: &mut (dyn FnMut(usize, usize) + Send),
) -> Result<VerifyResult> {
    if let Some(record) = read_record(game_dir) {
        let expected: Vec<_> = record.into_iter().map(|f| (f.path, f.size, Some(f.sample))).collect();
        let (missing, changed) = check(game_dir, &expected, on_progress);
        return Ok(VerifyResult {
            basis: "install",
            checked: expected.len(),
            missing,
            changed,
        });
    }
    let Some(client) = client else {
        return Err(Error::failed(
            "This install has no file list yet; connect to the server to check it",
        ));
    };
    let game = client.game(game_id).await?;
    if game.summary.packed {
        return Err(Error::failed(
            "This game was installed from an archive before LootDen kept file lists. Reinstall it once and Verify will work from then on.",
        ));
    }
    let expected: Vec<_> = game.files.iter().map(|f| (f.path.clone(), f.size, None)).collect();
    let (missing, changed) = check(game_dir, &expected, on_progress);
    Ok(VerifyResult {
        basis: "server",
        checked: expected.len(),
        missing,
        changed,
    })
}

#[derive(Default)]
pub struct RepairOptions<'a> {
    pub seven_zip_path: String,
    pub limiter: Option<&'a RateLimiter>,
    pub signal: Option<&'a Signal>,
}

fn inside(game_dir: &Path, rel: &str) -> Result<PathBuf> {
    if rel.split('/').any(|s| s == ".." || s.is_empty()) || Path::new(rel).is_absolute() || rel.contains(':') {
        return Err(Error::failed(format!("Refusing unsafe path: {rel}")));
    }
    Ok(full(game_dir, rel))
}

/// Fixes what Verify found: unpacked games get just the broken files downloaded again; games
/// that came as archives get the archives downloaded and unpacked to one side, and only the
/// broken files copied over, so settings and mods in the game's folder are left alone.
/// `on_progress` gets (step, received, total).
pub async fn repair_game(
    client: &Client,
    game_id: &str,
    game_dir: &Path,
    broken: &[String],
    opts: &RepairOptions<'_>,
    on_progress: RepairProgress<'_>,
) -> Result<usize> {
    if broken.is_empty() {
        return Ok(0);
    }
    let game = client.game(game_id).await?;
    let want: HashSet<&str> = broken.iter().map(String::as_str).collect();
    if !game.summary.packed {
        let mut n = 0;
        for f in game.files.iter().filter(|f| want.contains(f.path.as_str())) {
            if let Some(s) = opts.signal {
                s.check()?;
            }
            let dest = inside(game_dir, &f.path)?;
            super::installed::remove_if_there(&dest)?;
            let mut part = dest.as_os_str().to_owned();
            part.push(".part");
            super::installed::remove_if_there(Path::new(&part))?;
            super::installed::remove_if_there(&super::downloader::etag_path(Path::new(&part)))?;
            let step = format!("Downloading {}", f.path);
            on_progress(&step, Some(0), Some(f.size));
            download_file(
                &Download {
                    client,
                    url: client.file_url(&game.summary.id, f.index),
                    dest: &dest,
                    expected_size: f.size,
                    signal: opts.signal,
                    limiter: opts.limiter,
                },
                &mut |r, t| on_progress(&step, Some(r), Some(t)),
            )
            .await?;
            n += 1;
        }
        record_files(game_dir)?;
        return Ok(n);
    }
    let seven =
        find_seven_zip(&opts.seven_zip_path)?.ok_or_else(|| Error::failed("Repairing a packed game needs 7-Zip"))?;
    let work = game_dir.join(REPAIR_DIR);
    let out = work.join("files");
    std::fs::create_dir_all(&out)?;
    let result = async {
        let archives = work.join("archives");
        for f in &game.files {
            if let Some(s) = opts.signal {
                s.check()?;
            }
            let dest = inside(&archives, &f.path)?;
            let step = format!("Downloading {}", f.path);
            on_progress(&step, Some(0), Some(f.size));
            download_file(
                &Download {
                    client,
                    url: client.file_url(&game.summary.id, f.index),
                    dest: &dest,
                    expected_size: f.size,
                    signal: opts.signal,
                    limiter: opts.limiter,
                },
                &mut |r, t| on_progress(&step, Some(r), Some(t)),
            )
            .await?;
        }
        let packed: Vec<&str> = game
            .files
            .iter()
            .filter(|f| f.archive.is_some())
            .map(|f| f.path.as_str())
            .collect();
        for set in group_archive_sets(&packed) {
            on_progress(&format!("Unpacking {}", set.first), None, None);
            let first = full(&archives, &set.first);
            let sub = set.first.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            let to = if sub.is_empty() { out.clone() } else { full(&out, sub) };
            extract_archive(&seven, set.kind, &first, &to, opts.signal).await?;
        }
        // Loose (not archived) files in a packed game come straight from the download.
        for f in game.files.iter().filter(|f| f.archive.is_none()) {
            let to = full(&out, &f.path);
            if let Some(d) = to.parent() {
                std::fs::create_dir_all(d)?;
            }
            std::fs::copy(full(&archives, &f.path), to)?;
        }
        // The install lifted a lone wrapper folder's contents up; look inside it the same way.
        let mut root = out.clone();
        let top: Vec<_> = std::fs::read_dir(&out)?
            .flatten()
            .filter(|e| !is_manifest(&e.file_name().to_string_lossy()))
            .collect();
        if top.len() == 1 && top[0].file_type().map(|t| t.is_dir()).unwrap_or(false) {
            let name = top[0].file_name().to_string_lossy().into_owned();
            if !broken.iter().any(|b| b.starts_with(&format!("{name}/"))) {
                root = out.join(name);
            }
        }
        let mut n = 0;
        for rel in broken {
            let from = full(&root, rel);
            if !from.exists() {
                continue;
            }
            let to = inside(game_dir, rel)?;
            if let Some(d) = to.parent() {
                std::fs::create_dir_all(d)?;
            }
            std::fs::copy(from, to)?;
            n += 1;
        }
        record_files(game_dir)?;
        Ok::<usize, Error>(n)
    }
    .await;
    let _ = std::fs::remove_dir_all(&work);
    result
}
