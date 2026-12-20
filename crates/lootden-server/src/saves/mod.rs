//! Save sync: each player uploads and restores their own save backups per game, library games
//! and other stores' games alike. Port of packages/server/src/routes/saves.ts and src/saves/.

pub mod ludusavi;
pub mod store;

use std::sync::LazyLock;

use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, header},
    response::Response,
    routing::{get, post, put},
};
use fancy_regex::Regex;
use lootden_shared::GameDetail;
use serde_json::{Value, json};
use std::collections::HashMap;
use tokio_util::io::ReaderStream;

use crate::http::{Admin, Body as JsonBody, Person, uri_component};
use crate::{AppError, AppState, Principal};
use store::SaveBackup;

/// Store add-on ids as Ludusavi names the stores in its "when" conditions.
fn ludusavi_store(addon: &str) -> Option<&'static str> {
    Some(match addon {
        "steam" => "steam",
        "gog" => "gog",
        "epic" => "epic",
        "xbox" => "microsoft",
        "ea" => "ea",
        "ubisoft" => "uplay",
        "amazon" => "prime",
        _ => return None,
    })
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/saves", get(latest))
        .route(
            "/api/games/{id}/saves",
            get(list).post(upload).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/games/{id}/saves/failed", post(failed))
        .route("/api/games/{id}/saves/{save_id}", get(download).delete(remove))
        .route("/api/games/{id}/save-path", put(set_save_path))
        .route("/api/games/{id}/save-path/suggest", get(suggest))
        .route("/api/store-games/{addon}/{id}/save-paths", get(store_save_paths))
        .route(
            "/api/store-games/{addon}/{id}/saves",
            get(store_list).post(store_upload).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/store-games/{addon}/{id}/saves/{save_id}",
            get(store_download).delete(store_remove),
        )
}

/// A game key: a library id, or "store:<addon>:<id>" for other stores' games (TS `cleanGameKey`).
pub fn clean_game_key(key: &str) -> Option<String> {
    static KEY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(store:[a-z0-9-]{1,40}:[^/\x00]{1,200}|[A-Za-z0-9_-]{1,200})$").unwrap());
    KEY.is_match(key).unwrap_or(false).then(|| key.to_string())
}

fn store_key(addon: &str, id: &str) -> Result<String, AppError> {
    clean_game_key(&format!("store:{addon}:{id}")).ok_or_else(|| AppError::BadRequest("Not a store game".into()))
}

/// `Number(x)` of a save id: whole numbers only; anything else matches no save.
fn save_id(s: &str) -> i64 {
    s.trim()
        .parse::<f64>()
        .ok()
        .filter(|f| f.fract() == 0.0)
        .map(|f| f as i64)
        .unwrap_or(-1)
}

fn not_found() -> AppError {
    AppError::NotFound("Save not found".into())
}

async fn latest(State(state): State<AppState>, Person(me): Person) -> Result<Json<Vec<SaveBackup>>, AppError> {
    state
        .with_db(move |c, _| Ok(store::latest_per_game(c, me.id)?))
        .await
        .map(Json)
}

async fn list(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<Vec<SaveBackup>>, AppError> {
    state.visible_game(&p, id.clone()).await?;
    let me = person(&p)?;
    state.with_db(move |c, _| Ok(store::list(c, me, &id)?)).await.map(Json)
}

fn person(p: &Principal) -> Result<i64, AppError> {
    p.user
        .as_ref()
        .map(|u| u.id)
        .ok_or_else(|| AppError::status(400, "The service token has no profile; use a personal account"))
}

pub(crate) fn is_octet_stream(headers: &HeaderMap) -> bool {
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

async fn save_upload(
    state: &AppState,
    user_id: i64,
    game_id: String,
    headers: &HeaderMap,
    body: Body,
    device: Option<String>,
    runner: Option<String>,
) -> Result<Json<SaveBackup>, AppError> {
    if !is_octet_stream(headers) {
        return Err(AppError::BadRequest("Send the zip as application/octet-stream".into()));
    }
    let stored = store::write(&state.data_dir, user_id, &game_id, body.into_data_stream())
        .await
        .map_err(AppError::BadRequest)?;
    let data = state.data_dir.clone();
    state
        .with_db(move |c, _| {
            Ok(store::record(
                c,
                &data,
                user_id,
                &game_id,
                &stored,
                device.as_deref(),
                runner.as_deref(),
            )?)
        })
        .await
        .map(Json)
}

/// Body: the zipped save folder (application/octet-stream). ?device= names the computer.
/// ?runner=recomp:<id> marks saves a recomp made, kept apart from the emulator's;
/// ?runner=state:browser is a save state from the in-browser player (kept apart too).
async fn upload(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<SaveBackup>, AppError> {
    let me = person(&p)?;
    state.visible_game(&p, id.clone()).await?;
    static RUNNER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(recomp:[a-z0-9_-]{1,40}|state:browser)$").unwrap());
    let runner = q.get("runner").map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
    if runner.as_ref().is_some_and(|r| !RUNNER.is_match(r).unwrap_or(false)) {
        return Err(AppError::BadRequest("Unknown runner".into()));
    }
    save_upload(&state, me, id, &headers, body, q.get("device").cloned(), runner).await
}

/// "Some Game save 2026-12-20.zip", with only plain characters from the title.
fn zip_name(title: &str, created_at: &str) -> String {
    static PLAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\w .-]+").unwrap());
    let date: String = created_at.chars().take(10).collect();
    format!("{} save {date}.zip", PLAIN.replace_all(title, ""))
}

async fn send_zip(path: std::path::PathBuf, name: &str) -> Result<Response, AppError> {
    let gone = || AppError::NotFound("Save file is gone from the server".into());
    let f = tokio::fs::File::open(&path).await.map_err(|_| gone())?;
    let size = f.metadata().await.map_err(|_| gone())?.len();
    Response::builder()
        .header(header::CONTENT_TYPE, "application/zip")
        .header(header::CONTENT_LENGTH, size)
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename*=UTF-8''{}", uri_component(name)),
        )
        .body(Body::from_stream(ReaderStream::new(f)))
        .map_err(|e| AppError::Internal(e.into()))
}

async fn found(
    state: &AppState,
    me: i64,
    save: &str,
    key: String,
) -> Result<(std::path::PathBuf, SaveBackup), AppError> {
    let (sid, data) = (save_id(save), state.data_dir.clone());
    state
        .with_db(move |c, _| Ok(store::file(c, &data, me, sid)?))
        .await?
        .filter(|(_, b)| b.game_id == key)
        .ok_or_else(not_found)
}

async fn download(
    State(state): State<AppState>,
    p: Principal,
    Path((id, save)): Path<(String, String)>,
) -> Result<Response, AppError> {
    let me = person(&p)?;
    let (path, backup) = found(&state, me, &save, id.clone()).await?;
    let game: GameDetail = state.visible_game(&p, id).await?;
    send_zip(path, &zip_name(&game.summary.title, &backup.created_at)).await
}

async fn remove(
    State(state): State<AppState>,
    Person(me): Person,
    Path((_id, save)): Path<(String, String)>,
) -> Result<Json<Value>, AppError> {
    let (sid, data) = (save_id(&save), state.data_dir.clone());
    if !state
        .with_db(move |c, _| Ok(store::remove(c, &data, me.id, sid)?))
        .await?
    {
        return Err(not_found());
    }
    Ok(Json(json!({ "ok": true })))
}

/// The desktop app couldn't back up a game's saves: an alert for admins.
async fn failed(
    State(state): State<AppState>,
    Person(me): Person,
    Path(id): Path<String>,
    JsonBody(body): JsonBody,
) -> Result<Json<Value>, AppError> {
    let game = state
        .with_db(move |c, lib| lib.get(c, &id)?.ok_or_else(crate::game_not_found))
        .await?;
    let device: String = match body.get("device") {
        None | Some(Value::Null) => "a PC".into(),
        Some(_) => JsonBody(body.clone()).text("device"),
    }
    .chars()
    .take(100)
    .collect();
    let error: String = match body.get("error") {
        None | Some(Value::Null) => "unknown error".into(),
        Some(_) => JsonBody(body.clone()).text("error"),
    }
    .chars()
    .take(300)
    .collect();
    state
        .notify(
            "saveFailed",
            &format!("Couldn't back up {}'s saves", game.summary.title),
            Some(&format!("{} on {device}: {error}", me.display_name)),
            Some(&format!("/games/{}", game.summary.id)),
            Default::default(),
        )
        .await;
    Ok(Json(json!({ "ok": true })))
}

/// Where the game keeps its saves. Admins set it once for everyone.
async fn set_save_path(
    State(state): State<AppState>,
    Admin(p): Admin,
    Path(id): Path<String>,
    JsonBody(body): JsonBody,
) -> Result<Json<GameDetail>, AppError> {
    state.visible_game(&p, id.clone()).await?;
    static START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\{game\}|%[A-Z]+%|~|/|[A-Za-z]:)").unwrap());
    let path = body
        .get("path")
        .and_then(Value::as_str)
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty());
    if path.as_ref().is_some_and(|p| !START.is_match(p).unwrap_or(false)) {
        return Err(AppError::BadRequest(
            "Start the save path with %APPDATA%, %LOCALAPPDATA%, %USERPROFILE%, %DOCUMENTS%, {game} or a full path"
                .into(),
        ));
    }
    state
        .with_db(move |c, lib| {
            c.execute(
                "UPDATE games SET save_path = ? WHERE id = ?",
                rusqlite::params![path, id],
            )?;
            lib.get(c, &id)?.ok_or_else(crate::game_not_found)
        })
        .await
        .map(Json)
}

/// Save locations PCGamingWiki lists for this game.
async fn suggest(State(state): State<AppState>, p: Principal, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    let g = state.visible_game(&p, id).await?;
    let steam = g.metadata.as_ref().and_then(|m| m.steam_app_id.clone());
    let title = g
        .metadata
        .as_ref()
        .map(|m| m.name.clone())
        .unwrap_or(g.summary.title.clone());
    let paths = crate::metadata::sources::pcgw_save_paths(state.metadata.fetch.as_ref(), steam.as_deref(), &title)
        .await
        .map_err(|e| AppError::status(502, format!("PCGamingWiki lookup failed: {e}")))?;
    Ok(Json(json!({ "paths": paths })))
}

// ---- Other stores' games: saves found through Ludusavi's manifest --------------------------

/// Where a store game keeps its saves, from Ludusavi's manifest.
async fn store_save_paths(
    State(state): State<AppState>,
    Person(_): Person,
    Path((addon, id)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    store_key(&addon, &id)?;
    let title: String = q.get("title").cloned().unwrap_or_default().chars().take(200).collect();
    state.ludusavi.ensure().await.map_err(|e| AppError::status(502, e))?;
    let found = state.ludusavi.find(
        if title.is_empty() { &id } else { &title },
        (addon == "steam").then_some(id.as_str()),
        (addon == "gog").then_some(id.as_str()),
        ludusavi_store(&addon),
    );
    Ok(Json(json!({
        "name": found.as_ref().map(|f| f.name.clone()),
        "locations": found.map(|f| f.locations).unwrap_or_default(),
    })))
}

async fn store_list(
    State(state): State<AppState>,
    Person(me): Person,
    Path((addon, id)): Path<(String, String)>,
) -> Result<Json<Vec<SaveBackup>>, AppError> {
    let key = store_key(&addon, &id)?;
    state
        .with_db(move |c, _| Ok(store::list(c, me.id, &key)?))
        .await
        .map(Json)
}

async fn store_upload(
    State(state): State<AppState>,
    Person(me): Person,
    Path((addon, id)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<SaveBackup>, AppError> {
    let key = store_key(&addon, &id)?;
    save_upload(&state, me.id, key, &headers, body, q.get("device").cloned(), None).await
}

async fn store_download(
    State(state): State<AppState>,
    Person(me): Person,
    Path((addon, id, save)): Path<(String, String, String)>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let key = store_key(&addon, &id)?;
    let (path, backup) = found(&state, me.id, &save, key).await?;
    static PLAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\w .-]+").unwrap());
    let title: String = PLAIN
        .replace_all(q.get("title").unwrap_or(&id), "")
        .chars()
        .take(80)
        .collect();
    let title = if title.is_empty() { "game".to_string() } else { title };
    let date: String = backup.created_at.chars().take(10).collect();
    send_zip(path, &format!("{title} save {date}.zip")).await
}

async fn store_remove(
    State(state): State<AppState>,
    Person(me): Person,
    Path((addon, id, save)): Path<(String, String, String)>,
) -> Result<Json<Value>, AppError> {
    let key = store_key(&addon, &id)?;
    found(&state, me.id, &save, key).await?;
    let (sid, data) = (save_id(&save), state.data_dir.clone());
    if !state
        .with_db(move |c, _| Ok(store::remove(c, &data, me.id, sid)?))
        .await?
    {
        return Err(not_found());
    }
    Ok(Json(json!({ "ok": true })))
}
