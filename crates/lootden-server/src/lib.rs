//! The LootDen server.
//!
//! Phase 0 reads the library from the existing LootDen database; there is no
//! sign-in yet, so run it only on a trusted network.

pub mod config;
pub mod db;
pub mod demo;
pub mod games;

use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use lootden_shared::{ApiError, GameDetail, GameSummary, Health};
use rusqlite::Connection;
use tower_http::services::{ServeDir, ServeFile};

pub use config::Config;

/// Shared by every request. One connection behind a mutex is plenty for Phase 0;
/// a pool comes with write traffic.
#[derive(Clone)]
pub struct AppState {
    db: Arc<Mutex<Connection>>,
}

impl AppState {
    pub fn new(conn: Connection) -> Self {
        Self {
            db: Arc::new(Mutex::new(conn)),
        }
    }

    /// Runs `f` with the database on a blocking thread.
    async fn with_db<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection) -> anyhow::Result<T> + Send + 'static,
    ) -> Result<T, AppError> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let conn = db.lock().map_err(|_| anyhow::anyhow!("database lock poisoned"))?;
            f(&conn)
        })
        .await
        .map_err(|e| AppError::Internal(e.into()))?
        .map_err(AppError::Internal)
    }
}

/// The API, plus the web UI when `web_dir` is given.
pub fn app(state: AppState, web_dir: Option<&std::path::Path>) -> Router {
    let api = Router::new()
        .route("/api/health", get(health))
        .route("/api/games", get(list_games))
        .route("/api/games/{id}", get(get_game))
        .route(
            "/api/{*rest}",
            get(|| async { AppError::NotFound("no such API route") }),
        )
        .with_state(state);
    match web_dir {
        Some(dir) => api.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(dir.join("index.html")))),
        None => api,
    }
}

async fn health(State(state): State<AppState>) -> Result<Json<Health>, AppError> {
    let schema_version = state.with_db(db::schema_version).await?;
    Ok(Json(Health {
        status: "ok".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        api_version: lootden_shared::API_VERSION,
        schema_version,
    }))
}

async fn list_games(State(state): State<AppState>) -> Result<Json<Vec<GameSummary>>, AppError> {
    Ok(Json(state.with_db(|c| Ok(games::list(c)?)).await?))
}

async fn get_game(State(state): State<AppState>, Path(id): Path<String>) -> Result<Json<GameDetail>, AppError> {
    state
        .with_db(move |c| Ok(games::get(c, &id)?))
        .await?
        .map(Json)
        .ok_or(AppError::NotFound("game not found"))
}

#[derive(Debug)]
pub enum AppError {
    NotFound(&'static str),
    Internal(anyhow::Error),
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, error) = match self {
            AppError::NotFound(msg) => (StatusCode::NOT_FOUND, msg.to_string()),
            AppError::Internal(err) => {
                tracing::error!("{err:#}");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal error".to_string())
            }
        };
        (status, Json(ApiError { error })).into_response()
    }
}
