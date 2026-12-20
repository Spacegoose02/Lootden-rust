//! Database backups: port of packages/server/src/settings/backups.ts and the backup routes in
//! routes/organize.ts. Copies of the database (everyone's accounts, play time, journals,
//! shelves, settings) in `<data>/backups`, made on demand or once a day, and restoring one at
//! the next start. Artwork and save backups live beside it in the data folder and aren't
//! included. Same file names, settings row and restore file as the TS server.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use axum::{
    Json, Router,
    body::Body as RawBody,
    extract::{DefaultBodyLimit, Path as UrlPath, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use futures_util::StreamExt;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::http::{Admin, AppError, Body};
use crate::scanner::iso_time;
use crate::{AppState, db};

const KEY: &str = "backups";
/// The restore to finish at the next start, next to the database.
pub const PENDING_RESTORE: &str = "restore-pending.db";
/// Biggest upload taken: the database without artwork is far smaller.
pub const MAX_BACKUP_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupInfo {
    pub name: String,
    pub bytes: u64,
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BackupSettings {
    /// Make one a day by itself.
    pub daily: bool,
    /// How many to keep (the oldest go first).
    pub keep: u32,
}

/// `^lootden-[A-Za-z0-9-]{1,60}\.db$`
fn valid_name(n: &str) -> bool {
    n.strip_prefix("lootden-")
        .and_then(|r| r.strip_suffix(".db"))
        .is_some_and(|m| (1..=60).contains(&m.len()) && m.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

/// "20261219-153012", as the TS `stamp()`.
fn stamp() -> String {
    let iso = iso_time(SystemTime::now());
    iso.replace(['-', ':'], "").replace('T', "-").chars().take(15).collect()
}

fn clamp_keep(v: Option<f64>) -> u32 {
    match v {
        Some(k) if k.is_finite() && k != 0.0 => k.round().clamp(1.0, 60.0) as u32,
        _ => 7,
    }
}

pub fn settings(c: &Connection) -> rusqlite::Result<BackupSettings> {
    let raw: Option<String> = c
        .query_row("SELECT value FROM settings WHERE key = ?", [KEY], |r| r.get(0))
        .optional()?;
    let v: Value = raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or(Value::Null);
    Ok(BackupSettings {
        daily: v.get("daily") != Some(&Value::Bool(false)),
        keep: clamp_keep(v.get("keep").and_then(Value::as_f64)),
    })
}

pub fn set_settings(c: &Connection, daily: Option<bool>, keep: Option<f64>) -> rusqlite::Result<BackupSettings> {
    let cur = settings(c)?;
    let next = BackupSettings {
        daily: daily.unwrap_or(cur.daily),
        keep: match keep {
            Some(k) => clamp_keep(Some(k)),
            None => cur.keep,
        },
    };
    c.execute(
        "INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![KEY, serde_json::to_string(&next).unwrap_or_default()],
    )?;
    Ok(next)
}

pub fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join("backups")
}

/// The backups, newest first.
pub fn list(data_dir: &Path) -> Vec<BackupInfo> {
    let mut out: Vec<BackupInfo> = std::fs::read_dir(dir(data_dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let meta = e.metadata().ok().filter(|m| m.is_file())?;
            valid_name(&name).then(|| BackupInfo {
                name,
                bytes: meta.len(),
                created_at: iso_time(crate::scanner::round_ms(
                    meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                )),
            })
        })
        .collect();
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.name.cmp(&a.name)));
    out
}

/// A backup's file, for downloading; an error for anything that isn't one.
pub fn file(data_dir: &Path, name: &str) -> Result<PathBuf, String> {
    let f = dir(data_dir).join(name);
    if !valid_name(name) || !f.is_file() {
        return Err("No such backup".into());
    }
    Ok(f)
}

/// A consistent copy of the live database, taken without stopping anything.
pub fn create(c: &Connection, data_dir: &Path, kind: &str) -> Result<BackupInfo, AppError> {
    std::fs::create_dir_all(dir(data_dir)).map_err(|e| AppError::Internal(e.into()))?;
    let name = format!("lootden-{}-{kind}.db", stamp());
    let path = dir(data_dir).join(&name);
    let _ = std::fs::remove_file(&path);
    c.execute("VACUUM INTO ?", [path.to_string_lossy().as_ref()])?;
    prune(c, data_dir)?;
    let meta = std::fs::metadata(&path).map_err(|e| AppError::Internal(e.into()))?;
    Ok(BackupInfo {
        name,
        bytes: meta.len(),
        created_at: iso_time(crate::scanner::round_ms(meta.modified().unwrap_or(SystemTime::now()))),
    })
}

/// Keeps the newest `keep` backups.
pub fn prune(c: &Connection, data_dir: &Path) -> rusqlite::Result<()> {
    let keep = settings(c)?.keep as usize;
    for old in list(data_dir).into_iter().skip(keep) {
        let _ = std::fs::remove_file(dir(data_dir).join(old.name));
    }
    Ok(())
}

/// The daily backup, when it's on and the newest is older than about a day.
pub fn run_daily(c: &Connection, data_dir: &Path) -> Result<Option<BackupInfo>, AppError> {
    if !settings(c)?.daily {
        return Ok(None);
    }
    let fresh = std::fs::read_dir(dir(data_dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| valid_name(&e.file_name().to_string_lossy()))
        .filter_map(|e| e.metadata().ok()?.modified().ok())
        .any(|t| SystemTime::now().duration_since(t).unwrap_or_default() < Duration::from_secs(20 * 3600));
    if fresh {
        return Ok(None);
    }
    create(c, data_dir, "daily").map(Some)
}

/// Checks a file is a LootDen database this version can open.
pub fn check(path: &Path) -> Result<(), String> {
    let not = || "That file isn't a LootDen backup".to_string();
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|_| not())?;
    let v: u32 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|_| not())?;
    let users: Option<String> = c
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'users'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| not())?;
    if users.is_none() || v == 0 {
        return Err(not());
    }
    if v as usize > db::MIGRATIONS.len() {
        return Err("That backup is from a newer LootDen; update the server first".into());
    }
    Ok(())
}

/// At start-up, before the database opens: a staged restore replaces it. The database being
/// replaced is kept as `<name>.before-restore`.
pub fn apply_pending_restore(data_dir: &Path, db_file: &Path) -> Result<bool, String> {
    let pending = data_dir.join(PENDING_RESTORE);
    if !pending.exists() {
        return Ok(false);
    }
    check(&pending)?;
    let with = |ext: &str| PathBuf::from(format!("{}{ext}", db_file.display()));
    if db_file.exists() {
        std::fs::rename(db_file, with(".before-restore")).map_err(|e| e.to_string())?;
    }
    for ext in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(with(ext));
    }
    std::fs::rename(&pending, db_file).map_err(|e| e.to_string())?;
    Ok(true)
}

// ---- Routes ----------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/backups", get(state_route).post(make))
        .route("/api/backups/settings", put(put_settings))
        .route(
            "/api/backups/upload",
            post(upload).layer(DefaultBodyLimit::max(MAX_BACKUP_BYTES as usize)),
        )
        .route("/api/backups/restore", axum::routing::delete(cancel_restore))
        .route("/api/backups/{name}", get(download).delete(remove))
        .route("/api/backups/{name}/restore", post(stage_restore))
}

async fn backup_state(state: &AppState) -> Result<Json<Value>, AppError> {
    let data = state.data_dir.clone();
    let s = state.with_db(|c, _| Ok(settings(c)?)).await?;
    Ok(Json(serde_json::json!({
        "settings": s,
        "backups": list(&data),
        "pendingRestore": data.join(PENDING_RESTORE).exists(),
    })))
}

async fn state_route(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    backup_state(&state).await
}

async fn put_settings(State(state): State<AppState>, _: Admin, body: Body) -> Result<Json<Value>, AppError> {
    let daily = body.get("daily").and_then(Value::as_bool);
    // `Number(keep)`: text numbers count, anything else falls back to the default.
    let keep = body.get("keep").map(|v| {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
            .unwrap_or(f64::NAN)
    });
    let data = state.data_dir.clone();
    state
        .with_db(move |c, _| {
            set_settings(c, daily, keep)?;
            prune(c, &data)?;
            Ok(())
        })
        .await?;
    backup_state(&state).await
}

async fn make(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    let data = state.data_dir.clone();
    state.with_db(move |c, _| create(c, &data, "manual")).await?;
    backup_state(&state).await
}

/// A backup file uploaded from a PC, kept with the others once it checks out.
async fn upload(
    State(state): State<AppState>,
    _: Admin,
    headers: HeaderMap,
    body: RawBody,
) -> Result<Json<Value>, AppError> {
    if headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()) != Some("application/octet-stream") {
        return Err(AppError::status(
            415,
            "Send the backup file as application/octet-stream",
        ));
    }
    let backups = dir(&state.data_dir);
    tokio::fs::create_dir_all(&backups)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let name = format!("lootden-{}-upload.db", stamp());
    let tmp = backups.join(format!(".{name}.part"));
    let result = async {
        let mut out = tokio::fs::File::create(&tmp).await.map_err(|e| e.to_string())?;
        let mut size = 0u64;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| e.to_string())?;
            size += chunk.len() as u64;
            if size > MAX_BACKUP_BYTES {
                return Err("That file is too big for a LootDen backup".to_string());
            }
            out.write_all(&chunk).await.map_err(|e| e.to_string())?;
        }
        out.flush().await.map_err(|e| e.to_string())?;
        drop(out);
        let t = tmp.clone();
        tokio::task::spawn_blocking(move || check(&t))
            .await
            .map_err(|e| e.to_string())??;
        tokio::fs::rename(&tmp, backups.join(&name))
            .await
            .map_err(|e| e.to_string())
    }
    .await;
    let _ = tokio::fs::remove_file(&tmp).await;
    result.map_err(AppError::BadRequest)?;
    let data = state.data_dir.clone();
    state.with_db(move |c, _| Ok(prune(c, &data)?)).await?;
    backup_state(&state).await
}

async fn download(
    State(state): State<AppState>,
    _: Admin,
    UrlPath(name): UrlPath<String>,
) -> Result<Response, AppError> {
    let f = file(&state.data_dir, &name).map_err(AppError::BadRequest)?;
    let bytes = tokio::fs::read(&f).await.map_err(|e| AppError::Internal(e.into()))?;
    Ok((
        [
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
        ],
        bytes,
    )
        .into_response())
}

async fn remove(
    State(state): State<AppState>,
    _: Admin,
    UrlPath(name): UrlPath<String>,
) -> Result<Json<Value>, AppError> {
    let f = file(&state.data_dir, &name).map_err(AppError::BadRequest)?;
    let _ = tokio::fs::remove_file(f).await;
    backup_state(&state).await
}

/// Restores at the next start: LootDen has to be restarted (its container, on Unraid).
async fn stage_restore(
    State(state): State<AppState>,
    _: Admin,
    UrlPath(name): UrlPath<String>,
) -> Result<Json<Value>, AppError> {
    let data = state.data_dir.clone();
    state
        .with_db(move |c, _| {
            let f = file(&data, &name).map_err(AppError::BadRequest)?;
            check(&f).map_err(AppError::BadRequest)?;
            // A safety copy of now first.
            create(c, &data, "manual")?;
            std::fs::copy(&f, data.join(PENDING_RESTORE)).map_err(|e| AppError::BadRequest(e.to_string()))?;
            Ok(())
        })
        .await?;
    backup_state(&state).await
}

async fn cancel_restore(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    let _ = tokio::fs::remove_file(state.data_dir.join(PENDING_RESTORE)).await;
    backup_state(&state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_keep() {
        assert!(valid_name("lootden-20261219-153012-manual.db"));
        assert!(!valid_name("../secret.key"));
        assert!(!valid_name("lootden-.db"));
        assert!(!valid_name("lootden-a/b.db"));
        assert_eq!(stamp().len(), 15);
        assert_eq!(clamp_keep(Some(0.0)), 7);
        assert_eq!(clamp_keep(Some(200.0)), 60);
        assert_eq!(clamp_keep(Some(2.4)), 2);
        assert_eq!(clamp_keep(None), 7);
    }
}
