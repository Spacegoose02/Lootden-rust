//! The Download Manager: links from file hosts (MediaFire, Datanodes, Pixeldrain and others) are
//! turned into direct downloads, fetched by the server one game at a time with resume, and
//! imported into the library like any other finished download. Port of the TS
//! `direct/manager.ts` and `routes/direct.ts` (admin only).

pub mod hosts;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::{
    Json, Router,
    extract::{Path as UrlPath, State},
    routing::{get, post},
};
use fancy_regex::Regex;
use futures_util::StreamExt;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::AppState;
use crate::alerts::AlertMeta;
use crate::downloads::tidy::{ImportProgress, archive_problem_as};
use crate::http::{Admin, AppError, Body};
use crate::metadata::http::Req;
use crate::scanner::now;
use hosts::{HOSTS, ResolvedLink, disposition_name, host_name, parse_links, resolve_link, url_file_name};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectFile {
    pub id: i64,
    pub url: String,
    pub host: String,
    pub file_name: Option<String>,
    pub size_bytes: Option<i64>,
    pub received_bytes: i64,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectPackage {
    pub id: i64,
    pub name: String,
    pub platform: Option<String>,
    pub status: String,
    pub error: Option<String>,
    pub imported_path: Option<String>,
    pub added_at: String,
    pub finished_at: Option<String>,
    pub files: Vec<DirectFile>,
    /// Bytes per second while downloading.
    pub speed: Option<i64>,
    /// While importing: which step and how far.
    pub progress: Option<ImportProgress>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkCheck {
    pub url: String,
    pub host: String,
    pub ok: bool,
    pub file_name: Option<String>,
    pub size_bytes: Option<i64>,
    pub error: Option<String>,
}

struct PackageRow {
    id: i64,
    name: String,
    platform: Option<String>,
    status: String,
    error: Option<String>,
    imported_path: Option<String>,
    added_at: String,
    finished_at: Option<String>,
}

#[derive(Clone)]
struct FileRow {
    id: i64,
    position: i64,
    url: String,
    host: String,
    file_name: Option<String>,
    size_bytes: Option<i64>,
    received_bytes: i64,
    status: String,
    error: Option<String>,
}

fn package_row(r: &rusqlite::Row) -> rusqlite::Result<PackageRow> {
    Ok(PackageRow {
        id: r.get("id")?,
        name: r.get("name")?,
        platform: r.get("platform")?,
        status: r.get("status")?,
        error: r.get("error")?,
        imported_path: r.get("imported_path")?,
        added_at: r.get("added_at")?,
        finished_at: r.get("finished_at")?,
    })
}

fn file_rows(c: &Connection, package: i64) -> rusqlite::Result<Vec<FileRow>> {
    let mut st = c.prepare("SELECT * FROM direct_files WHERE package_id = ? ORDER BY position")?;
    st.query_map([package], |r| {
        Ok(FileRow {
            id: r.get("id")?,
            position: r.get("position")?,
            url: r.get("url")?,
            host: r.get("host")?,
            file_name: r.get("file_name")?,
            size_bytes: r.get("size_bytes")?,
            received_bytes: r.get("received_bytes")?,
            status: r.get("status")?,
            error: r.get("error")?,
        })
    })?
    .collect()
}

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

/// A name that's safe as a file or folder name everywhere.
pub fn safe_name(name: &str) -> String {
    static BAD: LazyLock<Regex> = LazyLock::new(|| re(r#"[<>:"/\\|?*\x00-\x1f]"#));
    static TAIL: LazyLock<Regex> = LazyLock::new(|| re(r"[. ]+$"));
    static HEAD: LazyLock<Regex> = LazyLock::new(|| re(r"^\.+"));
    let s = BAD.replace_all(name, " ");
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = TAIL.replace(&s, "");
    let s = HEAD.replace(&s, "").into_owned();
    if s.is_empty() { "download".into() } else { s }
}

/// A game name from its first file: "Cool.Game.v1.2.part01.rar" → "Cool.Game.v1.2".
pub fn package_name_from(file_name: &str) -> String {
    static PARTS: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(\.part\d+)?\.(rar|zip|7z|iso|bin|exe|r\d\d|\d{3})$"));
    static PACKED: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.(7z|zip|rar)$"));
    let s = PARTS.replace(file_name, "");
    safe_name(&PACKED.replace(&s, ""))
}

/// The live count of the file being written; the database is only updated now and then.
#[derive(Clone, Copy)]
struct Live {
    received: i64,
    speed: i64,
    at: Instant,
    mark: i64,
}

/// What runs now and the live numbers the list shows.
#[derive(Default)]
pub struct DirectDownloads {
    running: tokio::sync::Mutex<Option<(i64, CancellationToken)>>,
    live: Mutex<HashMap<i64, Live>>,
    importing: Mutex<HashMap<i64, ImportProgress>>,
}

fn bad(m: impl Into<String>) -> AppError {
    AppError::BadRequest(m.into())
}

fn links_of(text: &str) -> Result<Vec<String>, AppError> {
    let links = parse_links(text);
    if links.is_empty() {
        return Err(bad("Paste at least one http(s) link"));
    }
    if links.len() > 100 {
        return Err(bad("That's more than 100 links; add them in smaller batches"));
    }
    Ok(links)
}

fn str_of(v: &Value) -> Option<&str> {
    v.as_str()
}

impl AppState {
    /// Where files wait until the whole game is down: hidden inside the games folder, so the
    /// import is a rename.
    fn direct_staging(&self, id: i64) -> PathBuf {
        self.library.games_dir().join(".lootden-direct").join(id.to_string())
    }

    /// Resolves each link without downloading, so the admin sees names and sizes first.
    pub async fn direct_check(&self, text: &str) -> Result<Vec<LinkCheck>, AppError> {
        let links = links_of(text)?;
        let fetch = self.metadata.fetch.clone();
        let mut out = Vec::new();
        // A few at a time, so a long list doesn't hammer one host.
        for chunk in links.chunks(4) {
            let checks = futures_util::future::join_all(chunk.iter().map(|url| {
                let fetch = fetch.clone();
                async move {
                    match resolve_link(url, fetch.as_ref()).await {
                        Ok(r) => LinkCheck {
                            url: url.clone(),
                            host: r.host,
                            ok: true,
                            file_name: r.file_name,
                            size_bytes: r.size_bytes,
                            error: None,
                        },
                        Err(e) => LinkCheck {
                            url: url.clone(),
                            host: host_name(url),
                            ok: false,
                            file_name: None,
                            size_bytes: None,
                            error: Some(e),
                        },
                    }
                }
            }))
            .await;
            out.extend(checks);
        }
        Ok(out)
    }

    /// Queues the links as one game.
    pub async fn direct_add(
        &self,
        text: &str,
        name: Option<&str>,
        platform: Option<&str>,
        user: Option<i64>,
    ) -> Result<DirectPackage, AppError> {
        static FILE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.[a-z0-9]{2,4}$"));
        let links = links_of(text)?;
        let platform = platform
            .filter(|p| !p.is_empty() && *p != lootden_shared::platforms::PC_PLATFORM)
            .map(lootden_shared::platforms::platform_for);
        // Hosts put the file name somewhere in the path (MediaFire: /file/<key>/<name>/file).
        let mut from_url = None;
        if let Ok(u) = url::Url::parse(&links[0]) {
            for seg in u.path().split('/').rev() {
                let seg = hosts::decode_uri_component(seg).ok_or_else(|| bad("URI malformed"))?;
                if FILE.is_match(&seg).unwrap_or(false) {
                    from_url = Some(seg);
                    break;
                }
            }
        }
        let name = match name.map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => n.to_string(),
            None => match from_url {
                Some(f) => package_name_from(&f),
                None => format!("{} download {}", host_name(&links[0]), &now()[..10]),
            },
        };
        let name = safe_name(&name);
        let id = self
            .with_db(move |c, _| {
                c.execute(
                    "INSERT INTO direct_packages (name, platform, status, added_by, added_at) VALUES (?, ?, 'queued', ?, ?)",
                    params![name, platform, user, now()],
                )?;
                let id = c.last_insert_rowid();
                for (i, url) in links.iter().enumerate() {
                    c.execute(
                        "INSERT INTO direct_files (package_id, position, url, host, status) VALUES (?, ?, ?, ?, 'queued')",
                        params![id, i as i64, url, host_name(url)],
                    )?;
                }
                Ok(id)
            })
            .await?;
        self.direct_kick();
        self.tell_pages("downloads", true);
        self.direct_get(id)
            .await?
            .ok_or_else(|| AppError::NotFound("No such download".into()))
    }

    fn direct_package(&self, c: &Connection, r: PackageRow) -> rusqlite::Result<DirectPackage> {
        let live = self
            .direct
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&r.id)
            .copied();
        let files = file_rows(c, r.id)?
            .into_iter()
            .map(|f| DirectFile {
                received_bytes: match live {
                    Some(l) if f.status == "downloading" => l.received,
                    _ => f.received_bytes,
                },
                id: f.id,
                url: f.url,
                host: f.host,
                file_name: f.file_name,
                size_bytes: f.size_bytes,
                status: f.status,
                error: f.error,
            })
            .collect();
        Ok(DirectPackage {
            speed: live.filter(|_| r.status == "downloading").map(|l| l.speed),
            progress: self
                .direct
                .importing
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&r.id)
                .cloned(),
            id: r.id,
            name: r.name,
            platform: r.platform,
            status: r.status,
            error: r.error,
            imported_path: r.imported_path,
            added_at: r.added_at,
            finished_at: r.finished_at,
            files,
        })
    }

    pub async fn direct_get(&self, id: i64) -> Result<Option<DirectPackage>, AppError> {
        let me = self.clone();
        self.with_db(move |c, _| {
            let row = c
                .query_row("SELECT * FROM direct_packages WHERE id = ?", [id], package_row)
                .optional()?;
            Ok(row.map(|r| me.direct_package(c, r)).transpose()?)
        })
        .await
    }

    pub async fn direct_list(&self) -> Result<Vec<DirectPackage>, AppError> {
        let me = self.clone();
        self.with_db(move |c, _| {
            let rows = c
                .prepare("SELECT * FROM direct_packages ORDER BY id DESC LIMIT 100")?
                .query_map([], package_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows
                .into_iter()
                .map(|r| me.direct_package(c, r))
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    async fn direct_sql(&self, sql: &'static str, values: Vec<rusqlite::types::Value>) {
        let r = self
            .with_db(move |c, _| Ok(c.execute(sql, rusqlite::params_from_iter(values))?))
            .await;
        if let Err(e) = r {
            tracing::warn!("Download Manager: couldn't update the database: {e:?}");
        }
        self.tell_pages("downloads", true);
    }

    async fn direct_set_status(&self, id: i64, status: &str, error: Option<String>) {
        use rusqlite::types::Value as V;
        self.direct_sql(
            "UPDATE direct_packages SET status = ?, error = ? WHERE id = ?",
            vec![V::Text(status.into()), error.map_or(V::Null, V::Text), V::Integer(id)],
        )
        .await;
    }

    pub async fn direct_control(&self, id: i64, action: &str) -> Result<(), AppError> {
        // Whatever the action, the downloads page shows it at once.
        self.tell_pages("downloads", true);
        let pkg = self.direct_get(id).await?.ok_or_else(|| bad("No such download"))?;
        match action {
            "pause" => {
                if pkg.status != "queued" && pkg.status != "downloading" {
                    return Err(bad("Only queued or running downloads can be paused"));
                }
                self.direct_set_status(id, "paused", None).await;
                if let Some((rid, token)) = &*self.direct.running.lock().await
                    && *rid == id
                {
                    token.cancel();
                }
                Ok(())
            }
            "resume" | "retry" => {
                if pkg.status == "imported" || pkg.status == "importing" {
                    return Err(bad("This one is already finished"));
                }
                self.with_db(move |c, _| {
                    c.execute(
                        "UPDATE direct_files SET status = 'queued', error = NULL WHERE package_id = ? AND status IN ('failed', 'downloading')",
                        [id],
                    )?;
                    c.execute("UPDATE direct_packages SET status = 'queued', error = NULL WHERE id = ?", [id])?;
                    Ok(())
                })
                .await?;
                self.direct_kick();
                Ok(())
            }
            _ => {
                if pkg.status == "importing" {
                    return Err(bad("Wait for the import to finish"));
                }
                let was_running = {
                    let running = self.direct.running.lock().await;
                    match &*running {
                        Some((rid, token)) if *rid == id => {
                            token.cancel();
                            true
                        }
                        _ => false,
                    }
                };
                // Wait for the download to let go of its files.
                while was_running && matches!(&*self.direct.running.lock().await, Some((rid, _)) if *rid == id) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                self.with_db(move |c, _| {
                    c.execute("DELETE FROM direct_files WHERE package_id = ?", [id])?;
                    c.execute("DELETE FROM direct_packages WHERE id = ?", [id])?;
                    Ok(())
                })
                .await?;
                let _ = tokio::fs::remove_dir_all(self.direct_staging(id)).await;
                Ok(())
            }
        }
    }

    /// After a restart: anything mid-download carries on from where its files stopped.
    pub async fn direct_resume_all(&self) -> Result<(), AppError> {
        self.with_db(|c, _| {
            c.execute(
                "UPDATE direct_packages SET status = 'queued' WHERE status IN ('downloading', 'importing')",
                [],
            )?;
            c.execute(
                "UPDATE direct_files SET status = 'queued' WHERE status = 'downloading'",
                [],
            )?;
            Ok(())
        })
        .await?;
        self.direct_kick();
        Ok(())
    }

    /// Starts the next queued game when nothing is running.
    pub fn direct_kick(&self) {
        let me = self.clone();
        tokio::spawn(async move { me.direct_start_next().await });
    }

    async fn direct_start_next(&self) {
        let mut running = self.direct.running.lock().await;
        if running.is_some() {
            return;
        }
        let next = self
            .with_db(|c, _| {
                Ok(c.query_row(
                    "SELECT * FROM direct_packages WHERE status = 'queued' ORDER BY id LIMIT 1",
                    [],
                    package_row,
                )
                .optional()?)
            })
            .await;
        let Ok(Some(next)) = next else { return };
        let token = CancellationToken::new();
        *running = Some((next.id, token.clone()));
        drop(running);
        let me = self.clone();
        tokio::spawn(async move {
            let (id, name) = (next.id, next.name.clone());
            if let Err(e) = me.direct_run(next, token).await {
                tracing::warn!("Direct download of {name} failed: {e}");
            }
            me.direct.live.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            *me.direct.running.lock().await = None;
            me.direct_kick();
        });
    }

    /// Waits until nothing is downloading or queued (tests).
    pub async fn direct_idle(&self) {
        loop {
            let busy = self.direct.running.lock().await.is_some();
            let queued: i64 = self
                .with_db(|c, _| {
                    Ok(c.query_row(
                        "SELECT COUNT(*) FROM direct_packages WHERE status = 'queued'",
                        [],
                        |r| r.get(0),
                    )?)
                })
                .await
                .unwrap_or(0);
            if !busy && queued == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn direct_failed(&self, title: &str, message: &str) {
        self.notify(
            "failed",
            &format!("Couldn't download {title}"),
            Some(message),
            Some("/downloads?tab=links"),
            AlertMeta::default(),
        )
        .await;
    }

    async fn direct_run(&self, pkg: PackageRow, token: CancellationToken) -> Result<(), String> {
        use rusqlite::types::Value as V;
        self.direct_set_status(pkg.id, "downloading", None).await;
        let dir = self.direct_staging(pkg.id).join(&pkg.name);
        tokio::fs::create_dir_all(&dir).await.map_err(|e| e.to_string())?;
        let id = pkg.id;
        let files = self
            .with_db(move |c, _| Ok(file_rows(c, id)?))
            .await
            .map_err(|e| e.message())?;
        let mut used: HashSet<String> = files
            .iter()
            .filter(|f| f.status == "done")
            .filter_map(|f| f.file_name.as_ref().map(|n| n.to_lowercase()))
            .collect();
        for f in &files {
            // A failed import throws the files away, so a retry downloads those again.
            if f.status == "done"
                && let Some(n) = &f.file_name
                && tokio::fs::metadata(dir.join(n)).await.is_ok()
            {
                continue;
            }
            if token.is_cancelled() {
                return Ok(());
            }
            if let Err(msg) = self.direct_fetch_file(pkg.id, f, &dir, &mut used, &token).await {
                if token.is_cancelled() {
                    // Paused or removed: keep the partial file so resuming carries on.
                    self.direct_sql(
                        "UPDATE direct_files SET status = 'queued' WHERE id = ? AND status = 'downloading'",
                        vec![V::Integer(f.id)],
                    )
                    .await;
                    return Ok(());
                }
                self.direct_sql(
                    "UPDATE direct_files SET status = 'failed', error = ? WHERE id = ?",
                    vec![V::Text(msg.clone()), V::Integer(f.id)],
                )
                .await;
                let label = f.file_name.clone().unwrap_or_else(|| f.url.clone());
                self.direct_set_status(pkg.id, "failed", Some(format!("{label}: {msg}")))
                    .await;
                self.direct_failed(&pkg.name, &msg).await;
                return Ok(());
            }
        }

        // Everything is down: import it like a finished torrent (unpack, tidy).
        self.direct_set_status(pkg.id, "importing", None).await;
        let mut names = Vec::new();
        if let Ok(mut rd) = tokio::fs::read_dir(&dir).await {
            while let Ok(Some(e)) = rd.next_entry().await {
                names.push(e.file_name());
            }
        }
        // An emulated game that's a single ROM or disc image goes in as that file.
        let source = if pkg.platform.is_some() && names.len() == 1 {
            dir.join(&names[0])
        } else {
            dir.clone()
        };
        let key = format!("direct:{}", pkg.id);
        let watcher = {
            let (me, key, id) = (self.clone(), key.clone(), pkg.id);
            tokio::spawn(async move {
                loop {
                    if let Some(p) = me.import_progress(&key) {
                        me.direct
                            .importing
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(id, p);
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            })
        };
        let result = self
            .import_downloaded(
                source,
                pkg.name.clone(),
                pkg.platform.clone(),
                2_000_000_000 + pkg.id as u64,
                key,
            )
            .await;
        watcher.abort();
        self.direct
            .importing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pkg.id);
        match result {
            Ok(target) => {
                let t = target.to_string_lossy().into_owned();
                self.direct_sql(
                    "UPDATE direct_packages SET status = 'imported', imported_path = ?, finished_at = ?, error = NULL WHERE id = ?",
                    vec![V::Text(t.clone()), V::Text(now()), V::Integer(pkg.id)],
                )
                .await;
                let _ = tokio::fs::remove_dir_all(self.direct_staging(pkg.id)).await;
                tracing::info!("Imported direct download {} to {t}", pkg.name);
            }
            Err(e) => {
                self.direct_set_status(pkg.id, "failed", Some(e.clone())).await;
                self.direct_failed(&pkg.name, &e).await;
            }
        }
        Ok(())
    }

    /// Downloads one file into dir, resuming a .part file when the host allows ranges.
    async fn direct_fetch_file(
        &self,
        pkg_id: i64,
        f: &FileRow,
        dir: &Path,
        used: &mut HashSet<String>,
        token: &CancellationToken,
    ) -> Result<(), String> {
        use rusqlite::types::Value as V;
        static TOTAL: LazyLock<Regex> = LazyLock::new(|| re(r"/(\d+)$"));
        static HTML: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)text/html"));
        self.direct_sql(
            "UPDATE direct_files SET status = 'downloading', error = NULL WHERE id = ?",
            vec![V::Integer(f.id)],
        )
        .await;
        let fetch = self.metadata.fetch.clone();
        // Direct links expire, so each file is resolved again right before it downloads.
        let link: ResolvedLink = tokio::select! {
            r = resolve_link(&f.url, fetch.as_ref()) => r?,
            _ = token.cancelled() => return Err("Stopped".into()),
        };
        let mut name = f.file_name.clone().or_else(|| link.file_name.clone());
        let part_of = |n: &str| dir.join(format!("{n}.part"));
        let have = match &name {
            Some(n) => tokio::fs::metadata(part_of(n))
                .await
                .map(|m| m.len() as i64)
                .unwrap_or(0),
            None => 0,
        };
        let mut req = Req::get(&link.url).header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) LootDen");
        for (k, v) in &link.headers {
            req = req.header(k, v.clone());
        }
        if have > 0 {
            req = req.header("Range", format!("bytes={have}-"));
        }
        let res = tokio::select! {
            r = fetch.open(req) => r?,
            _ = token.cancelled() => return Err("Stopped".into()),
        };
        let header = |n: &str| {
            res.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(n))
                .map(|(_, v)| v.clone())
        };
        if !(200..300).contains(&res.status) {
            return Err(format!("The file host answered HTTP {}", res.status));
        }
        if HTML
            .is_match(&header("content-type").unwrap_or_default())
            .unwrap_or(false)
        {
            return Err(
                "The host sent a web page instead of the file (the link may need a captcha or has expired)".into(),
            );
        }
        if f.file_name.is_none() {
            let n = disposition_name(header("content-disposition").as_deref())
                .or(name)
                .or_else(|| url_file_name(&link.url))
                .unwrap_or_else(|| format!("file-{}", f.position + 1));
            let base = Path::new(&n)
                .file_name()
                .map(|b| b.to_string_lossy().into_owned())
                .unwrap_or(n);
            let mut n = safe_name(&base);
            // Two links can carry the same name; keep both.
            if used.contains(&n.to_lowercase()) {
                n = format!("{}-{n}", f.position + 1);
            }
            name = Some(n);
        }
        let name = name.unwrap_or_default();
        used.insert(name.to_lowercase());
        let resumed = res.status == 206 && have > 0;
        let total = header("content-range").and_then(|r| TOTAL.captures(&r).ok().flatten().map(|c| c[1].to_string()));
        let size: Option<i64> = match total {
            Some(t) => t.parse().ok(),
            None => {
                let len: i64 = header("content-length")
                    .and_then(|l| l.trim().parse().ok())
                    .unwrap_or(0);
                Some(len + if resumed { have } else { 0 })
                    .filter(|n| *n != 0)
                    .or(link.size_bytes)
            }
        }
        .filter(|n| *n != 0);
        self.direct_sql(
            "UPDATE direct_files SET file_name = ?, size_bytes = ? WHERE id = ?",
            vec![
                V::Text(name.clone()),
                size.map_or(V::Null, V::Integer),
                V::Integer(f.id),
            ],
        )
        .await;

        let part = part_of(&name);
        let mut out = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(resumed)
            .truncate(!resumed)
            .open(&part)
            .await
            .map_err(|e| e.to_string())?;
        let mut received = if resumed { have } else { 0 };
        let mut live = Live {
            received,
            speed: 0,
            at: Instant::now(),
            mark: received,
        };
        self.direct
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pkg_id, live);
        let mut saved = Instant::now();
        let mut body = res.body;
        loop {
            let chunk = tokio::select! {
                c = body.next() => c,
                _ = token.cancelled() => return Err("Stopped".into()),
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk?;
            out.write_all(&chunk).await.map_err(|e| e.to_string())?;
            received += chunk.len() as i64;
            live.received = received;
            let elapsed = live.at.elapsed();
            if elapsed >= Duration::from_secs(1) {
                live.speed = ((received - live.mark) as f64 / elapsed.as_secs_f64()).round() as i64;
                live.at = Instant::now();
                live.mark = received;
            }
            self.direct
                .live
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pkg_id, live);
            if saved.elapsed() > Duration::from_secs(5) {
                saved = Instant::now();
                self.direct_sql(
                    "UPDATE direct_files SET received_bytes = ? WHERE id = ?",
                    vec![V::Integer(received), V::Integer(f.id)],
                )
                .await;
            }
        }
        out.flush().await.map_err(|e| e.to_string())?;
        drop(out);
        if let Some(size) = size
            && received < size
        {
            return Err(format!(
                "The download stopped early ({received} of {size} bytes); retry to carry on"
            ));
        }
        let problem = if lootden_shared::archives::archive_kind_of(&name).is_some() {
            let (p, n) = (part.clone(), name.clone());
            tokio::task::spawn_blocking(move || archive_problem_as(&p, &n))
                .await
                .ok()
                .flatten()
        } else if received == 0 {
            Some(format!("{name} is empty (0 bytes)"))
        } else {
            None
        };
        if let Some(problem) = problem {
            // Start over on retry rather than resuming a bad file.
            let _ = tokio::fs::remove_file(&part).await;
            return Err(problem);
        }
        tokio::fs::rename(&part, dir.join(&name))
            .await
            .map_err(|e| e.to_string())?;
        self.direct_sql(
            "UPDATE direct_files SET status = 'done', received_bytes = ?, size_bytes = COALESCE(size_bytes, ?) WHERE id = ?",
            vec![V::Integer(received), V::Integer(received), V::Integer(f.id)],
        )
        .await;
        Ok(())
    }
}

// ---- Routes ---------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/direct", get(list).post(add))
        .route("/api/direct/check", post(check))
        .route("/api/direct/{id}", post(control))
}

async fn list(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    Ok(Json(json!({ "hosts": HOSTS, "packages": state.direct_list().await? })))
}

async fn check(State(state): State<AppState>, _: Admin, Body(body): Body) -> Result<Json<Vec<LinkCheck>>, AppError> {
    Ok(Json(state.direct_check(str_of(&body["links"]).unwrap_or("")).await?))
}

async fn add(
    State(state): State<AppState>,
    Admin(p): Admin,
    Body(body): Body,
) -> Result<Json<DirectPackage>, AppError> {
    let user = p.user.as_ref().map(|u| u.id);
    Ok(Json(
        state
            .direct_add(
                str_of(&body["links"]).unwrap_or(""),
                str_of(&body["name"]),
                str_of(&body["platform"]),
                user,
            )
            .await?,
    ))
}

async fn control(
    State(state): State<AppState>,
    _: Admin,
    UrlPath(id): UrlPath<String>,
    Body(body): Body,
) -> Result<Json<Value>, AppError> {
    let action = str_of(&body["action"]).unwrap_or("");
    if !matches!(action, "pause" | "resume" | "retry" | "remove") {
        return Err(bad("action is pause, resume, retry or remove"));
    }
    // `Number("abc")` is NaN in TS, which finds no download.
    let id: i64 = id.parse().unwrap_or(-1);
    state.direct_control(id, action).await?;
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_games_from_their_files() {
        assert_eq!(package_name_from("Cool.Game.v1.2.part01.rar"), "Cool.Game.v1.2");
        assert_eq!(package_name_from("Thing.7z.001"), "Thing");
        assert_eq!(safe_name("  a:b?.. "), "a b");
        assert_eq!(safe_name("..."), "download");
    }
}
