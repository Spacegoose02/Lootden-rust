//! Family game night: port of packages/server/src/users/gamenight.ts and routes/gamenight.ts,
//! plus the Den Duty family wall summary from routes/screenshots.ts (it shows the next night).
//!
//! A picker suggests games everyone chosen can play together (co-op and party games, kid-safe
//! when a kid plays, already installed for most of them), nights get planned, and a calendar
//! feed Den Duty (or any calendar) can subscribe to lists them.

use std::collections::{HashMap, HashSet};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use lootden_shared::collate::locale_compare;
use lootden_shared::family::{js_number, js_string, truthy};
use lootden_shared::organize::slice_utf16;
use lootden_shared::presence::{ics_text, played_for};
use lootden_shared::{ControllerSupport, GameSummary};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::auth::Principal;
use crate::family::{self, now_ms, parse_ms, zoned_parts};
use crate::http::{Admin, AppError, Body, uri_component};
use crate::library::{GameQuery, Library};
use crate::scanner::now;
use crate::screenshots::{self, ListOpts};
use crate::{AppState, denduty, users};

const FEED_KEY: &str = "gamenight_feed";

#[derive(Debug, Clone, Serialize)]
pub struct NightPlayer {
    pub id: i64,
    pub name: String,
    pub avatar: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NightGame {
    pub id: String,
    pub title: String,
    pub cover_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NightGoal {
    pub id: String,
    pub title: String,
    pub icon: String,
}

/// A planned family game night.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameNight {
    pub id: i64,
    pub title: String,
    /// YYYY-MM-DD and HH:MM in the household's time zone.
    pub date: String,
    pub time: String,
    pub players: Vec<NightPlayer>,
    pub game: Option<NightGame>,
    pub note: Option<String>,
    /// The Den Duty family goal that earned it.
    pub goal: Option<NightGoal>,
    pub created_by: Option<String>,
}

/// A game the picker suggests for the players chosen, with why.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameNightPick {
    pub id: String,
    pub title: String,
    pub cover_url: Option<String>,
    pub together: Vec<String>,
    pub installed_for: i64,
    pub players: i64,
    pub reasons: Vec<String>,
    pub score: i64,
}

struct Row {
    id: i64,
    title: String,
    day: String,
    time: String,
    players: String,
    game_id: Option<String>,
    game_title: Option<String>,
    note: Option<String>,
    goal_id: Option<String>,
    goal_title: Option<String>,
    goal_icon: Option<String>,
    created_by: Option<i64>,
}

fn from_row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get("id")?,
        title: r.get("title")?,
        day: r.get("day")?,
        time: r.get("time")?,
        players: r.get("players")?,
        game_id: r.get("game_id")?,
        game_title: r.get("game_title")?,
        note: r.get("note")?,
        goal_id: r.get("goal_id")?,
        goal_title: r.get("goal_title")?,
        goal_icon: r.get("goal_icon")?,
        created_by: r.get("created_by")?,
    })
}

/// The TS TOGETHER_TAGS labels.
fn together_label(tag: &str) -> String {
    match tag {
        "couch" => "Couch co-op",
        "split" => "Split screen",
        "coop" => "Co-op",
        "online" => "Online",
        "party" => "Party",
        other => other,
    }
    .to_string()
}

fn js_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

/// Whole-number ids from a request's list, as `list.map(Number)` with the non-numbers dropped.
fn ids_of(v: Option<&Value>) -> Vec<i64> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| js_number(x).filter(|n| n.fract() == 0.0).map(|n| n as i64))
                .collect()
        })
        .unwrap_or_default()
}

fn today(c: &Connection) -> rusqlite::Result<String> {
    Ok(zoned_parts(now_ms(), &family::time_zone(c)?).date)
}

/// Games for these players, best first.
pub fn suggest(
    c: &Connection,
    lib: &Library,
    player_ids: &[i64],
    limit: usize,
) -> Result<Vec<GameNightPick>, AppError> {
    let mut seen = HashSet::new();
    let mut players = Vec::new();
    for id in player_ids {
        if seen.insert(*id)
            && let Some(u) = users::by_id(c, *id)?
        {
            players.push(u);
        }
    }
    if players.is_empty() {
        return Err(AppError::BadRequest("Pick who's playing first".into()));
    }
    let kids = players.iter().any(|p| p.kid_mode);
    let mut installed: HashMap<String, HashSet<i64>> = HashMap::new();
    let marks = vec!["?"; players.len()].join(",");
    let sql = format!(
        "SELECT game_id, user_id FROM user_games WHERE installed_at IS NOT NULL AND uninstalled_at IS NULL AND user_id IN ({marks})"
    );
    let mut stmt = c.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(players.iter().map(|p| p.id)), |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    })?;
    for r in rows {
        let (g, u) = r?;
        installed.entry(g).or_default().insert(u);
    }
    let n = players.len() as i64;
    let q = GameQuery {
        kind: Some("game".into()),
        kid_safe: kids,
        ..Default::default()
    };
    let mut picks = Vec::new();
    for g in lib.list(c, &q)? {
        let together = &g.together;
        // One player: anything goes. More: it has to be a game to play together.
        if n > 1 && together.is_empty() {
            continue;
        }
        let have = installed.get(&g.id).map_or(0, |s| s.len() as i64);
        let mut reasons = Vec::new();
        let mut score = 0;
        let has = |t: &str| together.iter().any(|x| x == t);
        if has("couch") || has("split") {
            score += 30;
            reasons.push("Everyone on one screen".to_string());
        } else if !together.is_empty() {
            score += 15;
        }
        if has("party") && n >= 3 {
            score += 10;
            reasons.push(format!("Party game for {n}"));
        }
        if have > 0 {
            score += js_round(have as f64 / n as f64 * 30.0);
            reasons.push(if have == n {
                "Installed for everyone".into()
            } else {
                format!("Installed for {have} of {n}")
            });
        }
        if kids {
            reasons.push("Kid-safe".into());
        }
        if let Some(r) = g.rating.filter(|r| *r != 0) {
            score += js_round(r as f64 / 10.0);
        }
        if g.controller_support == Some(ControllerSupport::Full) {
            score += 5;
            reasons.push("Plays with controllers".into());
        }
        picks.push(GameNightPick {
            together: together.iter().map(|t| together_label(t)).collect(),
            id: g.id,
            title: g.title,
            cover_url: g.cover_url,
            installed_for: have,
            players: n,
            reasons,
            score,
        });
    }
    picks.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| locale_compare(&a.title, &b.title)));
    picks.truncate(limit);
    Ok(picks)
}

fn game_of(c: &Connection, lib: &Library, id: &str) -> rusqlite::Result<Option<GameSummary>> {
    Ok(lib.get(c, id)?.map(|d| d.summary))
}

fn view(c: &Connection, lib: &Library, r: &Row) -> rusqlite::Result<GameNight> {
    let game = match r.game_id.as_deref().filter(|g| !g.is_empty()) {
        Some(id) => {
            let g = game_of(c, lib, id)?;
            Some(NightGame {
                id: id.to_string(),
                title: g
                    .as_ref()
                    .map(|g| g.title.clone())
                    .or_else(|| r.game_title.clone())
                    .unwrap_or_else(|| "A game".into()),
                cover_url: g.and_then(|g| g.cover_url),
            })
        }
        None => None,
    };
    let mut players = Vec::new();
    for id in serde_json::from_str::<Vec<i64>>(&r.players).unwrap_or_default() {
        if let Some(u) = users::by_id(c, id)? {
            players.push(NightPlayer {
                id: u.id,
                name: u.display_name,
                avatar: u.avatar,
            });
        }
    }
    let created_by = match r.created_by {
        Some(id) => users::by_id(c, id)?.map(|u| u.display_name),
        None => None,
    };
    Ok(GameNight {
        id: r.id,
        title: r.title.clone(),
        date: r.day.clone(),
        time: r.time.clone(),
        players,
        game,
        note: r.note.clone(),
        goal: r.goal_id.as_ref().filter(|g| !g.is_empty()).map(|id| NightGoal {
            id: id.clone(),
            title: r.goal_title.clone().unwrap_or_default(),
            icon: r.goal_icon.clone().unwrap_or_else(|| "🏆".into()),
        }),
        created_by,
    })
}

/// Coming up, then the last two weeks' (newest first).
pub fn list(c: &Connection, lib: &Library) -> rusqlite::Result<(Vec<GameNight>, Vec<GameNight>)> {
    let today = today(c)?;
    let rows: Vec<Row> = c
        .prepare("SELECT * FROM game_nights WHERE day >= date(?, '-14 days') ORDER BY day, time")?
        .query_map([&today], from_row)?
        .collect::<Result<_, _>>()?;
    let mut upcoming = Vec::new();
    let mut past = Vec::new();
    for r in &rows {
        if r.day >= today {
            upcoming.push(view(c, lib, r)?);
        }
    }
    for r in rows.iter().rev() {
        if r.day < today {
            past.push(view(c, lib, r)?);
        }
    }
    Ok((upcoming, past))
}

/// The next one, for Home and the Den Duty wall.
pub fn next(c: &Connection, lib: &Library) -> rusqlite::Result<Option<GameNight>> {
    Ok(list(c, lib)?.0.into_iter().next())
}

/// YYYY-MM-DD that `Date.parse` takes (V8 allows any day up to 31 in any month).
fn valid_day(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let digits = |r: std::ops::Range<usize>| s[r].bytes().all(|x| x.is_ascii_digit());
    if !(digits(0..4) && digits(5..7) && digits(8..10)) {
        return false;
    }
    let month: u32 = s[5..7].parse().unwrap_or(0);
    let day: u32 = s[8..10].parse().unwrap_or(0);
    (1..=12).contains(&month) && (1..=31).contains(&day)
}

/// HH:MM, 00:00 to 23:59.
fn valid_time(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 5
        && b[2] == b':'
        && s[0..2].parse::<u32>().is_ok_and(|h| h < 24)
        && s[3..5].parse::<u32>().is_ok_and(|m| m < 60)
        && s.bytes().enumerate().all(|(i, x)| i == 2 || x.is_ascii_digit())
}

pub fn create(c: &Connection, lib: &Library, by: i64, input: &Value) -> Result<GameNight, AppError> {
    let bad = |m: &str| AppError::BadRequest(m.into());
    let date = js_string(input.get("date"));
    let time = match input.get("time") {
        None | Some(Value::Null) => "19:00".to_string(),
        Some(t) => js_string(Some(t)),
    };
    if !valid_day(&date) {
        return Err(bad("Pick a day"));
    }
    if date < today(c)? {
        return Err(bad("That day has been and gone"));
    }
    if !valid_time(&time) {
        return Err(bad("Pick a time, like 19:00"));
    }
    let mut players: Vec<i64> = Vec::new();
    for id in ids_of(input.get("players")) {
        if !players.contains(&id) && users::by_id(c, id)?.is_some() {
            players.push(id);
        }
    }
    if players.is_empty() {
        return Err(bad("Pick who's playing"));
    }
    let (mut game_id, mut game_title) = (None, None);
    if let Some(g) = input.get("gameId").filter(|g| truthy(g)) {
        let g = game_of(c, lib, &js_string(Some(g)))?.ok_or_else(|| bad("No such game"))?;
        (game_id, game_title) = (Some(g.id), Some(g.title));
    }
    let mut goal = None;
    if let Some(want) = input.get("goalId").filter(|g| truthy(g)) {
        let want = js_string(Some(want));
        let found = denduty::goals_reached(c)?
            .into_iter()
            .find(|x| x.id == want)
            .ok_or_else(|| bad("That Den Duty goal isn't one reached lately"))?;
        goal = Some(found);
    }
    let typed = slice_utf16(js_string(input.get("title")).trim(), 80);
    let title = if !typed.is_empty() {
        typed
    } else if let Some(g) = &goal {
        format!("{} Game night: {}", g.icon, g.title)
    } else {
        "🎮 Family game night".into()
    };
    let note = Some(slice_utf16(js_string(input.get("note")).trim(), 300)).filter(|n| !n.is_empty());
    let r = c.query_row(
        "INSERT INTO game_nights (title, day, time, players, game_id, game_title, note, goal_id, goal_title, goal_icon, created_by, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING *",
        params![
            title,
            date,
            time,
            serde_json::to_string(&players).unwrap_or_default(),
            game_id,
            game_title,
            note,
            goal.as_ref().map(|g| g.id.clone()),
            goal.as_ref().map(|g| g.title.clone()),
            goal.as_ref().map(|g| g.icon.clone()),
            by,
            now()
        ],
        from_row,
    )?;
    // The TS app's Discord webhook posts new nights; that integration is ported with the others.
    Ok(view(c, lib, &r)?)
}

/// A night due for its reminder, and how soon it starts.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DueNight {
    #[serde(flatten)]
    pub night: GameNight,
    pub in_minutes: i64,
}

/// Nights starting within the next `minutes` that haven't had their reminder; marked as reminded.
pub fn due_reminders(c: &Connection, lib: &Library, minutes: i64) -> rusqlite::Result<Vec<DueNight>> {
    let tz = family::time_zone(c)?;
    let t = now_ms();
    let now_parts = zoned_parts(t, &tz);
    // A night just after midnight is reminded the evening before, so tomorrow counts too when the window reaches it.
    let end_day = zoned_parts(t + minutes * 60_000, &tz).date;
    let days = if end_day == now_parts.date {
        vec![now_parts.date.clone()]
    } else {
        vec![now_parts.date.clone(), end_day]
    };
    let mut out = Vec::new();
    for day in days {
        let rows: Vec<Row> = c
            .prepare("SELECT * FROM game_nights WHERE day = ? AND reminded_at IS NULL")?
            .query_map([&day], from_row)?
            .collect::<Result<_, _>>()?;
        for r in rows {
            let mut hm = r.time.split(':').map(|x| x.parse::<i64>().unwrap_or(0));
            let (h, m) = (hm.next().unwrap_or(0), hm.next().unwrap_or(0));
            let in_seconds =
                (if r.day == now_parts.date { 0 } else { 86_400 }) + h * 3600 + m * 60 - now_parts.seconds as i64;
            if in_seconds <= 0 || in_seconds > minutes * 60 {
                continue;
            }
            c.execute(
                "UPDATE game_nights SET reminded_at = ? WHERE id = ?",
                params![now(), r.id],
            )?;
            out.push(DueNight {
                night: view(c, lib, &r)?,
                in_minutes: js_round(in_seconds as f64 / 60.0),
            });
        }
    }
    Ok(out)
}

/// Adds someone to a planned night or takes them off it. The last player can't leave; delete
/// the night instead.
pub fn set_player(c: &Connection, lib: &Library, id: i64, user_id: i64, going: bool) -> Result<GameNight, AppError> {
    let bad = |m: &str| AppError::BadRequest(m.into());
    let mut r = c
        .query_row("SELECT * FROM game_nights WHERE id = ?", [id], from_row)
        .optional()?
        .ok_or_else(|| bad("No such game night"))?;
    if users::by_id(c, user_id)?.is_none() {
        return Err(bad("No such profile"));
    }
    let players: Vec<i64> = serde_json::from_str(&r.players).unwrap_or_default();
    let mut next: Vec<i64> = Vec::new();
    if going {
        for p in players.iter().chain([&user_id]) {
            if !next.contains(p) {
                next.push(*p);
            }
        }
    } else {
        next = players.iter().copied().filter(|p| *p != user_id).collect();
    }
    if next.is_empty() {
        return Err(bad("A game night needs at least one player"));
    }
    r.players = serde_json::to_string(&next).unwrap_or_default();
    if next.len() != players.len() {
        c.execute(
            "UPDATE game_nights SET players = ? WHERE id = ?",
            params![r.players, id],
        )?;
    }
    Ok(view(c, lib, &r)?)
}

/// Den Duty family goals reached lately that no game night used yet.
pub fn goals_to_celebrate(c: &Connection) -> rusqlite::Result<Vec<denduty::Goal>> {
    let used: HashSet<String> = c
        .prepare("SELECT goal_id FROM game_nights WHERE goal_id IS NOT NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(denduty::goals_reached(c)?
        .into_iter()
        .filter(|g| !used.contains(&g.id))
        .collect())
}

/// The secret in the feed's address; made on first use.
pub fn feed_key(c: &Connection) -> rusqlite::Result<String> {
    let have: Option<String> = c
        .query_row("SELECT value FROM settings WHERE key = ?", [FEED_KEY], |r| r.get(0))
        .optional()?;
    if let Some(k) = have {
        return Ok(k);
    }
    use base64::Engine;
    let key = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(crate::auth::random_bytes::<18>());
    c.execute(
        "INSERT INTO settings (key, value) VALUES (?, ?)",
        params![FEED_KEY, key],
    )?;
    Ok(key)
}

pub fn reset_feed_key(c: &Connection) -> rusqlite::Result<String> {
    c.execute("DELETE FROM settings WHERE key = ?", [FEED_KEY])?;
    feed_key(c)
}

/// iCalendar for the next game nights (local times, two hours each).
pub fn ics(c: &Connection, lib: &Library, public_url: &str) -> rusqlite::Result<String> {
    // 2026-12-20T03:15:00.123Z -> 20261220T031500Z
    let iso = now();
    let stamp = format!("{}Z", iso[..19].replace(['-', ':'], ""));
    let tz = family::time_zone(c)?;
    let mut lines: Vec<String> = [
        "BEGIN:VCALENDAR",
        "VERSION:2.0",
        "PRODID:-//LootDen//Game nights//EN",
        "CALSCALE:GREGORIAN",
        "X-WR-CALNAME:LootDen game nights",
    ]
    .map(String::from)
    .to_vec();
    lines.push(format!("X-WR-TIMEZONE:{tz}"));
    for n in list(c, lib)?.0 {
        let start = format!("{}T{}00", n.date.replace('-', ""), n.time.replacen(':', "", 1));
        let names: Vec<&str> = n.players.iter().map(|p| p.name.as_str()).collect();
        let desc: Vec<String> = [
            n.game.as_ref().map(|g| format!("Playing: {}", g.title)),
            Some(format!("Players: {}", names.join(", "))),
            n.goal
                .as_ref()
                .map(|g| format!("Earned in Den Duty: {} {}", g.icon, g.title)),
            n.note.clone(),
        ]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
        lines.extend([
            "BEGIN:VEVENT".to_string(),
            format!("UID:gamenight-{}@lootden", n.id),
            format!("DTSTAMP:{stamp}"),
            format!("DTSTART;TZID={tz}:{start}"),
            "DURATION:PT2H".to_string(),
            format!("SUMMARY:{}", ics_text(&n.title)),
            format!("DESCRIPTION:{}", ics_text(&desc.join("\n"))),
        ]);
        if !public_url.is_empty() {
            lines.push(format!("URL:{}/game-night", public_url.trim_end_matches('/')));
        }
        lines.push("END:VEVENT".into());
    }
    lines.push("END:VCALENDAR".into());
    Ok(lines.join("\r\n") + "\r\n")
}

// ---- Routes ---------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/game-nights", get(get_list).post(post_create))
        .route("/api/game-nights/suggest", post(post_suggest))
        .route("/api/game-nights/share-pick", post(share_pick))
        .route("/api/game-nights/{id}/players/{user_id}", put(put_player))
        .route("/api/game-nights/{id}", axum::routing::delete(remove))
        .route("/api/game-nights/feed/reset", post(reset_feed))
        .route("/api/game-nights/feed/{key}/game-nights.ics", get(feed))
        .route("/api/family/wall", get(wall))
}

fn feed_path(key: &str) -> String {
    format!("/api/game-nights/feed/{key}/game-nights.ics")
}

fn id_of(s: &str) -> i64 {
    js_number(&Value::String(s.into()))
        .filter(|n| n.fract() == 0.0)
        .map_or(-1, |n| n as i64)
}

/// Kids see what's planned, but not the names of games they couldn't open.
fn hide_for(c: &Connection, lib: &Library, kid: bool, mut n: GameNight) -> rusqlite::Result<GameNight> {
    if !kid {
        return Ok(n);
    }
    if let Some(g) = &n.game
        && game_of(c, lib, &g.id)?.and_then(|g| g.kid_safe) != Some(true)
    {
        n.game = Some(NightGame {
            id: String::new(),
            title: "A grown-up game".into(),
            cover_url: None,
        });
    }
    Ok(n)
}

async fn get_list(State(state): State<AppState>, p: Principal) -> Result<Json<Value>, AppError> {
    let (admin, kid) = (p.is_admin(), p.kid_mode);
    state
        .with_db(move |c, lib| {
            let (upcoming, past) = list(c, lib)?;
            let hide = |v: Vec<GameNight>| -> rusqlite::Result<Vec<GameNight>> {
                v.into_iter().map(|n| hide_for(c, lib, kid, n)).collect()
            };
            Ok(json!({
                // The day and time of each night are in this zone (the household's).
                "timeZone": family::time_zone(c)?,
                "upcoming": hide(upcoming)?,
                "past": hide(past)?,
                "goals": goals_to_celebrate(c)?,
                "canPlan": admin,
                "canShare": admin && !crate::alerts::chat_webhook(c)?.is_empty(),
                "feed": if admin { Some(feed_path(&feed_key(c)?)) } else { None },
            }))
        })
        .await
        .map(Json)
}

/// Games for the players picked.
async fn post_suggest(
    State(state): State<AppState>,
    p: Principal,
    Body(body): Body,
) -> Result<Json<Vec<GameNightPick>>, AppError> {
    let ids = ids_of(body.get("players"));
    state
        .with_db(move |c, lib| {
            let picks = suggest(c, lib, &ids, 12)?;
            if !p.kid_mode {
                return Ok(picks);
            }
            let mut out = Vec::new();
            for g in picks {
                if game_of(c, lib, &g.id)?.and_then(|x| x.kid_safe) == Some(true) {
                    out.push(g);
                }
            }
            Ok(out)
        })
        .await
        .map(Json)
}

async fn post_create(
    State(state): State<AppState>,
    Admin(p): Admin,
    Body(body): Body,
) -> Result<Json<GameNight>, AppError> {
    let by = p.user.as_ref().map_or(0, |u| u.id);
    let night = state.with_db(move |c, lib| create(c, lib, by, &body)).await?;
    // Posted to the family Discord channel when that's set up (TS `gameNights.onCreated`).
    let (s, n) = (state.clone(), night.clone());
    tokio::spawn(async move { crate::integrations::discord::game_night(&s, &n, None).await });
    state.tell_pages("playing", false);
    Ok(Json(night))
}

/// Shares a Surprise us pick into the family chat, through the chat webhook.
async fn share_pick(State(state): State<AppState>, _: Admin, Body(body): Body) -> Result<Json<Value>, AppError> {
    let game_id = body.get("gameId").and_then(Value::as_str).map(String::from);
    let ids = ids_of(body.get("players"));
    let (game, names) = state
        .with_db(move |c, lib| {
            let game = match &game_id {
                Some(id) => game_of(c, lib, id)?,
                None => None,
            };
            let mut names = Vec::new();
            for id in ids {
                if let Some(u) = users::by_id(c, id)? {
                    names.push(if u.display_name.is_empty() {
                        u.username
                    } else {
                        u.display_name
                    });
                }
            }
            Ok((game, names))
        })
        .await?;
    let game = game.ok_or_else(|| AppError::NotFound("No such game".into()))?;
    let who = match names.as_slice() {
        [] => None,
        [one] => Some(one.clone()),
        [rest @ .., last] => Some(format!("{} and {last}", rest.join(", "))),
    };
    let public = state.settings.get().public_url;
    let base = public.trim_end_matches('/');
    let first = format!(
        "🎰 Surprise us picked {}{}!",
        game.title,
        who.map(|w| format!(" for {w}")).unwrap_or_default()
    );
    let mut text = first;
    if !base.is_empty() {
        text.push_str(&format!("\n{base}/games/{}", uri_component(&game.id)));
    }
    state.chat(&text).await.map_err(|e| AppError::status(502, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// Joining or leaving a night: an admin (or Dendrop's link, with an admin token) for anyone;
/// anyone else for themselves.
async fn put_player(
    State(state): State<AppState>,
    p: Principal,
    Path((id, user_id)): Path<(String, String)>,
    Body(body): Body,
) -> Result<Json<GameNight>, AppError> {
    let user_id = id_of(&user_id);
    if !p.is_admin() && p.user.as_ref().map(|u| u.id) != Some(user_id) {
        return Err(AppError::status(403, "You can only change your own place"));
    }
    let going = body.get("going") != Some(&Value::Bool(false));
    state
        .with_db(move |c, lib| set_player(c, lib, id_of(&id), user_id, going))
        .await
        .map(Json)
}

async fn remove(State(state): State<AppState>, _: Admin, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    state
        .with_db(move |c, _| {
            if c.execute("DELETE FROM game_nights WHERE id = ?", [id_of(&id)])? == 0 {
                return Err(AppError::NotFound("No such game night".into()));
            }
            Ok(json!({ "ok": true }))
        })
        .await?;
    state.tell_pages("playing", false);
    Ok(Json(json!({ "ok": true })))
}

async fn reset_feed(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    state
        .with_db(|c, _| Ok(json!({ "feed": feed_path(&reset_feed_key(c)?) })))
        .await
        .map(Json)
}

/// The calendar feed: public, with a secret in the address (Den Duty and calendar apps can't sign in).
async fn feed(State(state): State<AppState>, Path(key): Path<String>) -> Result<Response, AppError> {
    let public = state.settings.get().public_url;
    let body = state
        .with_db(move |c, lib| {
            let want = feed_key(c)?;
            if !crate::auth::safe_equal(key.as_bytes(), want.as_bytes()) {
                return Err(AppError::NotFound("Not found".into()));
            }
            Ok(ics(c, lib, &public)?)
        })
        .await?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/calendar; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response())
}

/// For the Den Duty family wall (with a LootDen token, ideally a kid profile's so only kid-safe
/// things show): who plays what now, the next game night and the newest screenshots.
async fn wall(State(state): State<AppState>, p: Principal) -> Result<Json<Value>, AppError> {
    let v = screenshots::viewer(&p);
    let presence = state.presence.clone();
    state
        .with_db(move |c, lib| {
            let night = match next(c, lib)? {
                Some(n) => Some(hide_for(c, lib, v.kid, n)?),
                None => None,
            };
            let t = now_ms();
            let playing: Vec<Value> = presence
                .now_playing(c, lib, v)?
                .into_iter()
                .map(|n| {
                    let ms = t - parse_ms(&n.started_at).unwrap_or(t);
                    json!({ "name": n.name, "avatar": n.avatar, "title": n.title, "device": n.device, "startedAt": n.started_at, "playedFor": played_for(ms) })
                })
                .collect();
            let opts = ListOpts {
                limit: Some(12.0),
                ..Default::default()
            };
            let shots: Vec<Value> = screenshots::list(c, lib, &v, &opts)?
                .into_iter()
                .map(|s| {
                    json!({ "id": s.id, "imageUrl": s.image_url, "by": s.by.name, "game": s.game.map(|g| g.title), "caption": s.caption, "createdAt": s.created_at })
                })
                .collect();
            Ok(json!({ "nowPlaying": playing, "nextGameNight": night, "screenshots": shots }))
        })
        .await
        .map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_days_and_times_like_the_ts_app() {
        assert!(valid_day("2026-02-31"), "Date.parse rolls it over");
        assert!(!valid_day("2026-02-32"));
        assert!(!valid_day("2026-13-01"));
        assert!(!valid_day("2026-1-01"));
        assert!(valid_time("19:00"));
        assert!(valid_time("00:59"));
        assert!(!valid_time("24:00"));
        assert!(!valid_time("7:00"));
    }
}
