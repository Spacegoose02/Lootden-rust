//! Game requests: port of packages/server/src/news/requests.ts and routes/requests.ts.
//! Anyone signed in (kid profiles too) asks for a game; an admin approves it, which puts it on
//! the wanted list and searches for it, or declines it with a reason.

use std::collections::HashMap;

use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::alerts::AlertMeta;
use crate::auth::Principal;
use crate::http::{Admin, AppError, Body, Person};
use crate::library::{GameQuery, Library};
use crate::scanner::now;
use crate::titles::{LibraryMatcher, title_key};
use crate::{AppState, wishlist};

#[derive(Debug, Clone, Serialize)]
pub struct RequestedBy {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameRequest {
    pub id: i64,
    pub title: String,
    pub url: Option<String>,
    pub image: Option<String>,
    pub steam_app_id: Option<i64>,
    pub note: Option<String>,
    /// pending, declined, searching, downloading or ready.
    pub status: String,
    pub requested_by: RequestedBy,
    pub created_at: String,
    pub decided_at: Option<String>,
    pub reason: Option<String>,
    pub library_id: Option<String>,
}

struct Row {
    id: i64,
    user_id: i64,
    title: String,
    url: Option<String>,
    image: Option<String>,
    steam_app_id: Option<i64>,
    note: Option<String>,
    state: String,
    reason: Option<String>,
    wish_id: Option<i64>,
    created_at: String,
    decided_at: Option<String>,
    display_name: Option<String>,
}

/// Text trimmed and cut to `n` UTF-16 units, or None when empty or not text (TS `clip`).
pub fn clip(v: Option<&Value>, n: usize) -> Option<String> {
    v.and_then(Value::as_str)
        .map(|s| lootden_shared::organize::slice_utf16(s.trim(), n))
        .filter(|s| !s.is_empty())
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get("id")?,
        user_id: r.get("user_id")?,
        title: r.get("title")?,
        url: r.get("url")?,
        image: r.get("image")?,
        steam_app_id: r.get("steam_app_id")?,
        note: r.get("note")?,
        state: r.get("state")?,
        reason: r.get("reason")?,
        wish_id: r.get("wish_id")?,
        created_at: r.get("created_at")?,
        decided_at: r.get("decided_at")?,
        display_name: r.get("display_name")?,
    })
}

/// Everyone's requests (None, for admins), else this person's own; open ones first, newest first.
pub fn list(c: &Connection, lib: &Library, user_id: Option<i64>) -> rusqlite::Result<Vec<GameRequest>> {
    let sql = format!(
        "SELECT r.*, u.display_name FROM game_requests r LEFT JOIN users u ON u.id = r.user_id {} ORDER BY r.created_at DESC, r.id DESC",
        if user_id.is_some() { "WHERE r.user_id = ?1" } else { "" }
    );
    let mut stmt = c.prepare(&sql)?;
    let rows: Vec<Row> = match user_id {
        Some(u) => stmt.query_map([u], row)?.collect::<rusqlite::Result<_>>()?,
        None => stmt.query_map([], row)?.collect::<rusqlite::Result<_>>()?,
    };
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let in_library = LibraryMatcher::new(&lib.list(c, &GameQuery::default())?);
    let wishes: HashMap<i64, Option<i64>> = wishlist::list(c, lib)?
        .into_iter()
        .map(|w| (w.id, w.download_id))
        .collect();
    let mut out: Vec<GameRequest> = rows
        .into_iter()
        .map(|r| {
            let library_id = in_library.find(&r.title);
            let download = r.wish_id.and_then(|w| wishes.get(&w).copied().flatten()).and_then(|d| {
                c.query_row("SELECT status FROM downloads WHERE id = ?", [d], |x| {
                    x.get::<_, String>(0)
                })
                .optional()
                .ok()
                .flatten()
            });
            let status = if r.state == "declined" {
                "declined"
            } else if library_id.is_some() {
                "ready"
            } else if r.state == "pending" {
                "pending"
            } else if download.is_some_and(|s| s != "failed" && s != "removed") {
                "downloading"
            } else {
                "searching"
            };
            GameRequest {
                id: r.id,
                title: r.title,
                url: r.url,
                image: r.image,
                steam_app_id: r.steam_app_id,
                note: r.note,
                status: status.into(),
                requested_by: RequestedBy {
                    id: r.user_id,
                    name: r.display_name.unwrap_or_else(|| "Someone".into()),
                },
                created_at: r.created_at,
                decided_at: r.decided_at,
                reason: r.reason,
                library_id,
            }
        })
        .collect();
    let open = |s: &str| match s {
        "pending" => 0,
        "searching" | "downloading" => 1,
        _ => 2,
    };
    out.sort_by_key(|r| open(&r.status));
    Ok(out)
}

pub fn get_one(c: &Connection, lib: &Library, id: i64) -> rusqlite::Result<Option<GameRequest>> {
    Ok(list(c, lib, None)?.into_iter().find(|r| r.id == id))
}

fn raw(c: &Connection, id: i64) -> Result<Row, AppError> {
    c.query_row(
        "SELECT r.*, u.display_name FROM game_requests r LEFT JOIN users u ON u.id = r.user_id WHERE r.id = ?",
        [id],
        row,
    )
    .optional()?
    .ok_or_else(|| AppError::BadRequest("No such request".into()))
}

fn starts_http(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

/// A new request, or this person's open request for the same game; whether it is new.
fn create(c: &Connection, lib: &Library, user_id: i64, b: &Value) -> Result<(GameRequest, bool), AppError> {
    let Some(title) = clip(b.get("title"), 200) else {
        return Err(AppError::BadRequest("Which game?".into()));
    };
    let key = title_key(&title);
    let url = clip(b.get("url"), 500);
    if url.as_deref().is_some_and(|u| !starts_http(u)) {
        return Err(AppError::BadRequest(
            "Links need to start with http:// or https://".into(),
        ));
    }
    let image = clip(b.get("image"), 500).filter(|i| starts_http(i) || i.starts_with('/'));
    let mine = c
        .query_row(
            "SELECT id FROM game_requests WHERE user_id = ? AND title_key = ? AND state != 'declined'",
            params![user_id, key],
            |r| r.get::<_, i64>(0),
        )
        .optional()?;
    if let Some(id) = mine {
        return Ok((get_one(c, lib, id)?.expect("listed"), false));
    }
    let steam = b
        .get("steamAppId")
        .and_then(Value::as_f64)
        .filter(|n| n.fract() == 0.0 && *n > 0.0)
        .map(|n| n as i64);
    let id: i64 = c.query_row(
        "INSERT INTO game_requests (user_id, title, title_key, url, image, steam_app_id, note, state, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, 'pending', ?) RETURNING id",
        params![user_id, title, key, url, image, steam, clip(b.get("note"), 500), now()],
        |r| r.get(0),
    )?;
    Ok((get_one(c, lib, id)?.expect("just made"), true))
}

/// Withdraws a request: its own requester while nobody has decided, or an admin any time.
fn remove(c: &Connection, id: i64, user_id: i64, admin: bool) -> Result<(), AppError> {
    let r = raw(c, id)?;
    if !admin && (r.user_id != user_id || r.state != "pending") {
        return Err(AppError::BadRequest(
            "Only a request still waiting can be withdrawn".into(),
        ));
    }
    c.execute("DELETE FROM game_requests WHERE id = ?", [id])?;
    Ok(())
}

// ---- Routes --------------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/requests", get(list_route).post(create_route))
        .route("/api/requests/{id}/approve", post(approve))
        .route("/api/requests/{id}/decline", post(decline))
        .route("/api/requests/{id}", axum::routing::delete(remove_route))
}

fn num_id(id: &str) -> i64 {
    id.trim().parse().unwrap_or(-1)
}

async fn list_route(State(state): State<AppState>, p: Principal) -> Result<Json<Vec<GameRequest>>, AppError> {
    let who = if p.is_admin() {
        None
    } else {
        Some(
            p.user
                .ok_or_else(|| AppError::BadRequest("The service token has no profile; use a personal account".into()))?
                .id,
        )
    };
    state.with_db(move |c, lib| Ok(list(c, lib, who)?)).await.map(Json)
}

async fn create_route(
    State(state): State<AppState>,
    Person(me): Person,
    Body(b): Body,
) -> Result<Json<GameRequest>, AppError> {
    let (made, new) = state.with_db(move |c, lib| create(c, lib, me.id, &b)).await?;
    let name = if me.display_name.is_empty() {
        me.username.clone()
    } else {
        me.display_name.clone()
    };
    if new && made.status != "ready" {
        state
            .notify(
                "requests",
                &format!("{name} asked for {}", made.title),
                made.note.as_deref(),
                Some("/requests"),
                AlertMeta {
                    request: Some(json!({ "id": made.id, "by": name, "title": made.title, "note": made.note })),
                    ..Default::default()
                },
            )
            .await;
    }
    Ok(Json(made))
}

impl AppState {
    /// Puts the game on the wanted list (searched until it's in the library) and searches now
    /// when Prowlarr is set up.
    pub async fn approve_request(&self, id: i64) -> Result<GameRequest, AppError> {
        let (done, wish) = self
            .with_db(move |c, lib| {
                let r = raw(c, id)?;
                if r.state == "approved" {
                    return Ok((get_one(c, lib, id)?.expect("listed"), None));
                }
                let by = r.display_name.clone().unwrap_or_else(|| "someone".into());
                let input = wishlist::WishInput {
                    title: r.title.clone(),
                    url: r.url.clone(),
                    image: r.image.clone(),
                    steam_app_id: r.steam_app_id,
                    ..Default::default()
                };
                wishlist::upsert(c, &input, &wishlist::WishSource::manual(&format!("Requested by {by}")))?;
                let wish = wishlist::restore(c, lib, &r.title)?;
                if let Some(w) = &wish {
                    wishlist::set_monitored(c, w.id, true)?;
                }
                c.execute(
                    "UPDATE game_requests SET state = 'approved', reason = NULL, wish_id = ?, decided_at = ? WHERE id = ?",
                    params![wish.as_ref().map(|w| w.id), now(), id],
                )?;
                Ok((get_one(c, lib, id)?.expect("listed"), Some(wish.map(|w| w.id))))
            })
            .await?;
        let Some(wish) = wish else { return Ok(done) };
        if let Some(w) = wish
            && self.prowlarr_configured().await
        {
            let s = self.clone();
            tokio::spawn(async move {
                let _ = s.wanted_search(w).await;
            });
        }
        self.request_decided(&done);
        Ok(done)
    }

    /// A request was approved or declined: the person who asked hears back on their phone.
    fn request_decided(&self, r: &GameRequest) {
        let declined = r.status == "declined";
        self.push_later(
            r.requested_by.id,
            crate::push::PushMessage {
                title: if declined {
                    format!("Not this time: {}", r.title)
                } else {
                    format!("{} was approved", r.title)
                },
                body: if declined {
                    r.reason.clone()
                } else {
                    Some("It's on the wanted list now.".into())
                },
                link: Some("/requests".into()),
                tag: Some(format!("request-{}", r.id)),
            },
        );
    }
}

async fn approve(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
) -> Result<Json<GameRequest>, AppError> {
    state.approve_request(num_id(&id)).await.map(Json)
}

impl AppState {
    /// Declines a request, with an optional reason (from the Requests page or a chat button).
    pub async fn decline_request(&self, id: i64, reason: Option<Value>) -> Result<GameRequest, AppError> {
        let done = self
            .with_db(move |c, lib| {
                raw(c, id)?;
                c.execute(
                    "UPDATE game_requests SET state = 'declined', reason = ?, decided_at = ? WHERE id = ?",
                    params![clip(reason.as_ref(), 300), now(), id],
                )?;
                Ok(get_one(c, lib, id)?.expect("listed"))
            })
            .await?;
        self.request_decided(&done);
        Ok(done)
    }
}

async fn decline(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    Body(b): Body,
) -> Result<Json<GameRequest>, AppError> {
    state
        .decline_request(num_id(&id), b.get("reason").cloned())
        .await
        .map(Json)
}

async fn remove_route(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let admin = p.is_admin();
    let user = p.user.map_or(0, |u| u.id);
    state.with_db(move |c, _| remove(c, num_id(&id), user, admin)).await?;
    Ok(Json(json!({ "ok": true })))
}
