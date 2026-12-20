//! The household's Stardew Valley mod set, kept in `<data>/stardew-mods/`. Port of the TS
//! `routes/stardewmods.ts` and `stardewmods/store.ts`.
//!
//! Everyone signed in (but kid profiles) can see it and add mods; only admins switch mods on or
//! off, and a mod someone else adds starts switched off until an admin turns it on. PCs report
//! what their Mods folder has so the page can show where they differ.

pub mod zip;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path as UrlPath, Query, State},
    http::{HeaderMap, header},
    response::Response,
    routing::{get, patch, put},
};
use fancy_regex::Regex;
use lootden_shared::stardewmods::{
    PcStardewMod, ReportedStardewMod, SmapiManifest, StardewMod, StardewModSet, StardewPcReport, compare_stardew_mods,
    cut, parse_smapi_manifest, squash_spaces, stardew_problems,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use tokio_util::io::ReaderStream;

use crate::http::{Body as JsonBody, uri_component};
use crate::{AppError, AppState, Principal};

/// The biggest Stardew mods (expansions like Stardew Valley Expanded) are a few hundred MB.
pub const MAX_STARDEW_MOD_BYTES: u64 = 2 * 1024 * 1024 * 1024;

fn re(src: &str) -> Regex {
    Regex::new(src).expect("valid regex")
}

#[derive(Debug, Clone, Copy)]
pub struct Viewer {
    pub id: i64,
    pub admin: bool,
}

pub fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join("stardew-mods")
}

/// A stored file's path; rows written by the TS server on Windows may use backslashes.
fn stored(data_dir: &Path, rel: &str) -> PathBuf {
    dir(data_dir).join(rel.replace('\\', "/"))
}

// ---- Reading a mod's zip -----------------------------------------------------------------

/// A name that's safe as one folder on Windows and Linux, and that SMAPI won't skip (no leading dot).
pub fn safe_folder_name(input: &str) -> String {
    static ODD: LazyLock<Regex> = LazyLock::new(|| re(r#"[<>:"/\\|?*\x00-\x1f]+"#));
    let s = squash_spaces(&ODD.replace_all(input, " "));
    let s = cut(s.trim_matches(|c: char| c == '.' || c.is_whitespace()), 100);
    if s.is_empty() { "Mod".into() } else { s }
}

/// What's in a mod zip: its SMAPI mods, and the folder it goes into in Mods.
pub fn read_stardew_zip(file: &Path, file_name: &str) -> Result<(String, Vec<SmapiManifest>), String> {
    static MACOSX: LazyLock<Regex> = LazyLock::new(|| re(r"(^|/)__MACOSX/"));
    static MANIFEST: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(^|/)manifest\.json$"));
    static MANIFEST_TAIL: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)/?manifest\.json$"));
    static ZIP: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.zip$"));
    static VERSION_TAIL: LazyLock<Regex> = LazyLock::new(|| re(r"[-_ ]\d+(?:-\d+)+$"));
    let entries: Vec<zip::ZipEntry> = zip::zip_entries(file)?
        .into_iter()
        .filter(|e| !e.name.is_empty() && !MACOSX.is_match(&e.name).unwrap_or(false))
        .collect();
    let manifests: Vec<&zip::ZipEntry> = entries
        .iter()
        .filter(|e| MANIFEST.is_match(&e.name).unwrap_or(false))
        .collect();
    let dir_of = |e: &zip::ZipEntry| MANIFEST_TAIL.replace(&e.name, "").into_owned();
    let mut dirs: Vec<String> = manifests.iter().map(|e| dir_of(e)).collect();
    dirs.sort_by_key(|d| d.encode_utf16().count());
    // SMAPI stops at the first folder with a manifest; one deeper inside it isn't a mod of its own.
    let mut top: Vec<String> = Vec::new();
    for d in dirs {
        if !top
            .iter()
            .any(|t| t.is_empty() || *t == d || d.starts_with(&format!("{t}/")))
        {
            top.push(d);
        }
    }
    let mut mods: Vec<SmapiManifest> = Vec::new();
    for d in &top {
        let Some(entry) = manifests.iter().find(|e| dir_of(e) == *d) else {
            continue;
        };
        let bytes = zip::read_zip_entry(file, entry, 1024 * 1024)?;
        if let Some(parsed) = parse_smapi_manifest(&String::from_utf8_lossy(&bytes), d) {
            let id = parsed.unique_id.to_lowercase();
            if !mods.iter().any(|m| m.unique_id.to_lowercase() == id) {
                mods.push(parsed);
            }
        }
    }
    if mods.is_empty() {
        return Err("There's no SMAPI mod (a manifest.json) in that zip".into());
    }
    // Everything under one folder: that folder goes into Mods. Loose files: a folder named after the zip.
    let mut firsts: Vec<&str> = Vec::new();
    for e in &entries {
        let first = e.name.split('/').next().unwrap_or("");
        if !firsts.contains(&first) {
            firsts.push(first);
        }
    }
    let single = (firsts.len() == 1 && entries.iter().any(|e| e.name.contains('/'))).then(|| firsts[0].to_string());
    let stem = VERSION_TAIL.replace(&ZIP.replace(file_name, ""), "").into_owned();
    Ok((safe_folder_name(&single.unwrap_or(stem)), mods))
}

// ---- The store ---------------------------------------------------------------------------

const SELECT: &str = "SELECT m.id, m.title, m.file_name, m.file, m.size, m.folder, m.enabled, m.manifests, m.source_url, \
     m.added_by, u.display_name AS added_by_name, m.added_at, m.updated_at \
     FROM stardew_mods m LEFT JOIN users u ON u.id = m.added_by";

struct Row {
    mod_: StardewMod,
    file: String,
    added_by: Option<i64>,
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    let manifests: String = r.get(7)?;
    Ok(Row {
        file: r.get(3)?,
        added_by: r.get(9)?,
        mod_: StardewMod {
            id: r.get(0)?,
            title: r.get(1)?,
            file_name: r.get(2)?,
            size_bytes: r.get(4)?,
            folder: r.get(5)?,
            enabled: r.get::<_, i64>(6)? != 0,
            mods: serde_json::from_str(&manifests).unwrap_or_default(),
            source_url: r.get(8)?,
            added_by: r.get(10)?,
            added_at: r.get(11)?,
            updated_at: r.get(12)?,
            can_manage: false,
        },
    })
}

fn view(r: Row, viewer: Option<Viewer>) -> StardewMod {
    let mut m = r.mod_;
    m.can_manage = viewer.is_some_and(|v| v.admin || r.added_by == Some(v.id));
    m
}

fn one(conn: &Connection, id: i64) -> rusqlite::Result<Option<Row>> {
    conn.query_row(&format!("{SELECT} WHERE m.id = ?1"), [id], row)
        .optional()
}

fn all(conn: &Connection) -> rusqlite::Result<Vec<Row>> {
    let mut stmt = conn.prepare(&format!("{SELECT} ORDER BY m.title COLLATE NOCASE, m.id"))?;
    stmt.query_map([], row)?.collect()
}

pub fn list(conn: &Connection, viewer: Option<Viewer>) -> rusqlite::Result<Vec<StardewMod>> {
    Ok(all(conn)?.into_iter().map(|r| view(r, viewer)).collect())
}

/// The set with what it's missing and how each PC compares.
pub fn set(conn: &Connection, viewer: Option<Viewer>) -> rusqlite::Result<StardewModSet> {
    let mods = list(conn, viewer)?;
    Ok(StardewModSet {
        problems: stardew_problems(&mods),
        pcs: reports(conn, &mods)?,
        mods,
    })
}

/// An error with the HTTP status the TS store gives it.
fn status(code: u16, msg: &str) -> AppError {
    AppError::status(code, msg)
}

/// Records a mod zip already written to `target` (see [`add`]). A zip with a mod already in the
/// set (by its UniqueID) is that mod's new version and replaces it, keeping whether it's on; a
/// new one is on when an admin added it. Returns the mod and the replaced file to delete.
#[allow(clippy::too_many_arguments)]
fn record(
    conn: &Connection,
    file_name: &str,
    title: Option<&str>,
    source: Option<String>,
    rel: &str,
    bytes: u64,
    folder: String,
    mods: Vec<SmapiManifest>,
    viewer: Viewer,
) -> rusqlite::Result<(StardewMod, Option<String>)> {
    let at = crate::scanner::now();
    let ids: Vec<String> = mods.iter().map(|m| m.unique_id.to_lowercase()).collect();
    let existing = all(conn)?;
    let old = existing
        .iter()
        .find(|p| p.mod_.mods.iter().any(|m| ids.contains(&m.unique_id.to_lowercase())));
    let given = cut(&squash_spaces(title.unwrap_or("")), 200);
    let title = if !given.is_empty() {
        given
    } else if let Some(o) = old {
        o.mod_.title.clone()
    } else {
        mods.iter()
            .find(|m| m.content_pack_for.is_none())
            .unwrap_or(&mods[0])
            .name
            .clone()
    };
    // Two mods can't share a folder in Mods.
    let taken: Vec<String> = existing
        .iter()
        .filter(|p| Some(p.mod_.id) != old.map(|o| o.mod_.id))
        .map(|p| p.mod_.folder.to_lowercase())
        .collect();
    let base = folder;
    let mut folder = base.clone();
    let mut i = 2;
    while taken.contains(&folder.to_lowercase()) {
        folder = format!("{base} ({i})");
        i += 1;
    }
    let manifests = serde_json::to_string(&mods).unwrap_or_else(|_| "[]".into());
    let (id, replaced) = if let Some(o) = old {
        conn.execute(
            "UPDATE stardew_mods SET title = ?1, file_name = ?2, file = ?3, size = ?4, folder = ?5, manifests = ?6, \
             source_url = COALESCE(?7, source_url), updated_at = ?8 WHERE id = ?9",
            params![
                title,
                file_name,
                rel,
                bytes as i64,
                folder,
                manifests,
                source,
                at,
                o.mod_.id
            ],
        )?;
        (o.mod_.id, Some(o.file.clone()))
    } else {
        conn.execute(
            "INSERT INTO stardew_mods (title, file_name, file, size, folder, enabled, manifests, source_url, added_by, added_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
            params![title, file_name, rel, bytes as i64, folder, viewer.admin as i64, manifests, source, viewer.id, at],
        )?;
        (conn.last_insert_rowid(), None)
    };
    let r = one(conn, id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    Ok((view(r, Some(viewer)), replaced))
}

/// Renames a mod (who added it, or an admin) and switches it on or off (admins only).
pub fn update(
    conn: &Connection,
    id: i64,
    title: Option<&Value>,
    enabled: Option<&Value>,
    viewer: Viewer,
) -> Result<StardewMod, AppError> {
    let r = one(conn, id)?.ok_or_else(|| status(404, "Mod not found"))?;
    if let Some(on) = enabled {
        if !viewer.admin {
            return Err(status(403, "Only an admin can switch mods on or off"));
        }
        conn.execute(
            "UPDATE stardew_mods SET enabled = ?1 WHERE id = ?2",
            params![truthy(on) as i64, id],
        )?;
    }
    if let Some(t) = title {
        if !view(r, Some(viewer)).can_manage {
            return Err(status(403, "Only whoever added it, or an admin, can rename it"));
        }
        let clean = cut(&squash_spaces(&js_string(t)), 200);
        if clean.is_empty() {
            return Err(status(400, "Give the mod a name"));
        }
        conn.execute("UPDATE stardew_mods SET title = ?1 WHERE id = ?2", params![clean, id])?;
    }
    let r = one(conn, id)?.ok_or_else(|| status(404, "Mod not found"))?;
    Ok(view(r, Some(viewer)))
}

/// Deletes a mod from the set (PCs switch their copy off at their next sync); returns its file.
pub fn remove(conn: &Connection, id: i64, viewer: Viewer) -> rusqlite::Result<Option<String>> {
    let Some(r) = one(conn, id)? else { return Ok(None) };
    let file = r.file.clone();
    if !view(r, Some(viewer)).can_manage {
        return Ok(None);
    }
    conn.execute("DELETE FROM stardew_mods WHERE id = ?1", [id])?;
    Ok(Some(file))
}

/// `String(x ?? "")`.
pub(crate) fn js_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() => lootden_shared::stardewmods::js_number_text(f),
            _ => n.to_string(),
        },
        Value::Bool(b) => b.to_string(),
        Value::Array(a) => a.iter().map(js_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// JavaScript truthiness.
pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// A PC's Mods folder as it is now (the mods SMAPI loads there).
pub fn report(conn: &Connection, device: &str, user_id: Option<i64>, mods: Option<&Value>) -> Result<(), AppError> {
    let name = cut(&squash_spaces(device), 100);
    if name.is_empty() {
        return Err(AppError::BadRequest("Name the PC".into()));
    }
    let field = |o: &Value, k: &str, max: usize| cut(js_string(o.get(k).unwrap_or(&Value::Null)).trim(), max);
    let list: Vec<ReportedStardewMod> = match mods {
        Some(Value::Array(a)) => a
            .iter()
            .take(1000)
            .map(|m| ReportedStardewMod {
                unique_id: field(m, "uniqueId", 200),
                name: field(m, "name", 200),
                version: field(m, "version", 60),
            })
            .filter(|m| !m.unique_id.is_empty())
            .collect(),
        _ => vec![],
    };
    conn.execute(
        "INSERT INTO stardew_pc_reports (device, user_id, mods, reported_at) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(device) DO UPDATE SET user_id = excluded.user_id, mods = excluded.mods, reported_at = excluded.reported_at",
        params![name, user_id, serde_json::to_string(&list).unwrap_or_default(), crate::scanner::now()],
    )?;
    Ok(())
}

fn reports(conn: &Connection, set: &[StardewMod]) -> rusqlite::Result<Vec<StardewPcReport>> {
    let mut stmt = conn.prepare(
        "SELECT r.device, r.mods, r.reported_at, u.display_name FROM stardew_pc_reports r \
         LEFT JOIN users u ON u.id = r.user_id ORDER BY r.reported_at DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
        ))
    })?;
    rows.map(|r| {
        let (device, mods, reported_at, user) = r?;
        let mods: Vec<ReportedStardewMod> = serde_json::from_str(&mods).unwrap_or_default();
        let pc: Vec<PcStardewMod> = mods
            .iter()
            .map(|m| PcStardewMod {
                unique_id: m.unique_id.clone(),
                name: m.name.clone(),
                version: m.version.clone(),
                enabled: true,
            })
            .collect();
        let differences = compare_stardew_mods(set, &pc)
            .into_iter()
            .filter(|d| d.state != "match")
            .collect();
        Ok(StardewPcReport {
            device,
            user,
            reported_at,
            mods,
            differences,
        })
    })
    .collect()
}

/// Forgets a PC (one that's gone), so the page stops showing it.
pub fn forget(conn: &Connection, device: &str) -> rusqlite::Result<bool> {
    Ok(conn.execute("DELETE FROM stardew_pc_reports WHERE device = ?1", [device])? > 0)
}

// ---- Routes --------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/stardew-mods",
            get(get_set).post(add).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/stardew-mods/report", put(put_report))
        .route("/api/stardew-mods/pcs/{device}", axum::routing::delete(forget_pc))
        .route("/api/stardew-mods/{id}/file", get(file))
        .route("/api/stardew-mods/{id}", patch(update_mod).delete(delete_mod))
}

/// Everyone signed in but kid profiles; the service token counts as an admin with no profile.
pub(crate) fn viewer(p: &Principal) -> Result<Viewer, AppError> {
    if p.user.as_ref().is_some_and(|u| u.kid_mode) || p.kid_mode {
        return Err(AppError::status(403, "Not available on kid profiles"));
    }
    Ok(Viewer {
        id: p.user.as_ref().map(|u| u.id).unwrap_or(0),
        admin: p.role == lootden_shared::Role::Admin,
    })
}

/// `requirePerson`: uploads need a profile to belong to.
pub(crate) fn require_person(p: &Principal) -> Result<(), AppError> {
    if p.user.is_none() {
        return Err(AppError::status(
            400,
            "The service token has no profile; use a personal account",
        ));
    }
    Ok(())
}

/// A mod's id from the path: a whole number above 0, or "Mod not found".
fn mod_id(raw: &str) -> Result<i64, AppError> {
    raw.trim()
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| status(404, "Mod not found"))
}

async fn get_set(State(state): State<AppState>, p: Principal) -> Result<Json<StardewModSet>, AppError> {
    let v = viewer(&p)?;
    state.with_db(move |c, _| Ok(set(c, Some(v))?)).await.map(Json)
}

/// Body: the mod's zip as downloaded (application/octet-stream). `?name=` is its file name.
async fn add(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<StardewMod>, AppError> {
    static ZIP: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.zip$"));
    let v = viewer(&p)?;
    require_person(&p)?;
    if !crate::saves::is_octet_stream(&headers) {
        return Err(AppError::BadRequest("Send the mod as application/octet-stream".into()));
    }
    let raw = q.get("name").map(|n| n.replace('\\', "/")).unwrap_or_default();
    let file_name = cut(raw.rsplit('/').next().unwrap_or("").trim(), 200);
    if !ZIP.is_match(&file_name).unwrap_or(false) {
        return Err(AppError::BadRequest(
            "Add the mod's .zip, as downloaded from Nexus".into(),
        ));
    }
    let folder = dir(&state.data_dir);
    tokio::fs::create_dir_all(&folder)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let rel = crate::upload::stored_name(&file_name);
    let target = folder.join(&rel);
    let part = crate::upload::part_of(&target);
    let size = crate::upload::receive(
        body.into_data_stream(),
        &part,
        MAX_STARDEW_MOD_BYTES,
        "That file is too big to be a mod (over 2 GB)",
    )
    .await
    .map_err(AppError::BadRequest)?;
    let read = {
        let (part, name) = (part.clone(), file_name.clone());
        tokio::task::spawn_blocking(move || {
            if size == 0 {
                return Err("The upload was empty".to_string());
            }
            read_stardew_zip(&part, &name)
        })
        .await
        .map_err(|e| AppError::Internal(e.into()))?
    };
    let (zip_folder, mods) = match read {
        Ok(r) => r,
        Err(e) => {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(AppError::BadRequest(e));
        }
    };
    tokio::fs::rename(&part, &target)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let bytes = tokio::fs::metadata(&target).await.map(|m| m.len()).unwrap_or(size);
    let source = crate::upload::clean_source(q.get("source").map(String::as_str));
    let title = q.get("title").cloned();
    let (m, replaced) = state
        .with_db(move |c, _| {
            Ok(record(
                c,
                &file_name,
                title.as_deref(),
                source,
                &rel,
                bytes,
                zip_folder,
                mods,
                v,
            )?)
        })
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
        .ok_or_else(|| status(404, "Mod not found"))?;
    send_file(
        stored(&state.data_dir, &found.file),
        &found.mod_.file_name,
        "application/zip",
    )
    .await
}

/// A mod's file as a download.
pub(crate) async fn send_file(path: PathBuf, name: &str, content_type: &str) -> Result<Response, AppError> {
    let gone = || AppError::status(404, "The mod's file is gone from the server");
    let f = tokio::fs::File::open(&path).await.map_err(|_| gone())?;
    let meta = f.metadata().await.map_err(|_| gone())?;
    Response::builder()
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, meta.len())
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename*=UTF-8''{}", uri_component(name)),
        )
        .body(Body::from_stream(ReaderStream::new(f)))
        .map_err(|e| AppError::Internal(e.into()))
}

async fn update_mod(
    State(state): State<AppState>,
    p: Principal,
    UrlPath(id): UrlPath<String>,
    body: JsonBody,
) -> Result<Json<StardewMod>, AppError> {
    let v = viewer(&p)?;
    let id = mod_id(&id)?;
    state
        .with_db(move |c, _| Ok(update(c, id, body.get("title"), body.get("enabled"), v)))
        .await?
        .map(Json)
}

async fn delete_mod(
    State(state): State<AppState>,
    p: Principal,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, AppError> {
    let id = mod_id(&id)?;
    let v = viewer(&p)?;
    let removed = state.with_db(move |c, _| Ok(remove(c, id, v)?)).await?;
    let Some(file) = removed else {
        return Err(status(404, "Mod not found, or someone else added it"));
    };
    let _ = tokio::fs::remove_file(stored(&state.data_dir, &file)).await;
    Ok(Json(json!({ "ok": true })))
}

/// A PC's Mods folder after a sync or a look: `{ device, mods: [{ uniqueId, name, version }] }`.
async fn put_report(State(state): State<AppState>, p: Principal, body: JsonBody) -> Result<Json<Value>, AppError> {
    let v = viewer(&p)?;
    let user = (v.id != 0).then_some(v.id);
    state
        .with_db(move |c, _| Ok(report(c, &body.text("device"), user, body.get("mods"))))
        .await??;
    Ok(Json(json!({ "ok": true })))
}

async fn forget_pc(
    State(state): State<AppState>,
    p: Principal,
    UrlPath(device): UrlPath<String>,
) -> Result<Json<Value>, AppError> {
    if !viewer(&p)?.admin {
        return Err(AppError::status(403, "Only an admin can forget a PC"));
    }
    if !state.with_db(move |c, _| Ok(forget(c, &device)?)).await? {
        return Err(AppError::NotFound("That PC isn't listed".into()));
    }
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_safe_folder_names() {
        assert_eq!(safe_folder_name("..\\.hidden: mod?"), "hidden mod");
        assert_eq!(safe_folder_name("..."), "Mod");
    }
}
