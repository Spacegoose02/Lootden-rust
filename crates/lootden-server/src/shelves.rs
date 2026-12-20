//! Shelves of games: someone's own, or a household shelf an admin made for everyone, filled by
//! hand or by smart rules. Port of packages/server/src/users/shelves.ts and the shelf routes of
//! routes/family.ts.

use std::collections::{HashMap, HashSet};

use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, put},
};
use lootden_shared::GameSummary;
use lootden_shared::organize::{GameMarks, RuleContext, SmartRules, clean_smart_rules, slice_utf16, smart_shelf_games};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::Principal;
use crate::family::now_ms;
use crate::http::{AppError, Body, Person};
use crate::library::{GameQuery, Library};
use crate::scanner::now;
use crate::users;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shelf {
    pub id: i64,
    pub name: String,
    pub emoji: Option<String>,
    pub description: Option<String>,
    pub household: bool,
    pub on_home: bool,
    pub owner_id: Option<i64>,
    pub mine: bool,
    pub rules: Option<SmartRules>,
    pub games: Vec<GameSummary>,
}

struct Row {
    id: i64,
    user_id: Option<i64>,
    name: String,
    emoji: Option<String>,
    description: Option<String>,
    household: i64,
    on_home: i64,
    rules: Option<String>,
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get("id")?,
        user_id: r.get("user_id")?,
        name: r.get("name")?,
        emoji: r.get("emoji")?,
        description: r.get("description")?,
        household: r.get("household")?,
        on_home: r.get("on_home")?,
        rules: r.get("rules")?,
    })
}

fn bad(msg: &str) -> AppError {
    AppError::BadRequest(msg.into())
}

/// One emoji (or a short symbol), so a shelf's icon can't carry markup or a paragraph.
fn clean_emoji(x: Option<&Value>) -> Option<String> {
    let s = x.and_then(Value::as_str).unwrap_or("").trim();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    (!s.is_empty() && s.chars().count() <= 8 && !s.chars().any(|c| "<>&\"'".contains(c) || word(c)))
        .then(|| s.to_string())
}

/// `String(x ?? "").trim().slice(0, n) || null`.
fn text(x: Option<&Value>, n: usize) -> Option<String> {
    let s = match x {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
    };
    Some(slice_utf16(s.trim(), n)).filter(|s| !s.is_empty())
}

/// What smart rules know about the person looking: backlog statuses, marks, play and installs.
struct Context {
    statuses: HashMap<String, String>,
    marks: HashMap<String, GameMarks>,
    played: HashSet<String>,
    installed: HashSet<String>,
}

impl RuleContext for Context {
    fn status(&self, id: &str) -> Option<String> {
        self.statuses.get(id).cloned()
    }
    fn marks(&self, id: &str) -> GameMarks {
        self.marks.get(id).cloned().unwrap_or_default()
    }
    fn played(&self, id: &str) -> bool {
        self.played.contains(id)
    }
    fn installed(&self, id: &str) -> bool {
        self.installed.contains(id)
    }
    fn now_ms(&self) -> i64 {
        now_ms()
    }
}

fn context(c: &Connection, user_id: i64) -> rusqlite::Result<Context> {
    let mut stmt = c.prepare("SELECT game_id, status FROM journal WHERE user_id = ? AND status IS NOT NULL")?;
    let statuses = stmt
        .query_map([user_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut stmt = c.prepare("SELECT game_key, favourite, hidden, tags, fields FROM game_marks WHERE user_id = ?")?;
    let marks = stmt
        .query_map([user_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                GameMarks {
                    favourite: r.get::<_, i64>(1)? == 1,
                    hidden: r.get::<_, i64>(2)? == 1,
                    tags: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                    fields: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let states = users::game_states(c, user_id)?;
    Ok(Context {
        statuses,
        marks,
        played: states
            .iter()
            .filter(|s| s.playtime_seconds > 0 || s.last_played_at.is_some())
            .map(|s| s.game_id.clone())
            .collect(),
        installed: states
            .iter()
            .filter(|s| s.installed_at.is_some() && s.uninstalled_at.is_none())
            .map(|s| s.game_id.clone())
            .collect(),
    })
}

fn visible_games(c: &Connection, lib: &Library, kid: bool) -> rusqlite::Result<Vec<GameSummary>> {
    lib.list(
        c,
        &GameQuery {
            kid_safe: kid,
            kind: Some("all".into()),
            ..Default::default()
        },
    )
}

fn view(c: &Connection, r: Row, user_id: i64, games: &[GameSummary]) -> rusqlite::Result<Shelf> {
    let rules = r
        .rules
        .as_deref()
        .and_then(|s| serde_json::from_str::<Option<SmartRules>>(s).ok())
        .flatten();
    let list = match &rules {
        Some(rules) => smart_shelf_games(games, rules, &context(c, user_id)?),
        None => {
            let by_id: HashMap<&str, &GameSummary> = games.iter().map(|g| (g.id.as_str(), g)).collect();
            let mut stmt =
                c.prepare("SELECT game_id FROM shelf_games WHERE shelf_id = ? ORDER BY position, added_at")?;
            let ids: Vec<String> = stmt.query_map([r.id], |x| x.get(0))?.collect::<rusqlite::Result<_>>()?;
            ids.iter()
                .filter_map(|id| by_id.get(id.as_str()).map(|g| (*g).clone()))
                .collect()
        }
    };
    Ok(Shelf {
        id: r.id,
        name: r.name,
        emoji: r.emoji,
        description: r.description,
        household: r.household == 1,
        on_home: r.on_home == 1,
        owner_id: r.user_id,
        mine: r.user_id == Some(user_id),
        rules,
        games: list,
    })
}

/// The household's shelves and this person's own; kid profiles only see kid-safe games on them.
pub fn list(c: &Connection, lib: &Library, user_id: i64, kid: bool) -> rusqlite::Result<Vec<Shelf>> {
    let mut stmt =
        c.prepare("SELECT * FROM shelves WHERE household = 1 OR user_id = ? ORDER BY household DESC, position, id")?;
    let rows: Vec<Row> = stmt.query_map([user_id], row)?.collect::<rusqlite::Result<_>>()?;
    let games = visible_games(c, lib, kid)?;
    rows.into_iter().map(|r| view(c, r, user_id, &games)).collect()
}

fn raw(c: &Connection, id: i64) -> Result<Row, AppError> {
    c.query_row("SELECT * FROM shelves WHERE id = ?", [id], row)
        .optional()?
        .ok_or_else(|| bad("No such shelf"))
}

pub fn get_one(c: &Connection, lib: &Library, id: i64, user_id: i64, kid: bool) -> Result<Shelf, AppError> {
    let r = raw(c, id)?;
    if r.household == 0 && r.user_id != Some(user_id) {
        return Err(bad("No such shelf"));
    }
    Ok(view(c, r, user_id, &visible_games(c, lib, kid)?)?)
}

/// Only its owner changes a personal shelf; household shelves are any admin's.
fn editable(c: &Connection, id: i64, user_id: i64, admin: bool) -> Result<Row, AppError> {
    let r = raw(c, id)?;
    let household = r.household != 0;
    if if household { !admin } else { r.user_id != Some(user_id) } {
        return Err(bad(if household {
            "Only admins change household shelves"
        } else {
            "No such shelf"
        }));
    }
    Ok(r)
}

fn rules_json(v: Option<&Value>) -> Option<String> {
    clean_smart_rules(v.unwrap_or(&Value::Null)).map(|r| serde_json::to_string(&r).unwrap_or_default())
}

pub(crate) fn create(c: &Connection, user_id: i64, admin: bool, b: &Value) -> Result<i64, AppError> {
    let Some(name) = text(b.get("name"), 60) else {
        return Err(bad("Give the shelf a name"));
    };
    let household = b.get("household") == Some(&Value::Bool(true));
    if household && !admin {
        return Err(bad("Only admins make household shelves"));
    }
    let position: i64 = c.query_row("SELECT COALESCE(MAX(position), 0) + 1 FROM shelves", [], |r| r.get(0))?;
    Ok(c.query_row(
        "INSERT INTO shelves (user_id, name, emoji, description, household, on_home, position, created_at, rules) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
        params![
            user_id,
            name,
            clean_emoji(b.get("emoji")),
            text(b.get("description"), 200),
            i64::from(household),
            i64::from(b.get("onHome") != Some(&Value::Bool(false))),
            position,
            now(),
            rules_json(b.get("rules"))
        ],
        |r| r.get(0),
    )?)
}

/// JS truthiness of a JSON value.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn update(c: &Connection, id: i64, user_id: i64, admin: bool, b: &Value) -> Result<(), AppError> {
    let r = editable(c, id, user_id, admin)?;
    if let Some(h) = b.get("household")
        && *h != Value::Bool(r.household == 1)
        && !admin
    {
        return Err(bad("Only admins make household shelves"));
    }
    let name = match b.get("name") {
        None => Some(r.name.clone()),
        v => text(v, 60),
    };
    let Some(name) = name else {
        return Err(bad("Give the shelf a name"));
    };
    c.execute(
        "UPDATE shelves SET name = ?, emoji = ?, description = ?, household = ?, on_home = ?, rules = ? WHERE id = ?",
        params![
            name,
            match b.get("emoji") {
                None => r.emoji,
                v => clean_emoji(v),
            },
            match b.get("description") {
                None => r.description,
                v => text(v, 200),
            },
            b.get("household").map_or(r.household, |h| i64::from(truthy(h))),
            b.get("onHome").map_or(r.on_home, |h| i64::from(truthy(h))),
            match b.get("rules") {
                None => r.rules,
                v => rules_json(v),
            },
            id
        ],
    )?;
    Ok(())
}

// ---- Routes ---------------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/shelves", get(list_route).post(create_route))
        .route(
            "/api/shelves/{id}",
            axum::routing::patch(update_route).delete(remove_route),
        )
        .route("/api/shelves/{id}/games/{game}", put(add_game).delete(remove_game))
        .route("/api/games/{id}/shelves", get(for_game))
}

fn num_id(id: &str) -> i64 {
    id.trim().parse().unwrap_or(-1)
}

async fn list_route(
    State(state): State<AppState>,
    p: Principal,
    Person(me): Person,
) -> Result<Json<Vec<Shelf>>, AppError> {
    let kid = p.kid_mode;
    state
        .with_db(move |c, lib| Ok(list(c, lib, me.id, kid)?))
        .await
        .map(Json)
}

async fn create_route(
    State(state): State<AppState>,
    p: Principal,
    Person(me): Person,
    Body(b): Body,
) -> Result<Json<Shelf>, AppError> {
    let (admin, kid) = (p.is_admin(), p.kid_mode);
    state
        .with_db(move |c, lib| {
            let id = create(c, me.id, admin, &b)?;
            get_one(c, lib, id, me.id, kid)
        })
        .await
        .map(Json)
}

async fn update_route(
    State(state): State<AppState>,
    p: Principal,
    Person(me): Person,
    Path(id): Path<String>,
    Body(b): Body,
) -> Result<Json<Shelf>, AppError> {
    let (admin, kid, id) = (p.is_admin(), p.kid_mode, num_id(&id));
    state
        .with_db(move |c, lib| {
            update(c, id, me.id, admin, &b)?;
            get_one(c, lib, id, me.id, kid)
        })
        .await
        .map(Json)
}

async fn remove_route(
    State(state): State<AppState>,
    p: Principal,
    Person(me): Person,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let (admin, id) = (p.is_admin(), num_id(&id));
    state
        .with_db(move |c, _| {
            editable(c, id, me.id, admin)?;
            c.execute("DELETE FROM shelves WHERE id = ?", [id])?;
            Ok(())
        })
        .await?;
    Ok(Json(json!({ "ok": true })))
}

async fn add_game(
    State(state): State<AppState>,
    p: Principal,
    Person(me): Person,
    Path((id, game)): Path<(String, String)>,
) -> Result<Json<Shelf>, AppError> {
    let (admin, kid, id) = (p.is_admin(), p.kid_mode, num_id(&id));
    state
        .with_db(move |c, lib| {
            put_game(c, lib, id, me.id, admin, kid, &game)?;
            get_one(c, lib, id, me.id, kid)
        })
        .await
        .map(Json)
}

/// Puts a library game on a shelf the person may change (also bulk edit's "add to shelf").
pub fn put_game(
    c: &Connection,
    lib: &Library,
    id: i64,
    user: i64,
    admin: bool,
    kid: bool,
    game: &str,
) -> Result<(), AppError> {
    let g = lib.get(c, game)?;
    if g.is_none_or(|g| kid && g.summary.kid_safe != Some(true)) {
        return Err(AppError::NotFound("No such game".into()));
    }
    if editable(c, id, user, admin)?.rules.is_some() {
        return Err(bad("This smart shelf fills itself; change its rules instead"));
    }
    let position: i64 = c.query_row(
        "SELECT COALESCE(MAX(position), 0) + 1 FROM shelf_games WHERE shelf_id = ?",
        [id],
        |r| r.get(0),
    )?;
    c.execute(
        "INSERT OR IGNORE INTO shelf_games (shelf_id, game_id, position, added_at) VALUES (?, ?, ?, ?)",
        params![id, game, position, now()],
    )?;
    Ok(())
}

async fn remove_game(
    State(state): State<AppState>,
    p: Principal,
    Person(me): Person,
    Path((id, game)): Path<(String, String)>,
) -> Result<Json<Shelf>, AppError> {
    let (admin, kid, id) = (p.is_admin(), p.kid_mode, num_id(&id));
    state
        .with_db(move |c, lib| {
            editable(c, id, me.id, admin)?;
            c.execute(
                "DELETE FROM shelf_games WHERE shelf_id = ? AND game_id = ?",
                params![id, game],
            )?;
            get_one(c, lib, id, me.id, kid)
        })
        .await
        .map(Json)
}

/// The shelves (of those this person sees) a game is on.
async fn for_game(
    State(state): State<AppState>,
    Person(me): Person,
    Path(id): Path<String>,
) -> Result<Json<Vec<i64>>, AppError> {
    state
        .with_db(move |c, _| {
            let mut stmt = c.prepare(
                "SELECT s.id FROM shelf_games g JOIN shelves s ON s.id = g.shelf_id WHERE g.game_id = ? AND (s.household = 1 OR s.user_id = ?)",
            )?;
            Ok(stmt.query_map(params![id, me.id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
        .await
        .map(Json)
}
