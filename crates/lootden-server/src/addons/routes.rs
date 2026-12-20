//! Library add-ons: a person's store accounts on their profile, and the games those own.
//! Port of the TS `routes/addons.ts`.

use std::collections::BTreeMap;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use lootden_shared::addons::{AddonView, StoreGame, StoreGameDetail, StoreMatch};
use lootden_shared::gameinfo::GameListing;
use serde_json::{Map, Value, json};

use super::accounts::{self, message};
use super::details;
use super::registry::Config;
use super::signin::{STEAM_CALLBACK, now_ms};
use crate::http::{Admin, Body as JsonBody, MaybePrincipal, Person, uri_component};
use crate::metadata::sources::ArtworkOption;
use crate::users::UserRecord;
use crate::{AppError, AppState};

pub const ROBLOX_ADDON: &str = "roblox";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/addons", get(list))
        .route("/api/addons/{id}/account", put(connect).delete(disconnect))
        .route("/api/addons/{id}/sync", post(sync))
        .route("/api/addons/{id}", put(set_enabled))
        .route("/api/addons/{id}/shared", put(set_shared))
        .route("/api/addons/steam/signin", post(steam_signin))
        .route(STEAM_CALLBACK, get(steam_callback))
        .route("/api/store-games", get(store_games))
        .route("/api/store-games/plays", get(plays))
        .route("/api/store-games/custom", get(all_custom))
        .route("/api/store-games/{addon}/{ext}/played", post(played))
        .route("/api/store-games/{addon}/{ext}", get(detail).put(update))
        .route("/api/store-games/{addon}/{ext}/cover", get(cover))
        .route("/api/store-games/{addon}/{ext}/background", get(background))
        .route("/api/store-games/{addon}/{ext}/refresh", post(refresh))
        .route("/api/store-games/{addon}/{ext}/matches", get(matches))
        .route(
            "/api/store-games/{addon}/{ext}/artwork/{kind}",
            get(artwork_options)
                .put(set_artwork)
                .delete(clear_artwork)
                .layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
}

fn is_admin(u: &UserRecord) -> bool {
    u.role == lootden_shared::Role::Admin
}

async fn views(state: &AppState, user: i64) -> Result<Vec<AddonView>, AppError> {
    let (vault, list) = (state.vault.clone(), state.addons.list());
    state
        .with_db(move |c, _| Ok(accounts::views(c, &vault, &list, user)?))
        .await
}

async fn list(State(state): State<AppState>, Person(u): Person) -> Result<Json<Vec<AddonView>>, AppError> {
    Ok(Json(views(&state, u.id).await?))
}

fn config_of(body: &JsonBody) -> Map<String, Value> {
    body.get("config")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// Connects (or updates) this person's account and syncs it straight away.
async fn connect(
    State(state): State<AppState>,
    Person(u): Person,
    Path(id): Path<String>,
    body: JsonBody,
) -> Result<Json<Value>, AppError> {
    let games = accounts::connect(&state, u.id, &id, config_of(&body), is_admin(&u))
        .await
        .map_err(AppError::BadRequest)?;
    Ok(Json(json!({ "games": games, "addons": views(&state, u.id).await? })))
}

async fn sync(
    State(state): State<AppState>,
    Person(u): Person,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let games = accounts::sync(&state, u.id, &id, is_admin(&u))
        .await
        .map_err(AppError::BadRequest)?;
    Ok(Json(json!({ "games": games, "addons": views(&state, u.id).await? })))
}

async fn disconnect(
    State(state): State<AppState>,
    Person(u): Person,
    Path(id): Path<String>,
) -> Result<Json<Vec<AddonView>>, AppError> {
    state
        .with_db(move |c, _| Ok(accounts::disconnect(c, u.id, &id)?))
        .await?;
    Ok(Json(views(&state, u.id).await?))
}

fn admin_person(a: Admin) -> Result<UserRecord, AppError> {
    a.0.user
        .ok_or_else(|| AppError::status(400, "The service token has no profile; use a personal account"))
}

/// Admins: switch an add-on off (or back on) for everyone.
async fn set_enabled(
    State(state): State<AppState>,
    a: Admin,
    Path(id): Path<String>,
    body: JsonBody,
) -> Result<Json<Vec<AddonView>>, AppError> {
    let on = body.get("enabled") != Some(&Value::Bool(false));
    let st = state.clone();
    state
        .with_db(move |c, _| accounts::set_enabled(c, &st.addons, &id, on))
        .await?;
    let u = admin_person(a)?;
    Ok(Json(views(&state, u.id).await?))
}

/// Admins: values everyone's account uses when their own is empty (a Steam Web API key).
async fn set_shared(
    State(state): State<AppState>,
    a: Admin,
    Path(id): Path<String>,
    body: JsonBody,
) -> Result<Json<Vec<AddonView>>, AppError> {
    let input = config_of(&body);
    let st = state.clone();
    state
        .with_db(move |c, _| accounts::set_shared(c, &st.vault, &st.addons, &id, &input))
        .await?;
    let u = admin_person(a)?;
    Ok(Json(views(&state, u.id).await?))
}

// ---- Sign in with Steam ----------------------------------------------------------------------

/// The server's own address, for Steam to send people back to.
fn base(state: &AppState, headers: &HeaderMap) -> String {
    let public = state.settings.get().public_url;
    if !public.is_empty() {
        return public.trim_end_matches('/').to_string();
    }
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost");
    format!("http://{host}")
}

/// Where to send the person to sign in on Steam. The page opens it (the desktop app in the
/// system browser).
async fn steam_signin(
    State(state): State<AppState>,
    Person(u): Person,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let on = state.with_db(|c, _| Ok(super::registry::enabled(c, "steam"))).await?;
    if !on {
        return Err(AppError::BadRequest("Steam is switched off on this server".into()));
    }
    let url = state.addons.steam_signin.start(u.id, &base(&state, &headers), now_ms());
    Ok(Json(json!({ "url": url })))
}

/// Steam sends the browser back here. It may be the system browser with nobody signed in (the
/// desktop app), so the person comes from the sign-in's one-time state, not a cookie.
async fn steam_callback(
    State(state): State<AppState>,
    MaybePrincipal(p): MaybePrincipal,
    Query(q): Query<BTreeMap<String, String>>,
) -> Result<Response, AppError> {
    let outcome: Result<String, String> = async {
        let (user_id, steam_id) = state
            .addons
            .steam_signin
            .finish(&q, state.metadata.fetch.as_ref(), now_ms())
            .await?;
        let user = state
            .with_db(move |c, _| Ok(crate::users::by_id(c, user_id)?))
            .await
            .map_err(message)?
            .ok_or("That LootDen account is gone")?;
        let patch: Config = [("steamId".to_string(), steam_id)].into_iter().collect();
        let games = accounts::save_fields(&state, user_id, "steam", patch, is_admin(&user)).await?;
        Ok(match games {
            None => "Steam account linked. Add a Steam Web API key on your profile (or ask your admin to set one for everyone) to see your games.".into(),
            Some(n) => format!("Steam account linked: {n} games."),
        })
    }
    .await;
    let (ok, msg) = match outcome {
        Ok(m) => (true, m),
        Err(m) => (false, m),
    };
    // Signed in here too (a browser, not the desktop app's hand-off): straight back to the profile.
    if p.is_some_and(|p| p.user.is_some()) {
        let to = format!(
            "/profile?{}={}",
            if ok { "steam" } else { "steamError" },
            uri_component(&msg)
        );
        return Ok((StatusCode::FOUND, [(header::LOCATION, to)]).into_response());
    }
    Ok(([(header::CONTENT_TYPE, "text/html")], done_page(ok, &msg)).into_response())
}

fn escape(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '&' | '<' | '>' | '"' | '\'' => format!("&#{};", c as u32),
            c => c.to_string(),
        })
        .collect()
}

/// Shown in the system browser when the desktop app's Steam sign-in finishes there.
fn done_page(ok: bool, message: &str) -> String {
    let title = if ok { "Steam linked" } else { "Steam sign-in failed" };
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\n\
<title>{title}</title>\n\
<style>body{{font-family:system-ui,sans-serif;background:#0d0820;color:#f3eeff;display:grid;place-items:center;min-height:100vh;margin:0;text-align:center;padding:1rem}}</style></head>\n\
<body><main><h1>{title}</h1><p>{}</p><p>You can close this tab and go back to LootDen.</p></main></body></html>",
        escape(message)
    )
}

// ---- Store games -----------------------------------------------------------------------------

/// Store games that come from the server rather than an account (an admin's Roblox picks).
fn extra_games(conn: &rusqlite::Connection, user: i64) -> Vec<StoreGame> {
    crate::roblox::store_games(conn, user).unwrap_or_default()
}

async fn store_games(
    State(state): State<AppState>,
    Person(u): Person,
    Query(q): Query<BTreeMap<String, String>>,
) -> Result<Json<Vec<StoreGame>>, AppError> {
    let addon = q.get("addon").filter(|a| !a.is_empty()).cloned();
    let st = state.clone();
    let games = state
        .with_db(move |c, lib| {
            let extra = extra_games(c, u.id);
            Ok(accounts::games(c, lib, &st.addons, u.id, addon.as_deref(), extra)?)
        })
        .await?;
    Ok(Json(games))
}

async fn plays(State(state): State<AppState>, Person(u): Person) -> Result<Json<Vec<accounts::Play>>, AppError> {
    Ok(Json(state.with_db(move |c, _| Ok(accounts::plays(c, u.id)?)).await?))
}

async fn all_custom(
    State(state): State<AppState>,
    Person(u): Person,
) -> Result<Json<Vec<details::CustomEntry>>, AppError> {
    Ok(Json(
        state.with_db(move |c, _| Ok(details::all_custom(c, u.id)?)).await?,
    ))
}

fn valid_ids(addon: &str, ext: &str) -> Result<(), AppError> {
    let ok_addon = (1..=32).contains(&addon.len())
        && addon
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !ok_addon || ext.is_empty() || ext.encode_utf16().count() > 200 {
        return Err(AppError::NotFound("No such game".into()));
    }
    Ok(())
}

/// The app (or a browser) started this store game: it goes to the front of Continue playing.
async fn played(
    State(state): State<AppState>,
    Person(u): Person,
    Path((addon, ext)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<Value>, AppError> {
    valid_ids(&addon, &ext)?;
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let title = body["title"]
        .as_str()
        .map(|t| t.trim().chars().take(200).collect::<String>())
        .filter(|t| !t.is_empty());
    let at = state
        .with_db(move |c, _| Ok(accounts::record_play(c, u.id, &addon, &ext, title.as_deref())?))
        .await?;
    Ok(Json(json!({ "playedAt": at })))
}

/// The game a request is about. Games found only on the person's PC (no account connected, or
/// a store like Ubisoft Connect) aren't on the server, so the app sends their title along.
struct One {
    user: UserRecord,
    addon: String,
    ext: String,
    game: Option<StoreGame>,
    title: String,
}

async fn one(
    state: &AppState,
    user: UserRecord,
    addon: String,
    ext: String,
    q: &BTreeMap<String, String>,
) -> Result<One, AppError> {
    valid_ids(&addon, &ext)?;
    let game = current(state, user.id, &addon, &ext).await?;
    let title = match &game {
        Some(g) => g.title.clone(),
        None => q
            .get("title")
            .map(|t| t.trim().chars().take(200).collect())
            .unwrap_or_default(),
    };
    Ok(One {
        user,
        addon,
        ext,
        game,
        title,
    })
}

async fn current(state: &AppState, user: i64, addon: &str, ext: &str) -> Result<Option<StoreGame>, AppError> {
    let (st, a, e) = (state.clone(), addon.to_string(), ext.to_string());
    state
        .with_db(move |c, lib| {
            let extra = extra_games(c, user);
            Ok(accounts::game(c, lib, &st.addons, user, &a, &e, extra)?)
        })
        .await
}

/// Roblox games' pages come from Roblox and an admin's pick: nothing to rematch or restyle.
fn editable(g: &One) -> Result<(), AppError> {
    if g.addon == ROBLOX_ADDON {
        return Err(AppError::BadRequest(
            "Roblox games' details come from Roblox. An admin can refresh them in Settings, Roblox.".into(),
        ));
    }
    Ok(())
}

fn kind_of(k: &str) -> Result<&'static str, AppError> {
    match k {
        "cover" => Ok("cover"),
        "background" => Ok("background"),
        _ => Err(AppError::NotFound("Artwork is cover or background".into())),
    }
}

async fn page(state: &AppState, g: &One) -> Result<StoreGameDetail, AppError> {
    let game = current(state, g.user.id, &g.addon, &g.ext).await?;
    details::detail(state, g.user.id, &g.addon, &g.ext, game, &g.title).await
}

async fn detail(
    State(state): State<AppState>,
    Person(u): Person,
    Path((addon, ext)): Path<(String, String)>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Result<Response, AppError> {
    let g = one(&state, u, addon, ext, &q).await?;
    if g.addon == ROBLOX_ADDON {
        let page = crate::roblox::detail(&state, g.user.id, &g.ext).await?;
        return Ok(Json(page.ok_or_else(|| AppError::NotFound("No such game".into()))?).into_response());
    }
    if g.game.is_none() && g.title.is_empty() {
        return Err(AppError::NotFound("No such game".into()));
    }
    let d = details::detail(&state, g.user.id, &g.addon, &g.ext, g.game.clone(), &g.title).await?;
    Ok(Json(d).into_response())
}

fn redirect(url: &str, cache: &str) -> Response {
    (
        StatusCode::FOUND,
        [
            (header::LOCATION, url.to_string()),
            (header::CACHE_CONTROL, cache.to_string()),
        ],
    )
        .into_response()
}

async fn art(
    state: AppState,
    u: UserRecord,
    addon: String,
    ext: String,
    q: BTreeMap<String, String>,
    kind: &str,
) -> Result<Response, AppError> {
    let g = one(&state, u, addon, ext, &q).await?;
    if g.addon == ROBLOX_ADDON {
        return crate::roblox::art(&state, &g.user, &g.ext, kind).await;
    }
    let image = details::image(&state, g.user.id, &g.addon, &g.ext, &g.title, kind)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("No {kind}")))?;
    match image {
        // Addresses are loaded by the browser itself, so the server never fetches what a person typed in.
        details::Image::Url(u) => Ok(redirect(&u, "private, max-age=86400")),
        details::Image::File { path, content_type } => {
            let data = tokio::fs::read(&path)
                .await
                .map_err(|_| AppError::NotFound(format!("No {kind}")))?;
            Ok((
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::CACHE_CONTROL, "private, max-age=604800".into()),
                ],
                data,
            )
                .into_response())
        }
    }
}

async fn cover(
    State(state): State<AppState>,
    Person(u): Person,
    Path((addon, ext)): Path<(String, String)>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Result<Response, AppError> {
    art(state, u, addon, ext, q, "cover").await
}

async fn background(
    State(state): State<AppState>,
    Person(u): Person,
    Path((addon, ext)): Path<(String, String)>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Result<Response, AppError> {
    art(state, u, addon, ext, q, "background").await
}

/// A field that is missing (None), null (Some(None)) or a value.
fn nullable<'a>(body: &'a JsonBody, key: &str) -> Option<Option<&'a Value>> {
    match body.get(key) {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => Some(Some(v)),
    }
}

/// A new title or a different metadata match, for this person only. null puts the original back.
async fn update(
    State(state): State<AppState>,
    Person(u): Person,
    Path((addon, ext)): Path<(String, String)>,
    Query(q): Query<BTreeMap<String, String>>,
    body: JsonBody,
) -> Result<Json<StoreGameDetail>, AppError> {
    let g = one(&state, u, addon, ext, &q).await?;
    editable(&g)?;
    let title = nullable(&body, "title").map(|t| {
        t.map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
    });
    let matched = match nullable(&body, "match") {
        None => None,
        Some(None) => Some(None),
        Some(Some(v)) => Some(Some(StoreMatch {
            provider: v["provider"].as_str().unwrap_or("").to_string(),
            provider_id: match &v["providerId"] {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            },
        })),
    };
    let (uid, a, e) = (g.user.id, g.addon.clone(), g.ext.clone());
    state
        .with_db(move |c, _| details::update(c, uid, &a, &e, title, matched))
        .await?;
    Ok(Json(page(&state, &g).await?))
}

/// Looks the game's match and details up again, for a wrong or out-of-date page.
async fn refresh(
    State(state): State<AppState>,
    Person(u): Person,
    Path((addon, ext)): Path<(String, String)>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Result<Json<StoreGameDetail>, AppError> {
    let g = one(&state, u, addon, ext, &q).await?;
    editable(&g)?;
    if g.game.is_none() && g.title.is_empty() {
        return Err(AppError::NotFound("No such game".into()));
    }
    details::refresh(&state, g.user.id, &g.addon, &g.ext, &g.title)
        .await
        .map_err(|e| AppError::BadRequest(message(e)))?;
    Ok(Json(
        details::detail(&state, g.user.id, &g.addon, &g.ext, g.game.clone(), &g.title).await?,
    ))
}

/// Games to pick a match from.
async fn matches(
    State(state): State<AppState>,
    Person(u): Person,
    Path((addon, ext)): Path<(String, String)>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Result<Json<Vec<GameListing>>, AppError> {
    let g = one(&state, u, addon, ext, &q).await?;
    editable(&g)?;
    let query = q
        .get("q")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| g.title.clone());
    if query.is_empty() {
        return Ok(Json(Vec::new()));
    }
    let found = state.metadata_search(&query, None, None).await;
    Ok(Json(
        found
            .into_iter()
            .take(30)
            .map(|c| GameListing {
                provider: c.provider,
                provider_id: c.provider_id,
                name: c.name,
                release_date: None,
                date_text: c.year.map(|y| y.to_string()),
                cover_url: c.cover_url,
                image_url: None,
                platforms: Vec::new(),
                genres: Vec::new(),
                url: None,
                library_id: None,
                wishlisted: None,
                note: None,
                can_delete: None,
            })
            .collect(),
    ))
}

async fn artwork_options(
    State(state): State<AppState>,
    Person(u): Person,
    Path((addon, ext, kind)): Path<(String, String, String)>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Result<Json<Vec<ArtworkOption>>, AppError> {
    let g = one(&state, u, addon, ext, &q).await?;
    editable(&g)?;
    let kind = kind_of(&kind)?;
    let search = q.get("q").map(|s| s.trim()).filter(|s| !s.is_empty());
    let out = details::artwork_options(&state, g.user.id, &g.addon, &g.ext, &g.title, kind, search)
        .await
        .map_err(|e| AppError::BadRequest(message(e)))?;
    Ok(Json(out))
}

/// Body: an image (Content-Type image/*) to upload, or JSON { url }.
async fn set_artwork(
    State(state): State<AppState>,
    Person(u): Person,
    Path((addon, ext, kind)): Path<(String, String, String)>,
    Query(q): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<StoreGameDetail>, AppError> {
    let g = one(&state, u, addon, ext, &q).await?;
    editable(&g)?;
    let kind = kind_of(&kind)?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if content_type.starts_with("image/") {
        details::save_upload(&state, g.user.id, &g.addon, &g.ext, kind, body.to_vec(), &content_type).await?;
    } else {
        let v: Value = if body.iter().all(u8::is_ascii_whitespace) {
            Value::Null
        } else {
            serde_json::from_slice(&body).map_err(|_| AppError::BadRequest("Body is not valid JSON".into()))?
        };
        let url = match &v["url"] {
            Value::String(s) => s.trim().to_string(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
        let (uid, a, e, dir) = (g.user.id, g.addon.clone(), g.ext.clone(), state.data_dir.clone());
        state
            .with_db(move |c, _| details::set_artwork(c, &dir, uid, &a, &e, kind, Some(url).filter(|u| !u.is_empty())))
            .await?;
    }
    Ok(Json(page(&state, &g).await?))
}

async fn clear_artwork(
    State(state): State<AppState>,
    Person(u): Person,
    Path((addon, ext, kind)): Path<(String, String, String)>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Result<Json<StoreGameDetail>, AppError> {
    let g = one(&state, u, addon, ext, &q).await?;
    editable(&g)?;
    let kind = kind_of(&kind)?;
    let (uid, a, e, dir) = (g.user.id, g.addon.clone(), g.ext.clone(), state.data_dir.clone());
    state
        .with_db(move |c, _| details::set_artwork(c, &dir, uid, &a, &e, kind, None))
        .await?;
    Ok(Json(page(&state, &g).await?))
}
