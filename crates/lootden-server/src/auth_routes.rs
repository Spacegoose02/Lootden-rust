//! Sign-in routes: port of packages/server/src/routes/auth.ts (OIDC is in `oidc.rs`).

use axum::{
    Json, Router,
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use lootden_shared::{AuthProviders, OidcProvider, Role};
use serde_json::{Value, json};

use crate::auth::{self, SESSION_COOKIE};
use crate::http::{Admin, AppError, Body, Client, Person, clear_session_cookie, session_cookie};
use crate::users::{self, NewUser, UserRecord};
use crate::{AppState, mfa};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/providers", get(providers))
        .route("/api/auth/setup", post(setup))
        .route("/api/auth/login", post(login))
        .route("/api/auth/login/mfa", post(login_mfa))
        .route("/api/me/security", get(security))
        .route("/api/me/security/totp", post(totp_begin))
        .route("/api/me/security/totp/confirm", post(totp_confirm))
        .route("/api/me/security/totp/off", post(totp_off))
        .route("/api/me/security/recovery", post(recovery))
        .route("/api/auth/passkey/options", post(passkey_options))
        .route("/api/auth/passkey", post(passkey_sign_in))
        .route("/api/me/security/passkeys/options", post(passkey_registration_options))
        .route("/api/me/security/passkeys", post(add_passkey))
        .route("/api/me/security/passkeys/{id}", delete(remove_passkey))
        .route("/api/users/{id}/mfa", delete(reset_mfa))
        .route("/api/auth/pair", post(pair))
        .route("/api/auth/pair/redeem", post(pair_redeem))
        .route("/api/auth/logout", post(logout))
}

/// Answers `body` with a new session cookie for `user`.
async fn with_session(state: &AppState, client: &Client, user_id: i64, body: Value) -> Result<Response, AppError> {
    let agent = client.user_agent();
    let token = state
        .with_db(move |c, _| Ok(auth::create_session(c, user_id, agent.as_deref())?))
        .await?;
    let secure = state.settings.get().secure_cookies();
    Ok(([(header::SET_COOKIE, session_cookie(&token, secure))], Json(body)).into_response())
}

/// `{ user }`, as most sign-in answers are.
fn user_body(u: &UserRecord) -> Value {
    json!({ "user": u.public() })
}

async fn providers(State(state): State<AppState>) -> Result<Json<AuthProviders>, AppError> {
    let count = state.with_db(|c, _| Ok(users::count(c)?)).await?;
    let live = state.settings.get();
    Ok(Json(AuthProviders {
        local: true,
        oidc: OidcProvider {
            enabled: crate::oidc::enabled(&live.oidc, &live.public_url),
            name: live.oidc.name.clone(),
            app_handoff: Some(true),
        },
        header: !state.config.header_auth.user_header.is_empty(),
        setup_required: count == 0,
        pairing: Some(true),
    }))
}

/// Creates the first admin. Only works while there are no accounts.
async fn setup(State(state): State<AppState>, client: Client, body: Body) -> Result<Response, AppError> {
    let taken = || AppError::status(409, "Setup is already done");
    if state.with_db(|c, _| Ok(users::count(c)?)).await? > 0 {
        return Err(taken());
    }
    let password = body.text("password");
    if password.is_empty() {
        return Err(AppError::BadRequest("A password is required".into()));
    }
    let new = NewUser {
        username: body.text("username"),
        display_name: body.str("displayName").map(String::from),
        role: Some(Role::Admin),
        ..Default::default()
    };
    let user = state.create_user(new, Some(password), true).await?;
    let body = serde_json::to_value(user.public()).map_err(anyhow::Error::from)?;
    with_session(&state, &client, user.id, body).await
}

/// Password login. Browsers get a session cookie; clients pass `{client: true, device}` and get
/// a personal API token back instead.
async fn login(State(state): State<AppState>, client: Client, body: Body) -> Result<Response, AppError> {
    let username = body.text("username");
    let password = body.text("password");
    let code = body.text("code");
    let is_client = body.truthy("client");
    let key = format!("{}|{}", client.ip, username.to_lowercase());
    if !state.failures.attempt(&key) {
        return Err(AppError::status(429, "Too many failed attempts; wait 15 minutes"));
    }
    let name = username.clone();
    let user = state.with_db(move |c, _| Ok(users::by_username(c, &name)?)).await?;
    // Unknown names take as long as wrong passwords, so timing doesn't reveal which accounts exist.
    let hash = user
        .as_ref()
        .and_then(|u| u.password_hash.clone())
        .unwrap_or_else(auth::dummy_hash);
    let ok = state.cpu(move || auth::verify_password(&password, Some(&hash))).await?;
    let user = match user {
        Some(u) if ok => u,
        _ => return Err(AppError::status(401, "Wrong username or password")),
    };
    let id = user.id;
    if let Some(second) = state.with_db(move |c, _| Ok(mfa::required(c, id)?)).await? {
        if !code.is_empty() {
            let vault = state.vault.clone();
            let good = state
                .with_db(move |c, _| Ok(mfa::check_code(c, &vault, id, &code)?))
                .await?;
            if !good {
                return Err(AppError::status(401, "That code isn't right"));
            }
        } else if is_client {
            return Err(AppError::status(
                401,
                "This account uses two-step sign-in; add the 6-digit code from your authenticator app (--code)",
            ));
        } else {
            state.failures.clear(&key);
            let ticket = state.tickets.issue(id);
            return Ok(
                Json(json!({ "mfa": { "ticket": ticket, "totp": second.totp, "passkey": second.passkey } }))
                    .into_response(),
            );
        }
    }
    state.failures.clear(&key);
    if is_client {
        let device = device_name(&body);
        let t = state
            .with_db(move |c, _| Ok(auth::create_device_token(c, id, device.as_deref())?))
            .await?;
        return Ok(Json(json!({ "token": t.token, "user": user.public() })).into_response());
    }
    with_session(&state, &client, id, user_body(&user)).await
}

async fn login_mfa(State(state): State<AppState>, client: Client, body: Body) -> Result<Response, AppError> {
    let ticket = body.text("ticket");
    let code = body.text("code");
    let Some(user_id) = state.tickets.user(&ticket) else {
        return Err(AppError::status(401, "Sign-in timed out; enter your password again"));
    };
    let key = format!("{}|mfa|{user_id}", client.ip);
    if !state.failures.attempt(&key) {
        return Err(AppError::status(429, "Too many wrong codes; wait 15 minutes"));
    }
    let vault = state.vault.clone();
    let user = state
        .with_db(move |c, _| {
            let user = users::by_id(c, user_id)?;
            Ok(match user {
                Some(u) if mfa::check_code(c, &vault, user_id, &code)? => Some(u),
                _ => None,
            })
        })
        .await?
        .ok_or_else(|| AppError::status(401, "That code isn't right"))?;
    state.failures.clear(&key);
    state.tickets.end(&ticket);
    with_session(&state, &client, user.id, user_body(&user)).await
}

// ---- My sign-in security (Profile) -------------------------------------------------------

async fn security(State(state): State<AppState>, Person(me): Person) -> Result<Json<mfa::MfaStatus>, AppError> {
    Ok(Json(state.with_db(move |c, _| Ok(mfa::status(c, me.id)?)).await?))
}

async fn totp_begin(State(state): State<AppState>, Person(me): Person) -> Result<Json<mfa::TotpStart>, AppError> {
    let vault = state.vault.clone();
    Ok(Json(
        state
            .with_db(move |c, _| Ok(mfa::begin_totp(c, &vault, me.id, &me.username)?))
            .await?,
    ))
}

async fn totp_confirm(State(state): State<AppState>, Person(me): Person, body: Body) -> Result<Json<Value>, AppError> {
    let code = body.text("code");
    let vault = state.vault.clone();
    let codes = state
        .with_db(move |c, _| mfa::confirm_totp(c, &vault, me.id, &code).map_err(AppError::BadRequest))
        .await?;
    Ok(Json(json!({ "recoveryCodes": codes })))
}

/// Turning it off, or new recovery codes, takes a current code so a borrowed session can't.
async fn totp_off(
    State(state): State<AppState>,
    Person(me): Person,
    body: Body,
) -> Result<Json<mfa::MfaStatus>, AppError> {
    let code = body.text("code");
    let vault = state.vault.clone();
    let status = state
        .with_db(move |c, _| {
            if !mfa::check_code(c, &vault, me.id, &code)? {
                return Err(AppError::status(403, "That code isn't right"));
            }
            mfa::disable_totp(c, me.id)?;
            Ok(mfa::status(c, me.id)?)
        })
        .await?;
    Ok(Json(status))
}

async fn recovery(State(state): State<AppState>, Person(me): Person, body: Body) -> Result<Json<Value>, AppError> {
    let code = body.text("code");
    let vault = state.vault.clone();
    let codes = state
        .with_db(move |c, _| {
            let s = mfa::status(c, me.id)?;
            if !s.totp && s.passkeys.is_empty() {
                return Err(AppError::BadRequest("Turn on two-step sign-in first".into()));
            }
            if s.totp && !mfa::check_code(c, &vault, me.id, &code)? {
                return Err(AppError::status(403, "That code isn't right"));
            }
            Ok(mfa::new_recovery_codes(c, me.id)?)
        })
        .await?;
    Ok(Json(json!({ "recoveryCodes": codes })))
}

/// Options for a passkey sign-in: after a password (with its ticket), or on its own.
async fn passkey_options(State(state): State<AppState>, client: Client, body: Body) -> Result<Json<Value>, AppError> {
    let ticket = body.str("ticket").filter(|t| !t.is_empty()).map(String::from);
    let user = match &ticket {
        Some(t) => Some(
            state
                .tickets
                .user(t)
                .ok_or_else(|| AppError::status(401, "Sign-in timed out; enter your password again"))?,
        ),
        None => None,
    };
    let challenges = state.challenges.clone();
    Ok(Json(
        state
            .with_db(move |c, _| Ok(mfa::assertion_options(c, &challenges, user, &client.hostname)?))
            .await?,
    ))
}

async fn passkey_sign_in(State(state): State<AppState>, client: Client, body: Body) -> Result<Response, AppError> {
    let ticket = body.str("ticket").filter(|t| !t.is_empty()).map(String::from);
    let credential = body.get("credential").cloned().unwrap_or(Value::Null);
    let challenges = state.challenges.clone();
    let rp = client.hostname.clone();
    let user_id = state
        .with_db(move |c, _| mfa::use_passkey(c, &challenges, &credential, &rp).map_err(|e| AppError::status(401, e)))
        .await?;
    if let Some(t) = ticket {
        if state.tickets.user(&t) != Some(user_id) {
            return Err(AppError::status(401, "That passkey belongs to someone else"));
        }
        state.tickets.end(&t);
    }
    let user = state
        .with_db(move |c, _| Ok(users::by_id(c, user_id)?))
        .await?
        .ok_or_else(|| AppError::status(401, "That account is gone"))?;
    with_session(&state, &client, user.id, user_body(&user)).await
}

async fn passkey_registration_options(
    State(state): State<AppState>,
    Person(me): Person,
    client: Client,
) -> Result<Json<Value>, AppError> {
    let challenges = state.challenges.clone();
    Ok(Json(
        state
            .with_db(move |c, _| Ok(mfa::registration_options(c, &challenges, &me, &client.hostname)?))
            .await?,
    ))
}

async fn add_passkey(
    State(state): State<AppState>,
    Person(me): Person,
    client: Client,
    body: Body,
) -> Result<Json<Value>, AppError> {
    let credential = body.get("credential").cloned().unwrap_or(Value::Null);
    let name = body.text("name");
    let challenges = state.challenges.clone();
    Ok(Json(
        state
            .with_db(move |c, _| {
                let fresh = mfa::required(c, me.id)?.is_none();
                let key = mfa::add_passkey(c, &challenges, me.id, &credential, &client.hostname, &name)
                    .map_err(AppError::BadRequest)?;
                // The first passkey turns on two-step sign-in, so it comes with recovery codes.
                let codes = if fresh && mfa::status(c, me.id)?.recovery_left == 0 {
                    mfa::new_recovery_codes(c, me.id)?
                } else {
                    Vec::new()
                };
                Ok(json!({ "passkey": key, "recoveryCodes": codes }))
            })
            .await?,
    ))
}

async fn remove_passkey(
    State(state): State<AppState>,
    Person(me): Person,
    Path(id): Path<String>,
) -> Result<Json<mfa::MfaStatus>, AppError> {
    Ok(Json(
        state
            .with_db(move |c, _| {
                if !mfa::remove_passkey(c, me.id, &id)? {
                    return Err(AppError::NotFound("No such passkey".into()));
                }
                Ok(mfa::status(c, me.id)?)
            })
            .await?,
    ))
}

/// An admin clears a locked-out person's authenticator app and passkeys.
async fn reset_mfa(State(state): State<AppState>, _: Admin, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    if let Ok(id) = id.parse::<i64>() {
        state.with_db(move |c, _| Ok(mfa::reset(c, id)?)).await?;
    }
    Ok(Json(json!({ "ok": true })))
}

// ---- Pairing codes: sign a new device in from one that's signed in already --------------------

/// A signed-in person asks for a code (Profile, Link a device).
async fn pair(State(state): State<AppState>, Person(me): Person) -> Json<auth::PairingCode> {
    Json(state.pairing.issue(me.id))
}

/// The new device trades the code for a session (browsers) or an API token (`{client: true}`).
async fn pair_redeem(State(state): State<AppState>, client: Client, body: Body) -> Result<Response, AppError> {
    let key = format!("{}|pairing", client.ip);
    if state.failures.locked(&key) {
        return Err(AppError::status(429, "Too many wrong codes; wait 15 minutes"));
    }
    let user = match state.pairing.redeem(&body.text("code")) {
        Some(id) => state.with_db(move |c, _| Ok(users::by_id(c, id)?)).await?,
        None => None,
    };
    let Some(user) = user else {
        state.failures.fail(&key);
        return Err(AppError::status(
            401,
            "That code is wrong or has expired; get a new one on your other device",
        ));
    };
    if body.truthy("client") {
        let device = device_name(&body);
        let id = user.id;
        let t = state
            .with_db(move |c, _| Ok(auth::create_device_token(c, id, device.as_deref())?))
            .await?;
        return Ok(Json(json!({ "token": t.token, "user": user.public() })).into_response());
    }
    with_session(&state, &client, user.id, user_body(&user)).await
}

async fn logout(State(state): State<AppState>, client: Client) -> Result<Response, AppError> {
    if let Some(token) = client.cookie(SESSION_COOKIE) {
        state.with_db(move |c, _| Ok(auth::end_session(c, &token)?)).await?;
    }
    Ok((
        [(header::SET_COOKIE, clear_session_cookie())],
        Json(json!({ "ok": true })),
    )
        .into_response())
}

/// The `device` a signing-in app sent, as TS's `String(device)` reads it (None when missing).
fn device_name(body: &Body) -> Option<String> {
    match body.get("device")? {
        Value::String(s) => Some(s.clone()),
        Value::Null => Some("null".into()),
        other => Some(other.to_string()),
    }
}
