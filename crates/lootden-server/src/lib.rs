//! The LootDen server: the TypeScript server's HTTP API over the same SQLite database
//! and games folder.

pub mod config;
pub mod db;
pub mod demo;
pub mod disk;
pub mod images;
pub mod library;
pub mod scanner;
pub mod titles;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post, put},
};
use lootden_shared::{
    ApiError, ControllerSupport, GameDetail, GameSummary, Health, LibraryStats, PackageKind, SetupOverride,
};
use rusqlite::Connection;
use serde_json::Value;
use tower_http::services::{ServeDir, ServeFile};

pub use config::Config;
pub use library::Library;

use library::{GameQuery, GenreCount, OverridesUpdate, PackageUpdate, PlatformCount};

/// Shared by every request. One connection behind a mutex; database work runs on a blocking thread.
#[derive(Clone)]
pub struct AppState {
    db: Arc<Mutex<Connection>>,
    pub library: Arc<Library>,
    pub data_dir: Arc<std::path::PathBuf>,
    /// One scan at a time; callers that arrive during a scan wait for the next one.
    scan_lock: Arc<tokio::sync::Mutex<()>>,
}

impl AppState {
    pub fn new(conn: Connection, config: &Config) -> Self {
        Self {
            db: Arc::new(Mutex::new(conn)),
            library: Arc::new(Library::new(config.games_dir.clone())),
            data_dir: Arc::new(config.data_dir.clone()),
            scan_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// Runs `f` with the database on a blocking thread.
    pub async fn with_db<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection, &Library) -> Result<T, AppError> + Send + 'static,
    ) -> Result<T, AppError> {
        let db = self.db.clone();
        let library = self.library.clone();
        tokio::task::spawn_blocking(move || {
            let conn = db
                .lock()
                .map_err(|_| AppError::Internal(anyhow::anyhow!("database lock poisoned")))?;
            f(&conn, &library)
        })
        .await
        .map_err(|e| AppError::Internal(e.into()))?
    }

    /// Scans the games folder (without holding the database) and records the result.
    /// A call made while a scan runs waits and scans again, so it sees what changed meanwhile.
    pub async fn rescan(&self) -> Result<(), AppError> {
        let _guard = self.scan_lock.lock().await;
        let library = self.library.clone();
        let (games, ms) = tokio::task::spawn_blocking(move || library.read_folder())
            .await
            .map_err(|e| AppError::Internal(e.into()))?
            .map_err(|e| AppError::Internal(e.into()))?;
        self.with_db(move |c, lib| Ok(lib.apply(c, games, ms)?)).await
    }
}

/// The API, plus the web UI when `web_dir` is given.
pub fn app(state: AppState, web_dir: Option<&std::path::Path>) -> Router {
    let api = Router::new()
        .route("/api/health", get(health))
        .route("/api/games", get(list_games))
        .route("/api/games/{id}", get(get_game).patch(patch_game))
        .route("/api/games/{id}/package", put(put_package))
        .route("/api/games/{id}/cover", get(|s, p| image(s, p, "cover")))
        .route("/api/games/{id}/background", get(|s, p| image(s, p, "background")))
        .route("/api/genres", get(genres))
        .route("/api/platforms", get(platforms))
        .route("/api/library/stats", get(stats))
        .route("/api/library/rescan", post(rescan))
        .route("/api/{*rest}", get(|| async { AppError::NotFound("Not found".into()) }))
        .with_state(state);
    match web_dir {
        Some(dir) => api.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(dir.join("index.html")))),
        None => api,
    }
}

async fn health(State(state): State<AppState>) -> Result<Json<Health>, AppError> {
    let schema_version = state.with_db(|c, _| Ok(db::schema_version(c)?)).await?;
    Ok(Json(Health {
        status: "ok".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        api_version: lootden_shared::API_VERSION,
        schema_version,
    }))
}

fn flag(q: &HashMap<String, String>, name: &str) -> bool {
    matches!(q.get(name).map(String::as_str), Some("true" | "1"))
}

fn nonempty(q: &HashMap<String, String>, name: &str) -> Option<String> {
    q.get(name).filter(|v| !v.is_empty()).cloned()
}

async fn list_games(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Vec<GameSummary>>, AppError> {
    let query = GameQuery {
        search: q.get("search").cloned(),
        genre: nonempty(&q, "genre"),
        controller: nonempty(&q, "controller"),
        kid_safe: flag(&q, "kidSafe"),
        missing_metadata: q.get("missingMetadata").is_some_and(|v| v == "true"),
        platform: nonempty(&q, "platform"),
        kind: q
            .get("kind")
            .filter(|k| ["game", "update", "dlc", "addon", "all"].contains(&k.as_str()))
            .cloned(),
        sort: nonempty(&q, "sort"),
        desc: q.get("order").is_some_and(|o| o == "desc"),
        limit: q.get("limit").and_then(|l| l.parse().ok()),
    };
    Ok(Json(state.with_db(move |c, lib| Ok(lib.list(c, &query)?)).await?))
}

async fn get_game(State(state): State<AppState>, Path(id): Path<String>) -> Result<Json<GameDetail>, AppError> {
    state
        .with_db(move |c, lib| lib.get(c, &id)?.ok_or_else(game_not_found))
        .await
        .map(Json)
}

fn game_not_found() -> AppError {
    AppError::NotFound("Game not found".into())
}

/// A JSON field that may be missing (leave alone), null (clear) or a value.
fn field<T>(
    body: &serde_json::Map<String, Value>,
    name: &str,
    parse: impl Fn(&Value) -> Option<T>,
    problem: &str,
) -> Result<Option<Option<T>>, AppError> {
    match body.get(name) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(v) => parse(v)
            .map(|x| Some(Some(x)))
            .ok_or_else(|| AppError::BadRequest(problem.into())),
    }
}

/// `PATCH /api/games/{id}`: an admin's title, kid-safety, controller, play-together and version overrides.
async fn patch_game(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<GameDetail>, AppError> {
    let empty = serde_json::Map::new();
    let b = body.as_object().unwrap_or(&empty);
    let controller = field(
        b,
        "controllerSupport",
        |v| v.as_str().and_then(ControllerSupport::parse),
        "controllerSupport is full, partial, none or null",
    )?;
    let together = field(
        b,
        "together",
        |v| {
            v.as_array().map(|a| {
                a.iter()
                    .map(|t| t.as_str().map(String::from).unwrap_or_else(|| t.to_string()))
                    .collect::<Vec<_>>()
            })
        },
        "together is a list of tags or null",
    )?;
    // "v1.2" and "1.2" mean the same; blank goes back to reading it from the names.
    let version = field(
        b,
        "version",
        |v| v.as_str().map(String::from),
        "version is text or null",
    )?
    .map(|v| {
        v.and_then(|v| {
            let t = v.trim();
            let t = match t.as_bytes() {
                [b'v' | b'V', d, ..] if d.is_ascii_digit() => &t[1..],
                _ => t,
            };
            let t: String = t.chars().take(40).collect();
            (!t.is_empty()).then_some(t)
        })
    });
    let update = OverridesUpdate {
        title: field(b, "title", |v| v.as_str().map(String::from), "title is text or null")?,
        kid_safe: field(b, "kidSafe", Value::as_bool, "kidSafe is true, false or null")?,
        controller,
        together,
        version,
    };
    state
        .with_db(move |c, lib| {
            lib.get(c, &id)?.ok_or_else(game_not_found)?;
            lib.set_overrides(c, &id, &update)?;
            lib.get(c, &id)?.ok_or_else(game_not_found)
        })
        .await
        .map(Json)
}

/// `PUT /api/games/{id}/package`: what an entry is, which game it belongs to, whether it needs setting up.
async fn put_package(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<GameDetail>, AppError> {
    let empty = serde_json::Map::new();
    let b = body.as_object().unwrap_or(&empty);
    let update = PackageUpdate {
        kind: field(
            b,
            "kind",
            |v| v.as_str().and_then(PackageKind::parse),
            "kind is game, update, dlc or null",
        )?,
        setup: field(
            b,
            "setup",
            |v| v.as_str().and_then(SetupOverride::parse),
            "setup is disc, installer, none or null",
        )?,
        base_game_id: field(
            b,
            "baseGameId",
            |v| v.as_str().map(String::from),
            "baseGameId is a game id, \"none\" or null",
        )?,
    };
    state
        .with_db(move |c, lib| {
            lib.get(c, &id)?.ok_or_else(game_not_found)?;
            lib.set_package(c, &id, &update).map_err(AppError::BadRequest)?;
            lib.get(c, &id)?.ok_or_else(game_not_found)
        })
        .await
        .map(Json)
}

/// A game's cover or background.
async fn image(
    State(state): State<AppState>,
    Path(id): Path<String>,
    kind: &'static str,
) -> Result<Response, AppError> {
    let data_dir = state.data_dir.clone();
    let found = state
        .with_db(move |c, lib| {
            lib.get(c, &id)?.ok_or_else(game_not_found)?;
            Ok(images::find(c, &data_dir, &id, kind)?)
        })
        .await?;
    match found {
        Some(images::Image::File(file, content_type)) => {
            let bytes = tokio::fs::read(&file).await.map_err(|e| AppError::Internal(e.into()))?;
            // URLs carry ?v=<hash of the source>, so a long cache is safe.
            Ok((
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::CACHE_CONTROL, "private, max-age=604800".to_string()),
                ],
                bytes,
            )
                .into_response())
        }
        Some(images::Image::Redirect(url)) => Ok(Redirect::temporary(&url).into_response()),
        None => Err(AppError::NotFound(format!("No {kind}"))),
    }
}

async fn genres(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Vec<GenreCount>>, AppError> {
    let platform = nonempty(&q, "platform");
    Ok(Json(
        state.with_db(move |c, lib| Ok(lib.genres(c, false, platform)?)).await?,
    ))
}

async fn platforms(State(state): State<AppState>) -> Result<Json<Vec<PlatformCount>>, AppError> {
    Ok(Json(state.with_db(|c, lib| Ok(lib.platforms(c, false)?)).await?))
}

async fn stats(State(state): State<AppState>) -> Json<LibraryStats> {
    Json(state.library.stats())
}

async fn rescan(State(state): State<AppState>) -> Result<Json<LibraryStats>, AppError> {
    state.rescan().await?;
    Ok(Json(state.library.stats()))
}

/// An error as the TS server sends it: a status and `{ "error": "..." }`.
#[derive(Debug)]
pub enum AppError {
    BadRequest(String),
    NotFound(String),
    Internal(anyhow::Error),
}

impl From<rusqlite::Error> for AppError {
    fn from(e: rusqlite::Error) -> Self {
        AppError::Internal(e.into())
    }
}

impl From<anyhow::Error> for AppError {
    fn from(e: anyhow::Error) -> Self {
        AppError::Internal(e)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, error) = match self {
            AppError::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg),
            AppError::NotFound(msg) => (StatusCode::NOT_FOUND, msg),
            AppError::Internal(err) => {
                tracing::error!("{err:#}");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error".to_string())
            }
        };
        (status, Json(ApiError { error })).into_response()
    }
}
