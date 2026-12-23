//! Copying games between PCs at home (TS `peer.ts`): a PC shares its installed games over the
//! LAN, and another copies a game from it, already unpacked, with a ticket the server signed.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use lootden_shared::safe_folder_name;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use super::downloader::{Download, download_file};
use super::installer::{InstallEvent, InstallOptions, finish_install};
use super::throttle::RateLimiter;
use super::verify::list_game_files;
use super::{Error, Result, Signal};
use crate::{Client, encode_component};

pub const PEER_PORT: u16 = 47631;
const PREFIX: &str = "/lootden-peer/v1/games/";

/// Where another PC in the house shares a game (`POST /api/games/:id/peer-source`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerSource {
    pub device: String,
    pub urls: Vec<String>,
    pub ticket: String,
    pub version: Option<String>,
}

/// Base64url as Node's `Buffer.from(s, "base64url")` reads it (padding or not).
fn b64(s: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).ok()
}

/// Checks a ticket the server signed for this PC: the right game, not expired, untouched.
/// `now_ms` is milliseconds since 1970.
pub fn check_ticket(ticket: &str, key: &str, game_id: &str, now_ms: u128) -> bool {
    let mut parts = ticket.split('.');
    let (Some(payload), Some(sig)) = (parts.next(), parts.next()) else {
        return false;
    };
    if payload.is_empty() || sig.is_empty() || key.is_empty() {
        return false;
    }
    let (Some(k), Some(got)) = (b64(key), b64(sig)) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(&k) else {
        return false;
    };
    mac.update(payload.as_bytes());
    if mac.verify_slice(&got).is_err() {
        return false;
    }
    #[derive(Deserialize)]
    struct T {
        g: Option<String>,
        exp: Option<f64>,
    }
    let Some(t) = b64(payload).and_then(|p| serde_json::from_slice::<T>(&p).ok()) else {
        return false;
    };
    t.g.as_deref() == Some(game_id) && t.exp.is_some_and(|e| (e * 1000.0) as u128 > now_ms)
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

type KeyFn = Arc<dyn Fn() -> Option<String> + Send + Sync>;
type DirFn = Arc<dyn Fn(String) -> std::pin::Pin<Box<dyn Future<Output = Option<PathBuf>> + Send>> + Send + Sync>;
use std::future::Future;

#[derive(Clone)]
pub struct PeerShareOptions {
    /// The key the server gave this PC (it changes only if the server forgets the PC).
    pub key: KeyFn,
    /// Where a LootDen game is installed on this PC, or None.
    pub game_dir: DirFn,
    /// 0 picks a free port.
    pub port: u16,
    /// Uploads to other PCs share this PC's speed limit.
    pub limiter: Option<RateLimiter>,
}

/// How long a game's file list is reused for file requests (a copy asks for the list again at
/// its start).
const LIST_TTL: Duration = Duration::from_secs(10 * 60);

/// A game's files (path, size), keyed by its folder, with when the list was made.
type FileLists = Arc<std::sync::Mutex<HashMap<PathBuf, (std::time::Instant, Arc<Vec<(String, u64)>>)>>>;

#[derive(Clone)]
struct Shared {
    opts: PeerShareOptions,
    active: Arc<AtomicUsize>,
    /// Each game's file list, kept while another PC copies it. Building the list stats every
    /// file, so doing it for every file request made a copy of an N-file game cost N² stats.
    lists: FileLists,
}

impl Shared {
    /// The game's files that are still there: a damaged install shares what it has, and the
    /// copying PC checks sizes.
    fn file_list(&self, dir: &Path, fresh: bool) -> Result<Arc<Vec<(String, u64)>>> {
        let at = std::time::Instant::now();
        {
            let mut lists = self.lists.lock().unwrap_or_else(|e| e.into_inner());
            lists.retain(|_, (made, _)| at.duration_since(*made) <= LIST_TTL);
            if !fresh && let Some((_, files)) = lists.get(dir) {
                return Ok(files.clone());
            }
        }
        let files = Arc::new(list_game_files(dir)?);
        self.lists
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(dir.to_path_buf(), (at, files.clone()));
        Ok(files)
    }
}

/// Shares this PC's installed LootDen games with the other PCs in the house: they copy a game
/// from here instead of downloading it from the server. Only with a ticket the server signed for
/// that game, and only the game's own files (the list made when it was installed).
pub struct PeerShare {
    shared: Shared,
    server: Option<(SocketAddr, tokio::task::JoinHandle<()>)>,
}

fn fail(status: StatusCode, message: &str) -> Response {
    (status, axum::Json(serde_json::json!({ "error": message }))).into_response()
}

#[derive(Deserialize)]
struct Q {
    t: Option<String>,
    p: Option<String>,
}

async fn handle(
    State(s): State<Shared>,
    UrlPath((id, what)): UrlPath<(String, String)>,
    Query(q): Query<Q>,
    headers: HeaderMap,
) -> Response {
    let ok = (s.opts.key)().is_some_and(|k| check_ticket(q.t.as_deref().unwrap_or(""), &k, &id, now_ms()));
    if !ok {
        return fail(
            StatusCode::FORBIDDEN,
            "That ticket isn't for this game, or it's expired",
        );
    }
    let Some(dir) = (s.opts.game_dir)(id.clone()).await else {
        return fail(StatusCode::NOT_FOUND, "That game isn't installed here any more");
    };
    if what == "files" {
        // A copy starts here, so the list is always made fresh.
        let Ok(files) = s.file_list(&dir, true) else {
            return fail(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't share that file");
        };
        let list: Vec<_> = files
            .iter()
            .map(|(p, size)| serde_json::json!({ "path": p, "size": size }))
            .collect();
        return axum::Json(serde_json::json!({ "files": list })).into_response();
    }
    if what != "file" {
        return fail(StatusCode::NOT_FOUND, "Not found");
    }
    let rel = q.p.unwrap_or_default();
    let listed = |fresh: bool| {
        s.file_list(&dir, fresh)
            .is_ok_and(|files| files.iter().any(|(p, _)| *p == rel))
    };
    if !listed(false) && !listed(true) {
        return fail(StatusCode::NOT_FOUND, "Not one of the game's files");
    }
    if rel.split('/').any(|x| x == ".." || x.is_empty()) || rel.contains(':') {
        return fail(StatusCode::FORBIDDEN, "Refusing that path");
    }
    let mut full = dir.clone();
    full.extend(rel.split('/'));
    let Ok(mut file) = tokio::fs::File::open(&full).await else {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't share that file");
    };
    let size = file.metadata().await.map(|m| m.len()).unwrap_or(0);
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("bytes="))
        .and_then(|v| v.strip_suffix('-'))
        .and_then(|v| v.parse::<u64>().ok());
    let start = range.unwrap_or(0);
    if start > size {
        return Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(header::CONTENT_RANGE, format!("bytes */{size}"))
            .body(Body::empty())
            .unwrap_or_default();
    }
    let mut b = Response::builder()
        .status(if range.is_some() {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, (size - start).to_string());
    if range.is_some() {
        b = b.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{size}", size.saturating_sub(1)),
        );
    }
    if start == size {
        return b.body(Body::empty()).unwrap_or_default();
    }
    if file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't share that file");
    }
    let limiter = s.opts.limiter.clone();
    let active = s.active.clone();
    active.fetch_add(1, Ordering::SeqCst);
    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<Vec<u8>>>(4);
    tokio::spawn(async move {
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            match file.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if let Some(l) = &limiter {
                        l.take(n).await;
                    }
                    if tx.send(Ok(buf[..n].to_vec())).await.is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(e)).await;
                    break;
                }
            }
        }
        active.fetch_sub(1, Ordering::SeqCst);
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|x| (x, rx)) });
    b.body(Body::from_stream(stream)).unwrap_or_default()
}

impl PeerShare {
    pub fn new(opts: PeerShareOptions) -> Self {
        Self {
            shared: Shared {
                opts,
                active: Arc::new(AtomicUsize::new(0)),
                lists: FileLists::default(),
            },
            server: None,
        }
    }

    pub fn port(&self) -> Option<u16> {
        self.server.as_ref().map(|s| s.0.port())
    }

    /// Starts sharing on all addresses; answers the port.
    pub async fn start(&mut self) -> Result<u16> {
        if let Some(p) = self.port() {
            return Ok(p);
        }
        let router = axum::Router::new()
            .route(&format!("{PREFIX}{{id}}/{{what}}"), axum::routing::get(handle))
            .fallback(|| async { fail(StatusCode::NOT_FOUND, "Not found") })
            .with_state(self.shared.clone());
        let listener = tokio::net::TcpListener::bind(("0.0.0.0", self.shared.opts.port)).await?;
        let addr = listener.local_addr()?;
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        self.server = Some((addr, task));
        Ok(addr.port())
    }

    pub fn stop(&mut self) {
        if let Some((_, t)) = self.server.take() {
            t.abort();
        }
    }

    /// Copies going to other PCs right now.
    pub fn busy(&self) -> usize {
        self.shared.active.load(Ordering::SeqCst)
    }
}

impl Drop for PeerShare {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The private IPv4 addresses other PCs at home can reach this one on (from the system's
/// routing choice; an empty list when it has none).
pub fn lan_addresses() -> Vec<String> {
    // Without a network-interfaces crate: the address the system would use to reach the LAN.
    let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") else {
        return vec![];
    };
    if sock.connect("192.168.0.1:9").is_err() {
        return vec![];
    }
    let Ok(addr) = sock.local_addr() else { return vec![] };
    let ip = addr.ip().to_string();
    let private = ip.starts_with("10.")
        || ip.starts_with("192.168.")
        || ip.starts_with("100.")
        || (ip.starts_with("172.")
            && ip
                .split('.')
                .nth(1)
                .and_then(|x| x.parse::<u8>().ok())
                .is_some_and(|n| (16..=31).contains(&n)));
    if private { vec![ip] } else { vec![] }
}

/// Asks the server which PC at home can share a game (None when none can, or the server is
/// older than LAN copies).
pub async fn peer_source(client: &Client, game_id: &str, device: &str) -> Result<Option<PeerSource>> {
    let mut req = client
        .http
        .post(client.join(&format!("/api/games/{}/peer-source", encode_component(game_id))))
        .json(&serde_json::json!({ "device": device }));
    if let Some(t) = client.token() {
        req = req.bearer_auth(t);
    }
    let res = req.send().await?;
    if matches!(res.status().as_u16(), 400 | 404) {
        return Ok(None);
    }
    Client::answer(res).await.map(Some).map_err(Error::from)
}

/// Told which PC a copy comes from.
pub type OnPeer = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone)]
pub struct PeerInstallOptions {
    pub install_dir: PathBuf,
    pub device: Option<String>,
    pub signal: Option<Signal>,
    pub limiter: Option<RateLimiter>,
    pub on_event: Option<super::installer::OnEvent>,
    /// Told which PC the copy comes from.
    pub on_peer: Option<OnPeer>,
}

impl PeerInstallOptions {
    pub fn new(install_dir: impl Into<PathBuf>) -> Self {
        Self {
            install_dir: install_dir.into(),
            device: None,
            signal: None,
            limiter: None,
            on_event: None,
            on_peer: None,
        }
    }
}

#[derive(Deserialize)]
struct FileList {
    files: Vec<PeerFile>,
}

#[derive(Deserialize)]
struct PeerFile {
    path: String,
    size: u64,
}

/// Copies a game from another PC in the house (already unpacked, so nothing to extract), then
/// finishes the install like a download from the server would. Fails when the PC can't be
/// reached, so the caller can fall back to the server.
pub async fn install_from_peer(
    client: &Client,
    game_id: &str,
    source: &PeerSource,
    opts: &PeerInstallOptions,
) -> Result<PathBuf> {
    let game = client.game(game_id).await?;
    let q = format!("t={}", encode_component(&source.ticket));
    let mut found: Option<(String, Vec<PeerFile>)> = None;
    let http = reqwest::Client::builder().timeout(Duration::from_secs(5)).build()?;
    for u in &source.urls {
        let url = format!("{u}{PREFIX}{}/files?{q}", encode_component(game_id));
        let res = tokio::select! {
            r = http.get(&url).send() => r,
            r = super::aborted(opts.signal.as_ref()) => return Err(Error::Aborted(r)),
        };
        let Ok(res) = res else { continue };
        if !res.status().is_success() {
            continue;
        }
        if let Ok(list) = res.json::<FileList>().await {
            found = Some((u.clone(), list.files));
            break;
        }
    }
    let Some((base, files)) = found.filter(|(_, f)| !f.is_empty()) else {
        return Err(Error::failed(format!(
            "Couldn't reach {} on the network",
            source.device
        )));
    };
    let game_dir = opts.install_dir.join(safe_folder_name(&game.summary.title));
    let existed = game_dir.exists();
    std::fs::create_dir_all(&game_dir)?;
    let result = copy_all(client, &game, &game_dir, &base, &files, source, opts, &q).await;
    if result.is_err() && !existed && !opts.signal.as_ref().is_some_and(Signal::is_aborted) {
        // A half copy would get in the way of downloading from the server instead. Not when
        // paused or stopped by the download window: it resumes from here.
        let _ = std::fs::remove_dir_all(&game_dir);
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn copy_all(
    client: &Client,
    game: &lootden_shared::GameDetail,
    game_dir: &Path,
    base: &str,
    files: &[PeerFile],
    source: &PeerSource,
    opts: &PeerInstallOptions,
    q: &str,
) -> Result<PathBuf> {
    let emit = |e: InstallEvent| {
        if let Some(f) = &opts.on_event {
            f(e)
        }
    };
    let total: u64 = files.iter().map(|f| f.size).sum();
    if let Ok(free) = fs4::available_space(game_dir)
        && free < total
    {
        return Err(Error::failed(format!(
            "Not enough space in {}: need {total} bytes",
            opts.install_dir.display()
        )));
    }
    if let Some(f) = &opts.on_peer {
        f(&source.device);
    }
    emit(InstallEvent::Start {
        game: Box::new(game.clone()),
        game_dir: game_dir.to_path_buf(),
    });
    // The peer's server doesn't take the LootDen token: a client without one.
    let anon = Client::new(base);
    for (index, f) in files.iter().enumerate() {
        if f.path.split('/').any(|x| x == ".." || x.is_empty()) || f.path.contains(':') || f.path.starts_with('/') {
            return Err(Error::failed(format!(
                "Refusing unsafe path from {}: {}",
                source.device, f.path
            )));
        }
        let mut dest = game_dir.to_path_buf();
        dest.extend(f.path.split('/'));
        let url = format!(
            "{base}{PREFIX}{}/file?{q}&p={}",
            encode_component(&game.summary.id),
            encode_component(&f.path)
        );
        download_file(
            &Download {
                client: &anon,
                url,
                dest: &dest,
                expected_size: f.size,
                signal: opts.signal.as_ref(),
                limiter: opts.limiter.as_ref(),
            },
            &mut |received, size| {
                emit(InstallEvent::Download {
                    file: f.path.clone(),
                    index,
                    count: files.len(),
                    received,
                    total: size,
                })
            },
        )
        .await?;
    }
    let mut io = InstallOptions::new(&opts.install_dir);
    io.device = opts.device.clone();
    io.on_event = opts.on_event.clone();
    finish_install(client, game, game_dir, &io).await?;
    emit(InstallEvent::Done {
        game_dir: game_dir.to_path_buf(),
    });
    Ok(game_dir.to_path_buf())
}

/// Signs a ticket as the server does (tests and tools): base64url(JSON {g, exp}) "." HMAC.
pub fn sign_ticket(key: &str, game_id: &str, exp_secs: u64) -> String {
    let payload = URL_SAFE_NO_PAD.encode(serde_json::json!({ "g": game_id, "exp": exp_secs }).to_string());
    let k = b64(key).unwrap_or_default();
    let mut mac = Hmac::<Sha256>::new_from_slice(&k).expect("any key length");
    mac.update(payload.as_bytes());
    format!("{payload}.{}", URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tickets_are_for_one_game_expire_and_cant_be_changed() {
        let key = URL_SAFE_NO_PAD.encode([7u8; 32]);
        let now = now_ms();
        let exp = (now / 1000) as u64 + 6 * 3600;
        let t = sign_ticket(&key, "g1", exp);
        assert!(check_ticket(&t, &key, "g1", now));
        assert!(!check_ticket(&t, &key, "another-game", now), "for this game only");
        assert!(!check_ticket(&t, &key, "g1", now + 7 * 3600 * 1000), "expires");
        let (payload, sig) = t.split_once('.').unwrap();
        let forged = format!(
            "{payload}.{}{}",
            if sig.starts_with('A') { 'B' } else { 'A' },
            &sig[1..]
        );
        assert!(!check_ticket(&forged, &key, "g1", now), "can't be changed");
        assert!(!check_ticket("x.y", &key, "g1", now));
        assert!(!check_ticket(&t, "", "g1", now));
    }
}
