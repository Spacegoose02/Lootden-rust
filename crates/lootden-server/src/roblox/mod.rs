//! Roblox experiences an admin picks for the library. Details come from Roblox's public web APIs
//! (no account or key): the place's universe, then its name, description, creator, icon, a
//! screenshot and Roblox's age recommendation. Each experience is shown to everyone or only to
//! the profiles the admin ticked, as a store game under "Roblox" whose Play opens the Roblox app.
//! Ports of the TS `roblox/catalog.ts` and `routes/roblox.ts`.

pub mod poster;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use fancy_regex::Regex;
use lootden_shared::AgeRating;
use lootden_shared::addons::{StoreGame, StoreGameCustom, StoreGameDetail};
use lootden_shared::gameinfo::{GameInfo, GameListing};
use lootden_shared::roblox::{ROBLOX_ADDON, RobloxGame, parse_roblox_place, roblox_launch_url, roblox_page_url};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::http::{Admin, Body as JsonBody, uri_component};
use crate::metadata::http::{Fetch, Req};
use crate::scanner::now;
use crate::users::UserRecord;
use crate::{AppError, AppState};

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// A trimmed, non-empty string.
fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

// ---- Stored games ----------------------------------------------------------------------------

const COLUMNS: &str = "universe_id, place_id, name, description, creator, icon_url, thumbnail_url, age_rating, genre, \
                       max_players, everyone, custom_cover, added_at, refreshed_at";

fn access_map(conn: &Connection) -> rusqlite::Result<HashMap<String, Vec<i64>>> {
    let mut out: HashMap<String, Vec<i64>> = HashMap::new();
    let mut stmt = conn.prepare("SELECT universe_id, user_id FROM roblox_access ORDER BY user_id")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
    for row in rows {
        let (u, id) = row?;
        out.entry(u).or_default().push(id);
    }
    Ok(out)
}

fn view(r: &rusqlite::Row, access: &HashMap<String, Vec<i64>>) -> rusqlite::Result<RobloxGame> {
    let universe_id: String = r.get(0)?;
    let custom: Option<String> = r.get(11)?;
    Ok(RobloxGame {
        user_ids: access.get(&universe_id).cloned().unwrap_or_default(),
        place_id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        creator: r.get(4)?,
        icon_url: r.get(5)?,
        thumbnail_url: r.get(6)?,
        age_rating: r.get(7)?,
        genre: r.get(8)?,
        max_players: r.get(9)?,
        everyone: r.get::<_, i64>(10)? == 1,
        custom_cover: custom.filter(|c| !c.is_empty()).map(|c| match c.find('@') {
            Some(i) => c[i + 1..].to_string(),
            None => c,
        }),
        added_at: r.get(12)?,
        refreshed_at: r.get(13)?,
        universe_id,
    })
}

/// Admins: every game, with who sees it.
pub fn list(conn: &Connection) -> rusqlite::Result<Vec<RobloxGame>> {
    let access = access_map(conn)?;
    conn.prepare(&format!(
        "SELECT {COLUMNS} FROM roblox_games ORDER BY name COLLATE NOCASE"
    ))?
    .query_map([], |r| view(r, &access))?
    .collect()
}

fn get1(conn: &Connection, universe_id: &str) -> rusqlite::Result<Option<RobloxGame>> {
    let access = access_map(conn)?;
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM roblox_games WHERE universe_id = ?"),
        [universe_id],
        |r| view(r, &access),
    )
    .optional()
}

fn no_such() -> AppError {
    AppError::BadRequest("No such Roblox game".into())
}

/// The games this person was given.
pub fn for_user(conn: &Connection, user: i64) -> rusqlite::Result<Vec<RobloxGame>> {
    Ok(list(conn)?
        .into_iter()
        .filter(|g| g.everyone || g.user_ids.contains(&user))
        .collect())
}

/// Where the server serves a Roblox game's portrait poster.
pub fn poster_path(g: &RobloxGame) -> String {
    format!(
        "/api/store-games/{ROBLOX_ADDON}/{}/cover?v={}",
        uri_component(&g.universe_id),
        poster::version(g)
    )
}

pub fn to_store_game(g: &RobloxGame) -> StoreGame {
    StoreGame {
        addon: ROBLOX_ADDON.into(),
        store: "Roblox".into(),
        external_id: g.universe_id.clone(),
        title: g.name.clone(),
        cover_url: Some(poster_path(g)),
        store_url: Some(roblox_page_url(&g.place_id)),
        launch_url: Some(roblox_launch_url(&g.place_id)),
        playtime_seconds: None,
        last_played_at: None,
        library_game_id: None,
        art_url: None,
    }
}

/// This person's games as store games, so they sit with the other stores.
pub fn store_games(conn: &Connection, user: i64) -> rusqlite::Result<Vec<StoreGame>> {
    Ok(for_user(conn, user)?.iter().map(to_store_game).collect())
}

/// A game's page, for someone it's shown to. None otherwise.
pub async fn detail(state: &AppState, user: i64, universe_id: &str) -> Result<Option<StoreGameDetail>, AppError> {
    let id = universe_id.to_string();
    let g = state
        .with_db(move |c, _| Ok(for_user(c, user)?.into_iter().find(|g| g.universe_id == id)))
        .await?;
    Ok(g.map(|g| {
        let info = GameInfo {
            listing: GameListing {
                provider: ROBLOX_ADDON.into(),
                provider_id: g.universe_id.clone(),
                name: g.name.clone(),
                release_date: None,
                date_text: None,
                cover_url: g.icon_url.clone(),
                image_url: g.thumbnail_url.clone(),
                platforms: Vec::new(),
                genres: g.genre.iter().cloned().collect(),
                url: Some(roblox_page_url(&g.place_id)),
                library_id: None,
                wishlisted: None,
                note: None,
                can_delete: None,
            },
            summary: g.description.clone(),
            screenshots: g.thumbnail_url.iter().cloned().collect(),
            trailer: None,
            rating: None,
            developers: g.creator.iter().cloned().collect(),
            age_ratings: g
                .age_rating
                .iter()
                .map(|r| AgeRating {
                    organization: "Roblox".into(),
                    rating: r.clone(),
                })
                .collect(),
        };
        StoreGameDetail {
            game: Some(to_store_game(&g)),
            info: Some(info),
            cover_url: Some(poster_path(&g)),
            background_url: g.thumbnail_url.clone(),
            custom: StoreGameCustom::default(),
        }
    }))
}

fn cover_file(data_dir: &std::path::Path, universe_id: &str) -> Result<PathBuf, AppError> {
    if !is_digits(universe_id) {
        return Err(no_such());
    }
    Ok(data_dir.join("roblox-covers").join(universe_id))
}

fn custom_cover_type(conn: &Connection, universe_id: &str) -> rusqlite::Result<Option<String>> {
    let c: Option<Option<String>> = conn
        .query_row(
            "SELECT custom_cover FROM roblox_games WHERE universe_id = ?",
            [universe_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(c.flatten()
        .filter(|c| !c.is_empty())
        .and_then(|c| c.find('@').map(|i| c[..i].to_string()))
        .filter(|t| !t.is_empty()))
}

/// A Roblox game's cover or background, for someone it's shown to (admins see every game's cover).
pub async fn art(state: &AppState, user: &UserRecord, universe_id: &str, kind: &str) -> Result<Response, AppError> {
    // Admins see every game's cover (Settings, Roblox), ticked for them or not.
    let every = user.role == lootden_shared::Role::Admin && kind == "cover";
    let (uid, id) = (user.id, universe_id.to_string());
    let found = state
        .with_db(move |c, _| {
            let games = if every { list(c)? } else { for_user(c, uid)? };
            let g = games.into_iter().find(|g| g.universe_id == id);
            let custom = match &g {
                Some(_) => custom_cover_type(c, &id)?,
                None => None,
            };
            Ok(g.map(|g| (g, custom)))
        })
        .await?;
    if kind != "cover" {
        let url = found
            .and_then(|(g, _)| g.thumbnail_url)
            .ok_or_else(|| AppError::NotFound(format!("No {kind}")))?;
        return Ok(redirect(&url, "private, max-age=86400"));
    }
    let Some((g, custom)) = found else {
        return Err(AppError::NotFound("No cover".into()));
    };
    if let Some(content_type) = custom
        && let Ok(file) = cover_file(&state.data_dir, universe_id)
        && let Ok(data) = tokio::fs::read(&file).await
    {
        return Ok((
            [
                (header::CONTENT_TYPE, content_type),
                (header::CACHE_CONTROL, "private, max-age=604800".into()),
            ],
            data,
        )
            .into_response());
    }
    let poster = state.roblox.poster(state.metadata.fetch.as_ref(), &g).await;
    // Roblox's pictures couldn't be fetched: the icon itself beats a poster with only the name,
    // and it's tried again soon.
    if !poster.pictures
        && let Some(icon) = &g.icon_url
    {
        return Ok(redirect(icon, "private, max-age=300"));
    }
    let cache = if poster.pictures {
        "private, max-age=604800"
    } else {
        "private, max-age=300"
    };
    Ok((
        [
            (header::CONTENT_TYPE, "image/svg+xml".to_string()),
            (header::CACHE_CONTROL, cache.to_string()),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; img-src data:; style-src 'unsafe-inline'".to_string(),
            ),
        ],
        poster.svg,
    )
        .into_response())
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

// ---- Looking games up on Roblox ----------------------------------------------------------------

/// What Roblox's public APIs say about one experience.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RobloxDetails {
    pub universe_id: String,
    pub place_id: String,
    pub name: String,
    pub description: Option<String>,
    pub creator: Option<String>,
    pub icon_url: Option<String>,
    pub thumbnail_url: Option<String>,
    pub age_rating: Option<String>,
    pub genre: Option<String>,
    pub max_players: Option<i64>,
}

async fn get_json(f: &dyn Fetch, req: Req) -> Result<Value, String> {
    let res = f
        .fetch(
            req.header("accept", "application/json")
                .timeout(Duration::from_secs(20)),
        )
        .await?;
    if !res.ok() {
        return Err(format!("Roblox answered {}", res.status));
    }
    serde_json::from_slice(&res.body).map_err(|e| e.to_string())
}

/// Roblox's age recommendation ("Ages 9+") from its experience guidelines answer, wherever it sits.
pub fn age_rating_of(body: &Value) -> Option<String> {
    let details = body.get("ageRecommendationDetails").filter(|d| d.is_object())?;
    let summary = details
        .get("ageRecommendationSummary")
        .filter(|v| !v.is_null())
        .or_else(|| details.get("summary"))?;
    text(&summary["ageRecommendation"]["displayName"])
}

/// Looks a place up on Roblox. Errors are messages an admin can act on.
pub async fn lookup(f: &dyn Fetch, input: &str) -> Result<RobloxDetails, String> {
    static NOT_FOUND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" 404$").expect("valid regex"));
    let place_id = parse_roblox_place(input).ok_or("Paste a Roblox game link (roblox.com/games/…) or its place ID")?;
    let universe = get_json(
        f,
        Req::get(format!(
            "https://apis.roblox.com/universes/v1/places/{place_id}/universe"
        )),
    )
    .await
    .map_err(|e| {
        if NOT_FOUND.is_match(&e).unwrap_or(false) {
            "Roblox has no game with that place ID".to_string()
        } else {
            format!("Couldn't reach Roblox: {e}")
        }
    })?;
    let universe_id = match &universe["universeId"] {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
    .filter(|u| is_digits(u))
    .ok_or("Roblox has no game with that place ID")?;

    let games = get_json(
        f,
        Req::get(format!("https://games.roblox.com/v1/games?universeIds={universe_id}")),
    )
    .await?;
    let g = &games["data"][0];
    let Some(name) = text(&g["name"]) else {
        return Err("Roblox didn't return that game's details (it may be private)".into());
    };

    // Pictures and the age recommendation are extras: the game still gets added without them.
    let icons = format!(
        "https://thumbnails.roblox.com/v1/games/icons?universeIds={universe_id}&returnPolicy=PlaceHolder&size=512x512&format=Png&isCircular=false"
    );
    let shots = format!(
        "https://thumbnails.roblox.com/v1/games/multiget/thumbnails?universeIds={universe_id}&countPerUniverse=1&defaults=true&size=768x432&format=Png&isCircular=false"
    );
    let age = Req::post(
        "https://apis.roblox.com/experience-guidelines-api/experience-guidelines/get-age-recommendation",
        json!({ "universeId": universe_id }).to_string(),
    )
    .header("content-type", "application/json");
    let (icon, shot, age) = tokio::join!(
        get_json(f, Req::get(icons)),
        get_json(f, Req::get(shots)),
        get_json(f, age)
    );
    let root = match &g["rootPlaceId"] {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        _ => None,
    };
    let genre = text(&g["genre"]).filter(|x| x != "All");
    Ok(RobloxDetails {
        // Play starts in the experience's start place, even when the link was to another of its places.
        place_id: root.filter(|r| is_digits(r)).unwrap_or(place_id),
        name,
        description: text(&g["description"]),
        creator: text(&g["creator"]["name"]),
        icon_url: icon.ok().and_then(|r| text(&r["data"][0]["imageUrl"])),
        thumbnail_url: shot.ok().and_then(|r| text(&r["data"][0]["thumbnails"][0]["imageUrl"])),
        age_rating: age.ok().and_then(|r| age_rating_of(&r)),
        genre,
        max_players: g["maxPlayers"].as_f64().map(|n| n as i64),
        universe_id,
    })
}

fn save(conn: &Connection, d: &RobloxDetails) -> rusqlite::Result<()> {
    let at = now();
    conn.execute(
        "INSERT INTO roblox_games (universe_id, place_id, name, description, creator, icon_url, thumbnail_url, age_rating, genre, max_players, added_at, refreshed_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(universe_id) DO UPDATE SET place_id = excluded.place_id, name = excluded.name, description = excluded.description, creator = excluded.creator,
           icon_url = excluded.icon_url, thumbnail_url = excluded.thumbnail_url, age_rating = excluded.age_rating, genre = excluded.genre,
           max_players = excluded.max_players, refreshed_at = excluded.refreshed_at",
        params![
            d.universe_id,
            d.place_id,
            d.name,
            d.description,
            d.creator,
            d.icon_url,
            d.thumbnail_url,
            d.age_rating,
            d.genre,
            d.max_players,
            at,
            at
        ],
    )?;
    Ok(())
}

/// Admins: who sees a game. Ids that aren't profiles are dropped.
fn set_access(conn: &Connection, universe_id: &str, body: &Value) -> Result<RobloxGame, AppError> {
    if get1(conn, universe_id)?.is_none() {
        return Err(no_such());
    }
    let ids: Option<Vec<i64>> = body.get("userIds").and_then(Value::as_array).map(|a| {
        let mut out: Vec<i64> = Vec::new();
        for v in a {
            let n = match v {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => s.trim().parse::<f64>().ok(),
                Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
                _ => None,
            };
            if let Some(n) = n.filter(|n| n.fract() == 0.0 && *n > 0.0)
                && !out.contains(&(n as i64))
            {
                out.push(n as i64);
            }
        }
        out
    });
    let tx = conn.unchecked_transaction()?;
    if let Some(everyone) = body.get("everyone") {
        let on = match everyone {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
            Value::String(s) => !s.is_empty(),
            _ => true,
        };
        tx.execute(
            "UPDATE roblox_games SET everyone = ? WHERE universe_id = ?",
            params![on as i64, universe_id],
        )?;
    }
    if let Some(ids) = ids {
        tx.execute("DELETE FROM roblox_access WHERE universe_id = ?", [universe_id])?;
        for id in ids {
            tx.execute(
                "INSERT OR IGNORE INTO roblox_access (universe_id, user_id) SELECT ?, id FROM users WHERE id = ?",
                params![universe_id, id],
            )?;
        }
    }
    tx.commit()?;
    get1(conn, universe_id)?.ok_or_else(no_such)
}

// ---- Routes ----------------------------------------------------------------------------------

/// Admins: the Roblox experiences on the server and who sees them. People see theirs with the
/// other stores' games (GET /api/store-games), so there's no per-person route here.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/roblox", get(list_route).post(add))
        .route("/api/roblox/lookup", post(lookup_route))
        .route("/api/roblox/{id}", put(access).delete(remove))
        .route(
            "/api/roblox/{id}/cover",
            put(set_cover)
                .delete(clear_cover)
                .layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route("/api/roblox/{id}/refresh", post(refresh))
}

async fn list_route(State(state): State<AppState>, _: Admin) -> Result<Json<Vec<RobloxGame>>, AppError> {
    Ok(Json(state.with_db(|c, _| Ok(list(c)?)).await?))
}

/// Looks a game up without adding it, so the admin sees what the link is.
async fn lookup_route(
    State(state): State<AppState>,
    _: Admin,
    body: JsonBody,
) -> Result<Json<RobloxDetails>, AppError> {
    let d = lookup(state.metadata.fetch.as_ref(), &body.text("input"))
        .await
        .map_err(AppError::BadRequest)?;
    Ok(Json(d))
}

/// Adds a game from a Roblox link or place ID (refreshing it if it's already here), with who sees it.
async fn add(State(state): State<AppState>, _: Admin, body: JsonBody) -> Result<Json<RobloxGame>, AppError> {
    let d = lookup(state.metadata.fetch.as_ref(), &body.text("input"))
        .await
        .map_err(AppError::BadRequest)?;
    let access = body.0.clone();
    let g = state
        .with_db(move |c, _| {
            save(c, &d)?;
            set_access(c, &d.universe_id, &access)
        })
        .await?;
    Ok(Json(g))
}

async fn access(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    body: JsonBody,
) -> Result<Json<RobloxGame>, AppError> {
    let b = body.0.clone();
    Ok(Json(state.with_db(move |c, _| set_access(c, &id, &b)).await?))
}

/// Admins: their own cover (body: the image, Content-Type image/*). DELETE goes back to the poster.
async fn set_cover(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<RobloxGame>, AppError> {
    static TYPE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^image/(png|jpeg|webp|gif|avif)$").expect("valid regex"));
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    let lookup_id = id.clone();
    if state.with_db(move |c, _| Ok(get1(c, &lookup_id)?)).await?.is_none() {
        return Err(no_such());
    }
    if !TYPE.is_match(&content_type).unwrap_or(false) {
        return Err(AppError::BadRequest(
            "Upload a PNG, JPEG, WebP, GIF or AVIF image".into(),
        ));
    }
    if body.is_empty() {
        return Err(AppError::BadRequest("That image is empty".into()));
    }
    if body.len() > 15 * 1024 * 1024 {
        return Err(AppError::BadRequest("Images can be at most 15 MB".into()));
    }
    let file = cover_file(&state.data_dir, &id)?;
    let write = || -> std::io::Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = file.with_extension("tmp");
        std::fs::write(&tmp, &body)?;
        std::fs::rename(&tmp, &file)
    };
    write().map_err(|e| AppError::Internal(e.into()))?;
    let g = state
        .with_db(move |c, _| {
            c.execute(
                "UPDATE roblox_games SET custom_cover = ? WHERE universe_id = ?",
                params![format!("{content_type}@{}", now()), id],
            )?;
            get1(c, &id)?.ok_or_else(no_such)
        })
        .await?;
    Ok(Json(g))
}

async fn clear_cover(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
) -> Result<Json<RobloxGame>, AppError> {
    let dir = state.data_dir.clone();
    let g = state
        .with_db(move |c, _| {
            if get1(c, &id)?.is_none() {
                return Err(no_such());
            }
            c.execute(
                "UPDATE roblox_games SET custom_cover = NULL WHERE universe_id = ?",
                [&id],
            )?;
            let _ = std::fs::remove_file(cover_file(&dir, &id)?);
            get1(c, &id)?.ok_or_else(no_such)
        })
        .await?;
    Ok(Json(g))
}

/// Admins: fetches a game's details from Roblox again.
async fn refresh(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
) -> Result<Json<RobloxGame>, AppError> {
    let lookup_id = id.clone();
    let cur = state
        .with_db(move |c, _| Ok(get1(c, &lookup_id)?))
        .await?
        .ok_or_else(no_such)?;
    let d = lookup(state.metadata.fetch.as_ref(), &cur.place_id)
        .await
        .map_err(AppError::BadRequest)?;
    if d.universe_id != id {
        return Err(AppError::BadRequest(
            "That place belongs to a different game on Roblox now".into(),
        ));
    }
    let g = state
        .with_db(move |c, _| {
            save(c, &d)?;
            get1(c, &id)?.ok_or_else(no_such)
        })
        .await?;
    Ok(Json(g))
}

async fn remove(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
) -> Result<Json<Vec<RobloxGame>>, AppError> {
    let dir = state.data_dir.clone();
    let games = state
        .with_db(move |c, _| {
            c.execute("DELETE FROM roblox_games WHERE universe_id = ?", [&id])?;
            if let Ok(f) = cover_file(&dir, &id) {
                let _ = std::fs::remove_file(f);
            }
            Ok(list(c)?)
        })
        .await?;
    Ok(Json(games))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_age_ratings() {
        let v = json!({ "ageRecommendationDetails": { "summary": { "ageRecommendation": { "displayName": "All Ages" } } } });
        assert_eq!(age_rating_of(&v).as_deref(), Some("All Ages"));
        assert_eq!(age_rating_of(&json!({})), None);
    }
}
