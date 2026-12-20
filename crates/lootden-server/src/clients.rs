//! The desktop app, command-line client and Playnite plugin, hosted by the server so players can
//! grab them from the web UI: port of packages/server/src/clients/store.ts and
//! routes/clients.ts. Files live in `<data>/clients`: dropped in, uploaded from the admin page,
//! or fetched from the latest GitHub release. Older builds of the same kind are pruned, and once
//! an admin has fetched a release, newer ones are fetched by themselves.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path as UrlPath, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use fancy_regex::Regex;
use futures_util::StreamExt;
use futures_util::future::{BoxFuture, FutureExt, Shared};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::auth::Principal;
use crate::http::Admin;
use crate::metadata::http::{Req, SharedFetch};
use crate::{AppError, AppState};

const RELEASE_KEY: &str = "clients.release";

/// The GitHub release the hosted files came from, so newer ones can be fetched by themselves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseSource {
    pub repo: String,
    pub tag: String,
    pub fetched_at: String,
    pub checked_at: Option<String>,
}

/// A release fetch under way (or the last one). It can take many minutes (about a GB of
/// builds), longer than a reverse proxy waits for an answer, so it runs on its own and the
/// admin page asks how it's going.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseFetch {
    pub repo: String,
    pub tag: Option<String>,
    pub running: bool,
    /// App files in the release, and how many are in so far.
    pub total: usize,
    pub done: usize,
    /// The file downloading now.
    pub current: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub error: Option<String>,
    pub files: Vec<String>,
    pub removed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientFile {
    pub name: String,
    pub size: u64,
    pub modified_at: String,
    /// windows, linux, android, playnite or other.
    pub platform: &'static str,
    /// What the file is, in words for the downloads page.
    pub kind: String,
}

/// What a finished release fetch brought in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    pub tag: String,
    pub files: Vec<String>,
    pub removed: Vec<String>,
}

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

static ALLOWED: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)\.(exe|msi|appimage|deb|rpm|apk|zip|7z|tar\.gz|pext)$|^(gm|lootden)(-cli)?(-linux|-win)?[A-Za-z0-9_.-]*$")
});
// A release version in a file name: 0.37.0, v1.2.3, 0.38.0-rc.1. Arch tags like x86_64 don't match.
static VERSION: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?<![\d.])v?(\d+\.\d+\.\d+(?:-(?:alpha|beta|rc|pre)\.?\d*)?)(?![\d])"));
static ARM: LazyLock<Regex> = LazyLock::new(|| re(r"(arm64|aarch64)"));
static CLI_BARE: LazyLock<Regex> = LazyLock::new(|| re(r"^(gm|lootden)(\.exe)?$"));
static CLI_ARCHIVE: LazyLock<Regex> = LazyLock::new(|| re(r"^(gm|lootden-cli)[-_]"));
static X64: LazyLock<Regex> = LazyLock::new(|| re(r"x86[_-]64|amd64"));
static WORDS: LazyLock<Regex> = LazyLock::new(|| re(r"[-_.\s]+"));
static REPO: LazyLock<Regex> = LazyLock::new(|| re(r"^[\w.-]+/[\w.-]+$"));

const NAME_RULE: &str =
    "Only app files can be hosted: .exe, .msi, .AppImage, .deb, .rpm, .apk, .zip, .7z, .tar.gz, .pext or the gm binary";

/// Names the app and plugin files the release workflow produces; anything else is "Other".
pub fn describe(name: &str) -> (&'static str, String) {
    let n = name.to_lowercase();
    if n.ends_with(".pext") || n.contains("playnite") {
        return ("playnite", "Playnite plugin".into());
    }
    // ARM builds are for Linux handhelds (Armada OS, ROCKNIX); everything else is a normal x64 PC.
    let arm = if ARM.is_match(&n).unwrap_or(false) { ", ARM" } else { "" };
    if n.ends_with(".appimage") {
        return ("linux", format!("Desktop app (AppImage{arm})"));
    }
    if n.ends_with(".deb") {
        return ("linux", format!("Desktop app (Debian/Ubuntu package{arm})"));
    }
    if n.ends_with(".rpm") {
        return ("linux", "Desktop app (Fedora package)".into());
    }
    if n.ends_with(".apk") {
        return ("android", "Android app".into());
    }
    // The CLI: lootden(.exe) and lootden-cli-*, or gm from before the rename.
    if CLI_BARE.is_match(&n).unwrap_or(false) || CLI_ARCHIVE.is_match(&n).unwrap_or(false) {
        let platform = if n.contains("win") || n.ends_with(".exe") {
            "windows"
        } else {
            "linux"
        };
        return (
            platform,
            format!("Command-line client{}", if arm.is_empty() { "" } else { " (ARM)" }),
        );
    }
    if n.ends_with(".exe") || n.ends_with(".msi") {
        return (
            "windows",
            if n.contains("setup") {
                "Desktop app (installer)"
            } else {
                "Desktop app"
            }
            .into(),
        );
    }
    ("other", "Download".into())
}

/// The version in an app file's name, or None for files that don't carry one (the CLI archives).
pub fn file_version(name: &str) -> Option<String> {
    VERSION
        .captures(name)
        .ok()
        .flatten()
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

/// What a file is without its version, so builds of the same thing can be told apart from each
/// other: "LootDen-linux-arm64-0.35.0.AppImage" and "LootDen-0.38.0-linux-aarch64.AppImage" are
/// the same kind, while the x64 AppImage, the .deb and the portable .exe are each their own.
pub fn build_kind(name: &str) -> String {
    let n = name.to_lowercase();
    // JavaScript's replace with a plain regex changes the first match only.
    let n = VERSION.replace(&n, "-").into_owned();
    let n = match n.strip_suffix(".tar.gz") {
        Some(base) => format!("{base}.tgz"),
        None => n,
    };
    let n = X64.replace_all(&n, "x64").replace("aarch64", "arm64");
    let mut words: Vec<String> = WORDS
        .split(&n)
        .filter_map(Result::ok)
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect();
    words.sort();
    words.join(" ")
}

/// `localeCompare` with `numeric: true`, closely enough for pre-release tags (rc.2 < rc.10).
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn chunks(s: &str) -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = Vec::new();
        for c in s.chars() {
            let digit = c.is_ascii_digit();
            match out.last_mut() {
                Some((d, run)) if *d == digit => run.push(c),
                _ => out.push((digit, c.to_string())),
            }
        }
        out
    }
    let (ca, cb) = (chunks(a), chunks(b));
    for (x, y) in ca.iter().zip(cb.iter()) {
        let o = match (x, y) {
            ((true, p), (true, q)) => p.parse::<u128>().unwrap_or(0).cmp(&q.parse::<u128>().unwrap_or(0)),
            ((_, p), (_, q)) => p.to_lowercase().cmp(&q.to_lowercase()),
        };
        if o.is_ne() {
            return o;
        }
    }
    ca.len().cmp(&cb.len())
}

/// Compares two versions by number; a pre-release sorts before its release.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let split = |v: &str| {
        let v = v.strip_prefix(['v', 'V']).unwrap_or(v);
        match v.split_once('-') {
            Some((core, pre)) => (core.to_string(), pre.to_string()),
            None => (v.to_string(), String::new()),
        }
    };
    let ((ca, pa), (cb, pb)) = (split(a), split(b));
    let na: Vec<f64> = ca.split('.').map(|p| p.parse().unwrap_or(f64::NAN)).collect();
    let nb: Vec<f64> = cb.split('.').map(|p| p.parse().unwrap_or(f64::NAN)).collect();
    for i in 0..na.len().max(nb.len()) {
        let d = na.get(i).copied().unwrap_or(0.0) - nb.get(i).copied().unwrap_or(0.0);
        // NaN (a part that isn't a number) counts as equal, as in JavaScript.
        if d > 0.0 {
            return Ordering::Greater;
        }
        if d < 0.0 {
            return Ordering::Less;
        }
    }
    match (pa.is_empty(), pb.is_empty()) {
        _ if pa == pb => Ordering::Equal,
        (true, _) => Ordering::Greater,
        (_, true) => Ordering::Less,
        _ => natural_cmp(&pa, &pb),
    }
}

/// Of the versioned files, the ones a newer build of the same kind has replaced.
pub fn outdated(names: &[String]) -> Vec<String> {
    let mut newest: Vec<(String, String)> = Vec::new();
    for name in names {
        let Some(v) = file_version(name) else { continue };
        let k = build_kind(name);
        match newest.iter_mut().find(|(kind, _)| *kind == k) {
            Some((_, best)) => {
                if compare_versions(&v, &file_version(best).unwrap_or_default()).is_gt() {
                    *best = name.clone();
                }
            }
            None => newest.push((k, name.clone())),
        }
    }
    names
        .iter()
        .filter(|name| {
            file_version(name).is_some()
                && newest
                    .iter()
                    .find(|(k, _)| *k == build_kind(name))
                    .is_none_or(|(_, best)| best != *name)
        })
        .cloned()
        .collect()
}

/// Rejects names that could escape the folder or aren't app files.
pub fn check_name(name: &str) -> Result<&str, String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    if base != name || base.starts_with('.') || !ALLOWED.is_match(base).unwrap_or(false) {
        return Err(NAME_RULE.into());
    }
    Ok(base)
}

fn now_iso() -> String {
    crate::scanner::iso_time(crate::scanner::round_ms(SystemTime::now()))
}

type Running = Shared<BoxFuture<'static, Result<Fetched, String>>>;

/// The hosted files and the release fetch, shared by the routes and the daily check.
pub struct ClientDownloads {
    pub dir: PathBuf,
    fetch: SharedFetch,
    job: Mutex<Option<ReleaseFetch>>,
    running: Mutex<Option<Running>>,
}

impl ClientDownloads {
    pub fn new(data_dir: &Path, fetch: SharedFetch) -> Self {
        Self {
            dir: data_dir.join("clients"),
            fetch,
            job: Mutex::new(None),
            running: Mutex::new(None),
        }
    }

    pub fn path(&self, name: &str) -> Result<PathBuf, String> {
        Ok(self.dir.join(check_name(name)?))
    }

    /// Windows first, then Linux, Android, Playnite and the rest; per platform the desktop app
    /// before the command-line client and other files.
    pub fn list(&self) -> Vec<ClientFile> {
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out: Vec<ClientFile> = rd
            .filter_map(Result::ok)
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || name.ends_with(".part") {
                    return None;
                }
                let meta = e.metadata().ok().filter(|m| m.is_file())?;
                Some(file_entry(name, &meta))
            })
            .collect();
        let order = |p: &str| {
            ["windows", "linux", "android", "playnite", "other"]
                .iter()
                .position(|x| *x == p)
                .unwrap_or(4)
        };
        let rank = |f: &ClientFile| usize::from(!f.kind.starts_with("Desktop"));
        out.sort_by(|a, b| {
            order(a.platform)
                .cmp(&order(b.platform))
                .then(rank(a).cmp(&rank(b)))
                .then_with(|| natural_cmp(&a.name, &b.name))
        });
        out
    }

    /// Writes a file through `<name>.part`, so a half-written one is never listed.
    pub async fn save(
        &self,
        name: &str,
        mut body: impl futures_util::Stream<Item = Result<Vec<u8>, String>> + Unpin,
    ) -> Result<ClientFile, String> {
        let file = self.path(name)?;
        tokio::fs::create_dir_all(&self.dir).await.map_err(|e| e.to_string())?;
        let part = PathBuf::from(format!("{}.part", file.display()));
        let written = async {
            let mut out = tokio::fs::File::create(&part).await.map_err(|e| e.to_string())?;
            while let Some(chunk) = body.next().await {
                out.write_all(&chunk?).await.map_err(|e| e.to_string())?;
            }
            out.flush().await.map_err(|e| e.to_string())?;
            drop(out);
            tokio::fs::rename(&part, &file).await.map_err(|e| e.to_string())
        }
        .await;
        if let Err(e) = written {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(e);
        }
        let meta = tokio::fs::metadata(&file).await.map_err(|e| e.to_string())?;
        Ok(file_entry(check_name(name)?.to_string(), &meta))
    }

    pub async fn remove(&self, name: &str) -> Result<(), String> {
        match tokio::fs::remove_file(self.path(name)?).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }

    /// Deletes builds that a newer version of the same kind has replaced, so the downloads list
    /// holds one of each. Returns what was removed.
    pub async fn prune(&self) -> Vec<String> {
        let names: Vec<String> = self.list().into_iter().map(|f| f.name).collect();
        let mut removed = Vec::new();
        for f in outdated(&names) {
            if self.remove(&f).await.is_ok() {
                removed.push(f);
            }
        }
        removed
    }

    /// The release fetch under way, or the last one since the server started.
    pub fn fetch_status(&self) -> Option<ReleaseFetch> {
        self.job.lock().expect("job lock").clone()
    }

    /// Starts fetching a repository's latest release and returns once it's under way. A fetch
    /// already running carries on (and is what's returned).
    pub fn start_fetch(self: &Arc<Self>, repo: &str, db: AppState) -> ReleaseFetch {
        let run = self.fetch_release(repo, db);
        tokio::spawn(async move {
            let _ = run.await;
        });
        self.fetch_status().expect("a fetch was started")
    }

    /// Downloads the assets of a GitHub repository's latest release, replacing files with the
    /// same name and older versions of the same builds. Only one runs at a time: a second call
    /// joins the first.
    pub fn fetch_release(self: &Arc<Self>, repo: &str, state: AppState) -> Running {
        let mut slot = self.running.lock().expect("running lock");
        if let Some(r) = slot.as_ref().filter(|r| r.peek().is_none()) {
            return r.clone();
        }
        *self.job.lock().expect("job lock") = Some(ReleaseFetch {
            repo: repo.to_string(),
            tag: None,
            running: true,
            total: 0,
            done: 0,
            current: None,
            started_at: now_iso(),
            finished_at: None,
            error: None,
            files: Vec::new(),
            removed: Vec::new(),
        });
        let (me, repo) = (self.clone(), repo.to_string());
        let run = async move {
            let result = me.download(&repo, &state).await;
            let mut job = me.job.lock().expect("job lock");
            if let Some(j) = job.as_mut() {
                j.running = false;
                j.current = None;
                j.finished_at = Some(now_iso());
                match &result {
                    Ok(r) => j.removed = r.removed.clone(),
                    Err(e) => j.error = Some(e.clone()),
                }
            }
            result
        }
        .boxed()
        .shared();
        *slot = Some(run.clone());
        run
    }

    fn update(&self, f: impl FnOnce(&mut ReleaseFetch)) {
        if let Some(j) = self.job.lock().expect("job lock").as_mut() {
            f(j);
        }
    }

    async fn download(&self, repo: &str, state: &AppState) -> Result<Fetched, String> {
        let (tag, assets) = self.latest(repo).await?;
        self.update(|j| j.tag = Some(tag.clone()));
        let wanted: Vec<(String, String)> = assets
            .into_iter()
            .filter_map(|(name, url)| check_name(&name).ok().map(|n| (n.to_string(), url)))
            .collect();
        if wanted.is_empty() {
            return Err(format!("Release {tag} has no app files attached"));
        }
        self.update(|j| j.total = wanted.len());
        let mut files = Vec::new();
        for (name, url) in wanted {
            self.update(|j| j.current = Some(name.clone()));
            let res = self.fetch.open(Req::get(&url).header("User-Agent", "lootden")).await?;
            if !(200..300).contains(&res.status) {
                return Err(format!("Downloading {name} failed ({})", res.status));
            }
            self.save(&name, res.body).await?;
            files.push(name.clone());
            self.update(|j| {
                j.files.push(name.clone());
                j.done += 1;
            });
        }
        let at = now_iso();
        let src = ReleaseSource {
            repo: repo.to_string(),
            tag: tag.clone(),
            fetched_at: at.clone(),
            checked_at: Some(at),
        };
        remember(state, src).await;
        Ok(Fetched {
            tag,
            files,
            removed: self.prune().await,
        })
    }

    /// The latest release's tag and its assets (name, download address).
    async fn latest(&self, repo: &str) -> Result<(String, Vec<(String, String)>), String> {
        if !REPO.is_match(repo).unwrap_or(false) {
            return Err("Enter the repository as \"owner/name\"".into());
        }
        let req = Req::get(format!("https://api.github.com/repos/{repo}/releases/latest"))
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", "lootden")
            .timeout(Duration::from_secs(20));
        let res = self.fetch.fetch(req).await?;
        if res.status == 404 {
            return Err(format!(
                "{repo} has no published release (or the repository is private)"
            ));
        }
        if !res.ok() {
            return Err(format!("GitHub answered {}", res.status));
        }
        let v: Value = serde_json::from_slice(&res.body).map_err(|e| e.to_string())?;
        let tag = v["tag_name"].as_str().unwrap_or_default().to_string();
        let assets = v["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| {
                Some((
                    a["name"].as_str()?.to_string(),
                    a["browser_download_url"].as_str()?.to_string(),
                ))
            })
            .collect();
        Ok((tag, assets))
    }

    /// Once an admin has fetched a release, newer ones are fetched by themselves, so the
    /// desktop apps (which update from this server) pick them up. Returns the new tag, or None.
    /// Old builds left over from before pruning existed are cleared on each check too.
    pub async fn refresh(self: &Arc<Self>, state: &AppState) -> Result<Option<String>, String> {
        self.prune().await;
        let Some(src) = source(state).await else {
            return Ok(None);
        };
        let (tag, _) = self.latest(&src.repo).await?;
        if tag == src.tag {
            remember(
                state,
                ReleaseSource {
                    checked_at: Some(now_iso()),
                    ..src
                },
            )
            .await;
            return Ok(None);
        }
        Ok(Some(self.fetch_release(&src.repo, state.clone()).await?.tag))
    }
}

fn file_entry(name: String, meta: &std::fs::Metadata) -> ClientFile {
    let (platform, kind) = describe(&name);
    ClientFile {
        modified_at: crate::scanner::iso_time(crate::scanner::round_ms(
            meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        )),
        size: meta.len(),
        name,
        platform,
        kind,
    }
}

/// The release the files came from, when an admin fetched one.
pub async fn source(state: &AppState) -> Option<ReleaseSource> {
    state
        .with_db(|c, _| Ok(serde_json::from_value::<ReleaseSource>(crate::settings_row::load(c, RELEASE_KEY)).ok()))
        .await
        .ok()
        .flatten()
}

async fn remember(state: &AppState, src: ReleaseSource) {
    let v = serde_json::to_value(&src).unwrap_or_default();
    let _ = state
        .with_db(move |c, _| Ok(crate::settings_row::save(c, RELEASE_KEY, &v)?))
        .await;
}

/// JavaScript's `encodeURIComponent`, for the download's file name.
fn encode_component(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

// ---- Routes -------------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/clients", get(list))
        .route("/api/clients/source", get(source_route))
        .route("/api/clients/github", get(fetch_status).post(start_fetch))
        .route(
            "/api/clients/{name}",
            get(download)
                .put(upload)
                .delete(remove)
                .layer(axum::extract::DefaultBodyLimit::disable()),
        )
}

async fn list(State(state): State<AppState>, _: Principal) -> Json<Vec<ClientFile>> {
    let clients = state.clients.clone();
    Json(
        tokio::task::spawn_blocking(move || clients.list())
            .await
            .unwrap_or_default(),
    )
}

/// Where the files came from and when the server last looked for a newer release.
async fn source_route(State(state): State<AppState>, _: Principal) -> Json<Option<ReleaseSource>> {
    Json(source(&state).await)
}

async fn download(
    State(state): State<AppState>,
    _: Principal,
    UrlPath(name): UrlPath<String>,
) -> Result<Response, AppError> {
    let file = state.clients.path(&name).map_err(AppError::BadRequest)?;
    let meta = tokio::fs::metadata(&file)
        .await
        .ok()
        .filter(|m| m.is_file())
        .ok_or_else(|| AppError::NotFound("No such file".into()))?;
    let f = tokio::fs::File::open(&file)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let body = Body::from_stream(tokio_util::io::ReaderStream::new(f));
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CONTENT_LENGTH, meta.len().to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename*=UTF-8''{}", encode_component(&name)),
            ),
        ],
        body,
    )
        .into_response())
}

// Upload: PUT the raw file body (application/octet-stream).
async fn upload(
    State(state): State<AppState>,
    _: Admin,
    UrlPath(name): UrlPath<String>,
    body: Body,
) -> Result<Json<ClientFile>, AppError> {
    let stream = body
        .into_data_stream()
        .map(|c| c.map(|b| b.to_vec()).map_err(|e| e.to_string()));
    state
        .clients
        .save(&name, stream)
        .await
        .map(Json)
        .map_err(AppError::BadRequest)
}

async fn remove(
    State(state): State<AppState>,
    _: Admin,
    UrlPath(name): UrlPath<String>,
) -> Result<Json<Value>, AppError> {
    state.clients.remove(&name).await.map_err(AppError::BadRequest)?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Deserialize)]
struct FetchBody {
    #[serde(default)]
    repo: Option<Value>,
}

/// Starts fetching the latest GitHub release and answers right away (202): the downloads take
/// longer than a reverse proxy waits, so the page follows `GET /api/clients/github`.
async fn start_fetch(
    State(state): State<AppState>,
    _: Admin,
    body: Option<Json<FetchBody>>,
) -> Result<Response, AppError> {
    let repo = match body.and_then(|Json(b)| b.repo) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    if !REPO.is_match(&repo).unwrap_or(false) {
        return Err(AppError::BadRequest("Enter the repository as \"owner/name\"".into()));
    }
    let job = state.clients.start_fetch(&repo, state.clone());
    Ok((StatusCode::ACCEPTED, Json(job)).into_response())
}

/// How the release fetch is going (null when none has run since the server started).
async fn fetch_status(State(state): State<AppState>, _: Admin) -> Json<Option<ReleaseFetch>> {
    Json(state.clients.fetch_status())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_files_like_the_ts_server() {
        assert_eq!(
            describe("LootDen-linux-arm64-0.35.0.AppImage"),
            ("linux", "Desktop app (AppImage, ARM)".into())
        );
        assert_eq!(
            describe("LootDen-0.35.0-linux-arm64.deb"),
            ("linux", "Desktop app (Debian/Ubuntu package, ARM)".into())
        );
        assert_eq!(
            describe("lootden-cli-linux-arm64.tar.gz"),
            ("linux", "Command-line client (ARM)".into())
        );
        assert_eq!(
            describe("LootDen-0.35.0-linux-x86_64.AppImage").1,
            "Desktop app (AppImage)"
        );
        assert_eq!(
            describe("LootDen-0.35.0-linux-amd64.deb").1,
            "Desktop app (Debian/Ubuntu package)"
        );
        assert_eq!(describe("lootden-cli-linux-x64.tar.gz").1, "Command-line client");
        for n in ["lootden.exe", "lootden-cli-win-x64.zip", "gm.exe", "gm-win-x64.zip"] {
            assert_eq!(describe(n).1, "Command-line client", "{n}");
        }
        assert_eq!(describe("lootden-cli-linux-x64.tar.gz").0, "linux");
        assert_eq!(describe("LootDen-Setup-0.7.0.exe").1, "Desktop app (installer)");
        assert_eq!(describe("LootDen-0.32.0.apk"), ("android", "Android app".into()));
        assert_eq!(
            describe("LootDen-Playnite-0.37.0.pext"),
            ("playnite", "Playnite plugin".into())
        );
    }

    #[test]
    fn only_app_files_are_hosted() {
        assert!(check_name("LootDen-Setup-0.37.0.exe").is_ok());
        assert!(check_name("lootden").is_ok());
        assert!(check_name("../secret.exe").is_err());
        assert!(check_name(".hidden.exe").is_err());
        assert!(check_name("notes.txt").is_err());
    }
}
