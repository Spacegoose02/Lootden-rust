//! Download connectors: Prowlarr search, qBittorrent / Transmission / Deluge / SABnzbd, and
//! importing finished downloads into the library. Port of packages/server/src/connectors and
//! routes/downloads.ts. Not ported yet: the virus scan before an import counts (scan.ts), the
//! wanted list and alerts, and the Download Manager for file-host links (direct downloads).

pub mod clients;
pub mod manager;
pub mod settings;
pub mod tidy;
pub mod torrent;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::{get, post},
};
use lootden_shared::links::{DownloadLinkKind, download_link_kind, download_link_title};
use serde_json::{Value, json};
use std::collections::HashMap;

use crate::AppState;
use crate::http::{Admin, AppError, Body};

pub use manager::DownloadManager;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/connectors", get(get_settings).put(put_settings))
        .route("/api/connectors/{name}/test", post(test))
        .route("/api/downloads/search", get(search))
        .route("/api/downloads", get(list).post(grab))
        .route("/api/downloads/link", post(link))
        .route("/api/downloads/folder", get(folder))
        .route("/api/downloads/folder/import", post(folder_import))
        .route("/api/downloads/folder/skip", post(folder_skip))
        .route("/api/downloads/{id}", post(control))
}

/// Errors from the connectors are the admin's to read: 400 with the message.
fn bad(e: String) -> AppError {
    AppError::BadRequest(e)
}

async fn get_settings(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    let s = state.with_db(|c, _| Ok(settings::load(c)?)).await?;
    Ok(Json(settings::masked(&s)))
}

async fn put_settings(State(state): State<AppState>, _: Admin, body: Body) -> Result<Json<Value>, AppError> {
    let incoming = body.0;
    let s = state
        .with_db(move |c, _| settings::save(c, &incoming).map_err(bad))
        .await?;
    Ok(Json(settings::masked(&s)))
}

async fn test(State(state): State<AppState>, _: Admin, Path(name): Path<String>) -> Result<Json<Value>, AppError> {
    if !["qbittorrent", "transmission", "deluge", "sabnzbd", "prowlarr"].contains(&name.as_str()) {
        return Err(AppError::NotFound("Unknown connector".into()));
    }
    let message = state.connector_test(&name).await.map_err(bad)?;
    Ok(Json(json!({ "ok": true, "message": message })))
}

async fn search(
    State(state): State<AppState>,
    _: Admin,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Vec<manager::Judgement>>, AppError> {
    let q = q
        .get("q")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad("Search for something".into()))?;
    Ok(Json(state.download_search(&q).await.map_err(bad)?))
}

async fn grab(
    State(state): State<AppState>,
    Admin(p): Admin,
    body: Body,
) -> Result<Json<manager::DownloadRecord>, AppError> {
    let url = body.str("url").unwrap_or("").to_string();
    let title = body.str("title").unwrap_or("").to_string();
    let protocol = body.str("protocol").unwrap_or("").to_string();
    if url.is_empty() || title.is_empty() || !["torrent", "usenet"].contains(&protocol.as_str()) {
        return Err(bad("url, title and protocol (torrent or usenet) are required".into()));
    }
    let lower = url.to_lowercase();
    if !(lower.starts_with("magnet:") || lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(bad("Only magnet links and http(s) URLs can be sent".into()));
    }
    let user = p.user.map(|u| u.id);
    Ok(Json(
        state
            .download_grab(&url, &title, &protocol, body.str("platform"), user)
            .await
            .map_err(bad)?,
    ))
}

/// One link from anywhere (the desktop app's browser, mostly): magnets and .torrent links go to
/// the torrent client, .nzb links to SABnzbd, everything else to the Download Manager.
async fn link(State(state): State<AppState>, Admin(p): Admin, body: Body) -> Result<Json<Value>, AppError> {
    let url = body.text("url").trim().to_string();
    let guessed = download_link_kind(&url);
    // The browser knows a file was a .torrent or .nzb even when its address doesn't say.
    let http = url.to_lowercase().starts_with("http");
    let kind = match (guessed, body.str("kind")) {
        (Some(_), Some("torrent")) if http => Some(DownloadLinkKind::Torrent),
        (Some(_), Some("usenet")) if http => Some(DownloadLinkKind::Usenet),
        (g, _) => g,
    }
    .ok_or_else(|| bad("Only magnet links and http(s) links can be sent to downloads".into()))?;
    let given: String = body.text("title").trim().chars().take(200).collect();
    let title = if given.is_empty() {
        download_link_title(&url)
    } else {
        given
    };
    let user = p.user.map(|u| u.id);
    if kind == DownloadLinkKind::Direct {
        let name = body.str("title").map(str::trim).filter(|t| !t.is_empty());
        let pkg = state
            .direct_add(&url, name, body.str("platform"), user)
            .await
            .map_err(|e| bad(e.message()))?;
        return Ok(Json(
            json!({ "kind": kind.as_str(), "title": pkg.name, "to": "the Download Manager" }),
        ));
    }
    let r = state
        .download_grab(&url, &title, kind.as_str(), body.str("platform"), user)
        .await
        .map_err(bad)?;
    let to = if kind == DownloadLinkKind::Usenet {
        "SABnzbd"
    } else {
        "the torrent client"
    };
    Ok(Json(json!({ "kind": kind.as_str(), "title": r.name, "to": to })))
}

async fn folder(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    let s = state.with_db(|c, _| Ok(settings::load(c)?)).await?;
    let items = state.folder_items().await.map_err(bad)?;
    Ok(Json(json!({ "folder": s.import.folder, "items": items })))
}

async fn folder_import(State(state): State<AppState>, _: Admin, body: Body) -> Result<Json<Value>, AppError> {
    let name = body
        .str("name")
        .filter(|n| !n.is_empty())
        .ok_or_else(|| bad("Which entry?".into()))?
        .to_string();
    let target = state
        .import_from_folder(&name, body.str("platform"))
        .await
        .map_err(bad)?;
    Ok(Json(json!({ "target": target })))
}

async fn folder_skip(State(state): State<AppState>, _: Admin, body: Body) -> Result<Json<Value>, AppError> {
    let name = body
        .str("name")
        .filter(|n| !n.is_empty())
        .ok_or_else(|| bad("Which entry?".into()))?
        .to_string();
    state.skip_folder_item(&name).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn list(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    // Imports run in the background; the list answers at once.
    let me = state.clone();
    tokio::spawn(async move {
        let _ = me.reconcile().await;
    });
    Ok(Json(state.download_list().await?))
}

async fn control(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    body: Body,
) -> Result<Json<Value>, AppError> {
    let action = body.str("action").unwrap_or("").to_string();
    if !["pause", "resume", "remove"].contains(&action.as_str()) {
        return Err(bad("action is pause, resume or remove".into()));
    }
    let id: i64 = id.parse().map_err(|_| bad("No such download".into()))?;
    state
        .download_control(id, &action, body.truthy("deleteFiles"))
        .await
        .map_err(bad)?;
    Ok(Json(json!({ "ok": true })))
}
