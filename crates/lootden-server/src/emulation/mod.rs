//! The Emulation section: systems in the library, the emulators for them, shared BIOS files,
//! recomps, ROM checks, PS3 licences, playing in the browser and linked arcade races.
//! Ports packages/server/src/routes/{emulation,arcade,licences}.ts and src/emulation/.

pub mod arcade;
pub mod bios;
pub mod licences;
pub mod play;
pub mod recomp_cache;
pub mod romcheck;

use std::collections::HashMap;
use std::sync::Mutex;

use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use futures_util::StreamExt;
use lootden_shared::emulation::{EMULATORS_JSON, PLATFORMS, PLATFORMS_JSON, ServerBiosFile};
use lootden_shared::licences::{LICENCE_PLATFORMS, RAP_BYTES};
use lootden_shared::platforms::ARCADE_PLATFORM as ARCADE_PLATFORM_ID;
use lootden_shared::recomps::{RECOMPS_JSON, RecompArch, RecompOs, clean_custom_recomp, recomp_info};
use lootden_shared::romcheck::RomCheckProgress;
use lootden_shared::{GameDetail, PackageKind};
use rusqlite::Connection;
use serde_json::{Value, json};
use tokio_util::io::ReaderStream;

use crate::http::{Admin, Body as JsonBody, decoded_path, uri_component};
use crate::library::GameQuery;
use crate::metadata::http::SharedFetch;
use crate::{AppError, AppState, Principal, settings_row};

const CUSTOM_RECOMPS: &str = "recomps.custom";
/// Enough for any library; each one is a GitHub repo the desktop apps check.
const MAX_CUSTOM_RECOMPS: usize = 50;

/// What the emulation routes keep between requests.
pub struct Emulation {
    pub ps2_dir: Option<std::path::PathBuf>,
    pub emulatorjs_data: String,
    pub recomps: recomp_cache::RecompCache,
    pub lobbies: arcade::Lobbies,
    rom_progress: Mutex<RomCheckProgress>,
}

impl Emulation {
    pub fn new(config: &crate::Config, fetch: SharedFetch) -> Self {
        Self {
            ps2_dir: config.emulation.ps2_dir.clone(),
            emulatorjs_data: config.emulation.emulatorjs_data.clone(),
            recomps: recomp_cache::RecompCache::new(&config.data_dir, fetch),
            lobbies: Default::default(),
            rom_progress: Default::default(),
        }
    }

    pub fn rom_progress(&self) -> RomCheckProgress {
        self.rom_progress.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/emulation", get(overview))
        .route("/api/recomps", get(recomps).post(add_recomp))
        .route("/api/recomps/{id}", axum::routing::delete(remove_recomp))
        .route("/api/recomps/{id}/release", get(recomp_release))
        .route("/api/recomps/{id}/file", get(recomp_file))
        .route("/api/emulation/ps2-browser", get(ps2_browser))
        .route("/api/emulation/settings", put(put_settings))
        .route("/api/games/{id}/play", get(play))
        .route("/api/emulation/bios", get(bios_list))
        .route(
            "/api/emulation/bios/{name}",
            get(bios_file)
                .put(bios_upload)
                .delete(bios_remove)
                .layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/emulation/dats",
            get(dat_list)
                .post(dat_upload)
                .layer(DefaultBodyLimit::max(romcheck::MAX_DAT_BYTES + 1)),
        )
        .route("/api/emulation/dats/{id}", axum::routing::delete(dat_remove))
        .route("/api/emulation/rom-check", post(check_all))
        .route("/api/games/{id}/rom-check", get(rom_result).post(rom_check))
        .route("/api/arcade/link/{id}", get(lobby))
        .route("/api/arcade/link/{id}/join", post(lobby_join))
        .route("/api/arcade/link/{id}/leave", post(lobby_leave))
        .route("/api/games/{id}/licences", get(licence_list))
        .route(
            "/api/games/{id}/licences/{name}",
            get(licence_file)
                .put(licence_upload)
                .delete(licence_remove)
                .layer(DefaultBodyLimit::max(RAP_BYTES * 64 + 1)),
        )
}

async fn bios_files(state: &AppState) -> Result<Vec<ServerBiosFile>, AppError> {
    state.with_db(|c, _| Ok(bios::list(c)?)).await
}

async fn ps2_status(state: &AppState) -> Result<play::Ps2BrowserStatus, AppError> {
    let dir = state.emulation.ps2_dir.clone();
    state
        .with_db(move |c, _| Ok(play::ps2_status(c, &bios::list(c)?, dir.as_deref())))
        .await
}

async fn overview(State(state): State<AppState>, p: Principal) -> Result<Json<Value>, AppError> {
    let kid = p.kid_mode;
    let dir = state.emulation.ps2_dir.clone();
    let (library, bios, ps2) = state
        .with_db(move |c, lib| {
            let bios = bios::list(c)?;
            let ps2 = play::ps2_status(c, &bios, dir.as_deref());
            Ok((lib.platforms(c, kid)?, bios, ps2))
        })
        .await?;
    Ok(Json(json!({
        "platforms": *PLATFORMS_JSON,
        "emulators": *EMULATORS_JSON,
        "library": library,
        "bios": bios,
        "ps2Browser": ps2,
    })))
}

// ---- Recomps ---------------------------------------------------------------------------

/// Recomps an admin added from a GitHub link, on top of the ones LootDen knows.
pub fn custom_recomps(conn: &Connection) -> Vec<Value> {
    settings_row::load_list(conn, CUSTOM_RECOMPS)
        .into_iter()
        .map(|mut r| {
            if let Some(o) = r.as_object_mut() {
                o.insert("custom".into(), Value::Bool(true));
            }
            r
        })
        .collect()
}

async fn recomps(State(state): State<AppState>, _: Principal) -> Result<Json<Value>, AppError> {
    let added = state.with_db(|c, _| Ok(custom_recomps(c))).await?;
    Ok(Json(json!({ "builtIn": *RECOMPS_JSON, "added": added })))
}

async fn add_recomp(
    State(state): State<AppState>,
    _: Admin,
    JsonBody(body): JsonBody,
) -> Result<Json<Value>, AppError> {
    state
        .with_db(move |c, _| {
            let ids: Vec<&str> = PLATFORMS.iter().map(|p| p.id.as_str()).collect();
            let r = clean_custom_recomp(&body, &ids).map_err(AppError::BadRequest)?;
            let mut list: Vec<Value> = custom_recomps(c).into_iter().filter(|x| x["id"] != r["id"]).collect();
            if list.len() >= MAX_CUSTOM_RECOMPS {
                return Err(AppError::BadRequest(format!(
                    "Up to {MAX_CUSTOM_RECOMPS} recomps can be added"
                )));
            }
            list.push(r.clone());
            settings_row::save(c, CUSTOM_RECOMPS, &Value::Array(list))?;
            Ok(Json(r))
        })
        .await
}

async fn remove_recomp(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    state
        .with_db(move |c, _| {
            let list = custom_recomps(c);
            let next: Vec<Value> = list.iter().filter(|x| x["id"] != id.as_str()).cloned().collect();
            settings_row::save(c, CUSTOM_RECOMPS, &Value::Array(next.clone()))?;
            if next.len() == list.len() {
                return Err(AppError::NotFound("No such recomp".into()));
            }
            Ok(Json(json!({ "ok": true })))
        })
        .await
}

struct Want {
    id: String,
    repo: String,
    os: RecompOs,
    arch: RecompArch,
}

impl Want {
    fn qs(&self) -> String {
        format!("os={}&arch={}", self.os.as_str(), self.arch.as_str())
    }
    fn info(&self) -> recomp_cache::Wanted<'_> {
        recomp_cache::Wanted {
            id: &self.id,
            repo: &self.repo,
        }
    }
}

async fn want(state: &AppState, id: String, q: &HashMap<String, String>) -> Result<Want, AppError> {
    let info = state
        .with_db(move |c, _| Ok(recomp_info(&id, &custom_recomps(c))))
        .await?
        .ok_or_else(|| AppError::NotFound("No such recomp".into()))?;
    Ok(Want {
        id: info["id"].as_str().unwrap_or("").to_string(),
        repo: info["repo"].as_str().unwrap_or("").to_string(),
        os: if q.get("os").is_some_and(|o| o == "linux") {
            RecompOs::Linux
        } else {
            RecompOs::Win32
        },
        arch: if q.get("arch").is_some_and(|a| a == "arm64") {
            RecompArch::Arm64
        } else {
            RecompArch::X64
        },
    })
}

/// With ?prepare=1 the server also starts fetching the release from GitHub and says how far
/// along it is, so the PC asks again until it's cached rather than waiting on one long request.
async fn recomp_release(
    State(state): State<AppState>,
    _: Principal,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let w = want(&state, id, &q).await?;
    let download = format!("/api/recomps/{}/file?{}", uri_component(&w.id), w.qs());
    let bad = |e: String| AppError::status(502, e);
    let cache = &state.emulation.recomps;
    if q.get("prepare").is_some_and(|p| p == "1") {
        let (release, fetch) = cache.prepare(&w.info(), w.os, w.arch).await.map_err(bad)?;
        if let Some(e) = fetch.as_ref().and_then(|f| f.error.clone()) {
            return Err(bad(e));
        }
        let mut v = serde_json::to_value(&release).unwrap_or_default();
        if let Some(f) = fetch {
            v["fetch"] = serde_json::to_value(f).unwrap_or_default();
        }
        v["preparing"] = Value::Bool(!release.cached);
        v["download"] = Value::String(download);
        return Ok(Json(v));
    }
    let release = cache.release(&w.info(), w.os, w.arch).await.map_err(bad)?;
    let mut v = serde_json::to_value(&release).unwrap_or_default();
    v["download"] = Value::String(download);
    Ok(Json(v))
}

fn header_value(s: &str) -> Result<HeaderValue, AppError> {
    HeaderValue::from_str(s).map_err(|e| AppError::Internal(e.into()))
}

/// Streams a file from disk as a download.
async fn send_file(path: &std::path::Path, name: &str, extra: &[(&str, String)]) -> Result<Response, AppError> {
    let f = tokio::fs::File::open(path)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let size = f.metadata().await.map_err(|e| AppError::Internal(e.into()))?.len();
    let mut res = Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, size);
    for (k, v) in extra {
        res = res.header(*k, header_value(v)?);
    }
    res.header(
        header::CONTENT_DISPOSITION,
        header_value(&format!("attachment; filename*=UTF-8''{}", uri_component(name)))?,
    )
    .body(Body::from_stream(ReaderStream::with_capacity(f, 256 * 1024)))
    .map_err(|e| AppError::Internal(e.into()))
}

async fn recomp_file(
    State(state): State<AppState>,
    _: Principal,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let w = want(&state, id, &q).await?;
    let (path, release) = state
        .emulation
        .recomps
        .file(&w.info(), w.os, w.arch)
        .await
        .map_err(|e| AppError::status(502, e))?;
    let sha = recomp_cache::RecompCache::sha256_of(&path)
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!(e)))?;
    send_file(
        &path,
        &release.file_name,
        &[
            ("x-recomp-version", uri_component(&release.version)),
            ("x-recomp-sha256", sha),
        ],
    )
    .await
}

// ---- Playing in the browser ------------------------------------------------------------

async fn ps2_browser(State(state): State<AppState>, _: Principal) -> Result<Json<play::Ps2BrowserStatus>, AppError> {
    ps2_status(&state).await.map(Json)
}

/// The admin's switch for PS2 in the browser, for when it's too demanding for the PCs at home.
async fn put_settings(
    State(state): State<AppState>,
    _: Admin,
    JsonBody(body): JsonBody,
) -> Result<Json<play::Ps2BrowserStatus>, AppError> {
    state
        .with_db(move |c, _| play::save_settings(c, &body).map_err(AppError::BadRequest))
        .await?;
    ps2_status(&state).await.map(Json)
}

/// In-browser play: a standalone EmulatorJS page the web app shows in a frame, or
/// TabStationToo's own page for PS2.
async fn play(State(state): State<AppState>, p: Principal, Path(id): Path<String>) -> Result<Response, AppError> {
    let game = state.visible_game(&p, id).await?;
    // Play time limits and bedtime count here too, not just in the desktop app.
    if let Some(user) = &p.user {
        let (uid, gid) = (user.id, game.summary.id.clone());
        if let Some(reason) = state
            .with_db(move |c, _| Ok(crate::family_gate::play_block(c, uid, &gid)))
            .await?
        {
            return Err(AppError::status(403, reason));
        }
    }
    if play::browser_playable(&game).is_none() {
        return Err(AppError::BadRequest("This game can't be played in the browser".into()));
    }
    let platform = lootden_shared::emulation::platform_info(&game.summary.platform);
    if platform.browser_player.is_some() {
        let status = ps2_status(&state).await?;
        let Some(bios) = status.bios.as_deref().filter(|_| status.available) else {
            let code = if status.enabled && status.installed { 400 } else { 403 };
            return Err(AppError::status(code, status.reason.unwrap_or_default()));
        };
        let url = play::ps2_play_url(&game, bios)
            .ok_or_else(|| AppError::BadRequest("This game can't be played in the browser".into()))?;
        return Ok((
            StatusCode::FOUND,
            [(header::CACHE_CONTROL, "no-store".to_string()), (header::LOCATION, url)],
        )
            .into_response());
    }
    let bios = bios_files(&state).await?;
    let page = play::play_page(&game, &bios, &state.emulation.emulatorjs_data)
        .ok_or_else(|| AppError::BadRequest("This game can't be played in the browser".into()))?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        page,
    )
        .into_response())
}

/// TabStationToo's files at /emulators/ps2/, cross-origin isolated, unless an admin switched
/// PS2 in the browser off. Only when the server has them.
pub fn ps2_site(state: &AppState) -> Option<Router> {
    let dir = state
        .emulation
        .ps2_dir
        .clone()
        .filter(|d| play::ps2_installed(Some(d)))?;
    let serve = tower_http::services::ServeDir::new(dir);
    let gate = axum::middleware::from_fn_with_state(state.clone(), ps2_gate);
    Some(Router::new().nest_service("/emulators/ps2", serve).layer(gate))
}

async fn ps2_gate(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let on = state.with_db(|c, _| Ok(play::ps2_enabled(c))).await.unwrap_or(false);
    if !on {
        return AppError::NotFound("PS2 in the browser is turned off".into()).into_response();
    }
    let html = req.uri().path().ends_with(".html") || req.uri().path().ends_with('/');
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    for (k, v) in play::ISOLATION_HEADERS {
        h.insert(k, HeaderValue::from_static(v));
    }
    // Its page stamps every file with ?v=<build>, so only the page itself must be checked each time.
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if html { "no-cache" } else { "public, max-age=3600" }),
    );
    res
}

/// A PS2 game's play page in the web app holds the emulator's frame, which is only isolated
/// when this page is too.
pub async fn play_page_isolation(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let res = next.run(req).await;
    let Some(id) = path.strip_prefix("/play/").map(|r| r.split('/').next().unwrap_or("")) else {
        return res;
    };
    let html = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("text/html"));
    if !html || id.is_empty() {
        return res;
    }
    let id = decoded_path(id);
    let isolate = state
        .with_db(move |c, lib| {
            let Some(game) = lib.get(c, &id)? else { return Ok(false) };
            Ok(lootden_shared::emulation::platform_info(&game.summary.platform)
                .browser_player
                .is_some()
                && play::ps2_enabled(c))
        })
        .await
        .unwrap_or(false);
    let mut res = res;
    if isolate {
        for (k, v) in play::PLAY_PAGE_ISOLATION_HEADERS {
            res.headers_mut().insert(k, HeaderValue::from_static(v));
        }
    }
    res
}

// ---- BIOS files ------------------------------------------------------------------------

async fn bios_list(State(state): State<AppState>, _: Principal) -> Result<Json<Vec<ServerBiosFile>>, AppError> {
    bios_files(&state).await.map(Json)
}

async fn bios_file(
    State(state): State<AppState>,
    _: Principal,
    Path(name): Path<String>,
) -> Result<Response, AppError> {
    let data = state.data_dir.clone();
    let n = name.clone();
    let file = state.with_db(move |c, _| Ok(bios::path(c, &data, &n)?)).await?;
    let file = file
        .filter(|f| f.is_file())
        .ok_or_else(|| AppError::NotFound("No such BIOS file".into()))?;
    send_file(&file, &name, &[]).await
}

fn is_octet_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            ct.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("application/octet-stream")
        })
}

/// Body: the file itself (application/octet-stream). ?emulator= when the name doesn't say.
async fn bios_upload(
    State(state): State<AppState>,
    _: Admin,
    Path(name): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<ServerBiosFile>, AppError> {
    if !is_octet_stream(&headers) {
        return Err(AppError::BadRequest("Send the file as application/octet-stream".into()));
    }
    let (clean, emulator) =
        bios::check_name(&name, q.get("emulator").map(String::as_str)).map_err(AppError::BadRequest)?;
    let (size, sha1) = bios::store(&state.data_dir, &clean, body.into_data_stream())
        .await
        .map_err(AppError::BadRequest)?;
    let file = ServerBiosFile {
        name: clean,
        emulator,
        size,
        sha1,
        uploaded_at: crate::scanner::now(),
    };
    let f = file.clone();
    state.with_db(move |c, _| Ok(bios::record(c, &f)?)).await?;
    Ok(Json(file))
}

async fn bios_remove(
    State(state): State<AppState>,
    _: Admin,
    Path(name): Path<String>,
) -> Result<Json<Value>, AppError> {
    let data = state.data_dir.clone();
    state
        .with_db(move |c, _| {
            let file = bios::path(c, &data, &name)?.ok_or_else(|| AppError::NotFound("No such BIOS file".into()))?;
            let _ = std::fs::remove_file(file);
            bios::forget(c, &name)?;
            Ok(Json(json!({ "ok": true })))
        })
        .await
}

// ---- ROM checks: No-Intro and Redump DATs ----------------------------------------------

async fn dat_list(State(state): State<AppState>, _: Principal) -> Result<Json<Value>, AppError> {
    let dats = state.with_db(|c, _| Ok(romcheck::dats(c)?)).await?;
    Ok(Json(
        json!({ "dats": dats, "progress": state.emulation.rom_progress() }),
    ))
}

/// Reads a whole body, refusing it past `max` bytes with 413 and `too_big`.
async fn read_body(body: Body, max: usize, too_big: &str) -> Result<Vec<u8>, AppError> {
    let mut out = Vec::new();
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| AppError::status(413, too_big))?;
        if out.len() + chunk.len() > max {
            return Err(AppError::status(413, too_big));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Body: the DAT's XML (text/xml or application/octet-stream).
async fn dat_upload(
    State(state): State<AppState>,
    _: Admin,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<lootden_shared::romcheck::RomDat>, AppError> {
    let json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("json"));
    let bytes = read_body(body, romcheck::MAX_DAT_BYTES, "That DAT is too big").await?;
    if json || bytes.is_empty() {
        return Err(AppError::BadRequest("Send the DAT file's XML".into()));
    }
    if bytes.starts_with(b"PK\x03\x04") {
        return Err(AppError::BadRequest(
            "Unzip the DAT first and upload the .dat file inside".into(),
        ));
    }
    let xml = String::from_utf8_lossy(&bytes).into_owned();
    state
        .with_db(move |c, _| romcheck::add_dat(c, &xml).map_err(AppError::BadRequest))
        .await
        .map(Json)
}

async fn dat_remove(State(state): State<AppState>, _: Admin, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    // Number("abc") is NaN, which matches no row.
    let id: f64 = id.trim().parse().unwrap_or(f64::NAN);
    state
        .with_db(move |c, _| {
            let gone = id.fract() == 0.0 && romcheck::remove_dat(c, id as i64)?;
            if !gone {
                return Err(AppError::NotFound("No such DAT".into()));
            }
            Ok(Json(json!({ "ok": true })))
        })
        .await
}

/// Checks one game's files, skipping the hashing when nothing changed since the last check
/// unless forced. Reading the files happens off the database lock.
pub async fn check_game(
    state: &AppState,
    game: GameDetail,
    force: bool,
) -> Result<lootden_shared::romcheck::RomCheck, AppError> {
    let g = game.clone();
    if let Some(done) = state.with_db(move |c, _| Ok(romcheck::fresh(c, &g, force)?)).await? {
        return Ok(done);
    }
    let games_dir = state.library.games_dir().to_path_buf();
    let g = game.clone();
    let (reads, opaque) = state
        .cpu(move || romcheck::read_files(&games_dir, &g))
        .await?
        .map_err(|e| AppError::BadRequest(format!("Couldn't read the game's files: {e}")))?;
    state
        .with_db(move |c, _| Ok(romcheck::record(c, &game, reads, opaque)?))
        .await
}

/// Checks every emulated game in the background; GET /api/emulation/dats shows how far it got.
async fn check_all(State(state): State<AppState>, _: Admin) -> Result<Json<RomCheckProgress>, AppError> {
    let games = state
        .with_db(|c, lib| {
            if romcheck::dats(c)?.is_empty() {
                return Err(AppError::BadRequest("Upload a No-Intro or Redump DAT first".into()));
            }
            let all = lib.list(c, &GameQuery::default())?;
            let mut out = Vec::new();
            for g in all.into_iter().filter(|g| g.platform != "pc") {
                if let Some(d) = lib.get(c, &g.id)?
                    && d.summary.kind == PackageKind::Game
                {
                    out.push(d);
                }
            }
            Ok(out)
        })
        .await?;
    {
        let mut p = state.emulation.rom_progress.lock().unwrap_or_else(|e| e.into_inner());
        if p.running {
            return Ok(Json(p.clone()));
        }
        *p = RomCheckProgress {
            running: true,
            done: 0,
            total: games.len() as u64,
            current: None,
        };
    }
    let s = state.clone();
    tokio::spawn(async move {
        for g in games {
            s.emulation
                .rom_progress
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .current = Some(g.summary.title.clone());
            let _ = check_game(&s, g, false).await;
            s.emulation.rom_progress.lock().unwrap_or_else(|e| e.into_inner()).done += 1;
        }
        let mut p = s.emulation.rom_progress.lock().unwrap_or_else(|e| e.into_inner());
        p.running = false;
        p.current = None;
    });
    Ok(Json(state.emulation.rom_progress()))
}

async fn rom_result(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let game = state.visible_game(&p, id).await?;
    let found = state
        .with_db(move |c, _| Ok(romcheck::result(c, &game.summary.id)?))
        .await?;
    Ok(Json(serde_json::to_value(found).unwrap_or(Value::Null)))
}

async fn rom_check(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
) -> Result<Json<lootden_shared::romcheck::RomCheck>, AppError> {
    let game = state
        .with_db(move |c, lib| lib.get(c, &id)?.ok_or_else(crate::game_not_found))
        .await?;
    if game.summary.platform == "pc" {
        return Err(AppError::BadRequest("ROM checks are for emulated games".into()));
    }
    if state.with_db(|c, _| Ok(romcheck::dats(c)?.is_empty())).await? {
        return Err(AppError::BadRequest("Upload a No-Intro or Redump DAT first".into()));
    }
    check_game(&state, game, true).await.map(Json)
}

// ---- Linked arcade races ---------------------------------------------------------------

async fn arcade_game(state: &AppState, p: &Principal, id: String) -> Result<GameDetail, AppError> {
    let game = state.visible_game(p, id).await?;
    if game.summary.platform != ARCADE_PLATFORM_ID {
        return Err(AppError::BadRequest("Only arcade games race linked".into()));
    }
    Ok(game)
}

async fn lobby(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<lootden_shared::emulation::ArcadeLobby>, AppError> {
    let g = arcade_game(&state, &p, id).await?.summary;
    Ok(Json(state.emulation.lobbies.view(&g.id, &g.title, &g.source)))
}

async fn lobby_join(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
    JsonBody(body): JsonBody,
) -> Result<Json<lootden_shared::emulation::ArcadeLobby>, AppError> {
    let g = arcade_game(&state, &p, id).await?.summary;
    let device = arcade::clean_device(body.get("device").and_then(Value::as_str))
        .ok_or_else(|| AppError::BadRequest("Which PC is this?".into()))?;
    let name = p
        .user
        .as_ref()
        .map(|u| u.display_name.clone())
        .unwrap_or_else(|| "Player".into());
    let address = arcade::clean_address(body.get("address").and_then(Value::as_str));
    state
        .emulation
        .lobbies
        .join(&g.id, &g.title, &g.source, device, name, address)
        .map(Json)
        .map_err(|e| AppError::status(409, e))
}

async fn lobby_leave(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
    JsonBody(body): JsonBody,
) -> Result<Json<lootden_shared::emulation::ArcadeLobby>, AppError> {
    let g = arcade_game(&state, &p, id).await?.summary;
    let device = arcade::clean_device(body.get("device").and_then(Value::as_str))
        .ok_or_else(|| AppError::BadRequest("Which PC is this?".into()))?;
    Ok(Json(state.emulation.lobbies.leave(&g.id, &g.title, &g.source, &device)))
}

// ---- PS3 licences ----------------------------------------------------------------------

async fn licence_list(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let game = state.visible_game(&p, id).await?;
    if !LICENCE_PLATFORMS.contains(&game.summary.platform.as_str()) {
        return Ok(Json(json!([])));
    }
    let list = licences::list(&state.data_dir, &game.summary.id).map_err(AppError::BadRequest)?;
    Ok(Json(serde_json::to_value(list).unwrap_or_default()))
}

async fn licence_file(
    State(state): State<AppState>,
    p: Principal,
    Path((id, name)): Path<(String, String)>,
) -> Result<Response, AppError> {
    let game = state.visible_game(&p, id).await?;
    let missing = || AppError::NotFound("No such licence".into());
    let file = licences::path(&state.data_dir, &game.summary.id, &name)
        .map_err(AppError::BadRequest)?
        .ok_or_else(missing)?;
    let data = tokio::fs::read(&file).await.map_err(|_| missing())?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename*=UTF-8''{}", uri_component(&name)),
            ),
        ],
        data,
    )
        .into_response())
}

/// Body: the .rap itself (application/octet-stream), under the name it was saved as.
async fn licence_upload(
    State(state): State<AppState>,
    _: Admin,
    Path((id, name)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<lootden_shared::licences::GameLicence>, AppError> {
    let game = state
        .with_db(move |c, lib| lib.get(c, &id)?.ok_or_else(crate::game_not_found))
        .await?;
    let json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("json"));
    if json {
        return Err(AppError::BadRequest("Send the file as application/octet-stream".into()));
    }
    let too_big = format!("A .rap file is {RAP_BYTES} bytes; that's far bigger");
    let data = read_body(body, RAP_BYTES * 64, &too_big).await?;
    let (data_dir, games_dir) = (state.data_dir.clone(), state.library.games_dir().to_path_buf());
    state
        .cpu(move || licences::add(&data_dir, &games_dir, &game, &name, &data))
        .await?
        .map(Json)
        .map_err(AppError::BadRequest)
}

async fn licence_remove(
    State(state): State<AppState>,
    _: Admin,
    Path((id, name)): Path<(String, String)>,
) -> Result<Json<Value>, AppError> {
    let i = id.clone();
    state
        .with_db(move |c, lib| lib.get(c, &i)?.ok_or_else(crate::game_not_found))
        .await?;
    if !licences::remove(&state.data_dir, &id, &name).map_err(AppError::BadRequest)? {
        return Err(AppError::NotFound("No such licence".into()));
    }
    Ok(Json(json!({ "ok": true })))
}
