//! People: my account, tokens and game tracking, and the admin's user list. Port of
//! packages/server/src/routes/users.ts. Not ported yet: the desktop browser policy
//! (`/api/me/browser`, `/api/users/{id}/browser`), merging profiles and the Yamtrack export.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
    routing::{get, patch, post},
};
use lootden_shared::raccoon::{locked_part, parse_raccoon_seed};
use lootden_shared::{ApiTokenInfo, Role, SsoLinkStatus, User, UserGameState};
use serde_json::{Value, json};

use crate::auth::{self, Principal, SESSION_COOKIE};
use crate::http::{Admin, AppError, Body, Client, Person};
use crate::users::{self, ActivityEvent, NewUser, UserPatch, UserRecord};
use crate::{AppState, avatars};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/avatars/{seed}", get(avatar))
        .route("/api/me", get(me).patch(patch_me))
        .route("/api/me/password", post(change_password))
        .route("/api/me/sso", get(sso).delete(sso_unlink))
        .route("/api/me/sso/header", post(sso_link_header))
        .route("/api/me/tokens", get(tokens).post(new_token))
        .route("/api/me/tokens/{id}", axum::routing::delete(revoke_token))
        .route("/api/me/activity", post(activity))
        .route("/api/me/games", get(my_games))
        .route("/api/users", get(list_users).post(create_user))
        .route("/api/users/{id}", patch(update_user).delete(delete_user))
}

async fn avatar(Path(seed): Path<String>) -> Response {
    let seed: String = seed.strip_suffix(".svg").unwrap_or(&seed).chars().take(64).collect();
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        avatars::avatar_svg(&seed),
    )
        .into_response()
}

// ---- Me ---------------------------------------------------------------------------------

async fn me(p: Principal) -> Json<Value> {
    Json(json!({ "user": p.user.as_ref().map(UserRecord::public), "role": p.role, "via": p.via }))
}

async fn patch_me(State(state): State<AppState>, Person(me): Person, body: Body) -> Result<Json<User>, AppError> {
    let avatar = match body.str("avatar") {
        Some("random") => Some(avatars::random_seed()),
        Some(a) => Some(
            a.chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .take(64)
                .collect::<String>(),
        ),
        None => None,
    }
    .filter(|a| !a.is_empty());
    // Built raccoons: parts past the starter set unlock with levels.
    if let Some(a) = &avatar {
        let built = parse_raccoon_seed(a);
        if a.starts_with("b-") && built.is_none() {
            return Err(AppError::BadRequest("That raccoon has parts that don't exist".into()));
        }
        if let Some(b) = built {
            let id = me.id;
            let level = state
                .with_db(move |c, lib| Ok(crate::family::level(c, lib, id)?.level))
                .await?;
            if let Some((name, level)) = locked_part(&b, u32::try_from(level).unwrap_or(1)) {
                return Err(AppError::status(403, format!("The {name} unlocks at level {level}")));
            }
        }
    }
    let patch = UserPatch {
        display_name: body.str("displayName").map(String::from),
        avatar,
        ..Default::default()
    };
    let id = me.id;
    let user = state
        .with_db(move |c, _| users::update(c, id, &patch)?.ok_or_else(no_such_user))
        .await?;
    Ok(Json(user.public()))
}

fn no_such_user() -> AppError {
    AppError::NotFound("No such user".into())
}

async fn change_password(
    State(state): State<AppState>,
    Person(me): Person,
    client: Client,
    body: Body,
) -> Result<Json<Value>, AppError> {
    if let Some(hash) = me.password_hash.clone() {
        let current = body.text("currentPassword");
        if !state.cpu(move || auth::verify_password(&current, Some(&hash))).await? {
            return Err(AppError::status(403, "Current password is wrong"));
        }
    }
    let new = body.text("newPassword");
    users::check_password(Some(&new)).map_err(AppError::BadRequest)?;
    let hash = state.cpu(move || auth::hash_password(&new)).await?;
    let keep = client.cookie(SESSION_COOKIE);
    let id = me.id;
    state
        .with_db(move |c, _| {
            let patch = UserPatch {
                password_hash: Some(Some(hash)),
                ..Default::default()
            };
            users::update(c, id, &patch)?;
            // Other browsers signed in with the old password are signed out; this one stays.
            auth::end_user_sessions(c, id, keep.as_deref())?;
            Ok(())
        })
        .await?;
    Ok(Json(json!({ "ok": true })))
}

// ---- TinyAuth link ------------------------------------------------------------------------

fn sso_status(
    state: &AppState,
    conn: &rusqlite::Connection,
    me: &UserRecord,
    seen: Option<String>,
) -> Result<SsoLinkStatus, AppError> {
    let holder = match &seen {
        Some(s) => users::by_sso_username(conn, s)?,
        None => None,
    };
    let name = &state.settings.get().oidc.name;
    Ok(SsoLinkStatus {
        username: me.sso_username.clone(),
        oidc: me.oidc_subject.is_some(),
        oidc_enabled: crate::oidc::enabled(&state.settings.get().oidc, &state.settings.get().public_url),
        oidc_name: if name.is_empty() {
            "single sign-on".into()
        } else {
            name.clone()
        },
        header_enabled: !state.config.header_auth.user_header.is_empty(),
        seen_taken: holder.is_some_and(|h| h.id != me.id),
        seen,
    })
}

fn seen_username(state: &AppState, client: &Client) -> Option<String> {
    auth::header_identity(&state.config.header_auth, &client.socket_ip, |n| client.header(n)).map(|i| i.username)
}

async fn sso(
    State(state): State<AppState>,
    Person(me): Person,
    client: Client,
) -> Result<Json<SsoLinkStatus>, AppError> {
    let seen = seen_username(&state, &client);
    let s = state.clone();
    Ok(Json(state.with_db(move |c, _| sso_status(&s, c, &me, seen)).await?))
}

/// Links the TinyAuth username this browser is signed in with (sent by the forward-auth proxy).
async fn sso_link_header(
    State(state): State<AppState>,
    Person(me): Person,
    client: Client,
) -> Result<Json<SsoLinkStatus>, AppError> {
    let Some(seen) = seen_username(&state, &client) else {
        return Err(AppError::BadRequest(
            "Open LootDen through TinyAuth first, so it can see which TinyAuth account you're signed in with".into(),
        ));
    };
    let s = state.clone();
    Ok(Json(
        state
            .with_db(move |c, _| {
                if let Some(holder) = users::by_sso_username(c, &seen)?
                    && holder.id != me.id
                {
                    return Err(AppError::status(
                        409,
                        format!(
                            "TinyAuth account {seen} is already linked to {}; an admin can move it",
                            holder.username
                        ),
                    ));
                }
                let patch = UserPatch {
                    sso_username: Some(Some(seen.clone())),
                    ..Default::default()
                };
                let me = users::update(c, me.id, &patch)?.ok_or_else(no_such_user)?;
                sso_status(&s, c, &me, Some(seen))
            })
            .await?,
    ))
}

async fn sso_unlink(
    State(state): State<AppState>,
    Person(me): Person,
    client: Client,
) -> Result<Json<SsoLinkStatus>, AppError> {
    if me.password_hash.is_none() {
        return Err(AppError::status(
            409,
            "Set a password first, or you won't be able to sign in once TinyAuth is unlinked",
        ));
    }
    let seen = seen_username(&state, &client);
    let s = state.clone();
    Ok(Json(
        state
            .with_db(move |c, _| {
                let patch = UserPatch {
                    sso_username: Some(None),
                    oidc_subject: Some(None),
                    ..Default::default()
                };
                let me = users::update(c, me.id, &patch)?.ok_or_else(no_such_user)?;
                sso_status(&s, c, &me, seen)
            })
            .await?,
    ))
}

// ---- Tokens and tracking --------------------------------------------------------------------

async fn tokens(State(state): State<AppState>, Person(me): Person) -> Result<Json<Vec<ApiTokenInfo>>, AppError> {
    Ok(Json(
        state.with_db(move |c, _| Ok(users::list_tokens(c, me.id)?)).await?,
    ))
}

async fn new_token(
    State(state): State<AppState>,
    Person(me): Person,
    body: Body,
) -> Result<Json<auth::NewToken>, AppError> {
    let name = body.str("name").unwrap_or("token").to_string();
    Ok(Json(
        state
            .with_db(move |c, _| Ok(auth::create_api_token(c, me.id, &name)?))
            .await?,
    ))
}

async fn revoke_token(
    State(state): State<AppState>,
    Person(me): Person,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let id: i64 = id.parse().unwrap_or(-1);
    let gone = state
        .with_db(move |c, _| Ok(auth::revoke_api_token(c, me.id, id)?))
        .await?;
    if !gone {
        return Err(AppError::NotFound("No such token".into()));
    }
    Ok(Json(json!({ "ok": true })))
}

/// Installs, uninstalls and playtime reported by clients.
async fn activity(State(state): State<AppState>, Person(me): Person, body: Body) -> Result<Json<Value>, AppError> {
    let game_id = body.str("gameId").unwrap_or_default().to_string();
    let device: String = body.str("device").unwrap_or_default().chars().take(100).collect();
    let event = body.str("event").and_then(ActivityEvent::parse);
    let (false, false, Some(event)) = (game_id.is_empty(), device.is_empty(), event) else {
        return Err(AppError::BadRequest(
            "gameId, device and event (installed, uninstalled, played) are required".into(),
        ));
    };
    let path = body.str("installPath").map(String::from);
    let seconds = body.get("seconds").and_then(Value::as_f64).unwrap_or(0.0);
    let ended_at = body.str("endedAt").map(String::from);
    let moved = event == ActivityEvent::Installed && body.get("moved").and_then(Value::as_bool) == Some(true);
    let (g, d) = (game_id.clone(), device.clone());
    let installed = state
        .with_db(move |c, lib| {
            if moved {
                users::record_move(c, me.id, &g, &d, path.as_deref())?;
                return Ok(None);
            }
            users::record_activity(c, me.id, &g, &d, event, path.as_deref(), seconds)?;
            if event == ActivityEvent::Played {
                crate::family::record_session(c, me.id, &g, &d, seconds, ended_at.as_deref())?;
            }
            Ok(if event == ActivityEvent::Installed {
                lib.get(c, &g)?.map(|x| x.summary)
            } else {
                None
            })
        })
        .await?;
    if let Some(game) = installed {
        let s = state.clone();
        let by = format!("By {}", me.display_name);
        tokio::spawn(async move {
            s.notify(
                "installed",
                &format!("{} was installed on {device}", game.title),
                Some(&by),
                Some(&format!("/games/{}", game.id)),
                Default::default(),
            )
            .await;
        });
    }
    Ok(Json(json!({ "ok": true })))
}

async fn my_games(State(state): State<AppState>, Person(me): Person) -> Result<Json<Vec<UserGameState>>, AppError> {
    Ok(Json(
        state.with_db(move |c, _| Ok(users::game_states(c, me.id)?)).await?,
    ))
}

// ---- Admin: users ------------------------------------------------------------------------

async fn list_users(State(state): State<AppState>, _: Admin) -> Result<Json<Vec<Value>>, AppError> {
    let list = state.with_db(|c, _| Ok(users::list(c)?)).await?;
    // The sign-in subject lets linked apps (Dendrop) match accounts that share a TinyAuth/OIDC sign-in.
    Ok(Json(
        list.iter()
            .map(|u| {
                let mut v = serde_json::to_value(u.public()).unwrap_or(Value::Null);
                v["oidcSubject"] = json!(u.oidc_subject);
                v
            })
            .collect(),
    ))
}

fn role_field(body: &Body) -> Result<Option<Role>, AppError> {
    match body.get("role") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .and_then(Role::parse)
            .map(Some)
            .ok_or_else(|| AppError::BadRequest("role is admin or user".into())),
    }
}

async fn create_user(State(state): State<AppState>, _: Admin, body: Body) -> Result<Json<User>, AppError> {
    let new = NewUser {
        username: body.text("username"),
        display_name: body.str("displayName").map(String::from),
        email: body.str("email").filter(|e| !e.is_empty()).map(String::from),
        role: role_field(&body)?,
        kid_mode: body.truthy("kidMode"),
        ..Default::default()
    };
    let password = body.str("password").map(String::from);
    Ok(Json(state.create_user(new, password, false).await?.public()))
}

async fn update_user(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    body: Body,
) -> Result<Json<User>, AppError> {
    let id: i64 = id.parse().map_err(|_| no_such_user())?;
    let user = state
        .with_db(move |c, _| users::by_id(c, id)?.ok_or_else(no_such_user))
        .await?;
    let role = role_field(&body)?;
    // A password to set (hashed off the database lock), null to remove it, or absent.
    let password: Option<Option<String>> = match body.get("password") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => {
            let p = v.as_str().map(String::from).unwrap_or_else(|| v.to_string());
            users::check_password(Some(&p)).map_err(AppError::BadRequest)?;
            Some(Some(state.cpu(move || auth::hash_password(&p)).await?))
        }
    };
    let sso_given = body.get("ssoUsername").cloned();
    let patch = UserPatch {
        display_name: body.str("displayName").map(String::from),
        email: match body.get("email") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(v) => Some(v.as_str().map(String::from)),
        },
        role,
        kid_mode: body.get("kidMode").map(|_| body.truthy("kidMode")),
        avatar: match body.str("avatar") {
            Some("random") => Some(avatars::random_seed()),
            other => other.map(String::from),
        },
        password_hash: password.clone(),
        ..Default::default()
    };
    let changed_password = password.is_some();
    let updated = state
        .with_db(move |c, _| {
            if user.role == Role::Admin && role == Some(Role::User) && users::admin_count(c)? == 1 {
                return Err(AppError::status(409, "Keep at least one admin"));
            }
            let mut patch = patch;
            // Linking to a TinyAuth username: one account per TinyAuth user. A different (or no)
            // username drops the old provider link too, so the previous account can't still sign in.
            if let Some(given) = sso_given {
                let name = given.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                if let Some(n) = &name
                    && (n.chars().count() > 128 || n.chars().any(char::is_whitespace))
                {
                    return Err(AppError::BadRequest("TinyAuth usernames have no spaces".into()));
                }
                if let Some(n) = &name
                    && let Some(holder) = users::by_sso_username(c, n)?
                    && holder.id != id
                {
                    return Err(AppError::status(
                        409,
                        format!("TinyAuth account {n} is already linked to {}", holder.username),
                    ));
                }
                let same =
                    name.as_deref().map(str::to_lowercase) == user.sso_username.as_deref().map(str::to_lowercase);
                if !same || name.is_none() {
                    patch.sso_username = Some(name);
                    patch.oidc_subject = Some(None);
                }
            }
            let updated = users::update(c, id, &patch)?.ok_or_else(no_such_user)?;
            if changed_password {
                auth::end_user_sessions(c, id, None)?;
            }
            Ok(updated)
        })
        .await?;
    Ok(Json(updated.public()))
}

async fn delete_user(
    State(state): State<AppState>,
    Admin(p): Admin,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let id: i64 = id.parse().map_err(|_| no_such_user())?;
    state
        .with_db(move |c, _| {
            let user = users::by_id(c, id)?.ok_or_else(no_such_user)?;
            if p.user.as_ref().is_some_and(|u| u.id == id) {
                return Err(AppError::status(409, "You cannot delete your own account"));
            }
            if user.role == Role::Admin && users::admin_count(c)? == 1 {
                return Err(AppError::status(409, "Keep at least one admin"));
            }
            users::delete(c, id)?;
            Ok(())
        })
        .await?;
    Ok(Json(json!({ "ok": true })))
}
