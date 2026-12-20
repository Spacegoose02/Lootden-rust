//! Metadata and artwork routes from packages/server/src/routes/games.ts.

use std::collections::HashMap;

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use lootden_shared::{GameDetail, PackageKind};
use serde_json::{Value, json};

use crate::http::{Admin, AppError, Body};
use crate::{AppState, Principal};

pub fn routes() -> Router<crate::AppState> {
    Router::new()
        .route("/api/metadata/status", get(status))
        .route("/api/metadata/refresh", post(refresh_all))
        .route("/api/games/{id}/metadata/refresh", post(refresh_one))
        .route("/api/games/{id}/metadata/search", get(search))
        .route("/api/games/{id}/metadata", put(apply).delete(clear))
        .route(
            "/api/games/{id}/artwork/{kind}",
            get(artwork_options)
                .put(set_artwork)
                .delete(clear_artwork)
                .layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route("/api/games/{id}/screenshots/{index}", get(screenshot))
}

fn not_found() -> AppError {
    AppError::NotFound("Game not found".into())
}

async fn detail(state: &AppState, id: &str) -> Result<GameDetail, AppError> {
    let id = id.to_string();
    state
        .with_db(move |c, lib| lib.get(c, &id)?.ok_or_else(not_found))
        .await
}

async fn status(State(state): State<AppState>, _: Admin) -> Result<Json<super::MetadataStatus>, AppError> {
    Ok(Json(state.metadata_status().await?))
}

/// Looks games up: by default only the ones without metadata (`force` retries those tried
/// lately too); `scope` looks matched games up again as well: "all", "pc", "emulated" or a
/// system's id.
async fn refresh_all(State(state): State<AppState>, _: Admin, body: Body) -> Result<Json<Value>, AppError> {
    let games = state.library.all_scanned();
    let Some(scope) = body.str("scope").filter(|s| !s.is_empty()).map(String::from) else {
        let queued = state.queue_missing(games, body.truthy("force")).await?;
        return Ok(Json(json!({ "queued": queued })));
    };
    let ids = games
        .into_iter()
        .filter(|g| g.kind == PackageKind::Game)
        .filter(|g| match scope.as_str() {
            "all" => true,
            "pc" => g.platform == "pc",
            "emulated" => g.platform != "pc",
            s => g.platform == s,
        })
        .map(|g| g.id)
        .collect();
    Ok(Json(json!({ "queued": state.queue_refresh(ids) })))
}

/// One game looked up again now.
async fn refresh_one(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
) -> Result<Json<GameDetail>, AppError> {
    detail(&state, &id).await?;
    state.refresh_metadata(&id).await.map_err(|e| match e {
        AppError::Internal(e) => AppError::Internal(e),
        other => AppError::status(502, format!("Couldn't refresh the metadata: {}", message(&other))),
    })?;
    Ok(Json(detail(&state, &id).await?))
}

fn message(e: &AppError) -> String {
    match e {
        AppError::BadRequest(m) | AppError::NotFound(m) | AppError::Status(_, m) => m.clone(),
        AppError::Internal(e) => e.to_string(),
    }
}

async fn search(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Vec<super::Scored>>, AppError> {
    let game = detail(&state, &id).await?;
    let query = q
        .get("q")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or(game.summary.title.clone());
    Ok(Json(
        state.metadata_search(&query, None, Some(&game.summary.platform)).await,
    ))
}

async fn apply(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    body: Body,
) -> Result<Json<GameDetail>, AppError> {
    detail(&state, &id).await?;
    let provider = body.text("provider");
    let provider_id = body.text("providerId");
    state.apply_metadata(&id, &provider, &provider_id).await?;
    Ok(Json(detail(&state, &id).await?))
}

async fn clear(State(state): State<AppState>, _: Admin, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    state.clear_metadata(&id).await?;
    Ok(Json(json!({ "ok": true })))
}

fn artwork_kind(k: &str) -> Result<&'static str, AppError> {
    match k {
        "cover" => Ok("cover"),
        "background" => Ok("background"),
        _ => Err(AppError::NotFound("Artwork is cover or background".into())),
    }
}

async fn artwork_options(
    State(state): State<AppState>,
    Admin(p): Admin,
    Path((id, kind)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Vec<super::sources::ArtworkOption>>, AppError> {
    let kind = artwork_kind(&kind)?;
    state.visible_game(&p, id.clone()).await?;
    let query = q.get("q").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    Ok(Json(state.artwork_options(&id, kind, query).await?))
}

/// An image (Content-Type image/*) to upload, or JSON `{ url }` to use an image from the web.
async fn set_artwork(
    State(state): State<AppState>,
    Admin(p): Admin,
    Path((id, kind)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<GameDetail>, AppError> {
    let kind = artwork_kind(&kind)?;
    state.visible_game(&p, id.clone()).await?;
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if ct.starts_with("image/") {
        save_upload(&state, &id, kind, body.to_vec(), ct).await?;
    } else {
        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let url = v["url"].as_str().unwrap_or("").trim().to_string();
        set_override(&state, &id, kind, Some(url)).await?;
    }
    Ok(Json(detail(&state, &id).await?))
}

async fn clear_artwork(
    State(state): State<AppState>,
    _: Admin,
    Path((id, kind)): Path<(String, String)>,
) -> Result<Json<Option<GameDetail>>, AppError> {
    let kind = artwork_kind(&kind)?;
    set_override(&state, &id, kind, None).await?;
    let id2 = id.clone();
    Ok(Json(state.with_db(move |c, lib| Ok(lib.get(c, &id2)?)).await?))
}

/// Saves an uploaded image and points the game's override at it.
async fn save_upload(state: &AppState, id: &str, kind: &str, data: Vec<u8>, ct: String) -> Result<(), AppError> {
    if !["image/png", "image/jpeg", "image/webp", "image/gif", "image/avif"].contains(&ct.as_str()) {
        return Err(AppError::BadRequest(
            "Upload a PNG, JPEG, WebP, GIF or AVIF image".into(),
        ));
    }
    if data.len() > 15 * 1024 * 1024 {
        return Err(AppError::BadRequest("Images can be at most 15 MB".into()));
    }
    let file = state.data_dir.join("artwork").join(format!("{id}-{kind}.img"));
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        if let Some(d) = file.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = format!("{}.tmp", file.display());
        std::fs::write(&tmp, data)?;
        std::fs::rename(&tmp, &file)?;
        std::fs::write(format!("{}.type", file.display()), ct)
    })
    .await
    .map_err(|e| AppError::Internal(e.into()))?
    .map_err(|e| AppError::BadRequest(e.to_string()))?;
    let marker = format!(
        "upload:{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    );
    set_override(state, id, kind, Some(marker)).await
}

/// Sets (URL or upload marker) or clears (None) a game's cover/background override.
async fn set_override(state: &AppState, id: &str, kind: &str, value: Option<String>) -> Result<(), AppError> {
    let value = value.filter(|v| !v.is_empty());
    if let Some(v) = &value
        && !v.starts_with("upload:")
        && !(v.starts_with("http://") || v.starts_with("https://"))
    {
        return Err(AppError::BadRequest("Use an http(s) image URL".into()));
    }
    let col = if kind == "cover" {
        "cover_override"
    } else {
        "background_override"
    };
    let id = id.to_string();
    state
        .with_db(move |c, _| {
            c.execute(
                &format!("UPDATE games SET {col} = ? WHERE id = ?"),
                rusqlite::params![value, id],
            )?;
            Ok(())
        })
        .await
}

async fn screenshot(
    State(state): State<AppState>,
    p: Principal,
    Path((id, index)): Path<(String, String)>,
) -> Result<Response, AppError> {
    state.visible_game(&p, id.clone()).await?;
    let none = || AppError::NotFound("No screenshot".into());
    let index: usize = index.parse().ok().filter(|i| *i < 50).ok_or_else(none)?;
    let id2 = id.clone();
    let url: Option<String> = state
        .with_db(move |c, _| {
            let shots: Option<String> = rusqlite::OptionalExtension::optional(c.query_row(
                "SELECT screenshots FROM metadata WHERE game_id = ?",
                [id2],
                |r| r.get(0),
            ))?;
            Ok(shots
                .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
                .and_then(|v| v.into_iter().nth(index)))
        })
        .await?;
    let url = url.ok_or_else(none)?;
    let tail = crate::images::url_tail(&url);
    let file = state
        .data_dir
        .join("screenshots")
        .join(format!("{id}-{index}-{tail}.img"));
    let (file, ct) = if file.is_file() {
        let ct = crate::images::content_type(&file);
        (file, ct)
    } else {
        state.download_image(&[url], &file).await.ok_or_else(none)?
    };
    let bytes = tokio::fs::read(&file).await.map_err(|e| AppError::Internal(e.into()))?;
    Ok((
        [
            (header::CONTENT_TYPE, ct),
            (header::CACHE_CONTROL, "private, max-age=86400".to_string()),
        ],
        bytes,
    )
        .into_response())
}
