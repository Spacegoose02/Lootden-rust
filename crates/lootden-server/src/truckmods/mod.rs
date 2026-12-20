//! Truck game mods (ATS, ETS2) shared between PCs, kept in `<data>/truck-mods/<game>/`. Port of
//! the TS `routes/truckmods.ts` and `truckmods/store.ts`. Everyone signed in (but kid profiles)
//! can list and fetch them, and add more; whoever added a mod, or an admin, can delete it.

pub mod list;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path as UrlPath, Query, State},
    http::HeaderMap,
    response::Response,
    routing::{get, patch},
};
use fancy_regex::Regex;
use lootden_shared::stardewmods::{cut, squash_spaces};
use lootden_shared::truckmods::{TruckGame, TruckMod, truck_mod_file_name, truck_mod_title};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::http::Body as JsonBody;
use crate::stardewmods::{Viewer, js_string, require_person, send_file, viewer};
use crate::{AppError, AppState, Principal};

/// Map mods run to a few GB; anything past this is almost certainly not a mod.
pub const MAX_TRUCK_MOD_BYTES: u64 = 20 * 1024 * 1024 * 1024;

pub fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join("truck-mods")
}

/// A stored file's path; rows written by the TS server on Windows use backslashes.
fn stored(data_dir: &Path, rel: &str) -> PathBuf {
    dir(data_dir).join(rel.replace('\\', "/"))
}

const SELECT: &str = "SELECT m.id, m.game, m.title, m.file_name, m.file, m.size, m.source_url, m.mod_version, m.compatible, \
     m.added_by, u.display_name, m.added_at, m.updated_at FROM truck_mods m LEFT JOIN users u ON u.id = m.added_by";

struct Row {
    mod_: TruckMod,
    file: String,
    added_by: Option<i64>,
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    let game: String = r.get(1)?;
    let compatible: String = r.get(8)?;
    Ok(Row {
        file: r.get(4)?,
        added_by: r.get(9)?,
        mod_: TruckMod {
            id: r.get(0)?,
            game: TruckGame::parse(&game).unwrap_or(TruckGame::Ats),
            title: r.get(2)?,
            file_name: r.get(3)?,
            size_bytes: r.get(5)?,
            source_url: r.get(6)?,
            mod_version: r.get(7)?,
            compatible_versions: serde_json::from_str(&compatible).unwrap_or_default(),
            added_by: r.get(10)?,
            added_at: r.get(11)?,
            updated_at: r.get(12)?,
            can_delete: false,
        },
    })
}

fn view(r: Row, viewer: Option<Viewer>) -> TruckMod {
    let mut m = r.mod_;
    m.can_delete = viewer.is_some_and(|v| v.admin || r.added_by == Some(v.id));
    m
}

fn one(conn: &Connection, id: i64) -> rusqlite::Result<Option<Row>> {
    conn.query_row(&format!("{SELECT} WHERE m.id = ?1"), [id], row)
        .optional()
}

pub fn list(conn: &Connection, game: TruckGame, viewer: Option<Viewer>) -> rusqlite::Result<Vec<TruckMod>> {
    let mut stmt = conn.prepare(&format!(
        "{SELECT} WHERE m.game = ?1 ORDER BY m.updated_at DESC, m.id DESC"
    ))?;
    let rows = stmt.query_map([game.id()], row)?;
    rows.map(|r| r.map(|r| view(r, viewer))).collect()
}

/// What an upload says about the mod besides its file.
pub struct AddInput {
    pub file_name: String,
    pub title: Option<String>,
    pub source_url: Option<String>,
    pub mod_version: Option<String>,
    pub compatible_versions: Vec<String>,
}

/// Records an uploaded mod; one with the same file name for the game is replaced (a newer
/// version). Returns the mod and the replaced file to delete.
fn record(
    conn: &Connection,
    game: TruckGame,
    input: &AddInput,
    title: &str,
    rel: &str,
    bytes: u64,
    viewer: Viewer,
) -> rusqlite::Result<(TruckMod, Option<String>)> {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+\.\d+[\d.*]*$").unwrap());
    let at = crate::scanner::now();
    let source = crate::upload::clean_source(input.source_url.as_deref());
    let mod_version = Some(cut(input.mod_version.as_deref().unwrap_or("").trim(), 60)).filter(|v| !v.is_empty());
    let mut compatible: Vec<String> = Vec::new();
    for v in input.compatible_versions.iter().map(|v| v.trim().to_string()) {
        if VERSION.is_match(&v).unwrap_or(false) && !compatible.contains(&v) {
            compatible.push(v);
        }
    }
    compatible.truncate(20);
    let compatible = serde_json::to_string(&compatible).unwrap_or_else(|_| "[]".into());
    let old: Option<(i64, String)> = conn
        .query_row(
            "SELECT id, file FROM truck_mods WHERE game = ?1 AND file_name = ?2",
            params![game.id(), input.file_name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (id, replaced) = if let Some((id, file)) = old {
        conn.execute(
            "UPDATE truck_mods SET title = ?1, file_name = ?2, file = ?3, size = ?4, source_url = COALESCE(?5, source_url), \
             mod_version = ?6, compatible = ?7, updated_at = ?8 WHERE id = ?9",
            params![title, input.file_name, rel, bytes as i64, source, mod_version, compatible, at, id],
        )?;
        (id, Some(file))
    } else {
        conn.execute(
            "INSERT INTO truck_mods (game, title, file_name, file, size, source_url, mod_version, compatible, added_by, added_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
            params![game.id(), title, input.file_name, rel, bytes as i64, source, mod_version, compatible, viewer.id, at],
        )?;
        (conn.last_insert_rowid(), None)
    };
    let r = one(conn, id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    Ok((view(r, Some(viewer)), replaced))
}

/// Renames a mod (its title; the file keeps its name). None when it's not there or not theirs.
pub fn rename(conn: &Connection, id: i64, title: &str, viewer: Viewer) -> Result<Option<TruckMod>, AppError> {
    let Some(r) = one(conn, id)? else { return Ok(None) };
    if !view(r, Some(viewer)).can_delete {
        return Ok(None);
    }
    let clean = cut(&squash_spaces(title), 200);
    if clean.is_empty() {
        return Err(AppError::BadRequest("Give the mod a name".into()));
    }
    conn.execute("UPDATE truck_mods SET title = ?1 WHERE id = ?2", params![clean, id])?;
    Ok(one(conn, id)?.map(|r| view(r, Some(viewer))))
}

/// Deletes a mod the viewer added (any mod, for an admin); returns its file.
pub fn remove(conn: &Connection, id: i64, viewer: Viewer) -> rusqlite::Result<Option<String>> {
    let Some(r) = one(conn, id)? else { return Ok(None) };
    let file = r.file.clone();
    if !view(r, Some(viewer)).can_delete {
        return Ok(None);
    }
    conn.execute("DELETE FROM truck_mods WHERE id = ?1", [id])?;
    Ok(Some(file))
}

// ---- Routes --------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/truck-mods",
            get(get_list).post(add).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/truck-mods/{id}/file", get(file))
        .route("/api/truck-mods/{id}", patch(rename_mod).delete(delete_mod))
        .merge(list::routes())
}

/// `?game=` or a body's `game`: "ats" or "ets2".
pub(crate) fn game_of(input: Option<&str>) -> Result<TruckGame, AppError> {
    input
        .and_then(TruckGame::parse)
        .ok_or_else(|| AppError::BadRequest("Pick ats or ets2".into()))
}

fn mod_id(raw: &str) -> Result<i64, AppError> {
    raw.trim()
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| AppError::NotFound("Mod not found".into()))
}

async fn get_list(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Vec<TruckMod>>, AppError> {
    let game = game_of(q.get("game").map(String::as_str))?;
    let v = viewer(&p)?;
    state.with_db(move |c, _| Ok(list(c, game, Some(v))?)).await.map(Json)
}

/// Body: the mod file as downloaded (application/octet-stream). `?name=` is its file name.
async fn add(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<TruckMod>, AppError> {
    let v = viewer(&p)?;
    require_person(&p)?;
    let game = game_of(q.get("game").map(String::as_str))?;
    if !crate::saves::is_octet_stream(&headers) {
        return Err(AppError::BadRequest("Send the mod as application/octet-stream".into()));
    }
    let file_name =
        truck_mod_file_name(q.get("name").map(String::as_str).unwrap_or("")).map_err(AppError::BadRequest)?;
    let input = AddInput {
        title: q.get("title").cloned(),
        source_url: q.get("source").cloned(),
        mod_version: q.get("version").cloned(),
        compatible_versions: q
            .get("compat")
            .map(|c| c.split(',').filter(|s| !s.is_empty()).map(String::from).collect())
            .unwrap_or_default(),
        file_name,
    };
    let given = cut(&squash_spaces(input.title.as_deref().unwrap_or("")), 200);
    let title = if given.is_empty() {
        truck_mod_title(&input.file_name)
    } else {
        given
    };
    let rel = format!("{}/{}", game.id(), crate::upload::stored_name(&input.file_name));
    let target = stored(&state.data_dir, &rel);
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| AppError::Internal(e.into()))?;
    }
    let part = crate::upload::part_of(&target);
    let size = crate::upload::receive(
        body.into_data_stream(),
        &part,
        MAX_TRUCK_MOD_BYTES,
        "That file is too big to be a mod (over 20 GB)",
    )
    .await
    .map_err(AppError::BadRequest)?;
    if size == 0 {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(AppError::BadRequest("The upload was empty".into()));
    }
    tokio::fs::rename(&part, &target)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let bytes = tokio::fs::metadata(&target).await.map(|m| m.len()).unwrap_or(size);
    let (m, replaced) = state
        .with_db(move |c, _| Ok(record(c, game, &input, &title, &rel, bytes, v)?))
        .await?;
    if let Some(old) = replaced {
        let _ = tokio::fs::remove_file(stored(&state.data_dir, &old)).await;
    }
    Ok(Json(m))
}

async fn file(State(state): State<AppState>, p: Principal, UrlPath(id): UrlPath<String>) -> Result<Response, AppError> {
    viewer(&p)?;
    let id = mod_id(&id)?;
    let found = state
        .with_db(move |c, _| Ok(one(c, id)?))
        .await?
        .ok_or_else(|| AppError::NotFound("Mod not found".into()))?;
    send_file(
        stored(&state.data_dir, &found.file),
        &found.mod_.file_name,
        "application/octet-stream",
    )
    .await
}

async fn rename_mod(
    State(state): State<AppState>,
    p: Principal,
    UrlPath(id): UrlPath<String>,
    body: JsonBody,
) -> Result<Json<TruckMod>, AppError> {
    let v = viewer(&p)?;
    // The TS route turns every error here into a 400, a bad id's "Mod not found" included.
    let id = mod_id(&id).map_err(|_| AppError::BadRequest("Mod not found".into()))?;
    let title = js_string(body.get("title").unwrap_or(&Value::Null));
    state
        .with_db(move |c, _| rename(c, id, &title, v))
        .await?
        .map(Json)
        .ok_or_else(|| AppError::NotFound("Mod not found, or someone else added it".into()))
}

async fn delete_mod(
    State(state): State<AppState>,
    p: Principal,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, AppError> {
    let id = mod_id(&id)?;
    let v = viewer(&p)?;
    let Some(file) = state.with_db(move |c, _| Ok(remove(c, id, v)?)).await? else {
        return Err(AppError::NotFound("Mod not found, or someone else added it".into()));
    };
    let _ = tokio::fs::remove_file(stored(&state.data_dir, &file)).await;
    Ok(Json(json!({ "ok": true })))
}
