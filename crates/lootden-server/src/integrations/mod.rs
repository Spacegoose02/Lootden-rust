//! ProtonDB and Steam Deck badges (and, as they are ported, wishlist prices, Home Assistant and
//! Discord). Port of the TS `routes/integrations.ts`.

pub mod compat;

use axum::{
    Json, Router,
    extract::{Path, State},
    routing::get,
};
use lootden_shared::integrations::GameCompat;

use crate::{AppError, AppState, Principal};

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/compat/steam/{app_id}", get(compat_of))
}

async fn compat_of(
    State(state): State<AppState>,
    _: Principal,
    Path(app_id): Path<String>,
) -> Result<Json<GameCompat>, AppError> {
    compat::get(&state, &app_id).await.map(Json)
}
