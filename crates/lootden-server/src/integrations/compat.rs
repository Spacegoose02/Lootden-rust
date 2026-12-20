//! How a Steam game runs on Linux and the Steam Deck: ProtonDB's rating and Valve's Deck rating.
//! Both are public and need no key; answers are kept a week. Port of the TS `integrations/compat.ts`.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use lootden_shared::integrations::{GameCompat, ProtonDb, deck_rating, proton_tier};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::metadata::http::{Req, SharedFetch};
use crate::{AppError, AppState};

const WEEK_MS: u64 = 7 * 24 * 3600 * 1000;
const UA: &str = "Mozilla/5.0 (LootDen)";

type Pending = Shared<BoxFuture<'static, Result<GameCompat, String>>>;

/// One lookup per app at a time, whoever asks.
#[derive(Default)]
pub struct Compat(std::sync::Mutex<HashMap<String, Pending>>);

pub fn cached(conn: &Connection, app_id: &str) -> rusqlite::Result<Option<GameCompat>> {
    let data: Option<String> = conn
        .query_row("SELECT data FROM compat_cache WHERE app_id = ?1", [app_id], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(data.and_then(|d| serde_json::from_str(&d).ok()))
}

fn is_app_id(s: &str) -> bool {
    (1..=10).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

pub async fn get(state: &AppState, app_id: &str) -> Result<GameCompat, AppError> {
    if !is_app_id(app_id) {
        return Err(AppError::BadRequest("Not a Steam app id".into()));
    }
    let id = app_id.to_string();
    let hit = state.with_db(move |c, _| Ok(cached(c, &id)?)).await?;
    let now_ms = crate::downloads::manager::parse_iso_ms(&crate::scanner::now()).unwrap_or(0);
    if let Some(h) = &hit
        && crate::downloads::manager::parse_iso_ms(&h.fetched_at).is_some_and(|t| now_ms.saturating_sub(t) < WEEK_MS)
    {
        return Ok(h.clone());
    }
    let pending = {
        let mut map = state.compat.0.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(app_id.to_string())
            .or_insert_with(|| fetch_both(state.clone(), app_id.to_string(), hit).boxed().shared())
            .clone()
    };
    let out = pending.await;
    state.compat.0.lock().unwrap_or_else(|e| e.into_inner()).remove(app_id);
    out.map_err(|e| AppError::status(502, e))
}

async fn fetch_both(state: AppState, app_id: String, old: Option<GameCompat>) -> Result<GameCompat, String> {
    let fetch = state.metadata.fetch.clone();
    let (proton, deck) = tokio::join!(protondb(&fetch, &app_id), deck(&fetch, &app_id));
    // A source that failed keeps last week's answer rather than wiping it.
    let out = GameCompat {
        steam_app_id: app_id.clone(),
        protondb: proton.unwrap_or_else(|_| old.as_ref().and_then(|o| o.protondb.clone())),
        deck: deck.unwrap_or_else(|_| old.as_ref().and_then(|o| o.deck.clone())),
        fetched_at: crate::scanner::now(),
    };
    let row = out.clone();
    state
        .with_db(move |c, _| {
            c.execute(
                "INSERT INTO compat_cache (app_id, data, fetched_at) VALUES (?1, ?2, ?3) \
                 ON CONFLICT(app_id) DO UPDATE SET data = excluded.data, fetched_at = excluded.fetched_at",
                params![
                    row.steam_app_id,
                    serde_json::to_string(&row).unwrap_or_default(),
                    row.fetched_at
                ],
            )?;
            Ok(())
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
    Ok(out)
}

async fn get_json(fetch: &SharedFetch, url: String) -> Result<(u16, Value), String> {
    let res = fetch
        .fetch(Req::get(url).header("User-Agent", UA).timeout(Duration::from_secs(15)))
        .await?;
    let body = serde_json::from_slice(&res.body).unwrap_or(Value::Null);
    Ok((res.status, body))
}

async fn protondb(fetch: &SharedFetch, app_id: &str) -> Result<Option<ProtonDb>, String> {
    let (status, b) = get_json(
        fetch,
        format!("https://www.protondb.com/api/v1/reports/summaries/{app_id}.json"),
    )
    .await?;
    if status == 404 {
        return Ok(None);
    }
    if !(200..300).contains(&status) {
        return Err(format!("ProtonDB answered {status}"));
    }
    Ok(proton_tier(b["tier"].as_str()).map(|tier| ProtonDb {
        tier,
        trending: proton_tier(b["trendingTier"].as_str()),
        reports: b["total"].as_f64().map(|n| n as i64).unwrap_or(0),
        confidence: b["confidence"].as_str().map(String::from),
    }))
}

async fn deck(fetch: &SharedFetch, app_id: &str) -> Result<Option<String>, String> {
    let (status, b) = get_json(
        fetch,
        format!(
            "https://store.steampowered.com/saleaction/ajaxgetdeckappcompatibilityreport?nAppID={app_id}&l=english"
        ),
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(format!("Steam answered {status}"));
    }
    let results = &b["results"];
    if !results.is_object() {
        return Ok(None);
    }
    // `Number(category)`: null is 0 ("unknown"), a missing one matches nothing.
    let category = match results.get("resolved_category") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) if s.trim().is_empty() => 0.0,
        Some(Value::String(s)) => s.trim().parse().unwrap_or(f64::NAN),
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        _ => f64::NAN,
    };
    Ok(deck_rating(category).map(String::from))
}
