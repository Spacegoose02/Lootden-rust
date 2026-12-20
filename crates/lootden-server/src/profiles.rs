//! A person's web browser rules (the desktop app's built-in browser), merging two profiles of
//! the same person, and the Yamtrack export: port of those parts of routes/users.ts and of
//! users/merge.ts.

use std::collections::BTreeMap;

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use lootden_shared::browser::{BrowserPolicy, clean_policy, clean_sites};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::http::{Admin, Body as JsonBody, Person};
use crate::{AppError, AppState, users};

// ---- Browser rules ------------------------------------------------------------------------------

/// A person's rules: what's stored, or kid-safe for kid profiles and open for everyone else.
pub fn browser_policy(c: &Connection, user: i64, kid: bool) -> rusqlite::Result<BrowserPolicy> {
    let row: Option<(Option<String>, String, String)> = c
        .query_row(
            "SELECT mode, allowed, blocked FROM browser_policy WHERE user_id = ?",
            [user],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let parse = |t: &str| serde_json::from_str::<Value>(t).unwrap_or(Value::Null);
    Ok(match row {
        Some((mode, allowed, blocked)) => clean_policy(
            &json!({ "mode": mode, "allowed": parse(&allowed), "blocked": parse(&blocked) }),
            kid,
        ),
        None => clean_policy(&json!({}), kid),
    })
}

fn user_or_404(c: &Connection, id: &str) -> Result<users::UserRecord, AppError> {
    id.parse::<i64>()
        .ok()
        .and_then(|id| users::by_id(c, id).ok().flatten())
        .ok_or_else(|| AppError::NotFound("No such user".into()))
}

/// The desktop app asks before opening its browser.
async fn my_browser(State(state): State<AppState>, Person(me): Person) -> Result<Json<BrowserPolicy>, AppError> {
    Ok(Json(
        state
            .with_db(move |c, _| Ok(browser_policy(c, me.id, me.kid_mode)?))
            .await?,
    ))
}

async fn user_browser(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
) -> Result<Json<BrowserPolicy>, AppError> {
    Ok(Json(
        state
            .with_db(move |c, _| {
                let u = user_or_404(c, &id)?;
                Ok(browser_policy(c, u.id, u.kid_mode)?)
            })
            .await?,
    ))
}

async fn put_user_browser(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    JsonBody(b): JsonBody,
) -> Result<Json<BrowserPolicy>, AppError> {
    Ok(Json(
        state
            .with_db(move |c, _| {
                let u = user_or_404(c, &id)?;
                if let Some(m) = b.get("mode")
                    && m != "open"
                    && m != "kids"
                {
                    return Err(AppError::BadRequest("The browser is kids or open".into()));
                }
                // Anything typed that isn't a site name is refused rather than dropped.
                let typed = ["allowed", "blocked"]
                    .iter()
                    .flat_map(|k| b.get(*k).and_then(Value::as_array).cloned().unwrap_or_default());
                for x in typed {
                    let t = match &x {
                        Value::Null => String::new(),
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    if !t.trim().is_empty() && clean_sites(&json!([x])).is_empty() {
                        return Err(AppError::BadRequest(format!("{t} isn't a site name, like youtube.com")));
                    }
                }
                let cur = browser_policy(c, u.id, u.kid_mode)?;
                let pick = |k: &str, cur: Vec<String>| b.get(k).filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!(cur));
                let next = clean_policy(
                    &json!({
                        "mode": b.get("mode").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!(cur.mode)),
                        "allowed": pick("allowed", cur.allowed),
                        "blocked": pick("blocked", cur.blocked),
                    }),
                    u.kid_mode,
                );
                c.execute(
                    "INSERT INTO browser_policy (user_id, mode, allowed, blocked) VALUES (?, ?, ?, ?) \
                     ON CONFLICT(user_id) DO UPDATE SET mode = excluded.mode, allowed = excluded.allowed, blocked = excluded.blocked",
                    params![u.id, next.mode, json!(next.allowed).to_string(), json!(next.blocked).to_string()],
                )?;
                Ok(next)
            })
            .await?,
    ))
}

// ---- Merging two profiles of the same person ------------------------------------------------------

/// Rows per table that move to the kept profile, and ones the kept profile already has its own
/// copy of (they go with the duplicate).
#[derive(Debug, Default, Serialize)]
pub struct MergeCounts {
    pub moved: BTreeMap<String, i64>,
    pub dropped: BTreeMap<String, i64>,
}

/// Columns that hold a user id but were added without a foreign key.
const LOOSE_USER_COLUMNS: [(&str, &str); 2] = [("calendar_entries", "created_by"), ("direct_packages", "added_by")];

/// The kept profile's two-step sign-in stays as it is; the duplicate's is dropped.
const NOT_MOVED: [&str; 2] = ["user_mfa", "passkeys"];

fn q(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn user_columns(c: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let tables: Vec<String> = c
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut cols: Vec<(String, String)> = Vec::new();
    for t in tables.iter().filter(|t| *t != "users") {
        let mut stmt = c.prepare(&format!("PRAGMA foreign_key_list({})", q(t)))?;
        let fks: Vec<(String, String, Option<String>)> = stmt
            .query_map([], |r| Ok((r.get("table")?, r.get("from")?, r.get("to")?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (table, from, to) in fks {
            if table == "users" && to.as_deref().is_none_or(|t| t == "id") {
                cols.push((t.clone(), from));
            }
        }
    }
    for (t, col) in LOOSE_USER_COLUMNS {
        if !tables.iter().any(|x| x == t) || cols.iter().any(|(a, b)| a == t && b == col) {
            continue;
        }
        let names: Vec<String> = c
            .prepare(&format!("PRAGMA table_info({})", q(t)))?
            .query_map([], |r| r.get("name"))?
            .collect::<rusqlite::Result<_>>()?;
        if names.iter().any(|n| n == col) {
            cols.push((t.to_string(), col.to_string()));
        }
    }
    Ok(cols)
}

fn run_merge(c: &Connection, keep: i64, drop: i64, apply: bool) -> rusqlite::Result<MergeCounts> {
    let mut counts = MergeCounts::default();
    // A savepoint so a preview can try the moves and roll them back, and a failed merge changes nothing.
    c.execute_batch("SAVEPOINT merge_users")?;
    let result = (|| {
        for (t, col) in user_columns(c)? {
            let total: i64 = c.query_row(
                &format!("SELECT COUNT(*) FROM {} WHERE {} = ?", q(&t), q(&col)),
                [drop],
                |r| r.get(0),
            )?;
            if total == 0 {
                continue;
            }
            if NOT_MOVED.contains(&t.as_str()) {
                *counts.dropped.entry(t).or_default() += total;
                continue;
            }
            // OR IGNORE leaves rows whose key the kept profile already has (its copy wins).
            let moved = c.execute(
                &format!("UPDATE OR IGNORE {} SET {} = ? WHERE {} = ?", q(&t), q(&col), q(&col)),
                [keep, drop],
            )? as i64;
            if moved > 0 {
                *counts.moved.entry(t.clone()).or_default() += moved;
            }
            if total - moved > 0 {
                *counts.dropped.entry(t).or_default() += total - moved;
            }
        }
        Ok(())
    })();
    match (&result, apply) {
        (Ok(()), true) => c.execute_batch("RELEASE merge_users")?,
        _ => c.execute_batch("ROLLBACK TO merge_users; RELEASE merge_users")?,
    }
    result.map(|_| counts)
}

/// Merges the duplicate into the kept profile in one transaction: moves its data, gives the kept
/// profile its sign-in link (the one that actually signs in), and deletes it.
pub fn merge_users(c: &Connection, keep: i64, drop: i64) -> Result<MergeCounts, AppError> {
    type Link = (Option<String>, String, Option<String>, Option<String>);
    let row = |id: i64| -> rusqlite::Result<Option<Link>> {
        c.query_row(
            "SELECT email, role, oidc_subject, sso_username FROM users WHERE id = ?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
    };
    let (Some(k), Some(d)) = (row(keep)?, row(drop)?) else {
        return Err(AppError::NotFound("No such user".into()));
    };
    c.execute_batch("BEGIN IMMEDIATE")?;
    let done = (|| -> rusqlite::Result<MergeCounts> {
        let counts = run_merge(c, keep, drop, true)?;
        // Links are unique: clear the duplicate's before the kept profile takes it.
        c.execute(
            "UPDATE users SET sso_username = NULL, oidc_subject = NULL WHERE id = ?",
            [drop],
        )?;
        c.execute(
            "UPDATE users SET sso_username = ?, oidc_subject = ?, email = ?, role = ? WHERE id = ?",
            params![
                d.3.clone().or(k.3.clone()),
                d.2.clone().or(k.2.clone()),
                k.0.clone().or(d.0.clone()),
                if k.1 == "admin" || d.1 == "admin" {
                    "admin".to_string()
                } else {
                    k.1.clone()
                },
                keep
            ],
        )?;
        c.execute("DELETE FROM users WHERE id = ?", [drop])?;
        Ok(counts)
    })();
    match done {
        Ok(counts) => {
            c.execute_batch("COMMIT")?;
            Ok(counts)
        }
        Err(e) => {
            c.execute_batch("ROLLBACK")?;
            Err(e.into())
        }
    }
}

fn merge_pair(c: &Connection, keep: &str, from: &Value) -> Result<(users::UserRecord, users::UserRecord), AppError> {
    let from = match from {
        Value::String(s) => s.trim().parse::<f64>().ok(),
        other => other.as_f64(),
    };
    let keep = keep
        .parse::<i64>()
        .ok()
        .and_then(|id| users::by_id(c, id).ok().flatten());
    let drop = from
        .filter(|f| f.fract() == 0.0)
        .and_then(|id| users::by_id(c, id as i64).ok().flatten());
    let (Some(keep), Some(drop)) = (keep, drop) else {
        return Err(AppError::NotFound("No such user".into()));
    };
    if keep.id == drop.id {
        return Err(AppError::BadRequest("Pick two different profiles".into()));
    }
    // Kid profiles have their own rules; a kid and a grown-up are two people, not a duplicate.
    if keep.kid_mode != drop.kid_mode {
        return Err(AppError::status(
            409,
            format!(
                "{} and {} aren't both kid profiles, so they look like different people",
                drop.username, keep.username
            ),
        ));
    }
    Ok((keep, drop))
}

/// What merging would move, without changing anything.
async fn merge_preview(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    Query(qs): Query<BTreeMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let from = json!(qs.get("from").cloned().unwrap_or_default());
    Ok(Json(
        state
            .with_db(move |c, _| {
                let (keep, drop) = merge_pair(c, &id, &from)?;
                let counts = run_merge(c, keep.id, drop.id, false)?;
                Ok(json!({ "keep": keep.public(), "drop": drop.public(), "moved": counts.moved, "dropped": counts.dropped }))
            })
            .await?,
    ))
}

/// Moves everything from one profile into this one, then deletes the other.
async fn merge(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    JsonBody(b): JsonBody,
) -> Result<Json<Value>, AppError> {
    let from = b.get("from").cloned().unwrap_or(Value::Null);
    Ok(Json(
        state
            .with_db(move |c, _| {
                let (keep, drop) = merge_pair(c, &id, &from)?;
                let counts = merge_users(c, keep.id, drop.id)?;
                tracing::info!(keep = %keep.username, drop = %drop.username, "merged profiles");
                let user = users::by_id(c, keep.id)?.ok_or_else(|| AppError::NotFound("No such user".into()))?;
                Ok(json!({ "user": user.public(), "moved": counts.moved, "dropped": counts.dropped }))
            })
            .await?,
    ))
}

// ---- Yamtrack export ------------------------------------------------------------------------------

const YAMTRACK_COLUMNS: [&str; 13] = [
    "media_id",
    "source",
    "media_type",
    "title",
    "image",
    "season_number",
    "episode_number",
    "score",
    "status",
    "notes",
    "start_date",
    "end_date",
    "progress",
];

fn csv_cell(v: &str) -> String {
    if v.contains(['"', ',', '\n', '\r']) {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_string()
    }
}

/// One row per game the person has installed or played, matched to IGDB where possible.
pub fn yamtrack_csv(c: &Connection, lib: &crate::library::Library, user: i64) -> rusqlite::Result<String> {
    // Games in the order first seen, as a JavaScript Map keeps them.
    let mut by_game: Vec<(String, i64, Option<String>)> = Vec::new();
    for s in users::game_states(c, user)? {
        let i = match by_game.iter().position(|(g, ..)| *g == s.game_id) {
            Some(i) => i,
            None => {
                by_game.push((s.game_id.clone(), 0, None));
                by_game.len() - 1
            }
        };
        let e = &mut by_game[i];
        e.1 += s.playtime_seconds;
        for d in [s.installed_at.clone(), s.last_played_at.clone()].into_iter().flatten() {
            if e.2.as_ref().is_none_or(|f| d < *f) {
                e.2 = Some(d);
            }
        }
    }
    let mut rows = vec![YAMTRACK_COLUMNS.join(",")];
    for (game_id, seconds, first) in by_game {
        let Some(game) = lib.get(c, &game_id)? else { continue };
        let igdb = game
            .metadata
            .as_ref()
            .filter(|m| m.provider == "igdb")
            .map(|m| m.provider_id.clone());
        let cells = [
            igdb.clone().unwrap_or_default(),
            if igdb.is_some() { "igdb" } else { "manual" }.to_string(),
            "game".into(),
            game.summary.title.clone(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            if seconds > 0 { "In progress" } else { "Planning" }.into(),
            "Exported from LootDen".into(),
            first.map(|f| f.chars().take(10).collect()).unwrap_or_default(),
            String::new(),
            ((seconds as f64 / 60.0).round() as i64).to_string(),
        ];
        rows.push(cells.iter().map(|x| csv_cell(x)).collect::<Vec<_>>().join(","));
    }
    Ok(rows.join("\n") + "\n")
}

// Yamtrack has no write API; it imports its own CSV format (Import > Yamtrack CSV).
async fn yamtrack(State(state): State<AppState>, Person(me): Person) -> Result<Response, AppError> {
    let name = me.username.clone();
    let csv = state.with_db(move |c, lib| Ok(yamtrack_csv(c, lib, me.id)?)).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"yamtrack-{name}.csv\""),
            ),
        ],
        csv,
    )
        .into_response())
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/me/browser", get(my_browser))
        .route("/api/users/{id}/browser", get(user_browser).put(put_user_browser))
        .route("/api/users/{id}/merge", get(merge_preview).post(merge))
        .route("/api/me/export/yamtrack.csv", get(yamtrack))
}
