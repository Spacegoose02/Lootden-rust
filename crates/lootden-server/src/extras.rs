//! Alerts, the backlog and journal, and library stats. Port of the TS `routes/extras.ts` and
//! `users/journal.ts` (the wishlist routes there are in wishlist.rs; scans, update checks,
//! time to beat and mods are still to come).

use std::collections::{BTreeMap, HashMap, HashSet};

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::routing::{delete, get, post};
use lootden_shared::{ControllerSupport, GameSummary};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::auth::Principal;
use crate::http::{Admin, Body as JsonBody, Person};
use crate::library::{GameQuery, Library};
use crate::scanner::now;
use crate::{AppError, AppState, users};

pub const BACKLOG_STATUSES: [&str; 7] = [
    "backlog",
    "playing",
    "done",
    "completed",
    "shelved",
    "dropped",
    "wishlist",
];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/alerts", get(alerts))
        .route("/api/alerts/read", post(alerts_read))
        .route("/api/alerts/test", post(alerts_test))
        .route("/api/games/{id}/journal", get(journal_get).put(journal_put))
        .route("/api/games/{id}/journal/entries", post(journal_add))
        .route("/api/journal/entries/{id}", delete(journal_delete))
        .route("/api/backlog", get(backlog))
        .route("/api/backlog/roulette", get(roulette))
        .route("/api/stats/library", get(stats))
}

// ---- Alerts ----------------------------------------------------------------------------------

async fn alerts(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    let (alerts, unread) = state.with_db(|c, _| Ok(crate::alerts::list(c, 50)?)).await?;
    Ok(Json(json!({ "unread": unread, "alerts": alerts })))
}

async fn alerts_read(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    state.with_db(|c, _| Ok(crate::alerts::mark_read(c)?)).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn alerts_test(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    let notify = state
        .with_db(|c, _| Ok(crate::downloads::settings::load(c)?.notify))
        .await?;
    state
        .apprise(
            &notify,
            "Test alert",
            Some("If you can read this, LootDen alerts work."),
            None,
        )
        .await
        .map_err(AppError::BadRequest)?;
    Ok(Json(json!({ "ok": true, "message": "Sent through Apprise" })))
}

// ---- The journal -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalEntry {
    pub id: i64,
    pub text: String,
    pub created_at: String,
}

/// A profile's status, rating (1 to 5 stars), notes and dated entries for one game.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Journal {
    pub game_id: String,
    pub status: Option<String>,
    pub rating: Option<i64>,
    pub notes: String,
    pub entries: Vec<JournalEntry>,
    pub updated_at: Option<String>,
}

/// status, rating, notes, updated_at
type JournalRow = (Option<String>, Option<i64>, Option<String>, String);

pub fn journal(c: &Connection, user: i64, game: &str) -> rusqlite::Result<Journal> {
    let row: Option<JournalRow> = c
        .query_row(
            "SELECT status, rating, notes, updated_at FROM journal WHERE user_id = ? AND game_id = ?",
            params![user, game],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let entries = c
        .prepare("SELECT id, text, created_at FROM journal_entries WHERE user_id = ? AND game_id = ? ORDER BY id DESC")?
        .query_map(params![user, game], |r| {
            Ok(JournalEntry {
                id: r.get(0)?,
                text: r.get(1)?,
                created_at: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let (status, rating, notes, updated_at) = match row {
        Some((s, r, n, u)) => (s, r, n.unwrap_or_default(), Some(u)),
        None => (None, None, String::new(), None),
    };
    Ok(Journal {
        game_id: game.into(),
        status,
        rating,
        notes,
        entries,
        updated_at,
    })
}

/// A JSON value as `Number(x)`; None for NaN.
fn js_number(v: &Value) -> Option<f64> {
    let n = match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::String(s) if s.trim().is_empty() => Some(0.0),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        Value::Null => Some(0.0),
        _ => None,
    };
    n.filter(|n| n.is_finite())
}

/// Changes a journal. Missing fields stay as they are; a null status or rating clears it.
pub fn set_journal(c: &Connection, user: i64, game: &str, patch: &Map<String, Value>) -> Result<Journal, AppError> {
    let cur = journal(c, user, game)?;
    let status = match patch.get("status") {
        None => cur.status.clone(),
        Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => Some(other.to_string()),
    };
    if let Some(s) = &status
        && !BACKLOG_STATUSES.contains(&s.as_str())
    {
        return Err(AppError::BadRequest(format!(
            "Status is one of {}",
            BACKLOG_STATUSES.join(", ")
        )));
    }
    let rating = match patch.get("rating") {
        None => cur.rating,
        Some(Value::Null) => None,
        // JS Math.round: halves go up.
        Some(v) => js_number(v).map(|n| ((n + 0.5).floor()).clamp(1.0, 5.0) as i64),
    };
    let notes = match patch.get("notes") {
        None => cur.notes.clone(),
        Some(Value::String(s)) => s.chars().take(20_000).collect(),
        Some(Value::Null) => "null".into(),
        Some(other) => other.to_string().chars().take(20_000).collect(),
    };
    c.execute(
        "INSERT INTO journal (user_id, game_id, status, rating, notes, updated_at) VALUES (?, ?, ?, ?, ?, ?) \
         ON CONFLICT(user_id, game_id) DO UPDATE SET status = excluded.status, rating = excluded.rating, notes = excluded.notes, updated_at = excluded.updated_at",
        params![user, game, status, rating, notes, now()],
    )?;
    Ok(journal(c, user, game)?)
}

pub fn add_entry(c: &Connection, user: i64, game: &str, text: &str) -> Result<Journal, AppError> {
    let t = text.trim();
    if t.is_empty() {
        return Err(AppError::BadRequest("Write something first".into()));
    }
    c.execute(
        "INSERT INTO journal_entries (user_id, game_id, text, created_at) VALUES (?, ?, ?, ?)",
        params![user, game, t.chars().take(5000).collect::<String>(), now()],
    )?;
    // Writing about a game you haven't sorted yet means you're playing it.
    if journal(c, user, game)?.status.is_none() {
        let mut patch = Map::new();
        patch.insert("status".into(), json!("playing"));
        set_journal(c, user, game, &patch)?;
    }
    Ok(journal(c, user, game)?)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusRow {
    pub game_id: String,
    pub status: String,
    pub rating: Option<i64>,
    pub updated_at: String,
}

/// Every game this profile has given a status, newest change first.
pub fn statuses(c: &Connection, user: i64) -> rusqlite::Result<Vec<StatusRow>> {
    c.prepare(
        "SELECT game_id, status, rating, updated_at FROM journal WHERE user_id = ? AND status IS NOT NULL ORDER BY updated_at DESC",
    )?
    .query_map([user], |r| {
        Ok(StatusRow { game_id: r.get(0)?, status: r.get(1)?, rating: r.get(2)?, updated_at: r.get(3)? })
    })?
    .collect()
}

/// Journals are for library games, and for other stores' games as store:<addon>:<id>.
fn is_store_key(id: &str) -> bool {
    let Some(rest) = id
        .get(..6)
        .filter(|p| p.eq_ignore_ascii_case("store:"))
        .map(|_| &id[6..])
    else {
        return false;
    };
    let Some((addon, ext)) = rest.split_once(':') else {
        return false;
    };
    (1..=40).contains(&addon.len())
        && addon.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && (1..=200).contains(&ext.encode_utf16().count())
        && !ext.contains('/')
}

pub(crate) fn visible(c: &Connection, lib: &Library, kid: bool, id: &str) -> Result<GameSummary, AppError> {
    lib.get(c, id)?
        .map(|g| g.summary)
        .filter(|g| !kid || g.kid_safe == Some(true))
        .ok_or_else(|| AppError::NotFound("No such game".into()))
}

fn journal_game(c: &Connection, lib: &Library, kid: bool, id: &str) -> Result<(), AppError> {
    if !is_store_key(id) {
        visible(c, lib, kid, id)?;
    }
    Ok(())
}

async fn journal_get(
    State(state): State<AppState>,
    Person(u): Person,
    Path(id): Path<String>,
) -> Result<Json<Journal>, AppError> {
    let j = state
        .with_db(move |c, lib| {
            journal_game(c, lib, u.kid_mode, &id)?;
            Ok(journal(c, u.id, &id)?)
        })
        .await?;
    Ok(Json(j))
}

async fn journal_put(
    State(state): State<AppState>,
    Person(u): Person,
    Path(id): Path<String>,
    body: JsonBody,
) -> Result<Json<Journal>, AppError> {
    let patch = body.0.as_object().cloned().unwrap_or_default();
    let (who, key) = (u.display_name.clone(), id.clone());
    let (before, j) = state
        .with_db(move |c, lib| {
            journal_game(c, lib, u.kid_mode, &id)?;
            let before = journal(c, u.id, &id)?.status;
            Ok((before, set_journal(c, u.id, &id, &patch)?))
        })
        .await?;
    on_status(&state, &who, &key, before, j.status.clone());
    Ok(Json(j))
}

async fn journal_add(
    State(state): State<AppState>,
    Person(u): Person,
    Path(id): Path<String>,
    body: JsonBody,
) -> Result<Json<Journal>, AppError> {
    let text = body.text("text");
    let (who, key) = (u.display_name.clone(), id.clone());
    let (before, j) = state
        .with_db(move |c, lib| {
            journal_game(c, lib, u.kid_mode, &id)?;
            let before = journal(c, u.id, &id)?.status;
            Ok((before, add_entry(c, u.id, &id, &text)?))
        })
        .await?;
    on_status(&state, &who, &key, before, j.status.clone());
    Ok(Json(j))
}

/// A game newly done or completed is posted to Discord (TS `journal.onStatus`). Store games
/// (`store:` keys) aren't library games, so they aren't posted.
fn on_status(state: &AppState, who: &str, game: &str, before: Option<String>, after: Option<String>) {
    let Some(status) = after.filter(|a| Some(a) != before.as_ref() && (a == "done" || a == "completed")) else {
        return;
    };
    let (state, who, game) = (state.clone(), who.to_string(), game.to_string());
    tokio::spawn(async move {
        let id = game.clone();
        let Ok(Some(g)) = state.with_db(move |c, lib| Ok(lib.get(c, &id)?)).await else {
            return;
        };
        crate::integrations::discord::finished(&state, &who, &game, &g.summary.title, g.summary.kid_safe, &status)
            .await;
    });
}

async fn journal_delete(
    State(state): State<AppState>,
    Person(u): Person,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    if let Ok(id) = id.trim().parse::<i64>() {
        state
            .with_db(move |c, _| {
                c.execute(
                    "DELETE FROM journal_entries WHERE id = ? AND user_id = ?",
                    params![id, u.id],
                )?;
                Ok(())
            })
            .await?;
    }
    Ok(Json(json!({ "ok": true })))
}

// ---- Backlog ---------------------------------------------------------------------------------

fn games_for(c: &Connection, lib: &Library, kid: bool) -> rusqlite::Result<Vec<GameSummary>> {
    lib.list(
        c,
        &GameQuery {
            kid_safe: kid,
            ..Default::default()
        },
    )
}

/// The profile's games grouped by status, with play time.
async fn backlog(State(state): State<AppState>, p: Principal, Person(u): Person) -> Result<Json<Value>, AppError> {
    let kid = p.kid_mode;
    let out = state
        .with_db(move |c, lib| {
            let games = games_for(c, lib, kid)?;
            let by_id: HashMap<&str, &GameSummary> = games.iter().map(|g| (g.id.as_str(), g)).collect();
            let mut played: HashMap<String, i64> = HashMap::new();
            for s in users::game_states(c, u.id)? {
                *played.entry(s.game_id).or_default() += s.playtime_seconds;
            }
            let items: Vec<Value> = statuses(c, u.id)?
                .into_iter()
                .filter_map(|s| {
                    let g = by_id.get(s.game_id.as_str())?;
                    let mut v = serde_json::to_value(&s).ok()?;
                    v["game"] = serde_json::to_value(g).ok()?;
                    v["playtimeSeconds"] = json!(played.get(&s.game_id).copied().unwrap_or(0));
                    Some(v)
                })
                .collect();
            let counts: Map<String, Value> = BACKLOG_STATUSES
                .iter()
                .map(|st| {
                    (
                        st.to_string(),
                        json!(items.iter().filter(|i| i["status"] == *st).count()),
                    )
                })
                .collect();
            let listed: HashSet<&str> = items.iter().filter_map(|i| i["gameId"].as_str()).collect();
            let unsorted = games
                .iter()
                .filter(|g| {
                    g.platform == lootden_shared::platforms::PC_PLATFORM
                        && !listed.contains(g.id.as_str())
                        && !played.contains_key(&g.id)
                })
                .count();
            Ok(json!({ "items": items, "counts": counts, "unsorted": unsorted }))
        })
        .await?;
    Ok(Json(out))
}

/// A random index below n.
fn random_below(n: usize) -> usize {
    let b = crate::auth::random_bytes::<8>();
    (u64::from_le_bytes(b) % n as u64) as usize
}

/// "Pick something for me": a random game from the backlog (or never-played games when it's empty).
async fn roulette(
    State(state): State<AppState>,
    p: Principal,
    Person(u): Person,
    Query(q): Query<BTreeMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let kid = p.kid_mode;
    let status = q
        .get("status")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "backlog".into());
    let controller = q.get("controller").is_some_and(|c| c == "1");
    let out = state
        .with_db(move |c, lib| {
            let games = games_for(c, lib, kid)?;
            let rows = statuses(c, u.id)?;
            let marked: HashSet<&str> = rows
                .iter()
                .filter(|s| s.status == status)
                .map(|s| s.game_id.as_str())
                .collect();
            let sorted: HashSet<&str> = rows.iter().map(|s| s.game_id.as_str()).collect();
            let played: HashSet<String> = users::game_states(c, u.id)?
                .into_iter()
                .filter(|s| s.last_played_at.is_some())
                .map(|s| s.game_id)
                .collect();
            let mut pool: Vec<&GameSummary> = games.iter().filter(|g| marked.contains(g.id.as_str())).collect();
            let mut from = status.clone();
            if pool.is_empty() && status == "backlog" {
                pool = games
                    .iter()
                    .filter(|g| !played.contains(&g.id) && !sorted.contains(g.id.as_str()))
                    .collect();
                from = "unplayed".into();
            }
            if controller {
                pool.retain(|g| {
                    matches!(
                        g.controller_support,
                        Some(ControllerSupport::Full | ControllerSupport::Partial)
                    )
                });
            }
            if pool.is_empty() {
                return Err(AppError::NotFound(
                    "Nothing to pick from yet; mark a few games as Backlog".into(),
                ));
            }
            let game = pool[random_below(pool.len())];
            Ok(json!({ "game": game, "from": from, "poolSize": pool.len() }))
        })
        .await?;
    Ok(Json(out))
}

// ---- Library stats ---------------------------------------------------------------------------

/// Groups games by a key, in the order keys are first seen.
fn group<K: Eq + std::hash::Hash + Clone>(
    games: &[GameSummary],
    key: impl Fn(&GameSummary) -> Vec<K>,
) -> Vec<(K, Vec<&GameSummary>)> {
    let mut order: Vec<K> = Vec::new();
    let mut map: HashMap<K, Vec<&GameSummary>> = HashMap::new();
    for g in games {
        for k in key(g) {
            if !map.contains_key(&k) {
                order.push(k.clone());
            }
            map.entry(k).or_default().push(g);
        }
    }
    order
        .into_iter()
        .map(|k| {
            let v = map.remove(&k).unwrap_or_default();
            (k, v)
        })
        .collect()
}

fn bytes(gs: &[&GameSummary]) -> u64 {
    gs.iter().map(|g| g.size_bytes).sum()
}

/// The last 12 months as "YYYY-MM", oldest first.
fn last_months(now_iso: &str) -> Vec<String> {
    let year: i64 = now_iso.get(..4).and_then(|y| y.parse().ok()).unwrap_or(1970);
    let month: i64 = now_iso.get(5..7).and_then(|m| m.parse().ok()).unwrap_or(1);
    let base = year * 12 + month - 1;
    (0..12)
        .rev()
        .map(|i| {
            let m = base - i;
            format!("{:04}-{:02}", m.div_euclid(12), m.rem_euclid(12) + 1)
        })
        .collect()
}

async fn stats(State(state): State<AppState>, p: Principal) -> Result<Json<Value>, AppError> {
    let out = state
        .with_db(move |c, lib| {
            let games = games_for(c, lib, p.kid_mode)?;
            let all: Vec<&GameSummary> = games.iter().collect();
            let mut platforms: Vec<Value> = group(&games, |g| vec![g.platform.clone()])
                .into_iter()
                .map(|(id, gs)| {
                    json!({ "name": lootden_shared::emulation::platform_info(&id).name, "id": id, "count": gs.len(), "bytes": bytes(&gs) })
                })
                .collect();
            platforms.sort_by(|a, b| b["count"].as_u64().cmp(&a["count"].as_u64()));
            let mut genres: Vec<(String, usize)> = group(&games, |g| g.genres.clone()).into_iter().map(|(n, gs)| (n, gs.len())).collect();
            genres.sort_by_key(|g| std::cmp::Reverse(g.1));
            genres.truncate(12);
            let mut decades: Vec<(i32, usize)> = group(&games, |g| g.release_year.map(|y| y.div_euclid(5) * 5).into_iter().collect())
                .into_iter()
                .map(|(from, gs)| (from, gs.len()))
                .collect();
            decades.sort_by_key(|d| d.0);
            let months: Vec<Value> = last_months(&now())
                .into_iter()
                .map(|m| { let count = games.iter().filter(|g| g.added_at.starts_with(&m)).count(); json!({ "month": m, "count": count }) })
                .collect();
            // Play time across everyone (admins) or just this profile.
            let people: Vec<users::UserRecord> = if p.role == lootden_shared::Role::Admin {
                users::list(c)?
            } else {
                p.user.iter().cloned().collect()
            };
            let mut playtime: Vec<(String, i64)> = Vec::new();
            let mut per_person: Vec<(String, i64)> = Vec::new();
            for u in &people {
                let mut total = 0;
                for s in users::game_states(c, u.id)? {
                    total += s.playtime_seconds;
                    match playtime.iter_mut().find(|(id, _)| *id == s.game_id) {
                        Some((_, t)) => *t += s.playtime_seconds,
                        None => playtime.push((s.game_id, s.playtime_seconds)),
                    }
                }
                per_person.push((u.display_name.clone(), total));
            }
            per_person.sort_by_key(|p| std::cmp::Reverse(p.1));
            let by_id: HashMap<&str, &GameSummary> = games.iter().map(|g| (g.id.as_str(), g)).collect();
            playtime.retain(|(id, s)| by_id.contains_key(id.as_str()) && *s > 0);
            playtime.sort_by_key(|p| std::cmp::Reverse(p.1));
            let most_played: Vec<Value> = playtime
                .iter()
                .take(10)
                .map(|(id, s)| json!({ "id": id, "title": by_id[id.as_str()].title, "seconds": s }))
                .collect();
            let mut biggest = all.clone();
            biggest.sort_by_key(|g| std::cmp::Reverse(g.size_bytes));
            let biggest: Vec<Value> = biggest.iter().take(10).map(|g| json!({ "id": g.id, "title": g.title, "bytes": g.size_bytes })).collect();
            let rated: Vec<i64> = games.iter().filter_map(|g| g.rating).collect();
            let average = (!rated.is_empty()).then(|| (rated.iter().sum::<i64>() as f64 / rated.len() as f64 + 0.5).floor() as i64);
            let backlog = match &p.user {
                Some(u) => {
                    let rows = statuses(c, u.id)?;
                    let m: Map<String, Value> = BACKLOG_STATUSES
                        .iter()
                        .map(|st| (st.to_string(), json!(rows.iter().filter(|r| r.status == *st).count())))
                        .collect();
                    Value::Object(m)
                }
                None => Value::Null,
            };
            let controller = |want: ControllerSupport| games.iter().filter(|g| g.controller_support == Some(want)).count();
            Ok(json!({
                "gameCount": games.len(),
                "totalBytes": bytes(&all),
                "averageRating": average,
                "controller": { "full": controller(ControllerSupport::Full), "partial": controller(ControllerSupport::Partial) },
                "kidSafe": games.iter().filter(|g| g.kid_safe == Some(true)).count(),
                "platforms": platforms,
                "genres": genres.into_iter().map(|(name, count)| json!({ "name": name, "count": count })).collect::<Vec<_>>(),
                "releaseYears": decades.into_iter().map(|(from, count)| json!({ "from": from, "count": count })).collect::<Vec<_>>(),
                "addedByMonth": months,
                "playtime": per_person.into_iter().map(|(name, seconds)| json!({ "name": name, "seconds": seconds })).collect::<Vec<_>>(),
                "mostPlayed": most_played,
                "biggest": biggest,
                "backlog": backlog,
            }))
        })
        .await?;
    Ok(Json(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_store_keys_and_months() {
        assert!(is_store_key("store:steam:620"));
        assert!(is_store_key("STORE:xbox-console:9NBLGGH4R315"));
        assert!(!is_store_key("store:steam:a/b"));
        assert!(!is_store_key("store::1"));
        assert!(!is_store_key("abc"));
        let m = last_months("2026-02-15T00:00:00.000Z");
        assert_eq!(m.len(), 12);
        assert_eq!(m[0], "2025-03");
        assert_eq!(m[11], "2026-02");
    }
}
