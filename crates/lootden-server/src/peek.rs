//! Looking inside packed games' archives with 7-Zip for installers and disc images, so "Install
//! here and upload" shows before anyone has downloaded or unpacked them. A port of
//! `packages/server/src/catalog/peek.ts` and the peeking half of `catalog/library.ts`.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use lootden_shared::platforms::PC_PLATFORM;
use lootden_shared::{GameFile, PackageKind, SetupKind, group_archive_sets, setup_kind_of};
use rusqlite::{Connection, OptionalExtension, params};

use crate::AppState;
use crate::scanner::{ScannedGame, resolve_game_file};

/// What an archive holds, as far as setting up goes; "unreadable" when 7-Zip couldn't list it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeekResult {
    Disc,
    Installer,
    None,
    Unreadable,
}

impl PeekResult {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disc => "disc",
            Self::Installer => "installer",
            Self::None => "none",
            Self::Unreadable => "unreadable",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "disc" => Self::Disc,
            "installer" => Self::Installer,
            "none" => Self::None,
            "unreadable" => Self::Unreadable,
            _ => return None,
        })
    }

    fn setup(self) -> Option<SetupKind> {
        match self {
            Self::Disc => Some(SetupKind::Disc),
            Self::Installer => Some(SetupKind::Installer),
            _ => None,
        }
    }
}

/// The first volume of each archive in a game, relative to the game's root.
pub fn archives_to_peek(files: &[GameFile]) -> Vec<&GameFile> {
    let paths: Vec<&str> = files
        .iter()
        .filter(|f| f.archive.is_some())
        .map(|f| f.path.as_str())
        .collect();
    group_archive_sets(&paths)
        .into_iter()
        .filter_map(|s| files.iter().find(|f| f.path == s.first))
        .collect()
}

/// PC games whose installer could be inside an archive the scanner can't see into.
pub fn peekable(g: &ScannedGame) -> bool {
    g.platform == PC_PLATFORM && g.kind == PackageKind::Game && g.needs_setup.is_none() && g.packed
}

/// File names inside an archive, from 7-Zip's technical listing. Never asks for a password.
pub fn list_archive(seven_zip: &Path, file: &Path, timeout: Duration) -> Result<Vec<String>, String> {
    let mut child = Command::new(seven_zip)
        .args(["l", "-slt", "-ba", "-p", "-sccUTF-8"])
        .arg(file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut out_pipe = child.stdout.take().expect("piped");
    let mut err_pipe = child.stderr.take().expect("piped");
    let out_thread = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out_pipe.read_to_end(&mut b);
        b
    });
    let err_thread = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err_pipe.read_to_end(&mut b);
        b
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s,
            None if started.elapsed() > timeout => {
                let _ = child.kill();
                break child.wait().map_err(|e| e.to_string())?;
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let out = String::from_utf8_lossy(&out_thread.join().unwrap_or_default()).into_owned();
    let err = String::from_utf8_lossy(&err_thread.join().unwrap_or_default()).into_owned();
    if !status.success() {
        let name = seven_zip
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let err = err.trim();
        let tail: String = err.chars().skip(err.chars().count().saturating_sub(300)).collect();
        let code = status.code().map(|c| c.to_string()).unwrap_or_else(|| "null".into());
        return Err(format!("{name} exited with code {code}: {tail}"));
    }
    Ok(parse_listing(&out))
}

/// Blocks of "Key = value" lines, one per entry; folders say "Folder = +" or "Attributes = D...".
fn parse_listing(out: &str) -> Vec<String> {
    let out = out.replace("\r\n", "\n");
    let mut names = Vec::new();
    let mut block: Vec<&str> = Vec::new();
    let mut flush = |block: &mut Vec<&str>| {
        let name = block.iter().find_map(|l| l.strip_prefix("Path = "));
        let folder = block
            .iter()
            .any(|l| *l == "Folder = +" || l.starts_with("Attributes = D"));
        if let Some(name) = name.filter(|n| !n.is_empty())
            && !folder
        {
            names.push(name.replace('\\', "/"));
        }
        block.clear();
    };
    for line in out.split('\n') {
        if line.trim().is_empty() {
            flush(&mut block);
        } else {
            block.push(line);
        }
    }
    flush(&mut block);
    names
}

/// Whether an archive holds a disc image or a setup program, without unpacking it.
pub fn peek_archive(seven_zip: &Path, file: &Path) -> PeekResult {
    match list_archive(seven_zip, file, Duration::from_secs(60)) {
        Ok(names) => match setup_kind_of(&names) {
            Some(SetupKind::Disc) => PeekResult::Disc,
            Some(SetupKind::Installer) => PeekResult::Installer,
            None => PeekResult::None,
        },
        Err(_) => PeekResult::Unreadable,
    }
}

fn full_path(games_dir: &Path, g: &ScannedGame, f: &GameFile) -> Option<PathBuf> {
    resolve_game_file(games_dir, g.layout, &g.source, &f.path)
}

fn peek_row(conn: &Connection, full: &Path, f: &GameFile) -> rusqlite::Result<Option<PeekResult>> {
    let row: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT size, modified_at, result FROM archive_peeks WHERE path = ?",
            [full.to_string_lossy()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(row
        .filter(|(size, at, _)| *size as u64 == f.size && *at == f.modified_at)
        .and_then(|(_, _, r)| PeekResult::parse(&r)))
}

/// Marks packed games as installers from what earlier peeks found, so a rescan doesn't lose it.
pub fn apply_peeks(conn: &Connection, games_dir: &Path, games: &mut [ScannedGame]) -> rusqlite::Result<()> {
    for g in games.iter_mut().filter(|g| peekable(g)) {
        let mut found = None;
        for f in archives_to_peek(&g.files) {
            let Some(full) = full_path(games_dir, g, f) else {
                continue;
            };
            if let Some(kind) = peek_row(conn, &full, f)?.and_then(PeekResult::setup) {
                found = Some(kind);
                break;
            }
        }
        if found.is_some() {
            g.needs_setup = found;
        }
    }
    Ok(())
}

/// One packed game's archives still to look at.
struct Todo {
    id: String,
    archives: Vec<(PathBuf, GameFile)>,
}

impl AppState {
    /// Lists the archives of packed games with 7-Zip (three at a time, each one once) after a
    /// scan. Scans don't wait for it; [`Self::archives_checked`] does.
    pub(crate) fn peek_archives(&self) {
        let mut slot = self.peeking.lock().expect("peeking lock");
        // One at a time: a scan that ends while one runs leaves the rest to the next scan.
        if slot.as_ref().is_some_and(|f| f.peek().is_none()) {
            return;
        }
        let state = self.clone();
        let task = tokio::spawn(async move {
            if let Err(e) = state.peek_all().await {
                tracing::warn!("Couldn't look inside archives: {e}");
            }
        });
        use futures_util::FutureExt;
        *slot = Some(task.map(|_| ()).boxed().shared());
    }

    /// Resolves once every packed game from the last scan has been checked for an installer inside.
    pub async fn archives_checked(&self) {
        let _scan = self.scan_lock.lock().await;
        let running = self.peeking.lock().expect("peeking lock").clone();
        if let Some(f) = running {
            f.await;
        }
    }

    async fn peek_all(&self) -> anyhow::Result<()> {
        let Some(bin) = tokio::task::spawn_blocking(crate::downloads::tidy::find_seven_zip).await? else {
            return Ok(());
        };
        let games_dir = self.library.games_dir().to_path_buf();
        let todo: Vec<Todo> = self
            .library
            .all_scanned()
            .into_iter()
            .filter(peekable)
            .map(|g| Todo {
                archives: archives_to_peek(&g.files)
                    .into_iter()
                    .filter_map(|f| Some((full_path(&games_dir, &g, f)?, f.clone())))
                    .collect(),
                id: g.id,
            })
            .collect();
        let queue = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from(todo)));
        let work = || {
            let (queue, state, bin) = (queue.clone(), self.clone(), bin.path.clone());
            async move {
                loop {
                    let Some(job) = queue.lock().expect("queue lock").pop_front() else {
                        break;
                    };
                    state.peek_game(&bin, job).await?;
                }
                anyhow::Ok(())
            }
        };
        let (a, b, c) = tokio::join!(work(), work(), work());
        a.and(b).and(c)
    }

    async fn peek_game(&self, bin: &Path, job: Todo) -> anyhow::Result<()> {
        for (full, f) in job.archives {
            let (p, file) = (full.clone(), f.clone());
            let known = self
                .with_db(move |c, _| Ok(peek_row(c, &p, &file)?))
                .await
                .map_err(|e| anyhow::anyhow!(e.message()))?;
            let result = match known {
                Some(r) => r,
                None => {
                    let (bin, p) = (bin.to_path_buf(), full.clone());
                    let r = tokio::task::spawn_blocking(move || peek_archive(&bin, &p)).await?;
                    let (p, file) = (full.clone(), f.clone());
                    self.with_db(move |c, _| {
                        c.execute(
                            "INSERT INTO archive_peeks (path, size, modified_at, result) VALUES (?, ?, ?, ?) \
                             ON CONFLICT(path) DO UPDATE SET size = excluded.size, modified_at = excluded.modified_at, result = excluded.result",
                            params![p.to_string_lossy(), file.size as i64, file.modified_at, r.as_str()],
                        )?;
                        Ok(())
                    })
                    .await
                    .map_err(|e| anyhow::anyhow!(e.message()))?;
                    r
                }
            };
            if let Some(kind) = result.setup() {
                self.library.mark_setup(&job.id, kind);
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_seven_zips_technical_listing() {
        let out = "Path = Game\r\nFolder = +\r\n\r\nPath = Game\\setup.exe\r\nFolder = -\r\nSize = 3\r\n\r\n\
                   Path = Game/data\r\nAttributes = D_ -rwxr-xr-x\r\n\r\nPath = Game/fg-01.bin\r\nSize = 3\r\n";
        assert_eq!(parse_listing(out), ["Game/setup.exe", "Game/fg-01.bin"]);
    }
}
