//! The release calendar, Discover's lists, game pages and search, and time to beat. A port of
//! `routes/discover.ts` (calendar and Discover; the free games and YouTube rows are not ported
//! yet) and the time-to-beat route of `routes/extras.ts`.

pub mod calendar;
pub mod freegames;
pub mod hltb;
pub mod videos;

use std::collections::{HashMap, HashSet};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::{delete, get, post},
};
use lootden_shared::family::js_string;
use lootden_shared::gameinfo::{GameInfo, GameListing};
use serde::Serialize;
use serde_json::{Value, json};

use crate::http::{Admin, AppError, Body};
use crate::library::GameQuery;
use crate::titles::{kid_safe_from_ratings, title_key};
use crate::{AppState, Principal};
use calendar::{Listed, ReleaseCalendar, day_from_now, mark_library};
use hltb::{HowLongToBeat, IgdbTimes, TimeToBeat};

/// The calendar's caches and the time-to-beat clients.
#[derive(Default)]
pub struct Discover {
    pub calendar: ReleaseCalendar,
    pub hltb: HowLongToBeat,
    pub igdb_times: IgdbTimes,
    pub free: freegames::FreeGames,
    pub videos: videos::Videos,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/calendar", get(calendar_list))
        .route("/api/calendar/entries", post(add_entry))
        .route("/api/calendar/entries/{id}", delete(delete_entry))
        .route("/api/discover/free", get(free_games))
        .route("/api/discover/free/itch", post(add_itch_game))
        .route("/api/videos", get(video_rows))
        .route("/api/videos/groups", get(video_groups).put(save_video_groups))
        .route("/api/discover", get(discover))
        .route("/api/discover/game/{provider}/{id}", get(discover_game))
        .route("/api/discover/search", get(discover_search))
        .route("/api/games/{id}/time-to-beat", get(time_to_beat))
        .route("/api/games/{id}/updates", get(game_updates))
}

/// Kid profiles browse Discover and the calendar to ask for games, but don't add dates.
fn grown_up(p: &Principal) -> Result<(), AppError> {
    if p.kid_mode {
        return Err(AppError::status(403, "Not available on kid profiles"));
    }
    Ok(())
}

/// JavaScript's `Number(x) || fallback`, clamped.
fn days(q: &HashMap<String, String>, key: &str, fallback: i64, min: i64, max: i64) -> i64 {
    let n = q
        .get(key)
        .and_then(|v| {
            let t = v.trim();
            if t.is_empty() { Some(0.0) } else { t.parse::<f64>().ok() }
        })
        .filter(|n| *n != 0.0 && !n.is_nan())
        .unwrap_or(fallback as f64);
    (n.max(min as f64).min(max as f64)) as i64
}

async fn library_games(state: &AppState) -> Result<Vec<lootden_shared::GameSummary>, AppError> {
    state.with_db(|c, lib| Ok(lib.list(c, &GameQuery::default())?)).await
}

/// A calendar_entries row: id, title, date, note, url, created_by.
type Entry = (i64, String, String, Option<String>, Option<String>, Option<i64>);

#[derive(Serialize)]
struct CalendarAnswer {
    #[serde(flatten)]
    listed: Listed,
}

async fn calendar_list(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<CalendarAnswer>, AppError> {
    let days_ahead = days(&q, "days", 120, 7, 365);
    let past = days(&q, "past", 0, 0, 365);
    let (from, to) = (day_from_now(-past), day_from_now(days_ahead));
    let sources = state.metadata.sources();
    let fetch = state.metadata.fetch.clone();
    let all = q.get("platform").is_some_and(|p| p == "all");
    // The stores being down shouldn't hide the household's own dates.
    let mut listed = match state
        .discover
        .calendar
        .upcoming(&sources, fetch.as_ref(), days_ahead, all, past)
        .await
    {
        Ok(l) => l,
        Err(e) => Listed {
            items: vec![],
            source: String::new(),
            error: Some(e),
        },
    };
    let me = p.user.as_ref().map(|u| u.id);
    let admin = p.is_admin();
    let (f2, t2) = (from.clone(), to.clone());
    let (wished, wishlist, custom) = state
        .with_db(move |c, lib| {
            let keys: HashSet<String> = c
                .prepare("SELECT title_key FROM wishlist WHERE hidden = 0")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let list = crate::wishlist::list(c, lib)?;
            let custom: Vec<Entry> = c
                .prepare("SELECT id, title, date, note, url, created_by FROM calendar_entries WHERE date >= ? AND date <= ? ORDER BY date")?
                .query_map([&f2, &t2], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
                .collect::<rusqlite::Result<_>>()?;
            Ok((keys, list, custom))
        })
        .await?;
    let mut items: Vec<GameListing> = std::mem::take(&mut listed.items);
    for i in &mut items {
        i.wishlisted = Some(wished.contains(&title_key(&i.name)));
    }
    let known: HashSet<String> = items.iter().map(|i| title_key(&i.name)).collect();
    let blank = |provider: &str, id: String, name: String, date: String| GameListing {
        provider: provider.into(),
        provider_id: id,
        name,
        release_date: Some(date),
        date_text: None,
        cover_url: None,
        image_url: None,
        platforms: vec![],
        genres: vec![],
        url: None,
        library_id: None,
        wishlisted: None,
        note: None,
        can_delete: None,
    };
    // Wishlist games with a date in range that the release lists missed.
    for w in wishlist {
        let Some(date) = w.release_date.clone().filter(|d| !d.is_empty()) else {
            continue;
        };
        if date < from || date > to || known.contains(&title_key(&w.title)) {
            continue;
        }
        let mut l = blank("wishlist", w.id.to_string(), w.title, date);
        l.image_url = w.image;
        l.url = w.url;
        l.library_id = w.library_id;
        l.wishlisted = Some(true);
        items.push(l);
    }
    for (id, title, date, note, url, created_by) in custom {
        let mut l = blank("custom", id.to_string(), title, date);
        l.url = url;
        l.note = Some(note);
        l.can_delete = Some(admin || (me.is_some() && me == created_by));
        items.push(l);
    }
    items.sort_by(|a, b| {
        a.release_date
            .as_deref()
            .unwrap_or("9999")
            .cmp(b.release_date.as_deref().unwrap_or("9999"))
    });
    let before: Vec<Option<String>> = items.iter().map(|i| i.library_id.clone()).collect();
    mark_library(&mut items, &library_games(&state).await?);
    for (i, was) in items.iter_mut().zip(before) {
        if i.library_id.is_none() {
            i.library_id = was;
        }
    }
    listed.items = items;
    Ok(Json(CalendarAnswer { listed }))
}

/// Dates added by people in the household: a launch party, a beta weekend, a sale.
async fn add_entry(
    State(state): State<AppState>,
    p: Principal,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, AppError> {
    grown_up(&p)?;
    let b = body.map(|b| b.0).unwrap_or(Value::Null);
    let title = js_string(b.get("title")).trim().to_string();
    let date = js_string(b.get("date"));
    if title.is_empty() {
        return Err(AppError::BadRequest("Give the entry a title".into()));
    }
    let shape = date.len() == 10
        && date.bytes().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                c == b'-'
            } else {
                c.is_ascii_digit()
            }
        });
    if !shape || date.parse::<jiff::civil::Date>().is_err() {
        return Err(AppError::BadRequest("Pick a date".into()));
    }
    let url = js_string(b.get("url")).trim().to_string();
    let lower = url.to_ascii_lowercase();
    if !url.is_empty() && !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err(AppError::BadRequest(
            "Links need to start with http:// or https://".into(),
        ));
    }
    let note: String = js_string(b.get("note")).trim().chars().take(500).collect();
    let title: String = title.chars().take(200).collect();
    let by = p.user.as_ref().map(|u| u.id);
    let id = state
        .with_db(move |c, _| {
            Ok(c.query_row(
                "INSERT INTO calendar_entries (title, date, note, url, created_by, created_at) VALUES (?, ?, ?, ?, ?, ?) RETURNING id",
                rusqlite::params![
                    title,
                    date,
                    (!note.is_empty()).then_some(note),
                    (!url.is_empty()).then_some(url),
                    by,
                    crate::scanner::now()
                ],
                |r| r.get::<_, i64>(0),
            )?)
        })
        .await?;
    Ok(Json(json!({ "id": id })))
}

async fn delete_entry(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let id: Option<i64> = id
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.fract() == 0.0)
        .map(|n| n as i64);
    let me = p.user.as_ref().map(|u| u.id);
    let admin = p.is_admin();
    state
        .with_db(move |c, _| {
            use rusqlite::OptionalExtension;
            let row: Option<Option<i64>> = match id {
                Some(id) => c
                    .query_row("SELECT created_by FROM calendar_entries WHERE id = ?", [id], |r| {
                        r.get(0)
                    })
                    .optional()?,
                None => None,
            };
            let Some(created_by) = row else {
                return Err(AppError::NotFound("No such entry".into()));
            };
            if !admin && (me.is_none() || me != created_by) {
                return Err(AppError::status(
                    403,
                    "Only the person who added it (or an admin) can remove it",
                ));
            }
            c.execute("DELETE FROM calendar_entries WHERE id = ?", [id])?;
            Ok(())
        })
        .await?;
    Ok(Json(json!({ "ok": true })))
}

fn upstream(e: String) -> AppError {
    AppError::status(502, e)
}

async fn discover(State(state): State<AppState>, _: Principal) -> Result<Json<Value>, AppError> {
    let sources = state.metadata.sources();
    let mut recent = state
        .discover
        .calendar
        .recent(&sources, state.metadata.fetch.as_ref(), 90)
        .await
        .map_err(upstream)?;
    mark_library(&mut recent.items, &library_games(&state).await?);
    Ok(Json(json!({ "recent": recent })))
}

/// One game's page in Discover: details, screenshots and trailer from the service that listed it.
async fn discover_game(
    State(state): State<AppState>,
    p: Principal,
    Path((provider, id)): Path<(String, String)>,
) -> Result<Json<GameInfo>, AppError> {
    if !["igdb", "rawg", "steam"].contains(&provider.as_str()) {
        return Err(AppError::NotFound("Unknown source".into()));
    }
    let sources = state.metadata.sources();
    let info = state
        .discover
        .calendar
        .info(&sources, state.metadata.fetch.as_ref(), &provider, &id)
        .await
        .map_err(upstream)?;
    let Some(mut info) = info else {
        return Err(AppError::NotFound("Game not found".into()));
    };
    if p.kid_mode && kid_safe_from_ratings(&info.age_ratings) == Some(false) {
        return Err(AppError::status(403, "This game is rated for older players"));
    }
    let mut one = [info.listing.clone()];
    mark_library(&mut one, &library_games(&state).await?);
    info.listing.library_id = one[0].library_id.take();
    Ok(Json(info))
}

/// Any game the metadata services know, not just the library.
async fn discover_search(
    State(state): State<AppState>,
    _: Principal,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Vec<GameListing>>, AppError> {
    let q = q.get("q").map(|s| s.trim().to_string()).unwrap_or_default();
    if q.is_empty() {
        return Ok(Json(vec![]));
    }
    let (candidates, failed) = state
        .metadata_search_all(&q, None, None, crate::metadata::SEARCH_BUDGET)
        .await;
    // Only an error when no source answered at all; a slow source just drops out.
    let asked = {
        let live = state.settings.get();
        crate::metadata::ordered(&live, &state.metadata.sources(), false).len()
    };
    if candidates.is_empty() && !failed.is_empty() && failed.len() == asked {
        let list: Vec<String> = failed.iter().map(|(p, e)| format!("{p} ({e})")).collect();
        return Err(AppError::status(
            502,
            format!("No game source answered: {}", list.join(", ")),
        ));
    }
    let mut listings: Vec<GameListing> = candidates
        .into_iter()
        .map(|c| GameListing {
            url: (c.provider == "steam").then(|| format!("https://store.steampowered.com/app/{}/", c.provider_id)),
            date_text: c.year.map(|y| y.to_string()),
            provider: c.provider,
            provider_id: c.provider_id,
            name: c.name,
            release_date: None,
            cover_url: c.cover_url,
            image_url: None,
            platforms: vec![],
            genres: vec![],
            // Discover search results open the in-app page, which loads the rest.
            library_id: None,
            wishlisted: None,
            note: None,
            can_delete: None,
        })
        .collect();
    mark_library(&mut listings, &library_games(&state).await?);
    Ok(Json(listings))
}

/// How long to beat, in hours: HowLongToBeat, else IGDB (with IGDB keys).
async fn time_to_beat(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<Option<TimeToBeat>>, AppError> {
    let g = state.visible_game(&p, id).await?;
    let provider_id = g
        .metadata
        .as_ref()
        .filter(|m| m.provider == "igdb")
        .map(|m| m.provider_id.clone());
    let use_hltb = state
        .with_db(|c, _| Ok(crate::downloads::settings::load(c)?))
        .await?
        .hltb
        .get("enabled")
        != Some(&Value::Bool(false));
    let sources = state.metadata.sources();
    let d = &state.discover;
    hltb::time_to_beat(
        &d.hltb,
        &d.igdb_times,
        use_hltb,
        &sources,
        state.metadata.fetch.as_ref(),
        provider_id.as_deref(),
        &g.summary.title,
    )
    .await
    .map(Json)
    .map_err(AppError::BadRequest)
}

fn itch_key(s: &crate::downloads::settings::ConnectorSettings) -> String {
    s.itch["apiKey"].as_str().unwrap_or_default().to_string()
}

/// Free games to claim this week, from each store's own listings.
async fn free_games(State(state): State<AppState>, _: Principal) -> Result<Json<freegames::FreeGamesResult>, AppError> {
    let s = state.with_db(|c, _| Ok(crate::downloads::settings::load(c)?)).await?;
    let fetch = state.metadata.fetch.clone();
    Ok(Json(
        state.discover.free.list(fetch.as_ref(), !itch_key(&s).is_empty()).await,
    ))
}

/// Admin: download a free itch.io game straight into the library.
async fn add_itch_game(State(state): State<AppState>, _: Admin, Body(body): Body) -> Result<Json<Value>, AppError> {
    let url = match &body["url"] {
        Value::String(u) if !u.is_empty() => u.clone(),
        _ => return Err(AppError::BadRequest("Which game?".into())),
    };
    let s = state.with_db(|c, _| Ok(crate::downloads::settings::load(c)?)).await?;
    let fetch = state.metadata.fetch.clone();
    let folder = state
        .discover
        .free
        .add_itch_game(fetch.as_ref(), &itch_key(&s), &url, state.library.games_dir())
        .await
        .map_err(AppError::BadRequest)?;
    state.rescan().await?;
    Ok(Json(json!({ "folder": folder.to_string_lossy() })))
}

async fn video_rows(State(state): State<AppState>, p: Principal) -> Result<Json<videos::VideoRows>, AppError> {
    grown_up(&p)?;
    let groups = state.with_db(|c, _| Ok(videos::groups(c)?)).await?;
    let fetch = state.metadata.fetch.clone();
    Ok(Json(state.discover.videos.rows(fetch.as_ref(), groups, 24).await))
}

async fn video_groups(State(state): State<AppState>, _: Principal) -> Result<Json<Vec<videos::VideoGroup>>, AppError> {
    Ok(Json(state.with_db(|c, _| Ok(videos::groups(c)?)).await?))
}

async fn save_video_groups(
    State(state): State<AppState>,
    _: Admin,
    Body(body): Body,
) -> Result<Json<Vec<videos::VideoGroup>>, AppError> {
    let input: Vec<videos::GroupInput> = match &body["groups"] {
        Value::Null => Vec::new(),
        v => serde_json::from_value(v.clone()).map_err(|e| AppError::BadRequest(e.to_string()))?,
    };
    let current = state.with_db(|c, _| Ok(videos::groups(c)?)).await?;
    let fetch = state.metadata.fetch.clone();
    let groups = state
        .discover
        .videos
        .prepare(fetch.as_ref(), current, input)
        .await
        .map_err(AppError::BadRequest)?;
    let saved = groups.clone();
    state.with_db(move |c, _| Ok(videos::store(c, &saved)?)).await?;
    Ok(Json(groups))
}

/// Latest update notes from the game's Steam news feed; empty when the game isn't on Steam.
async fn game_updates(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let g = state.visible_game(&p, id).await?;
    let Some(app_id) = g
        .metadata
        .as_ref()
        .and_then(|m| m.steam_app_id.clone())
        .filter(|a| !a.is_empty())
    else {
        return Ok(Json(json!({ "source": null, "items": [] })));
    };
    Ok(Json(
        match state.news.for_steam_app(state.metadata.fetch.as_ref(), &app_id).await {
            Ok(items) => json!({ "source": "Steam", "items": items }),
            Err(e) => json!({ "source": "Steam", "items": [], "error": e }),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_counts_read_like_javascript_numbers() {
        let q = |v: &str| HashMap::from([("days".to_string(), v.to_string())]);
        assert_eq!(days(&q(""), "days", 120, 7, 365), 120);
        assert_eq!(days(&q("abc"), "days", 120, 7, 365), 120);
        assert_eq!(days(&q("3"), "days", 120, 7, 365), 7);
        assert_eq!(days(&q("9999"), "days", 120, 7, 365), 365);
        assert_eq!(days(&HashMap::new(), "past", 0, 0, 365), 0);
    }
}
