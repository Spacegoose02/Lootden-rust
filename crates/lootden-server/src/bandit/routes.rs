//! Bandit's routes: admin settings, who may use him, and the chat itself (TS `routes/helper.ts`).

use std::convert::Infallible;

use axum::{
    Json, Router,
    body::{Body as HttpBody, Bytes},
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures_util::StreamExt;
use lootden_shared::helper::{HELPER_NAME, HelperAccess, HelperSettingsView, HelperStatus, HelperUsageReport};
use serde_json::{Value, json};

use super::actions::{clean_action, clean_library_search, house_context, run_action, search_library};
use super::{AiError, HelperGameContext, HelperPiece};
use crate::AppState;
use crate::auth::Principal;
use crate::http::{Admin, AppError, Body, Person};
use crate::library::Library;
use crate::users::{self, UserRecord};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/helper/settings", get(get_settings).put(put_settings))
        .route("/api/helper/usage", get(get_usage))
        .route("/api/users/{id}/helper", get(get_access).put(put_access))
        .route("/api/me/helper", get(get_me).put(put_me))
        .route("/api/helper/chat", post(chat))
        .route("/api/helper/action", post(action))
}

fn env_key(state: &AppState) -> String {
    state.bandit.env_key().to_string()
}

// ---- Admin -----------------------------------------------------------------------------------

async fn get_settings(State(state): State<AppState>, _: Admin) -> Result<Json<HelperSettingsView>, AppError> {
    let (vault, key) = (state.vault.clone(), env_key(&state));
    state
        .with_db(move |c, _| Ok(super::view(c, &vault, &key)?))
        .await
        .map(Json)
}

async fn put_settings(
    State(state): State<AppState>,
    _: Admin,
    Body(b): Body,
) -> Result<Json<HelperSettingsView>, AppError> {
    let (vault, key) = (state.vault.clone(), env_key(&state));
    state
        .with_db(move |c, _| super::save(c, &vault, &key, &b))
        .await
        .map(Json)
}

/// This month's spend against the budget, per person and per day.
async fn get_usage(State(state): State<AppState>, _: Admin) -> Result<Json<HelperUsageReport>, AppError> {
    state
        .with_db(|c, _| Ok(super::usage(c, &users::list(c)?)?))
        .await
        .map(Json)
}

fn person(c: &rusqlite::Connection, id: &str) -> Result<UserRecord, AppError> {
    // JS Number("12") as the TS route reads it; anything else finds nobody.
    let id = id.trim().parse::<i64>().unwrap_or(-1);
    users::by_id(c, id)?.ok_or_else(|| AppError::NotFound("No such user".into()))
}

/// A parent's switch for one person (allowed: null goes back to the default, on for grown-ups
/// and off for kids) and their own daily message limit (null: the server's).
async fn get_access(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
) -> Result<Json<HelperAccess>, AppError> {
    state
        .with_db(move |c, _| Ok(super::access(c, &person(c, &id)?)?))
        .await
        .map(Json)
}

async fn put_access(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    Body(b): Body,
) -> Result<Json<HelperAccess>, AppError> {
    let allowed = match b.get("allowed") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::Bool(v)) => Some(Some(*v)),
        Some(_) => return Err(AppError::BadRequest("allowed is true, false or null".into())),
    };
    state
        .with_db(move |c, _| {
            let user = person(c, &id)?;
            super::set_access(c, &user, allowed, b.get("dailyLimit"))
        })
        .await
        .map(Json)
}

// ---- Me --------------------------------------------------------------------------------------

async fn get_me(State(state): State<AppState>, Person(me): Person) -> Result<Json<HelperStatus>, AppError> {
    let (vault, key) = (state.vault.clone(), env_key(&state));
    state
        .with_db(move |c, _| Ok(super::status(c, &vault, &key, &me)?))
        .await
        .map(Json)
}

async fn put_me(
    State(state): State<AppState>,
    Person(me): Person,
    Body(b): Body,
) -> Result<Json<HelperStatus>, AppError> {
    let Some(enabled) = b.get("enabled").and_then(Value::as_bool) else {
        return Err(AppError::BadRequest("enabled is true or false".into()));
    };
    let (vault, key) = (state.vault.clone(), env_key(&state));
    state
        .with_db(move |c, _| Ok(super::set_enabled(c, &vault, &key, &me, enabled)?))
        .await
        .map(Json)
}

const STORE_NAMES: [(&str, &str); 7] = [
    ("steam", "Steam"),
    ("gog", "GOG"),
    ("epic", "Epic Games"),
    ("xbox", "Xbox"),
    ("itch", "itch.io"),
    ("ubisoft", "Ubisoft Connect"),
    ("ea", "EA app"),
];

/// What the person is looking at. Kid profiles can't bring up games they couldn't open.
fn game_context(
    c: &rusqlite::Connection,
    lib: &Library,
    kid: bool,
    r: Option<&Value>,
) -> Result<Option<HelperGameContext>, AppError> {
    let Some(r) = r.filter(|r| r.is_object()) else {
        return Ok(None);
    };
    if let Some(id) = r.get("gameId") {
        let Some(id) = id.as_str() else { return Ok(None) };
        return Ok(lib
            .get(c, id)?
            .filter(|g| !kid || g.summary.kid_safe == Some(true))
            .map(|g| HelperGameContext::from_game(&g)));
    }
    let Some(store) = r.get("store").filter(|s| s.is_object()) else {
        return Ok(None);
    };
    let Some(title) = store
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
    else {
        return Ok(None);
    };
    let slice = lootden_shared::organize::slice_utf16;
    let addon = store.get("addon").and_then(Value::as_str).map(|a| slice(a, 30));
    let id = store.get("id").and_then(Value::as_str).unwrap_or("");
    let steam_id =
        addon.as_deref() == Some("steam") && (1..=10).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit());
    Ok(Some(HelperGameContext {
        title: slice(title, 120),
        store: addon.as_deref().filter(|a| !a.is_empty()).map(|a| {
            STORE_NAMES
                .iter()
                .find(|(k, _)| *k == a)
                .map(|(_, v)| v.to_string())
                .unwrap_or_else(|| {
                    a.chars()
                        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | ' ' | '.' | '-'))
                        .collect()
                })
        }),
        // Steam store games' ids are Steam app ids, so Bandit can read the store page.
        links: if steam_id {
            vec![format!("https://store.steampowered.com/app/{id}/")]
        } else {
            Vec::new()
        },
        ..Default::default()
    }))
}

impl AppState {
    /// The search_library tool for one person: kid profiles only find kid-safe games.
    pub fn library_search_for(&self, user: UserRecord) -> super::LibrarySearchFn {
        let state = self.clone();
        std::sync::Arc::new(move |input: Value| {
            let (state, user) = (state.clone(), user.clone());
            Box::pin(async move {
                let search = clean_library_search(&input)?;
                state
                    .with_db(move |c, lib| Ok(search_library(c, lib, &user, &search)?))
                    .await
                    .map_err(|e| e.message())
            })
        })
    }

    /// Bandit's answer to one chat, as text pieces (the first already waited for, so a bad key or
    /// a busy provider is an error and not half an answer). What the answer used is added to the
    /// person's tally when it finishes.
    pub async fn bandit_answer(
        &self,
        user: UserRecord,
        history: Option<Value>,
        game: Option<Value>,
        kid_safe: bool,
        with_house: bool,
    ) -> Result<tokio::sync::mpsc::Receiver<Result<String, AiError>>, AppError> {
        let (vault, key, presence) = (self.vault.clone(), env_key(self), self.presence.clone());
        let me = user.clone();
        let prompt = self
            .with_db(move |c, lib| {
                let game = game_context(c, lib, me.kid_mode, game.as_ref())?;
                let house = if with_house {
                    Some(house_context(c, lib, &presence, &me)?)
                } else {
                    None
                };
                super::prepare(
                    c,
                    &vault,
                    &key,
                    &me,
                    history.as_ref(),
                    game.as_ref(),
                    kid_safe,
                    house.as_deref(),
                )
            })
            .await?;
        let mut prompt = prompt;
        if with_house {
            prompt.library = Some(self.library_search_for(user.clone()));
        }
        let mut pieces = self.bandit.ai().answer(prompt);
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<String, AiError>>(64);
        let state = self.clone();
        let user_id = user.id;
        tokio::spawn(async move {
            while let Some(piece) = pieces.next().await {
                match piece {
                    Ok(HelperPiece::Text(t)) => {
                        // Nobody listening: the person went away, so stop asking.
                        if tx.send(Ok(t)).await.is_err() {
                            return;
                        }
                    }
                    Ok(HelperPiece::Usage { model, usage }) => {
                        let r = state
                            .with_db(move |c, _| Ok(super::record(c, user_id, &model, &usage)?))
                            .await;
                        if let Err(e) = r {
                            tracing::warn!(err = %e.message(), "Couldn't record Bandit's usage");
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e)).await;
                        return;
                    }
                }
            }
        });
        Ok(rx)
    }

    /// Bandit answering in the family chat's channel, as a profile (TS `askHelper`).
    pub async fn bandit_in_chat(&self, as_user: i64, kid_safe: bool, question: String) -> String {
        let user = match self.with_db(move |c, _| Ok(users::by_id(c, as_user)?)).await {
            Ok(Some(u)) => u,
            Ok(None) => return "The profile Bandit answers as is gone; pick another under Settings, Chat".into(),
            Err(e) => return super::error_text(e),
        };
        let user = UserRecord {
            display_name: "the family chat".into(),
            ..user
        };
        let history = json!([{ "role": "user", "content": question }]);
        let mut rx = match self.bandit_answer(user, Some(history), None, kid_safe, false).await {
            Ok(rx) => rx,
            Err(e) => return super::error_text(e),
        };
        let mut text = String::new();
        while let Some(piece) = rx.recv().await {
            match piece {
                Ok(t) => text.push_str(&t),
                Err(e) => return e.message,
            }
        }
        let text = text.trim();
        if text.is_empty() {
            "Hmm, I don't have an answer for that one.".into()
        } else {
            text.to_string()
        }
    }
}

/// Streams Bandit's answer as plain text. Problems before the answer starts are JSON errors.
async fn chat(State(state): State<AppState>, Person(me): Person, Body(b): Body) -> Result<Response, AppError> {
    let user_id = me.id;
    let mut rx = state
        .bandit_answer(me, b.get("messages").cloned(), b.get("game").cloned(), false, true)
        .await?;
    // Wait for the first words, so a bad key or a busy provider is a proper error, not half an answer.
    let first = match rx.recv().await {
        Some(Err(e)) => {
            state.with_db(move |c, _| Ok(super::refund(c, user_id)?)).await?;
            return Err(super::provider_problem(&e));
        }
        Some(Ok(t)) => Some(t),
        None => None,
    };
    let rest = futures_util::stream::unfold((rx, false), |(mut rx, done)| async move {
        if done {
            return None;
        }
        match rx.recv().await? {
            Ok(t) => Some((t, (rx, false))),
            Err(e) => {
                tracing::warn!(err = %e, "Helper answer cut off");
                Some((
                    format!("\n\n({HELPER_NAME} lost the connection. Try asking again.)"),
                    (rx, true),
                ))
            }
        }
    });
    let body = futures_util::stream::iter(first)
        .chain(rest)
        .map(|t| Ok::<_, Infallible>(Bytes::from(t)));
    Ok((
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            // Reverse proxies (nginx) would otherwise hold the answer back until it's finished.
            (header::HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        HttpBody::from_stream(body),
    )
        .into_response())
}

/// Something Bandit offered to do, and the person pressed the button for. Runs as them.
async fn action(
    State(state): State<AppState>,
    p: Principal,
    Person(me): Person,
    Body(b): Body,
) -> Result<Json<Value>, AppError> {
    let (vault, key, presence) = (state.vault.clone(), env_key(&state), state.presence.clone());
    let admin = p.is_admin();
    state
        .with_db(move |c, lib| {
            let st = super::status(c, &vault, &key, &me)?;
            if !st.allowed || !st.enabled {
                return Err(AppError::status(403, format!("{HELPER_NAME} is switched off for you")));
            }
            let done = run_action(c, lib, &presence, &me, admin, clean_action(b.get("action"))?)?;
            Ok(match done.link {
                Some(link) => json!({ "text": done.text, "link": link }),
                None => json!({ "text": done.text }),
            })
        })
        .await
        .map(Json)
}
