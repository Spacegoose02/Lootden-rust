//! Each person's favourites, hidden games, tags and custom fields, bulk edits, and exporting
//! their library: port of packages/server/src/users/marks.ts and the marks and export half of
//! routes/organize.ts.

use std::collections::HashMap;

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use lootden_shared::organize::{GameMarks, apply_marks};
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};

use crate::auth::Principal;
use crate::http::{Body as JsonBody, Person};
use crate::library::GameQuery;
use crate::{AppError, AppState};

/// `String(k)` for a key in a list (bulk edit).
fn js_string(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// A game key: a library game's id, or another store's game as `store:<addon>:<id>`.
pub fn clean_game_key(key: &str) -> Result<String, String> {
    let bad = || "Not a game".to_string();
    let len = |s: &str| s.encode_utf16().count();
    if let Some(rest) = key.strip_prefix("store:") {
        let (addon, id) = rest.split_once(':').ok_or_else(bad)?;
        let addon_ok = (1..=40).contains(&len(addon))
            && addon
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        let id_ok = (1..=200).contains(&len(id)) && !id.contains(['/', '\0']);
        if addon_ok && id_ok {
            return Ok(key.to_string());
        }
        // Otherwise it may still be a plain id, which can't hold ':' anyway.
        return Err(bad());
    }
    if (1..=200).contains(&key.len()) && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Ok(key.to_string());
    }
    Err(bad())
}

fn row_marks(r: &rusqlite::Row) -> rusqlite::Result<GameMarks> {
    Ok(GameMarks {
        favourite: r.get::<_, i64>("favourite")? == 1,
        hidden: r.get::<_, i64>("hidden")? == 1,
        tags: serde_json::from_str(&r.get::<_, String>("tags")?).unwrap_or_default(),
        fields: serde_json::from_str(&r.get::<_, String>("fields")?).unwrap_or_default(),
    })
}

/// Every game this person marked, by key, in table order (as `MarkStore.all`).
pub fn all(c: &Connection, user: i64) -> rusqlite::Result<Vec<(String, GameMarks)>> {
    let mut stmt = c.prepare("SELECT * FROM game_marks WHERE user_id = ?")?;
    stmt.query_map([user], |r| Ok((r.get::<_, String>("game_key")?, row_marks(r)?)))?
        .collect()
}

pub fn get_marks(c: &Connection, user: i64, key: &str) -> rusqlite::Result<GameMarks> {
    use rusqlite::OptionalExtension;
    Ok(c.query_row(
        "SELECT * FROM game_marks WHERE user_id = ? AND game_key = ?",
        params![user, key],
        row_marks,
    )
    .optional()?
    .unwrap_or_default())
}

/// Applies a patch; marks with nothing left drop their row.
pub fn set_marks(c: &Connection, user: i64, key: &str, patch: &Value) -> Result<GameMarks, AppError> {
    let next = apply_marks(&get_marks(c, user, key)?, patch).map_err(AppError::BadRequest)?;
    if !next.favourite && !next.hidden && next.tags.is_empty() && next.fields.is_empty() {
        c.execute(
            "DELETE FROM game_marks WHERE user_id = ? AND game_key = ?",
            params![user, key],
        )?;
        return Ok(next);
    }
    c.execute(
        "INSERT INTO game_marks (user_id, game_key, favourite, hidden, tags, fields, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(user_id, game_key) DO UPDATE SET favourite = excluded.favourite, hidden = excluded.hidden, tags = excluded.tags, fields = excluded.fields, updated_at = excluded.updated_at",
        params![
            user,
            key,
            i64::from(next.favourite),
            i64::from(next.hidden),
            serde_json::to_string(&next.tags).unwrap_or_else(|_| "[]".into()),
            serde_json::to_string(&next.fields).unwrap_or_else(|_| "{}".into()),
            crate::family::iso(crate::family::now_ms()),
        ],
    )?;
    Ok(next)
}

/// Every tag this person uses with how many games (most used first), and their field names.
pub fn vocabulary(c: &Connection, user: i64) -> rusqlite::Result<Value> {
    let mut tags: Vec<(String, usize)> = Vec::new();
    let mut fields: Vec<String> = Vec::new();
    for (_, m) in all(c, user)? {
        for t in m.tags {
            match tags.iter_mut().find(|(n, _)| *n == t) {
                Some(slot) => slot.1 += 1,
                None => tags.push((t, 1)),
            }
        }
        for f in m.fields.into_keys() {
            if !fields.contains(&f) {
                fields.push(f);
            }
        }
    }
    tags.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| locale_cmp(&a.0, &b.0)));
    fields.sort();
    Ok(json!({
        "tags": tags.into_iter().map(|(name, count)| json!({ "name": name, "count": count })).collect::<Vec<_>>(),
        "fields": fields,
    }))
}

/// Close to `localeCompare` for tag names: letters before case, so "co-op" and "Co-op" sit together.
fn locale_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| b.cmp(a))
}

// ---- Routes -------------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/me/marks", get(marks_get))
        .route("/api/me/tags", get(tags_get))
        .route("/api/me/marks/bulk", post(bulk))
        .route("/api/me/marks/{key}", patch(marks_patch))
        .route("/api/me/export/library.json", get(export_json))
        .route("/api/me/export/library.csv", get(export_csv))
}

async fn marks_get(State(state): State<AppState>, Person(u): Person) -> Result<Json<Map<String, Value>>, AppError> {
    let rows = state.with_db(move |c, _| Ok(all(c, u.id)?)).await?;
    Ok(Json(
        rows.into_iter()
            .map(|(k, m)| (k, serde_json::to_value(m).unwrap_or_default()))
            .collect(),
    ))
}

async fn tags_get(State(state): State<AppState>, Person(u): Person) -> Result<Json<Value>, AppError> {
    Ok(Json(state.with_db(move |c, _| Ok(vocabulary(c, u.id)?)).await?))
}

async fn marks_patch(
    State(state): State<AppState>,
    Person(u): Person,
    Path(key): Path<String>,
    JsonBody(body): JsonBody,
) -> Result<Json<GameMarks>, AppError> {
    let key = clean_game_key(&key).map_err(AppError::BadRequest)?;
    let body = if body.is_null() { json!({}) } else { body };
    Ok(Json(state.with_db(move |c, _| set_marks(c, u.id, &key, &body)).await?))
}

/// Bulk edit: the same change to many games (up to 2000), all or nothing; a backlog status and a
/// shelf can come along in the same edit.
async fn bulk(
    State(state): State<AppState>,
    p: Principal,
    Person(u): Person,
    JsonBody(body): JsonBody,
) -> Result<Json<Value>, AppError> {
    let keys: Vec<String> = body["keys"]
        .as_array()
        .into_iter()
        .flatten()
        .take(2000)
        .map(|k| clean_game_key(&js_string(k)))
        .collect::<Result<_, _>>()
        .map_err(AppError::BadRequest)?;
    if keys.is_empty() {
        return Err(AppError::BadRequest("Pick some games first".into()));
    }
    let patch = body
        .get("patch")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let status = body.get("status").cloned();
    let shelf = body.get("shelfId").and_then(Value::as_f64);
    let (admin, kid, n) = (p.is_admin(), p.kid_mode, keys.len());
    state
        .with_db(move |c, lib| {
            if patch.as_object().is_some_and(|o| !o.is_empty()) {
                c.execute_batch("BEGIN")?;
                let done = keys.iter().try_for_each(|k| set_marks(c, u.id, k, &patch).map(|_| ()));
                c.execute_batch(if done.is_ok() { "COMMIT" } else { "ROLLBACK" })?;
                done?;
            }
            if let Some(s) = &status {
                let mut one = Map::new();
                one.insert("status".into(), s.clone());
                for k in &keys {
                    crate::extras::set_journal(c, u.id, k, &one).map_err(|e| AppError::BadRequest(e.message()))?;
                }
            }
            if let Some(id) = shelf {
                for k in keys.iter().filter(|k| !k.starts_with("store:")) {
                    crate::shelves::put_game(c, lib, id as i64, u.id, admin, kid, k)
                        .map_err(|e| AppError::BadRequest(e.message()))?;
                }
            }
            Ok(())
        })
        .await?;
    Ok(Json(json!({ "changed": n })))
}

/// One row of the export: a library game, or a game from another store.
struct Row {
    title: String,
    source: String,
    platform: String,
    status: Option<String>,
    rating: Option<i64>,
    hours: f64,
    last_played: Option<String>,
    marks: GameMarks,
    genres: Vec<String>,
    release_year: Option<i64>,
    size_bytes: Option<u64>,
    id: String,
}

fn hours(seconds: i64) -> f64 {
    ((seconds as f64 / 3600.0) * 10.0).round() / 10.0
}

fn export_rows(
    c: &Connection,
    state: &AppState,
    lib: &crate::library::Library,
    user: i64,
    kid: bool,
) -> Result<Vec<Row>, AppError> {
    let marks: HashMap<String, GameMarks> = all(c, user)?.into_iter().collect();
    let statuses: HashMap<String, crate::extras::StatusRow> = crate::extras::statuses(c, user)?
        .into_iter()
        .map(|s| (s.game_id.clone(), s))
        .collect();
    let mut played: HashMap<String, (i64, Option<String>)> = HashMap::new();
    for s in crate::users::game_states(c, user)? {
        let cur = played.entry(s.game_id.clone()).or_insert((0, None));
        cur.0 += s.playtime_seconds;
        if let Some(l) = s.last_played_at
            && cur.1.as_ref().is_none_or(|x| l > *x)
        {
            cur.1 = Some(l);
        }
    }
    let mut out = Vec::new();
    for g in lib.list(
        c,
        &GameQuery {
            kid_safe: kid,
            ..Default::default()
        },
    )? {
        let j = statuses.get(&g.id);
        let p = played.get(&g.id).cloned().unwrap_or((0, None));
        out.push(Row {
            title: g.title.clone(),
            source: "LootDen".into(),
            platform: g.platform.clone(),
            status: j.map(|j| j.status.clone()),
            rating: j.and_then(|j| j.rating),
            hours: hours(p.0),
            last_played: p.1,
            marks: marks.get(&g.id).cloned().unwrap_or_default(),
            genres: g.genres.clone(),
            release_year: g.release_year.map(i64::from),
            size_bytes: Some(g.size_bytes),
            id: g.id.clone(),
        });
    }
    if !kid {
        for g in crate::addons::accounts::games(c, lib, &state.addons, user, None, Vec::new())? {
            let key = format!("store:{}:{}", g.addon, g.external_id);
            let j = statuses.get(&key);
            out.push(Row {
                title: g.title.clone(),
                source: g.store.clone(),
                platform: "pc".into(),
                status: j.map(|j| j.status.clone()),
                rating: j.and_then(|j| j.rating),
                hours: hours(g.playtime_seconds.unwrap_or(0)),
                last_played: g.last_played_at.clone(),
                marks: marks.get(&key).cloned().unwrap_or_default(),
                genres: Vec::new(),
                release_year: None,
                size_bytes: None,
                id: key,
            });
        }
    }
    Ok(out)
}

/// A number as JavaScript prints it (0.5, 12, 1.5).
fn js_num(n: f64) -> String {
    if n.fract() == 0.0 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

async fn export_json(State(state): State<AppState>, p: Principal, Person(u): Person) -> Result<Response, AppError> {
    let (kid, name, st) = (p.kid_mode, u.username.clone(), state.clone());
    let rows = state.with_db(move |c, lib| export_rows(c, &st, lib, u.id, kid)).await?;
    let games: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "title": r.title, "source": r.source, "platform": r.platform, "status": r.status, "rating": r.rating,
                "playtimeHours": r.hours, "lastPlayed": r.last_played, "favourite": r.marks.favourite, "hidden": r.marks.hidden,
                "tags": r.marks.tags, "fields": r.marks.fields, "genres": r.genres, "releaseYear": r.release_year,
                "sizeBytes": r.size_bytes, "id": r.id,
            })
        })
        .collect();
    let body = serde_json::to_string_pretty(
        &json!({ "exportedAt": crate::family::iso(crate::family::now_ms()), "games": games }),
    )
    .unwrap_or_default();
    Ok((
        [
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"lootden-library-{name}.json\""),
            ),
            (header::CONTENT_TYPE, "application/json".to_string()),
        ],
        body,
    )
        .into_response())
}

/// A CSV cell: a leading = + - @ would run as a formula in a spreadsheet, so it gets a quote mark.
pub fn csv_cell(v: &str) -> String {
    let safe = if v.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{v}")
    } else {
        v.to_string()
    };
    if safe.contains(['"', ',', '\n', '\r']) {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

async fn export_csv(State(state): State<AppState>, p: Principal, Person(u): Person) -> Result<Response, AppError> {
    let (kid, name, st) = (p.kid_mode, u.username.clone(), state.clone());
    let rows = state.with_db(move |c, lib| export_rows(c, &st, lib, u.id, kid)).await?;
    let mut field_names: Vec<String> = rows.iter().flat_map(|r| r.marks.fields.keys().cloned()).collect();
    field_names.sort();
    field_names.dedup();
    let mut head: Vec<String> = [
        "Title",
        "Library",
        "Platform",
        "Status",
        "My rating",
        "Hours played",
        "Last played",
        "Favourite",
        "Hidden",
        "Tags",
        "Genres",
        "Release year",
        "Size (bytes)",
        "LootDen id",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    head.extend(field_names.iter().cloned());
    let opt = |v: Option<String>| v.unwrap_or_default();
    let mut lines = vec![head];
    for r in rows {
        let mut line = vec![
            r.title,
            r.source,
            r.platform,
            opt(r.status),
            opt(r.rating.map(|x| x.to_string())),
            js_num(r.hours),
            opt(r.last_played),
            if r.marks.favourite { "yes".into() } else { String::new() },
            if r.marks.hidden { "yes".into() } else { String::new() },
            r.marks.tags.join("; "),
            r.genres.join("; "),
            opt(r.release_year.map(|y| y.to_string())),
            opt(r.size_bytes.map(|b| b.to_string())),
            r.id,
        ];
        line.extend(
            field_names
                .iter()
                .map(|f| r.marks.fields.get(f).cloned().unwrap_or_default()),
        );
        lines.push(line);
    }
    let body = format!(
        "\u{feff}{}\r\n",
        lines
            .iter()
            .map(|l| l.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(","))
            .collect::<Vec<_>>()
            .join("\r\n")
    );
    Ok((
        [
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"lootden-library-{name}.csv\""),
            ),
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
        ],
        body,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_keys_are_library_ids_or_store_keys() {
        assert!(clean_game_key("abc_123-x").is_ok());
        assert!(clean_game_key("store:steam:620").is_ok());
        assert!(clean_game_key("store:gog:Some Title 2").is_ok());
        assert!(clean_game_key("../x").is_err());
        assert!(clean_game_key("store:Steam:620").is_err());
        assert!(clean_game_key("store:steam:a/b").is_err());
        assert!(clean_game_key("").is_err());
    }

    #[test]
    fn csv_cells_are_safe_for_spreadsheets() {
        assert_eq!(csv_cell("=cmd"), "'=cmd");
        assert_eq!(csv_cell("a, b"), "\"a, b\"");
        assert_eq!(csv_cell("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(js_num(1.0), "1");
        assert_eq!(js_num(0.5), "0.5");
    }
}
