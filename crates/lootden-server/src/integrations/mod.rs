//! ProtonDB and Steam Deck badges, wishlist prices (and, as they are ported, Home Assistant and
//! Discord). Port of the TS `routes/integrations.ts`.

pub mod compat;
pub mod prices;

use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post, put},
};
use lootden_shared::{Role, integrations::GameCompat};
use serde_json::Value;

use crate::http::{Admin, Body};
use crate::{AppError, AppState, Principal};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/compat/steam/{app_id}", get(compat_of))
        .route("/api/wishlist/prices", get(prices_get))
        .route("/api/wishlist/prices/settings", put(prices_settings))
        .route("/api/wishlist/prices/check", post(prices_check))
        .route("/api/wishlist/{id}/target", put(price_target))
}

fn grown_up(p: &Principal) -> Result<(), AppError> {
    if p.kid_mode {
        return Err(AppError::status(403, "Not available on kid profiles"));
    }
    Ok(())
}

async fn compat_of(
    State(state): State<AppState>,
    _: Principal,
    Path(app_id): Path<String>,
) -> Result<Json<GameCompat>, AppError> {
    compat::get(&state, &app_id).await.map(Json)
}

// ---- Wishlist prices -------------------------------------------------------------------------

async fn price_state(state: &AppState, admin: bool) -> Result<Value, AppError> {
    state.with_db(move |c, _| Ok(prices::state(c, admin)?)).await
}

async fn prices_get(State(state): State<AppState>, p: Principal) -> Result<Json<Value>, AppError> {
    price_state(&state, p.role == Role::Admin).await.map(Json)
}

async fn prices_settings(State(state): State<AppState>, _: Admin, body: Body) -> Result<Json<Value>, AppError> {
    state
        .with_db(move |c, _| Ok(prices::save_settings(c, &body.0)?))
        .await?;
    price_state(&state, true).await.map(Json)
}

async fn prices_check(State(state): State<AppState>, p: Principal) -> Result<Json<Value>, AppError> {
    grown_up(&p)?;
    let (checked, on_sale) = prices::check(&state).await.map_err(|e| AppError::status(502, e))?;
    let mut v = price_state(&state, p.role == Role::Admin).await?;
    v["checked"] = checked.into();
    v["onSale"] = on_sale.into();
    Ok(Json(v))
}

async fn price_target(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
    body: Body,
) -> Result<Json<Value>, AppError> {
    grown_up(&p)?;
    // `Number(id)`: an id that isn't a number matches no wishlist game.
    let wish_id = id.trim().parse::<i64>().unwrap_or(i64::MIN);
    let target = match &body.0["target"] {
        Value::Null => None,
        Value::Number(n) => n.as_f64(),
        Value::String(s) => Some(if s.trim().is_empty() {
            0.0
        } else {
            s.trim().parse().unwrap_or(f64::NAN)
        }),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        _ => Some(f64::NAN),
    };
    state
        .with_db(move |c, lib| prices::set_target(c, lib, wish_id, target))
        .await?;
    price_state(&state, p.role == Role::Admin).await.map(Json)
}
