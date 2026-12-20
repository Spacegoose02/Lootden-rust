//! The family screenshot wall: port of packages/server/src/users/screenshots.ts and
//! routes/screenshots.ts. The desktop app's screenshot key (or an upload from a phone) puts a
//! picture here for everyone, with the game it came from. Kids only see pictures from kid-safe
//! games, or ones a kid took.

use std::collections::HashMap;
use std::path::PathBuf;

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use lootden_shared::family::{js_number, js_string};
use lootden_shared::organize::slice_utf16;
use lootden_shared::presence::image_kind;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::auth::Principal;
use crate::http::{AppError, Body, Person};
use crate::library::Library;
use crate::presence::Viewer;
use crate::scanner::now;
use crate::{AppState, users};

pub const SCREENSHOT_REACTIONS: [&str; 6] = ["😂", "🔥", "😮", "❤️", "👏", "🏆"];

/// Biggest picture kept: a 4K PNG fits.
pub const MAX_SCREENSHOT_BYTES: usize = 15 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct ShotBy {
    pub id: i64,
    pub name: String,
    pub avatar: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ShotGame {
    pub id: Option<String>,
    pub title: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Reaction {
    pub emoji: String,
    pub count: i64,
    pub mine: bool,
}

/// A screenshot on the family wall.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Screenshot {
    pub id: i64,
    pub image_url: String,
    pub by: ShotBy,
    pub game: Option<ShotGame>,
    pub caption: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub created_at: String,
    pub reactions: Vec<Reaction>,
    pub can_delete: bool,
}

struct Row {
    id: i64,
    user_id: i64,
    game_id: Option<String>,
    game_title: Option<String>,
    caption: Option<String>,
    file: String,
    width: Option<i64>,
    height: Option<i64>,
    kid_safe: i64,
    created_at: String,
}

fn from_row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get("id")?,
        user_id: r.get("user_id")?,
        game_id: r.get("game_id")?,
        game_title: r.get("game_title")?,
        caption: r.get("caption")?,
        file: r.get("file")?,
        width: r.get("width")?,
        height: r.get("height")?,
        kid_safe: r.get("kid_safe")?,
        created_at: r.get("created_at")?,
    })
}

fn row(c: &Connection, id: i64) -> rusqlite::Result<Option<Row>> {
    c.query_row("SELECT * FROM screenshots WHERE id = ?", [id], from_row)
        .optional()
}

fn visible(r: &Row, v: &Viewer) -> bool {
    !v.kid || r.kid_safe == 1 || Some(r.user_id) == v.id
}

/// The folder pictures are kept in (`<data>/screenshots`).
pub fn dir(state: &AppState) -> PathBuf {
    state.data_dir.join("screenshots")
}

/// Only the file's own name from a stored row, so a row can't point outside the folder.
fn base_name(file: &str) -> String {
    file.rsplit(['/', '\\']).next().unwrap_or_default().to_string()
}

fn view(c: &Connection, lib: &Library, r: &Row, v: &Viewer) -> rusqlite::Result<Screenshot> {
    let u = users::by_id(c, r.user_id)?;
    let mut reactions: Vec<Reaction> = c
        .prepare(
            "SELECT emoji, COUNT(*) AS n, SUM(user_id = ?) AS mine FROM screenshot_reactions WHERE screenshot_id = ? GROUP BY emoji",
        )?
        .query_map(params![v.id.unwrap_or(-1), r.id], |x| {
            Ok(Reaction {
                emoji: x.get(0)?,
                count: x.get(1)?,
                mine: x.get::<_, i64>(2)? > 0,
            })
        })?
        .collect::<Result<_, _>>()?;
    let order = |e: &str| {
        SCREENSHOT_REACTIONS
            .iter()
            .position(|x| *x == e)
            .map_or(-1, |i| i as i64)
    };
    reactions.sort_by_key(|x| order(&x.emoji));
    let has_title = r.game_title.as_deref().is_some_and(|t| !t.is_empty());
    let has_id = r.game_id.as_deref().is_some_and(|t| !t.is_empty());
    let game = if has_title || has_id {
        let known = match r.game_id.as_deref().filter(|g| !g.is_empty()) {
            Some(g) => lib.get(c, g)?.is_some(),
            None => false,
        };
        Some(ShotGame {
            id: if known { r.game_id.clone() } else { None },
            title: r.game_title.clone().unwrap_or_else(|| "A game".into()),
        })
    } else {
        None
    };
    Ok(Screenshot {
        id: r.id,
        image_url: format!("/api/screenshots/{}/image", r.id),
        by: ShotBy {
            id: r.user_id,
            name: u.as_ref().map_or_else(|| "Someone".into(), |u| u.display_name.clone()),
            avatar: u.as_ref().map(|u| u.avatar.clone()).unwrap_or_default(),
        },
        game,
        caption: r.caption.clone(),
        width: r.width,
        height: r.height,
        created_at: r.created_at.clone(),
        reactions,
        can_delete: v.admin || v.id == Some(r.user_id),
    })
}

/// What `list` filters on.
#[derive(Debug, Default, Clone)]
pub struct ListOpts {
    pub before: Option<f64>,
    pub limit: Option<f64>,
    pub user_id: Option<f64>,
    pub game_id: Option<String>,
}

/// Newest first; `before` pages back.
pub fn list(c: &Connection, lib: &Library, v: &Viewer, o: &ListOpts) -> rusqlite::Result<Vec<Screenshot>> {
    let limit = o.limit.filter(|n| *n != 0.0).unwrap_or(30.0).clamp(1.0, 100.0);
    let mut wheres: Vec<&str> = Vec::new();
    let mut args: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(b) = o.before {
        wheres.push("id < ?");
        args.push(b.into());
    }
    if let Some(u) = o.user_id {
        wheres.push("user_id = ?");
        args.push(u.into());
    }
    if let Some(g) = o.game_id.as_ref().filter(|g| !g.is_empty()) {
        wheres.push("game_id = ?");
        args.push(g.clone().into());
    }
    if v.kid {
        wheres.push("(kid_safe = 1 OR user_id = ?)");
        args.push(v.id.unwrap_or(-1).into());
    }
    args.push(limit.into());
    let sql = format!(
        "SELECT * FROM screenshots {} ORDER BY id DESC LIMIT ?",
        if wheres.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", wheres.join(" AND "))
        }
    );
    let rows: Vec<Row> = c
        .prepare(&sql)?
        .query_map(rusqlite::params_from_iter(args), from_row)?
        .collect::<Result<_, _>>()?;
    rows.iter().map(|r| view(c, lib, r, v)).collect()
}

/// A positive whole number below 20000 (a picture's size), else None.
fn int(n: Option<&String>) -> Option<i64> {
    let n = js_number(&Value::String(n?.clone()))?;
    (n.fract() == 0.0 && n > 0.0 && n < 20000.0).then_some(n as i64)
}

/// The picture as the body; the game and caption in the query (all 400 on failure).
async fn add(
    state: &AppState,
    user_id: i64,
    content_type: &str,
    image: Bytes,
    q: HashMap<String, String>,
) -> Result<Screenshot, AppError> {
    // Fastify hands a Buffer only for image/* bodies; anything else isn't a picture upload.
    if !content_type.starts_with("image/") || image.is_empty() {
        return Err(AppError::BadRequest(
            "Send the picture as image/png, image/jpeg or image/webp".into(),
        ));
    }
    if image.len() > MAX_SCREENSHOT_BYTES {
        return Err(AppError::BadRequest("That picture is too big (15 MB at most)".into()));
    }
    let Some(kind) = image_kind(&image) else {
        return Err(AppError::BadRequest("That isn't a PNG, JPEG or WebP picture".into()));
    };
    let game_id = q.get("gameId").filter(|g| !g.is_empty()).cloned();
    let (user, game) = {
        let game_id = game_id.clone();
        state
            .with_db(move |c, lib| {
                let user = users::by_id(c, user_id)?.ok_or_else(|| AppError::BadRequest("No such profile".into()))?;
                let game = match &game_id {
                    Some(g) => lib.get(c, g)?.map(|d| d.summary),
                    None => None,
                };
                Ok((user, game))
            })
            .await?
    };
    let typed = slice_utf16(q.get("title").map(String::as_str).unwrap_or("").trim(), 200);
    let title = game
        .as_ref()
        .map(|g| g.title.clone())
        .or(Some(typed))
        .filter(|t| !t.is_empty());
    // A kid profile only shares from games it can see.
    if user.kid_mode && game.as_ref().is_some_and(|g| g.kid_safe != Some(true)) {
        return Err(AppError::BadRequest("No such game".into()));
    }
    let kid_safe = i64::from(user.kid_mode || game.as_ref().is_some_and(|g| g.kid_safe == Some(true)));
    let folder = dir(state);
    tokio::fs::create_dir_all(&folder)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let stamp = now().replace([':', '.'], "-");
    let rand: String = crate::auth::random_bytes::<6>()
        .iter()
        .map(|b| char::from(b"0123456789abcdefghijklmnopqrstuvwxyz"[usize::from(*b) % 36]))
        .collect();
    let file = format!("{stamp}-{user_id}-{rand}.{kind}");
    tokio::fs::write(folder.join(&file), &image)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let caption = Some(slice_utf16(
        q.get("caption").map(String::as_str).unwrap_or("").trim(),
        140,
    ))
    .filter(|c| !c.is_empty());
    let stored_game = game
        .as_ref()
        .map(|g| g.id.clone())
        .or_else(|| game_id.map(|g| slice_utf16(&g, 300)));
    let (width, height) = (int(q.get("width")), int(q.get("height")));
    state
        .with_db(move |c, lib| {
            let r = c.query_row(
                "INSERT INTO screenshots (user_id, game_id, game_title, caption, file, width, height, kid_safe, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING *",
                params![user_id, stored_game, title, caption, file, width, height, kid_safe, now()],
                from_row,
            )?;
            let v = Viewer {
                id: Some(user_id),
                admin: false,
                kid: user.kid_mode,
            };
            Ok(view(c, lib, &r, &v)?)
        })
        .await
}

fn react(c: &Connection, lib: &Library, id: i64, v: &Viewer, emoji: &str) -> Result<Screenshot, AppError> {
    let r = row(c, id)?.filter(|r| visible(r, v));
    let (Some(r), Some(me)) = (r, v.id) else {
        return Err(AppError::BadRequest("No such screenshot".into()));
    };
    if !SCREENSHOT_REACTIONS.contains(&emoji) {
        return Err(AppError::BadRequest(format!(
            "React with {}",
            SCREENSHOT_REACTIONS.join(" ")
        )));
    }
    let had = c.execute(
        "DELETE FROM screenshot_reactions WHERE screenshot_id = ? AND user_id = ? AND emoji = ?",
        params![id, me, emoji],
    )?;
    if had == 0 {
        c.execute(
            "INSERT INTO screenshot_reactions (screenshot_id, user_id, emoji) VALUES (?, ?, ?)",
            params![id, me, emoji],
        )?;
    }
    Ok(view(c, lib, &r, v)?)
}

// ---- Routes ---------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/screenshots",
            post(upload)
                .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
                .get(get_list),
        )
        .route("/api/screenshots/{id}/image", get(image))
        .route("/api/screenshots/{id}/react", post(post_react))
        .route("/api/screenshots/{id}", axum::routing::delete(remove))
}

/// `Number(x)` of a path or query value, as a whole id (NaN and fractions match nothing).
fn id_of(s: &str) -> i64 {
    js_number(&Value::String(s.into()))
        .filter(|n| n.fract() == 0.0)
        .map_or(-1, |n| n as i64)
}

async fn upload(
    State(state): State<AppState>,
    Person(me): Person,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Screenshot>, AppError> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let shot = add(&state, me.id, &ct, body, q).await?;
    state.tell_pages("screenshots", false);
    Ok(Json(shot))
}

async fn get_list(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Vec<Screenshot>>, AppError> {
    // `Number(x) || undefined`: missing, zero and NaN all mean "not given".
    let num = |k: &str| {
        q.get(k)
            .and_then(|s| js_number(&Value::String(s.clone())))
            .filter(|n| *n != 0.0)
    };
    let opts = ListOpts {
        before: num("before"),
        limit: num("limit"),
        user_id: num("userId"),
        game_id: q.get("gameId").cloned(),
    };
    let v = viewer(&p);
    state
        .with_db(move |c, lib| Ok(list(c, lib, &v, &opts)?))
        .await
        .map(Json)
}

pub(crate) fn viewer(p: &Principal) -> Viewer {
    Viewer {
        id: p.user.as_ref().map(|u| u.id),
        admin: p.is_admin(),
        kid: p.kid_mode,
    }
}

async fn image(State(state): State<AppState>, p: Principal, Path(id): Path<String>) -> Result<Response, AppError> {
    let v = viewer(&p);
    let file = state
        .with_db(move |c, _| {
            Ok(row(c, id_of(&id))?
                .filter(|r| visible(r, &v))
                .map(|r| base_name(&r.file)))
        })
        .await?
        .ok_or_else(|| AppError::NotFound("No such screenshot".into()))?;
    let path = dir(&state).join(&file);
    let ct = match path.extension().and_then(|e| e.to_str()) {
        Some("jpg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        _ => "application/octet-stream",
    };
    let bytes = tokio::fs::read(&path).await.map_err(|e| AppError::Internal(e.into()))?;
    Ok((
        [
            (header::CONTENT_TYPE, ct),
            (header::CACHE_CONTROL, "private, max-age=604800, immutable"),
        ],
        bytes,
    )
        .into_response())
}

async fn post_react(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
    Body(body): Body,
) -> Result<Json<Screenshot>, AppError> {
    let v = viewer(&p);
    let emoji = js_string(body.get("emoji"));
    let shot = state
        .with_db(move |c, lib| react(c, lib, id_of(&id), &v, &emoji))
        .await?;
    state.tell_pages("screenshots", false);
    Ok(Json(shot))
}

async fn remove(State(state): State<AppState>, p: Principal, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    let v = viewer(&p);
    let gone = state
        .with_db(move |c, _| {
            let Some(r) = row(c, id_of(&id))?.filter(|r| v.admin || v.id == Some(r.user_id)) else {
                return Ok(None);
            };
            c.execute("DELETE FROM screenshots WHERE id = ?", [r.id])?;
            Ok(Some(base_name(&r.file)))
        })
        .await?
        .ok_or_else(|| AppError::NotFound("No such screenshot".into()))?;
    let _ = tokio::fs::remove_file(dir(&state).join(gone)).await;
    state.tell_pages("screenshots", false);
    Ok(Json(json!({ "ok": true })))
}
