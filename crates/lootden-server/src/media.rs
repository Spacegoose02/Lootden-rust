//! Manuals and video previews for library games: the PDFs that came with a game (or one an admin
//! uploaded), and a trailer to play on hover and in attract mode, from Steam, IGDB or RAWG. Port
//! of the TS `routes/media.ts`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, State},
    http::header,
    response::Response,
    routing::get,
};
use lootden_shared::gameinfo::{GameManual, Trailer};
use serde_json::{Value, json};
use tokio_util::io::ReaderStream;

use crate::http::{Admin, uri_component};
use crate::{AppError, AppState, Principal, game_not_found};

pub const MAX_MANUAL: usize = 64 * 1024 * 1024;
const PREVIEW_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Trailers looked up in the last day, failures included, so a library of hovers doesn't hammer
/// the stores. Insertion order is kept so the oldest goes first past 2000.
#[derive(Default)]
pub struct Previews(Mutex<(HashMap<String, Remembered>, Vec<String>)>);

/// When a trailer was looked up, and what was found.
type Remembered = (Instant, Option<Trailer>);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/games/{id}/manuals", get(list))
        .route(
            "/api/games/{id}/manual",
            get(uploaded_manual)
                .put(upload)
                .delete(remove)
                .layer(DefaultBodyLimit::max(MAX_MANUAL)),
        )
        .route("/api/games/{id}/manuals/{index}/{name}", get(game_manual))
        .route("/api/games/{id}/preview", get(preview))
}

fn uploaded(state: &AppState, id: &str) -> PathBuf {
    let safe: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    state.data_dir.join("manuals").join(format!("{safe}.pdf"))
}

fn is_pdf(path: &str) -> bool {
    path.to_lowercase().ends_with(".pdf")
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

async fn list(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<Vec<GameManual>>, AppError> {
    let game = state.visible_game(&p, id).await?;
    let gid = uri_component(&game.summary.id);
    let mut out = Vec::new();
    if tokio::fs::metadata(uploaded(&state, &game.summary.id))
        .await
        .is_ok_and(|m| m.is_file())
    {
        out.push(GameManual {
            name: "Manual".into(),
            url: format!("/api/games/{gid}/manual"),
            uploaded: true,
        });
    }
    for f in game.files.iter().filter(|f| is_pdf(&f.path) && f.archive.is_none()) {
        let name = file_name(&f.path);
        out.push(GameManual {
            name: name[..name.len() - 4].to_string(),
            url: format!("/api/games/{gid}/manuals/{}/{}", f.index, uri_component(name)),
            uploaded: false,
        });
    }
    Ok(Json(out))
}

/// Inline, so the browser's PDF viewer opens it in the page.
async fn send_pdf(file: PathBuf, name: &str) -> Result<Response, AppError> {
    let none = || AppError::NotFound("No manual".into());
    let f = tokio::fs::File::open(&file).await.map_err(|_| none())?;
    let size = f.metadata().await.map_err(|_| none())?.len();
    Response::builder()
        .header(header::CONTENT_TYPE, "application/pdf")
        .header(header::CONTENT_LENGTH, size)
        .header(header::CACHE_CONTROL, "private, max-age=3600")
        .header(
            header::CONTENT_DISPOSITION,
            format!("inline; filename*=UTF-8''{}", uri_component(name)),
        )
        .body(Body::from_stream(ReaderStream::new(f)))
        .map_err(|e| AppError::Internal(e.into()))
}

async fn uploaded_manual(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let game = state.visible_game(&p, id).await?;
    send_pdf(
        uploaded(&state, &game.summary.id),
        &format!("{} manual.pdf", game.summary.title),
    )
    .await
}

async fn game_manual(
    State(state): State<AppState>,
    p: Principal,
    Path((id, index, _name)): Path<(String, String, String)>,
) -> Result<Response, AppError> {
    let game = state.visible_game(&p, id).await?;
    let none = || AppError::NotFound("No manual".into());
    let file = index
        .parse::<usize>()
        .ok()
        .and_then(|i| game.files.get(i))
        .filter(|f| is_pdf(&f.path) && f.archive.is_none())
        .ok_or_else(none)?;
    let full = crate::scanner::resolve_game_file(
        state.library.games_dir(),
        game.summary.layout,
        &game.summary.source,
        &file.path,
    )
    .ok_or_else(none)?;
    send_pdf(full, file_name(&file.path)).await
}

/// Admin: upload a manual (application/pdf) for a game, e.g. a scanned one for an emulated game.
async fn upload(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, AppError> {
    let lookup = id.clone();
    let game = state
        .with_db(move |c, lib| Ok(lib.get(c, &lookup)?))
        .await?
        .ok_or_else(game_not_found)?;
    if body.is_empty() {
        return Err(AppError::BadRequest("Send the PDF as application/pdf".into()));
    }
    if !body.starts_with(b"%PDF-") {
        return Err(AppError::BadRequest("That isn't a PDF".into()));
    }
    let file = uploaded(&state, &game.summary.id);
    let io = |e: std::io::Error| AppError::Internal(e.into());
    tokio::fs::create_dir_all(file.parent().unwrap_or(&state.data_dir))
        .await
        .map_err(io)?;
    tokio::fs::write(&file, &body).await.map_err(io)?;
    Ok(Json(json!({ "ok": true })))
}

async fn remove(State(state): State<AppState>, _: Admin, Path(id): Path<String>) -> Json<Value> {
    let _ = tokio::fs::remove_file(uploaded(&state, &id)).await;
    Json(json!({ "ok": true }))
}

/// A trailer to preview: Steam's first (a video file that plays muted on hover), else the IGDB
/// or RAWG match's.
async fn preview(State(state): State<AppState>, p: Principal, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    let game = state.visible_game(&p, id).await?;
    let gid = game.summary.id.clone();
    {
        let cache = state.previews.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, trailer)) = cache.0.get(&gid).filter(|(at, _)| at.elapsed() < PREVIEW_TTL) {
            let _ = at;
            return Ok(Json(json!({ "trailer": trailer })));
        }
    }
    let mut tries: Vec<(String, String)> = Vec::new();
    if let Some(m) = &game.metadata {
        if let Some(app) = m.steam_app_id.as_ref().filter(|a| !a.is_empty()) {
            tries.push(("steam".into(), app.clone()));
        }
        if m.provider == "igdb" || m.provider == "rawg" {
            tries.push((m.provider.clone(), m.provider_id.clone()));
        }
    }
    let sources = state.metadata.sources();
    let fetch = state.metadata.fetch.clone();
    let mut trailer = None;
    for (provider, pid) in tries {
        trailer = crate::metadata::details::game_info(&sources, fetch.as_ref(), &provider, &pid)
            .await
            .ok()
            .flatten()
            .and_then(|i| i.trailer);
        if trailer.is_some() {
            break;
        }
    }
    let mut cache = state.previews.0.lock().unwrap_or_else(|e| e.into_inner());
    let (map, order) = &mut *cache;
    if map.insert(gid.clone(), (Instant::now(), trailer.clone())).is_none() {
        order.push(gid);
    }
    if map.len() > 2000 && !order.is_empty() {
        let oldest = order.remove(0);
        map.remove(&oldest);
    }
    Ok(Json(json!({ "trailer": trailer })))
}
