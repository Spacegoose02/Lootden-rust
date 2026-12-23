//! Guides and quick links on a game's page: shared ones an admin adds (`user_id` NULL) and each
//! profile's own. Port of packages/server/src/users/guides.ts and routes/guides.ts (TS #236).

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, patch},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::Principal;
use crate::http::{AppError, Body};
use crate::scanner::now;
pub use lootden_shared::guides::GameGuide;
use lootden_shared::organize::slice_utf16;

const MAX_TITLE: usize = 200;
const MAX_URL: usize = 2000;
const MAX_BODY: usize = 100_000;
/// Plenty for a game's walkthroughs and wikis, low enough that a runaway script can't fill the database.
const MAX_PER_GAME: i64 = 100;

/// Who is asking: their profile (None for the service token) and whether they are an admin.
#[derive(Debug, Clone, Copy)]
pub struct Viewer {
    pub user_id: Option<i64>,
    pub admin: bool,
}

impl Viewer {
    fn of(p: &Principal) -> Self {
        Self {
            user_id: p.user.as_ref().map(|u| u.id),
            admin: p.is_admin(),
        }
    }
}

/// A field as the TS route reads it: missing or not text leaves it alone (None), null clears
/// it (Some(None)), text sets it.
#[derive(Debug, Default, Clone)]
pub struct GuideInput {
    pub title: Option<String>,
    pub url: Option<Option<String>>,
    pub body: Option<Option<String>>,
}

impl GuideInput {
    pub fn from_json(b: &Value) -> Self {
        let text = |name: &str| match b.get(name) {
            Some(Value::Null) => Some(None),
            Some(Value::String(s)) => Some(Some(s.clone())),
            _ => None,
        };
        Self {
            title: b.get("title").and_then(Value::as_str).map(String::from),
            url: text("url"),
            body: text("body"),
        }
    }
}

struct Row {
    id: i64,
    game_id: String,
    user_id: Option<i64>,
    title: String,
    url: Option<String>,
    body: Option<String>,
    created_at: String,
    updated_at: String,
}

fn read_row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get("id")?,
        game_id: r.get("game_id")?,
        user_id: r.get("user_id")?,
        title: r.get("title")?,
        url: r.get("url")?,
        body: r.get("body")?,
        created_at: r.get("created_at")?,
        updated_at: r.get("updated_at")?,
    })
}

/// JavaScript's `String.prototype.trim`: Unicode white space plus the byte order mark.
fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

fn bad(msg: impl Into<String>) -> AppError {
    AppError::BadRequest(msg.into())
}

/// Only web addresses: a guide link is opened by every family member's browser and the desktop
/// app, so javascript:, file: and the like are refused rather than stored. A bare
/// `example.com/page` gets https:// in front.
pub fn clean_guide_url(raw: &str) -> Result<String, String> {
    let text = js_trim(raw);
    let has_scheme = {
        let mut chars = text.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && text.find(':').is_some_and(|i| {
                text[..i]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
            })
    };
    let with_scheme = if has_scheme {
        text.to_string()
    } else {
        format!("https://{text}")
    };
    let not_web = || "That doesn't look like a web address".to_string();
    let url = url::Url::parse(&with_scheme).map_err(|_| not_web())?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err("Links must start with http:// or https://".into());
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(not_web());
    }
    Ok(slice_utf16(url.as_str(), MAX_URL))
}

struct Clean {
    title: String,
    url: Option<String>,
    body: Option<String>,
}

fn clean(title: Option<&str>, url: Option<&str>, body: Option<&str>) -> Result<Clean, AppError> {
    let raw_url = url.map(js_trim).unwrap_or("");
    let url = if raw_url.is_empty() {
        None
    } else {
        Some(clean_guide_url(raw_url).map_err(bad)?)
    };
    let raw_body = body.map(|b| b.replace("\r\n", "\n")).unwrap_or_default();
    let raw_body = js_trim(&raw_body);
    if utf16_len(raw_body) > MAX_BODY {
        return Err(bad("That guide is too long (100,000 characters at most)"));
    }
    let body = (!raw_body.is_empty()).then(|| raw_body.to_string());
    if url.is_none() && body.is_none() {
        return Err(bad("Add a link, some text, or both"));
    }
    let mut title = title.map(js_trim).unwrap_or("").to_string();
    // A bare link is named after its site ("pcgamingwiki.com"), which is usually what people would type anyway.
    if title.is_empty()
        && let Some(u) = &url
        && let Ok(parsed) = url::Url::parse(u)
    {
        let host = parsed.host_str().unwrap_or("");
        title = host.strip_prefix("www.").unwrap_or(host).to_string();
    }
    if title.is_empty() {
        return Err(bad("Give the guide a name"));
    }
    Ok(Clean {
        title: slice_utf16(&title, MAX_TITLE),
        url,
        body,
    })
}

fn to_guide(r: Row, viewer: Viewer) -> GameGuide {
    let shared = r.user_id.is_none();
    GameGuide {
        id: r.id,
        game_id: r.game_id,
        title: r.title,
        url: r.url,
        body: r.body,
        shared,
        can_edit: if shared {
            viewer.admin
        } else {
            r.user_id == viewer.user_id
        },
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn row(c: &Connection, id: i64) -> rusqlite::Result<Option<Row>> {
    c.query_row("SELECT * FROM game_guides WHERE id = ?", [id], read_row)
        .optional()
}

/// Shared guides first, then the person's own, each oldest first so the order stays put.
pub fn list(c: &Connection, game_id: &str, viewer: Viewer) -> rusqlite::Result<Vec<GameGuide>> {
    let mut st = c.prepare(
        "SELECT * FROM game_guides WHERE game_id = ? AND (user_id IS NULL OR user_id = ?) ORDER BY user_id IS NOT NULL, id",
    )?;
    let rows = st.query_map(params![game_id, viewer.user_id.unwrap_or(-1)], read_row)?;
    rows.map(|r| r.map(|r| to_guide(r, viewer))).collect()
}

/// A guide the person can see, or None.
pub fn get_one(c: &Connection, id: i64, viewer: Viewer) -> rusqlite::Result<Option<GameGuide>> {
    Ok(row(c, id)?
        .filter(|r| r.user_id.is_none() || r.user_id == viewer.user_id)
        .map(|r| to_guide(r, viewer)))
}

/// The game a guide belongs to, for the route's kid-safe check.
pub fn game_of(c: &Connection, id: i64) -> rusqlite::Result<Option<String>> {
    Ok(row(c, id)?.map(|r| r.game_id))
}

pub fn add(
    c: &Connection,
    game_id: &str,
    input: &GuideInput,
    shared: bool,
    viewer: Viewer,
) -> Result<GameGuide, AppError> {
    if shared && !viewer.admin {
        return Err(AppError::status(403, "Only admins can add guides for everyone"));
    }
    if !shared && viewer.user_id.is_none() {
        return Err(bad("The service token has no profile; add it for everyone instead"));
    }
    let fields = clean(
        input.title.as_deref(),
        input.url.clone().flatten().as_deref(),
        input.body.clone().flatten().as_deref(),
    )?;
    let count: i64 = c.query_row(
        "SELECT COUNT(*) FROM game_guides WHERE game_id = ? AND (user_id IS NULL OR user_id = ?)",
        params![game_id, viewer.user_id.unwrap_or(-1)],
        |r| r.get(0),
    )?;
    if count >= MAX_PER_GAME {
        return Err(bad(format!("A game can have up to {MAX_PER_GAME} guides and links")));
    }
    let at = now();
    c.execute(
        "INSERT INTO game_guides (game_id, user_id, title, url, body, created_by, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            game_id,
            if shared { None } else { viewer.user_id },
            fields.title,
            fields.url,
            fields.body,
            viewer.user_id,
            at,
            at
        ],
    )?;
    Ok(get_one(c, c.last_insert_rowid(), viewer)?.expect("just added"))
}

/// A guide the person may change. Someone else's own guide is reported as missing, not
/// forbidden: it isn't theirs to know about.
fn editable(c: &Connection, id: i64, viewer: Viewer) -> Result<Row, AppError> {
    let r = row(c, id)?
        .filter(|r| r.user_id.is_none() || r.user_id == viewer.user_id)
        .ok_or_else(|| AppError::NotFound("No such guide".into()))?;
    if r.user_id.is_none() && !viewer.admin {
        return Err(AppError::status(403, "Only admins can change guides for everyone"));
    }
    Ok(r)
}

pub fn update(c: &Connection, id: i64, input: &GuideInput, viewer: Viewer) -> Result<GameGuide, AppError> {
    let r = editable(c, id, viewer)?;
    let title = input.title.clone().unwrap_or(r.title);
    let url = input.url.clone().unwrap_or(r.url);
    let body = input.body.clone().unwrap_or(r.body);
    let merged = clean(Some(&title), url.as_deref(), body.as_deref())?;
    c.execute(
        "UPDATE game_guides SET title = ?, url = ?, body = ?, updated_at = ? WHERE id = ?",
        params![merged.title, merged.url, merged.body, now(), id],
    )?;
    Ok(get_one(c, id, viewer)?.expect("just updated"))
}

pub fn remove(c: &Connection, id: i64, viewer: Viewer) -> Result<(), AppError> {
    editable(c, id, viewer)?;
    c.execute("DELETE FROM game_guides WHERE id = ?", [id])?;
    Ok(())
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/games/{id}/guides", get(list_route).post(add_route))
        .route("/api/guides/{id}", patch(update_route).delete(remove_route))
}

/// `Number(id)` for a guide id: anything that isn't a whole number matches no guide.
fn guide_id(id: &str) -> i64 {
    id.parse().unwrap_or(-1)
}

/// Guides by id: the game is checked too, so a kid can't edit their notes on a game they can no
/// longer see.
async fn guide_game(state: &AppState, p: &Principal, id: i64) -> Result<(), AppError> {
    let game = state
        .with_db(move |c, _| Ok(game_of(c, id)?))
        .await?
        .ok_or_else(|| AppError::NotFound("No such guide".into()))?;
    state.visible_game(p, game).await.map(drop)
}

async fn list_route(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<Vec<GameGuide>>, AppError> {
    let game = state.visible_game(&p, id).await?.summary.id;
    let viewer = Viewer::of(&p);
    state.with_db(move |c, _| Ok(list(c, &game, viewer)?)).await.map(Json)
}

async fn add_route(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
    Body(b): Body,
) -> Result<(StatusCode, Json<GameGuide>), AppError> {
    let game = state.visible_game(&p, id).await?.summary.id;
    let viewer = Viewer::of(&p);
    let input = GuideInput::from_json(&b);
    let shared = b.get("shared") == Some(&Value::Bool(true));
    let guide = state.with_db(move |c, _| add(c, &game, &input, shared, viewer)).await?;
    Ok((StatusCode::CREATED, Json(guide)))
}

async fn update_route(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
    Body(b): Body,
) -> Result<Json<GameGuide>, AppError> {
    let id = guide_id(&id);
    guide_game(&state, &p, id).await?;
    let viewer = Viewer::of(&p);
    let input = GuideInput::from_json(&b);
    state.with_db(move |c, _| update(c, id, &input, viewer)).await.map(Json)
}

async fn remove_route(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let id = guide_id(&id);
    guide_game(&state, &p, id).await?;
    let viewer = Viewer::of(&p);
    state.with_db(move |c, _| remove(c, id, viewer)).await?;
    Ok(Json(json!({ "ok": true })))
}
