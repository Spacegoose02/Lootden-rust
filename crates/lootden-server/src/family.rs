//! Play time, limits and bonus time, pausing games, games a kid earns, achievements and
//! levels, celebrations and the weekly recap: port of packages/server/src/users/family.ts and
//! the routes in routes/family.ts (shelves are in [`crate::shelves`]). Days and weeks follow
//! the household's time zone.

use std::collections::{BTreeMap, HashMap, HashSet};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::{get, post, put},
};
use lootden_shared::GameSummary;
use lootden_shared::family::{
    ACHIEVEMENTS, AchievementView, Allowance, Level, PlayLimits, PlayerStats, RecapDay, RecapGame, RecapPlayer,
    RecapTopGame, TimeRequest, WeeklyRecap, ZonedParts, clean_limits, compute_allowance, js_number, level_for, xp_for,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::alerts::AlertMeta;
use crate::auth::Principal;
use crate::http::{Admin, AppError, Body, Person};
use crate::library::{GameQuery, Library};
use crate::scanner::now;
use crate::users::{self, UserRecord};
use crate::{AppState, requests};

const SETTINGS_KEY: &str = "family";
const PC_PLATFORM: &str = "pc";

// ---- Time --------------------------------------------------------------------------------

/// Milliseconds since 1970, now.
pub fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// An ISO time as JS `toISOString()` writes it.
pub fn iso(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms)
        .map(|t| t.strftime("%Y-%m-%dT%H:%M:%S.%3fZ").to_string())
        .unwrap_or_else(|_| now())
}

/// `Date.parse` for the times LootDen stores and apps send (RFC 3339 / ISO), or None.
pub fn parse_ms(s: &str) -> Option<i64> {
    s.parse::<jiff::Timestamp>()
        .map(|t| t.as_millisecond())
        .ok()
        .or_else(|| lootden_shared::organize::parse_iso_ms(s))
}

/// A time zone the runtime knows, else UTC.
pub fn valid_time_zone(tz: &str) -> String {
    if !tz.is_empty() && jiff::tz::db().get(tz).is_ok() {
        tz.to_string()
    } else {
        "UTC".into()
    }
}

/// The local date, time of day and weekday (0 = Sunday) of a moment in a time zone.
pub fn zoned_parts(ms: i64, tz: &str) -> ZonedParts {
    let zone = jiff::tz::db().get(tz).unwrap_or(jiff::tz::TimeZone::UTC);
    let t = jiff::Timestamp::from_millisecond(ms).unwrap_or_else(|_| jiff::Timestamp::now());
    let dt = t.to_zoned(zone).datetime();
    ZonedParts {
        date: format!("{:04}-{:02}-{:02}", dt.year(), dt.month(), dt.day()),
        seconds: i64::from(dt.hour()) * 3600 + i64::from(dt.minute()) * 60 + i64::from(dt.second()),
        weekday: dt.weekday().to_sunday_zero_offset() as u8,
    }
}

/// YYYY-MM-DD plus some days, by the calendar.
pub fn add_days(date: &str, days: i64) -> String {
    date.parse::<jiff::civil::Date>()
        .ok()
        .and_then(|d| d.checked_add(jiff::Span::new().days(days)).ok())
        .map(|d| d.to_string())
        .unwrap_or_else(|| date.to_string())
}

// ---- Settings ----------------------------------------------------------------------------

/// Household settings for the family features.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FamilySettings {
    /// The household's time zone, for days, weeks and bedtimes. Blank: the server's.
    pub time_zone: String,
    /// The desktop app keeps each profile's saves apart on shared PCs.
    pub separate_saves: bool,
}

fn setting(c: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    c.query_row("SELECT value FROM settings WHERE key = ?", [key], |r| r.get(0))
        .optional()
}

fn set_setting(c: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn settings(c: &Connection) -> rusqlite::Result<FamilySettings> {
    let v: Value = setting(c, SETTINGS_KEY)?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    Ok(FamilySettings {
        time_zone: match &v["timeZone"] {
            Value::String(s) => s.clone(),
            _ => String::new(),
        },
        separate_saves: v["separateSaves"].as_bool().unwrap_or(true),
    })
}

pub fn save_settings(c: &Connection, patch: &Value) -> Result<FamilySettings, AppError> {
    let cur = settings(c)?;
    let tz = match patch.get("timeZone") {
        None => cur.time_zone,
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Null) => "null".into(),
        Some(v) => v.to_string().trim().to_string(),
    };
    if !tz.is_empty() && valid_time_zone(&tz) != tz {
        return Err(AppError::BadRequest(format!(
            "{tz} isn't a time zone, like Europe/London or America/New_York"
        )));
    }
    let next = FamilySettings {
        time_zone: tz,
        separate_saves: match patch.get("separateSaves") {
            None => cur.separate_saves,
            Some(v) => v.as_bool() == Some(true),
        },
    };
    set_setting(c, SETTINGS_KEY, &serde_json::to_string(&next).unwrap_or_default())?;
    Ok(next)
}

/// The household's time zone, else the server's (TZ in the container), else UTC.
pub fn time_zone(c: &Connection) -> rusqlite::Result<String> {
    let set = settings(c)?.time_zone;
    let tz = if !set.is_empty() {
        set
    } else if let Some(env) = std::env::var("TZ").ok().filter(|s| !s.is_empty()) {
        env
    } else {
        jiff::tz::TimeZone::system().iana_name().unwrap_or("UTC").to_string()
    };
    Ok(valid_time_zone(&tz))
}

fn local_date(iso_time: &str, tz: &str) -> String {
    zoned_parts(parse_ms(iso_time).unwrap_or(0), tz).date
}

/// Today in the household's time zone, YYYY-MM-DD.
pub fn today(c: &Connection) -> rusqlite::Result<String> {
    Ok(zoned_parts(now_ms(), &time_zone(c)?).date)
}

// ---- Play sessions -----------------------------------------------------------------------

/// One finished session; `ended_at` lets a PC that was offline report when it really happened.
pub fn record_session(
    c: &Connection,
    user_id: i64,
    game_id: &str,
    device: &str,
    seconds: f64,
    ended_at: Option<&str>,
) -> rusqlite::Result<()> {
    let secs = if seconds.is_finite() {
        (seconds + 0.5).floor().clamp(0.0, 86_400.0) as i64
    } else {
        0
    };
    if secs < 1 {
        return Ok(());
    }
    let now = now_ms();
    // Only believe a time from the last month, and never one in the future.
    let end = ended_at
        .and_then(parse_ms)
        .filter(|t| *t <= now && *t > now - 31 * 86_400_000)
        .unwrap_or(now);
    let start = end - secs * 1000;
    // The energy the PC's smart plug measured over the session, when it has one.
    let energy = crate::integrations::power::between(c, device, &iso(start), &iso(end), now)?;
    let device: String = device.chars().take(100).collect();
    c.execute(
        "INSERT INTO play_sessions (user_id, game_id, device, seconds, started_at, ended_at, energy_wh) VALUES (?, ?, ?, ?, ?, ?, ?)",
        params![user_id, game_id, device, secs, iso(start), iso(end), energy],
    )?;
    Ok(())
}

struct Session {
    user_id: i64,
    game_id: String,
    seconds: i64,
    ended_at: String,
}

/// Sessions that ended in the last `days` days (a little extra either side for time zones).
fn sessions(c: &Connection, user_id: Option<i64>, since_days: i64) -> rusqlite::Result<Vec<Session>> {
    let since = iso(now_ms() - (since_days + 1) * 86_400_000);
    let sql = format!(
        "SELECT user_id, game_id, seconds, ended_at FROM play_sessions WHERE ended_at >= ?1 {} ORDER BY ended_at",
        if user_id.is_some() { "AND user_id = ?2" } else { "" }
    );
    let mut stmt = c.prepare(&sql)?;
    let map = |r: &rusqlite::Row| {
        Ok(Session {
            user_id: r.get(0)?,
            game_id: r.get(1)?,
            seconds: r.get(2)?,
            ended_at: r.get(3)?,
        })
    };
    match user_id {
        Some(u) => stmt.query_map(params![since, u], map)?.collect(),
        None => stmt.query_map(params![since], map)?.collect(),
    }
}

// ---- Limits and bonus time ---------------------------------------------------------------

pub fn limits(c: &Connection, user_id: i64) -> rusqlite::Result<PlayLimits> {
    let row: Option<String> = c
        .query_row("SELECT limits FROM play_limits WHERE user_id = ?", [user_id], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(match row {
        Some(s) => clean_limits(&serde_json::from_str(&s).unwrap_or(json!({}))),
        None => PlayLimits::default(),
    })
}

pub fn set_limits(c: &Connection, user_id: i64, input: &Value) -> rusqlite::Result<PlayLimits> {
    let l = clean_limits(input);
    if !l.any() {
        c.execute("DELETE FROM play_limits WHERE user_id = ?", [user_id])?;
    } else {
        c.execute(
            "INSERT INTO play_limits (user_id, limits) VALUES (?, ?) ON CONFLICT(user_id) DO UPDATE SET limits = excluded.limits",
            params![user_id, serde_json::to_string(&l).unwrap_or_default()],
        )?;
    }
    Ok(l)
}

/// Locks from outside LootDen (the Den Duty link), in words: (all games, Roblox only).
pub type ExternalLock = fn(&Connection, i64) -> (Option<String>, Option<String>);

/// Den Duty's locks, when that link is set up (see `crate::denduty`).
fn external_lock(c: &Connection, user_id: i64) -> rusqlite::Result<(Option<String>, Option<String>)> {
    crate::denduty::lock_for(c, user_id)
}

pub fn allowance(c: &Connection, user_id: i64) -> rusqlite::Result<Allowance> {
    allowance_at(c, user_id, now_ms())
}

pub fn allowance_at(c: &Connection, user_id: i64, at: i64) -> rusqlite::Result<Allowance> {
    let tz = time_zone(c)?;
    let parts = zoned_parts(at, &tz);
    let used: i64 = sessions(c, Some(user_id), 2)?
        .iter()
        .filter(|s| local_date(&s.ended_at, &tz) == parts.date)
        .map(|s| s.seconds)
        .sum();
    let bonus: i64 = c.query_row(
        "SELECT COALESCE(SUM(minutes), 0) FROM time_requests WHERE user_id = ? AND day = ? AND state = 'approved'",
        params![user_id, parts.date],
        |r| r.get(0),
    )?;
    let mut a = compute_allowance(&limits(c, user_id)?, used, bonus * 60, &parts, &tz, 0);
    // A grown-up paused games (from Home Assistant, or the family page).
    if paused(c)?.contains(&user_id) {
        a.can_play = false;
        a.reason = Some("A grown-up paused games for now.".into());
        a.roblox_lock = Some(None);
        return Ok(a);
    }
    // Den Duty: a time-out that locks games, or chores still to do.
    let (all, roblox) = external_lock(c, user_id)?;
    if let Some(all) = all {
        a.can_play = false;
        a.reason = Some(all);
        a.roblox_lock = Some(None);
    } else if let Some(r) = roblox {
        a.roblox_lock = Some(Some(r));
    }
    Ok(a)
}

/// Why this profile can't start this game now (play time, bedtime, paused, a game to earn), or
/// None: the check the in-browser player and other launchers make.
pub fn play_block(c: &Connection, user_id: i64, game_id: &str) -> rusqlite::Result<Option<String>> {
    let a = allowance(c, user_id)?;
    if !a.can_play {
        return Ok(a.reason);
    }
    Ok(game_lock(c, user_id, game_id)?.0)
}

// ---- Pausing games, and games a kid earns ------------------------------------------------

/// Profiles whose games a grown-up paused.
pub fn paused(c: &Connection) -> rusqlite::Result<Vec<i64>> {
    Ok(setting(c, "paused_profiles")?
        .and_then(|s| serde_json::from_str::<Vec<i64>>(&s).ok())
        .unwrap_or_default())
}

pub fn set_paused(c: &Connection, user_id: i64, on: bool) -> rusqlite::Result<Vec<i64>> {
    let mut next: Vec<i64> = Vec::new();
    for id in paused(c)?
        .into_iter()
        .filter(|id| *id != user_id)
        .chain(on.then_some(user_id))
    {
        if !next.contains(&id) {
            next.push(id);
        }
    }
    set_setting(c, "paused_profiles", &serde_json::to_string(&next).unwrap_or_default())?;
    Ok(next)
}

pub fn earned_games(c: &Connection, user_id: i64) -> rusqlite::Result<Vec<String>> {
    let mut stmt = c.prepare("SELECT game_id FROM earned_games WHERE user_id = ?")?;
    stmt.query_map([user_id], |r| r.get(0))?.collect()
}

pub fn earners_of(c: &Connection, game_id: &str) -> rusqlite::Result<Vec<i64>> {
    let mut stmt = c.prepare("SELECT user_id FROM earned_games WHERE game_id = ?")?;
    stmt.query_map([game_id], |r| r.get(0))?.collect()
}

pub fn set_earners(c: &Connection, game_id: &str, user_ids: &[i64]) -> rusqlite::Result<Vec<i64>> {
    c.execute("DELETE FROM earned_games WHERE game_id = ?", [game_id])?;
    let mut seen = HashSet::new();
    for id in user_ids {
        if seen.insert(*id) && users::by_id(c, *id)?.is_some() {
            c.execute(
                "INSERT INTO earned_games (user_id, game_id) VALUES (?, ?)",
                params![id, game_id],
            )?;
        }
    }
    earners_of(c, game_id)
}

/// Unlocks an earned game for a while (a Den Duty reward); returns when it locks again.
pub fn unlock_game(
    c: &Connection,
    user_id: i64,
    game_id: &str,
    hours: f64,
    reason: Option<&str>,
) -> rusqlite::Result<String> {
    let hours = hours.clamp(0.25, 24.0 * 7.0);
    let until = iso(now_ms() + (hours * 3_600_000.0) as i64);
    c.execute(
        "INSERT INTO game_unlocks (user_id, game_id, until, reason) VALUES (?, ?, ?, ?) ON CONFLICT(user_id, game_id) DO UPDATE SET until = MAX(until, excluded.until), reason = excluded.reason",
        params![user_id, game_id, until, reason],
    )?;
    c.query_row(
        "SELECT until FROM game_unlocks WHERE user_id = ? AND game_id = ?",
        params![user_id, game_id],
        |r| r.get(0),
    )
}

/// Why this profile can't play this game now (it has to be earned first), and until when it is unlocked.
pub fn game_lock(c: &Connection, user_id: i64, game_id: &str) -> rusqlite::Result<(Option<String>, Option<String>)> {
    let must = c
        .query_row(
            "SELECT 1 FROM earned_games WHERE user_id = ? AND game_id = ?",
            params![user_id, game_id],
            |_| Ok(()),
        )
        .optional()?;
    if must.is_none() {
        return Ok((None, None));
    }
    let until: Option<String> = c
        .query_row(
            "SELECT until FROM game_unlocks WHERE user_id = ? AND game_id = ? AND until > ?",
            params![user_id, game_id, now()],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match until {
        Some(u) => (None, Some(u)),
        None => (
            Some("This game unlocks with a reward from Den Duty. Do your chores to earn it!".into()),
            None,
        ),
    })
}

// ---- Bonus time requests ------------------------------------------------------------------

fn time_row(r: &rusqlite::Row) -> rusqlite::Result<TimeRequest> {
    Ok(TimeRequest {
        id: r.get("id")?,
        user_id: r.get("user_id")?,
        name: r
            .get::<_, Option<String>>("display_name")?
            .unwrap_or_else(|| "Someone".into()),
        minutes: r.get("minutes")?,
        note: r.get("note")?,
        state: r.get("state")?,
        date: r.get("day")?,
        created_at: r.get("created_at")?,
        decided_at: r.get("decided_at")?,
    })
}

/// Everyone's bonus time requests from the last week (admins), or one person's.
pub fn time_requests(c: &Connection, user_id: Option<i64>) -> rusqlite::Result<Vec<TimeRequest>> {
    let since = add_days(&today(c)?, -7);
    let sql = format!(
        "SELECT t.*, u.display_name FROM time_requests t LEFT JOIN users u ON u.id = t.user_id WHERE t.day >= ?1 {} ORDER BY t.state = 'pending' DESC, t.id DESC",
        if user_id.is_some() { "AND t.user_id = ?2" } else { "" }
    );
    let mut stmt = c.prepare(&sql)?;
    match user_id {
        Some(u) => stmt.query_map(params![since, u], time_row)?.collect(),
        None => stmt.query_map(params![since], time_row)?.collect(),
    }
}

fn time_request(c: &Connection, id: i64) -> rusqlite::Result<Option<TimeRequest>> {
    c.query_row(
        "SELECT t.*, u.display_name FROM time_requests t LEFT JOIN users u ON u.id = t.user_id WHERE t.id = ?",
        [id],
        time_row,
    )
    .optional()
}

/// `Math.round(Number(x))` of a JSON field: None for NaN (a missing field is NaN, as in JS).
fn rounded(v: Option<&Value>) -> Option<i64> {
    let n = js_number(v?)?;
    n.is_finite().then(|| (n + 0.5).floor() as i64)
}

/// A kid asks for more time today. One open ask at a time.
fn ask_for_time(
    c: &Connection,
    user_id: i64,
    minutes: Option<&Value>,
    note: Option<&Value>,
) -> Result<TimeRequest, AppError> {
    let m = rounded(minutes).filter(|m| (5..=240).contains(m));
    let Some(m) = m else {
        return Err(AppError::BadRequest("Ask for 5 minutes to 4 hours".into()));
    };
    let day = today(c)?;
    let open = c
        .query_row(
            "SELECT id FROM time_requests WHERE user_id = ? AND day = ? AND state = 'pending'",
            params![user_id, day],
            |r| r.get::<_, i64>(0),
        )
        .optional()?;
    if open.is_some() {
        return Err(AppError::BadRequest(
            "You already asked; wait for an answer first".into(),
        ));
    }
    let clean = note
        .and_then(Value::as_str)
        .map(|s| lootden_shared::organize::slice_utf16(s.trim(), 200))
        .filter(|s| !s.is_empty());
    c.execute(
        "INSERT INTO time_requests (user_id, minutes, note, day, state, created_at) VALUES (?, ?, ?, ?, 'pending', ?)",
        params![user_id, m, clean, day, now()],
    )?;
    let id = c.last_insert_rowid();
    Ok(time_request(c, id)?.expect("just made"))
}

/// Admin: yes (optionally with different minutes) or no.
fn decide_time(c: &Connection, id: i64, approve: bool, minutes: Option<&Value>) -> Result<TimeRequest, AppError> {
    let state: Option<String> = c
        .query_row("SELECT state FROM time_requests WHERE id = ?", [id], |r| r.get(0))
        .optional()?;
    let Some(state) = state else {
        return Err(AppError::BadRequest("No such request".into()));
    };
    if state != "pending" {
        return Err(AppError::BadRequest("Already answered".into()));
    }
    // `minutes === undefined` leaves the asked amount; anything else must be 1 to 600.
    let m = match minutes {
        None => None,
        Some(v) => match rounded(Some(v)).filter(|m| (1..=600).contains(m)) {
            Some(m) => Some(m),
            None => return Err(AppError::BadRequest("Grant 1 to 600 minutes".into())),
        },
    };
    let new_state = if approve { "approved" } else { "declined" };
    match m.filter(|_| approve) {
        Some(m) => c.execute(
            "UPDATE time_requests SET state = ?, decided_at = ?, minutes = ? WHERE id = ?",
            params![new_state, now(), m, id],
        )?,
        None => c.execute(
            "UPDATE time_requests SET state = ?, decided_at = ? WHERE id = ?",
            params![new_state, now(), id],
        )?,
    };
    Ok(time_request(c, id)?.expect("still there"))
}

/// Admin: bonus time for today without being asked.
pub(crate) fn give_time(c: &Connection, user_id: i64, minutes: Option<&Value>) -> Result<TimeRequest, AppError> {
    let Some(m) = rounded(minutes).filter(|m| (1..=600).contains(m)) else {
        return Err(AppError::BadRequest("Give 1 to 600 minutes".into()));
    };
    let t = now();
    c.execute(
        "INSERT INTO time_requests (user_id, minutes, note, day, state, created_at, decided_at) VALUES (?, ?, NULL, ?, 'approved', ?, ?)",
        params![user_id, m, today(c)?, t, t],
    )?;
    Ok(time_request(c, c.last_insert_rowid())?.expect("just made"))
}

// ---- Achievements and levels ---------------------------------------------------------------

pub fn bump(c: &Connection, user_id: i64, counter: &str, by: i64) -> rusqlite::Result<i64> {
    c.query_row(
        "INSERT INTO user_counters (user_id, counter, value) VALUES (?, ?, ?) ON CONFLICT(user_id, counter) DO UPDATE SET value = value + excluded.value RETURNING value",
        params![user_id, counter, by],
        |r| r.get(0),
    )
}

fn counter(c: &Connection, user_id: i64, counter: &str) -> rusqlite::Result<i64> {
    Ok(c.query_row(
        "SELECT value FROM user_counters WHERE user_id = ? AND counter = ?",
        params![user_id, counter],
        |r| r.get(0),
    )
    .optional()?
    .unwrap_or(0))
}

fn count(c: &Connection, sql: &str, user_id: i64) -> rusqlite::Result<i64> {
    c.query_row(sql, [user_id], |r| r.get(0))
}

/// Every library entry by id (any kind), as `library.get(id, false)` finds them.
pub fn all_games(c: &Connection, lib: &Library) -> rusqlite::Result<HashMap<String, GameSummary>> {
    Ok(lib
        .list(
            c,
            &GameQuery {
                kind: Some("all".into()),
                ..Default::default()
            },
        )?
        .into_iter()
        .map(|g| (g.id.clone(), g))
        .collect())
}

pub fn stats(c: &Connection, lib: &Library, user_id: i64) -> rusqlite::Result<PlayerStats> {
    let mut s = PlayerStats::default();
    let tz = time_zone(c)?;
    // Insertion order matters for nothing here, but keep games played in a stable map.
    let mut per_game: BTreeMap<String, i64> = BTreeMap::new();
    for g in users::game_states(c, user_id)? {
        if g.installed_at.is_some() {
            s.installs += 1;
        }
        *per_game.entry(g.game_id.clone()).or_default() += g.playtime_seconds;
    }
    // Sessions only exist from this version on; older play time still counts toward totals.
    let mut stmt = c.prepare("SELECT game_id, seconds, started_at, ended_at FROM play_sessions WHERE user_id = ?")?;
    let rows: Vec<(String, i64, String, String)> = stmt
        .query_map([user_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut days = HashSet::new();
    for (game, secs, started, ended) in rows {
        s.longest_session_seconds = s.longest_session_seconds.max(secs);
        let hour = zoned_parts(parse_ms(&started).unwrap_or(0), &tz).seconds / 3600;
        if !(4..22).contains(&hour) {
            s.night_owl = true;
        }
        if (5..8).contains(&hour) {
            s.early_bird = true;
        }
        days.insert(local_date(&ended, &tz));
        per_game.entry(game).or_insert(secs);
    }
    s.days_played = days.len() as i64;
    let mut sorted: Vec<String> = days.into_iter().collect();
    sorted.sort();
    let mut run = 0;
    for i in 0..sorted.len() {
        run = if i > 0 && add_days(&sorted[i - 1], 1) == sorted[i] {
            run + 1
        } else {
            1
        };
        s.best_streak = s.best_streak.max(run);
    }
    let played: Vec<(&String, &i64)> = per_game.iter().filter(|(_, secs)| **secs > 0).collect();
    s.play_seconds = played.iter().map(|(_, secs)| **secs).sum();
    s.games_played = played.len() as i64;
    let games = all_games(c, lib)?;
    let (mut genres, mut systems) = (HashSet::new(), HashSet::new());
    for (id, _) in &played {
        let Some(g) = games.get(*id) else { continue };
        genres.extend(g.genres.iter().cloned());
        if g.platform != PC_PLATFORM {
            systems.insert(g.platform.clone());
        }
        if !g.together.is_empty() {
            s.together_games += 1;
        }
    }
    s.genres = genres.len() as i64;
    s.systems = systems.len() as i64;
    let mut stmt = c.prepare("SELECT status, rating FROM journal WHERE user_id = ?")?;
    let journal: Vec<(Option<String>, Option<f64>)> = stmt
        .query_map([user_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    s.sorted = journal
        .iter()
        .filter(|j| j.0.as_deref().is_some_and(|x| !x.is_empty()))
        .count() as i64;
    s.finished = journal
        .iter()
        .filter(|j| matches!(j.0.as_deref(), Some("done" | "completed")))
        .count() as i64;
    s.ratings = journal.iter().filter(|j| j.1.is_some()).count() as i64;
    s.journal_entries = count(c, "SELECT COUNT(*) FROM journal_entries WHERE user_id = ?", user_id)?;
    let mine = requests::list(c, lib, Some(user_id))?;
    s.requests = mine.len() as i64;
    s.requests_granted = mine.iter().filter(|r| r.status == "ready").count() as i64;
    s.save_backups = count(c, "SELECT COUNT(*) FROM saves WHERE user_id = ?", user_id)?;
    s.shelves = count(
        c,
        "SELECT COUNT(*) FROM shelves WHERE user_id = ? AND household = 0",
        user_id,
    )?;
    s.roulette_spins = counter(c, user_id, "roulette")?;
    Ok(s)
}

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub level: Level,
    pub stats: PlayerStats,
    pub achievements: Vec<AchievementView>,
}

/// Works out what's unlocked (recording anything new) and the person's level.
pub fn progress(c: &Connection, lib: &Library, user_id: i64) -> rusqlite::Result<Progress> {
    let stats = stats(c, lib, user_id)?;
    let mut stmt = c.prepare("SELECT achievement, unlocked_at FROM achievements WHERE user_id = ?")?;
    let known: HashMap<String, String> = stmt
        .query_map([user_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut views = Vec::new();
    for def in ACHIEVEMENTS {
        let (progress, goal) = def.goal.progress(&stats);
        let mut unlocked_at = known.get(def.id).cloned();
        if unlocked_at.is_none() && progress >= goal {
            let t = now();
            c.execute(
                "INSERT OR IGNORE INTO achievements (user_id, achievement, unlocked_at) VALUES (?, ?, ?)",
                params![user_id, def.id, t],
            )?;
            unlocked_at = Some(t);
        }
        views.push(AchievementView {
            id: def.id.into(),
            name: def.name.into(),
            description: def.description.into(),
            icon: def.icon.into(),
            tier: def.tier,
            xp: def.xp(),
            progress,
            goal,
            unlocked_at,
        });
    }
    let unlocked: Vec<&str> = views
        .iter()
        .filter(|v| v.unlocked_at.is_some())
        .map(|v| v.id.as_str())
        .collect();
    let level = level_for(xp_for(&stats, unlocked));
    Ok(Progress {
        level,
        stats,
        achievements: views,
    })
}

pub fn level(c: &Connection, lib: &Library, user_id: i64) -> rusqlite::Result<Level> {
    Ok(progress(c, lib, user_id)?.level)
}

// ---- Celebrations ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Wish {
    pub id: i64,
    pub title: String,
    pub image: Option<String>,
    pub game_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Bonus {
    pub id: i64,
    pub minutes: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Celebrations {
    pub achievements: Vec<AchievementView>,
    pub wishes: Vec<Wish>,
    pub bonus: Vec<Bonus>,
}

/// Badges, requested games and bonus time this person hasn't been shown yet.
pub fn celebrations(c: &Connection, lib: &Library, user_id: i64) -> rusqlite::Result<Celebrations> {
    let achievements = progress(c, lib, user_id)?.achievements;
    let mut stmt = c.prepare("SELECT achievement FROM achievements WHERE user_id = ? AND seen_at IS NULL")?;
    let unseen: HashSet<String> = stmt
        .query_map([user_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut stmt = c.prepare("SELECT id, celebrated_at FROM game_requests WHERE user_id = ?")?;
    let marks: HashMap<i64, Option<String>> = stmt
        .query_map([user_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut wishes = Vec::new();
    for r in requests::list(c, lib, Some(user_id))? {
        let mark = marks.get(&r.id).cloned().flatten();
        let ready = r.status == "ready" && r.library_id.is_some();
        // Requests from before celebrations: games already in are settled quietly, the rest wait for theirs.
        if mark.as_deref() == Some("legacy") {
            c.execute(
                "UPDATE game_requests SET celebrated_at = ? WHERE id = ?",
                params![ready.then(now), r.id],
            )?;
            continue;
        }
        if ready && mark.is_none() {
            wishes.push(Wish {
                id: r.id,
                title: r.title.clone(),
                image: r.image.clone(),
                game_id: r.library_id.clone().unwrap_or_default(),
            });
        }
    }
    let mut stmt = c.prepare(
        "SELECT id, minutes FROM time_requests WHERE user_id = ? AND state = 'approved' AND seen_at IS NULL AND day = ?",
    )?;
    let bonus = stmt
        .query_map(params![user_id, today(c)?], |r| {
            Ok(Bonus {
                id: r.get(0)?,
                minutes: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Celebrations {
        achievements: achievements
            .into_iter()
            .filter(|a| a.unlocked_at.is_some() && unseen.contains(&a.id))
            .collect(),
        wishes,
        bonus,
    })
}

/// Marks celebrations seen: the ones the screen showed, or (without `shown`, older apps) everything.
pub fn celebrated(c: &Connection, lib: &Library, user_id: i64, shown: Option<&Value>) -> rusqlite::Result<()> {
    let t = now();
    let list = |k: &str| -> Option<Vec<Value>> {
        shown.map(|s| s.get(k).and_then(Value::as_array).cloned().unwrap_or_default())
    };
    let ints = |v: Vec<Value>| -> Vec<i64> {
        v.iter()
            .filter_map(|x| x.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))
            .collect()
    };
    match list("achievements") {
        Some(a) => {
            for id in a.iter().filter_map(Value::as_str) {
                c.execute(
                    "UPDATE achievements SET seen_at = ? WHERE user_id = ? AND achievement = ? AND seen_at IS NULL",
                    params![t, user_id, id],
                )?;
            }
        }
        None => {
            c.execute(
                "UPDATE achievements SET seen_at = ? WHERE user_id = ? AND seen_at IS NULL",
                params![t, user_id],
            )?;
        }
    }
    let wishes = list("wishes").map(ints);
    for r in requests::list(c, lib, Some(user_id))? {
        if r.status == "ready" && wishes.as_ref().is_none_or(|w| w.contains(&r.id)) {
            c.execute(
                "UPDATE game_requests SET celebrated_at = ? WHERE id = ? AND celebrated_at IS NULL",
                params![t, r.id],
            )?;
        }
    }
    match list("bonus").map(ints) {
        Some(b) => {
            for id in b {
                c.execute(
                    "UPDATE time_requests SET seen_at = ? WHERE id = ? AND user_id = ? AND state = 'approved' AND seen_at IS NULL",
                    params![t, id, user_id],
                )?;
            }
        }
        None => {
            c.execute(
                "UPDATE time_requests SET seen_at = ? WHERE user_id = ? AND state = 'approved' AND seen_at IS NULL",
                params![t, user_id],
            )?;
        }
    }
    Ok(())
}

// ---- Weekly recap -------------------------------------------------------------------------------

/// Everyone's week, Monday to Sunday: `weeks_ago` 0 is this week.
pub fn recap(c: &Connection, lib: &Library, weeks_ago: f64) -> rusqlite::Result<WeeklyRecap> {
    let tz = time_zone(c)?;
    let now = now_ms();
    let today = zoned_parts(now, &tz);
    let back = if weeks_ago.is_finite() {
        weeks_ago.floor().max(0.0) as i64
    } else {
        0
    };
    let monday = add_days(&today.date, -((i64::from(today.weekday) + 6) % 7) - 7 * back);
    let sunday = add_days(&monday, 6);
    let monday_ms = parse_ms(&format!("{monday}T00:00:00Z")).unwrap_or(now);
    let ago = (now - monday_ms + 86_399_999).div_euclid(86_400_000) + 2;
    let in_week: Vec<Session> = sessions(c, None, ago)?
        .into_iter()
        .filter(|s| {
            let d = local_date(&s.ended_at, &tz);
            d >= monday && d <= sunday
        })
        .collect();
    let games = all_games(c, lib)?;
    let title = |id: &str| games.get(id).map(|g| g.title.clone());
    // Insertion order is kept for ties, as JS Maps and stable sorts do.
    let mut by_game: Vec<(String, i64, HashSet<i64>)> = Vec::new();
    let mut by_day: Vec<(String, i64)> = Vec::new();
    let in_range = |iso_time: &str| {
        let d = local_date(iso_time, &tz);
        d >= monday && d <= sunday
    };
    let mut players = Vec::new();
    for u in users::list(c)? {
        let mine: Vec<&Session> = in_week.iter().filter(|s| s.user_id == u.id).collect();
        let mut mine_games: Vec<(String, i64)> = Vec::new();
        for s in &mine {
            match mine_games.iter_mut().find(|g| g.0 == s.game_id) {
                Some(g) => g.1 += s.seconds,
                None => mine_games.push((s.game_id.clone(), s.seconds)),
            }
            match by_game.iter_mut().find(|g| g.0 == s.game_id) {
                Some(g) => {
                    g.1 += s.seconds;
                    g.2.insert(u.id);
                }
                None => by_game.push((s.game_id.clone(), s.seconds, HashSet::from([u.id]))),
            }
            let d = local_date(&s.ended_at, &tz);
            match by_day.iter_mut().find(|x| x.0 == d) {
                Some(x) => x.1 += s.seconds,
                None => by_day.push((d, s.seconds)),
            }
        }
        let mut ranked = mine_games.clone();
        ranked.sort_by_key(|g| std::cmp::Reverse(g.1));
        let top = ranked.iter().find(|(id, _)| title(id).is_some());
        let mut stmt = c.prepare("SELECT updated_at FROM journal WHERE user_id = ? AND status = 'done'")?;
        let finished = stmt
            .query_map([u.id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .iter()
            .filter(|t| in_range(t))
            .count() as i64;
        let mut stmt = c.prepare("SELECT unlocked_at FROM achievements WHERE user_id = ?")?;
        let badges = stmt
            .query_map([u.id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .iter()
            .filter(|t| in_range(t))
            .count() as i64;
        let lvl = level(c, lib, u.id)?;
        players.push(RecapPlayer {
            user_id: u.id,
            name: u.display_name.clone(),
            avatar: u.avatar.clone(),
            kid: u.kid_mode,
            seconds: mine.iter().map(|s| s.seconds).sum(),
            sessions: mine.len() as i64,
            games: mine_games.len() as i64,
            top_game: top.map(|(id, secs)| RecapGame {
                id: id.clone(),
                title: title(id).unwrap_or_default(),
                seconds: *secs,
            }),
            finished,
            badges,
            level: lvl.level,
            rank: lvl.rank,
        });
    }
    by_game.sort_by_key(|g| std::cmp::Reverse(g.1));
    let top_game = by_game.iter().find(|g| title(&g.0).is_some()).map(|g| RecapTopGame {
        id: g.0.clone(),
        title: title(&g.0).unwrap_or_default(),
        seconds: g.1,
        players: g.2.len() as i64,
    });
    by_day.sort_by_key(|d| std::cmp::Reverse(d.1));
    players.sort_by(|a, b| {
        b.seconds
            .cmp(&a.seconds)
            .then(b.level.cmp(&a.level))
            .then_with(|| lootden_shared::collate::locale_compare(&a.name, &b.name))
    });
    Ok(WeeklyRecap {
        from: monday,
        to: sunday,
        players,
        total_seconds: in_week.iter().map(|s| s.seconds).sum(),
        top_game,
        busiest_day: by_day
            .into_iter()
            .next()
            .map(|(date, seconds)| RecapDay { date, seconds }),
    })
}

// ---- Routes ---------------------------------------------------------------------------------

pub fn routes() -> Router<crate::AppState> {
    Router::new()
        .route("/api/family/settings", get(get_settings).put(put_settings))
        .route("/api/me/allowance", get(my_allowance))
        .route("/api/users/{id}/limits", get(get_limits).put(put_limits))
        .route("/api/users/{id}/bonus", post(give_bonus))
        .route("/api/users/{id}/paused", put(put_paused))
        .route("/api/family/paused", get(get_paused))
        .route("/api/games/{id}/earners", get(get_earners).put(put_earners))
        .route("/api/games/{id}/lock", get(get_lock))
        .route("/api/time-requests", get(list_time).post(ask_time))
        .route("/api/time-requests/{id}/approve", post(approve_time))
        .route("/api/time-requests/{id}/decline", post(decline_time))
        .route("/api/me/progress", get(my_progress))
        .route("/api/users/{id}/card", get(card))
        .route("/api/me/celebrations", get(my_celebrations))
        .route("/api/me/celebrations/seen", post(seen))
        .route("/api/me/roulette", post(roulette))
        .route("/api/family/recap", get(get_recap))
}

/// `ctx.users.byId(Number(id))`, else 404 "No such user".
pub(crate) fn person(c: &Connection, id: &str) -> Result<UserRecord, AppError> {
    let n: f64 = if id.trim().is_empty() {
        0.0
    } else {
        id.trim().parse().unwrap_or(f64::NAN)
    };
    let found = if n.is_finite() && n.fract() == 0.0 {
        users::by_id(c, n as i64)?
    } else {
        None
    };
    found.ok_or_else(|| AppError::NotFound("No such user".into()))
}

fn settings_json(c: &Connection) -> Result<Value, AppError> {
    let mut v = serde_json::to_value(settings(c)?).unwrap_or_default();
    v["effectiveTimeZone"] = json!(time_zone(c)?);
    Ok(v)
}

async fn get_settings(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    state.with_db(|c, _| settings_json(c)).await.map(Json)
}

async fn put_settings(State(state): State<AppState>, _: Admin, Body(body): Body) -> Result<Json<Value>, AppError> {
    state
        .with_db(move |c, _| {
            save_settings(c, &body)?;
            settings_json(c)
        })
        .await
        .map(Json)
}

async fn my_allowance(State(state): State<AppState>, Person(me): Person) -> Result<Json<Value>, AppError> {
    state
        .with_db(move |c, _| {
            let mut v = serde_json::to_value(allowance(c, me.id)?).unwrap_or_default();
            v["limits"] = serde_json::to_value(limits(c, me.id)?).unwrap_or_default();
            v["separateSaves"] = json!(settings(c)?.separate_saves);
            v["userId"] = json!(me.id);
            Ok(v)
        })
        .await
        .map(Json)
}

fn limits_json(c: &Connection, id: i64) -> Result<Value, AppError> {
    Ok(json!({ "limits": limits(c, id)?, "allowance": allowance(c, id)? }))
}

async fn get_limits(State(state): State<AppState>, _: Admin, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    state
        .with_db(move |c, _| limits_json(c, person(c, &id)?.id))
        .await
        .map(Json)
}

async fn put_limits(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    Body(body): Body,
) -> Result<Json<Value>, AppError> {
    state
        .with_db(move |c, _| {
            let u = person(c, &id)?;
            let l = set_limits(c, u.id, &body)?;
            Ok(json!({ "limits": l, "allowance": allowance(c, u.id)? }))
        })
        .await
        .map(Json)
}

async fn give_bonus(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    body: Body,
) -> Result<Json<Value>, AppError> {
    let minutes = body.get("minutes").cloned();
    state
        .with_db(move |c, _| {
            let u = person(c, &id)?;
            // `Number(undefined)` is NaN: a missing amount is refused like a bad one.
            give_time(c, u.id, Some(minutes.as_ref().unwrap_or(&Value::String("x".into()))))?;
            limits_json(c, u.id)
        })
        .await
        .map(Json)
}

/// Pause or resume a kid's games right away.
async fn put_paused(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    body: Body,
) -> Result<Json<Value>, AppError> {
    let on = body.get("paused") == Some(&Value::Bool(true));
    let (user_id, out) = state
        .with_db(move |c, _| {
            let u = person(c, &id)?;
            let paused = set_paused(c, u.id, on)?;
            Ok((
                u.id,
                json!({ "paused": paused.contains(&u.id), "allowance": allowance(c, u.id)? }),
            ))
        })
        .await?;
    crate::integrations::homeassistant::changed(&state);
    state.tell_pages("playing", false);
    if on {
        state.close_games_of(user_id, "A grown-up paused games for now.").await;
    }
    Ok(Json(out))
}

async fn get_paused(State(state): State<AppState>, _: Admin) -> Result<Json<Vec<i64>>, AppError> {
    state.with_db(|c, _| Ok(paused(c)?)).await.map(Json)
}

async fn get_earners(State(state): State<AppState>, _: Admin, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    state
        .with_db(move |c, _| Ok(json!({ "userIds": earners_of(c, &id)? })))
        .await
        .map(Json)
}

async fn put_earners(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    body: Body,
) -> Result<Json<Value>, AppError> {
    let ids: Vec<i64> = body
        .get("userIds")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(js_number)
                .filter(|n| n.fract() == 0.0 && n.is_finite())
                .map(|n| n as i64)
                .collect()
        })
        .unwrap_or_default();
    let out = state
        .with_db(move |c, lib| {
            if lib.get(c, &id)?.is_none() {
                return Err(AppError::NotFound("Game not found".into()));
            }
            Ok(json!({ "userIds": set_earners(c, &id, &ids)? }))
        })
        .await?;
    state.after_earners_changed();
    Ok(Json(out))
}

/// Whether I can play this game now, or have to earn it in Den Duty first.
async fn get_lock(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let Some(user) = p.user else {
        return Ok(Json(json!({ "reason": null, "unlockedUntil": null })));
    };
    state
        .with_db(move |c, _| {
            let (reason, until) = game_lock(c, user.id, &id)?;
            Ok(json!({ "reason": reason, "unlockedUntil": until }))
        })
        .await
        .map(Json)
}

async fn list_time(State(state): State<AppState>, p: Principal) -> Result<Json<Vec<TimeRequest>>, AppError> {
    let who = if p.is_admin() {
        None
    } else {
        Some(
            p.user
                .ok_or_else(|| AppError::BadRequest("The service token has no profile; use a personal account".into()))?
                .id,
        )
    };
    state.with_db(move |c, _| Ok(time_requests(c, who)?)).await.map(Json)
}

async fn ask_time(
    State(state): State<AppState>,
    Person(me): Person,
    body: Body,
) -> Result<Json<TimeRequest>, AppError> {
    let minutes = body.get("minutes").cloned().unwrap_or(Value::String("x".into()));
    let note = body.get("note").cloned();
    let t = state
        .with_db(move |c, _| ask_for_time(c, me.id, Some(&minutes), note.as_ref()))
        .await?;
    let name = if me.display_name.is_empty() {
        me.username.clone()
    } else {
        me.display_name.clone()
    };
    state
        .notify(
            "requests",
            &format!("{name} asked for {} more minutes", t.minutes),
            t.note.as_deref(),
            Some("/requests"),
            AlertMeta {
                time: Some(json!({ "id": t.id, "by": name, "minutes": t.minutes, "note": t.note })),
                ..Default::default()
            },
        )
        .await;
    Ok(Json(t))
}

fn request_id(id: &str) -> i64 {
    id.trim().parse::<i64>().unwrap_or(-1)
}

async fn approve_time(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    body: Body,
) -> Result<Json<TimeRequest>, AppError> {
    let minutes = body.get("minutes").cloned();
    state
        .decide_time_request(request_id(&id), true, minutes)
        .await
        .map(Json)
}

async fn decline_time(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
) -> Result<Json<TimeRequest>, AppError> {
    state.decide_time_request(request_id(&id), false, None).await.map(Json)
}

async fn my_progress(State(state): State<AppState>, Person(me): Person) -> Result<Json<Progress>, AppError> {
    state
        .with_db(move |c, lib| Ok(progress(c, lib, me.id)?))
        .await
        .map(Json)
}

/// Anyone in the household can look at someone's profile card: level and badges, no detailed stats.
async fn card(State(state): State<AppState>, _: Principal, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    state
        .with_db(move |c, lib| {
            let u = person(c, &id)?;
            let p = progress(c, lib, u.id)?;
            let unlocked: Vec<&AchievementView> = p.achievements.iter().filter(|a| a.unlocked_at.is_some()).collect();
            Ok(json!({
                "id": u.id, "displayName": u.display_name, "avatar": u.avatar, "kid": u.kid_mode,
                "level": p.level, "achievements": unlocked,
            }))
        })
        .await
        .map(Json)
}

async fn my_celebrations(State(state): State<AppState>, Person(me): Person) -> Result<Json<Celebrations>, AppError> {
    state
        .with_db(move |c, lib| Ok(celebrations(c, lib, me.id)?))
        .await
        .map(Json)
}

async fn seen(State(state): State<AppState>, Person(me): Person, Body(b): Body) -> Result<Json<Value>, AppError> {
    // The ones the screen showed; nothing named (older apps) marks everything.
    let named = b
        .as_object()
        .is_some_and(|o| o.contains_key("achievements") || o.contains_key("wishes") || o.contains_key("bonus"));
    state
        .with_db(move |c, lib| Ok(celebrated(c, lib, me.id, named.then_some(&b))?))
        .await?;
    Ok(Json(json!({ "ok": true })))
}

async fn roulette(State(state): State<AppState>, Person(me): Person) -> Result<Json<Value>, AppError> {
    state
        .with_db(move |c, _| Ok(json!({ "spins": bump(c, me.id, "roulette", 1)? })))
        .await
        .map(Json)
}

async fn get_recap(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<WeeklyRecap>, AppError> {
    let weeks: f64 = q.get("weeksAgo").map_or(0.0, |w| {
        let t = w.trim();
        if t.is_empty() { 0.0 } else { t.parse().unwrap_or(0.0) }
    });
    let kid = p.kid_mode;
    state
        .with_db(move |c, lib| {
            let mut r = recap(c, lib, weeks)?;
            if !kid {
                return Ok(r);
            }
            // Kid profiles see the leaderboard, but not the names of games they couldn't open themselves.
            let games = all_games(c, lib)?;
            let ok = |id: &str| games.get(id).is_some_and(|g| g.kid_safe == Some(true));
            if let Some(g) = r.top_game.as_mut().filter(|g| !ok(&g.id)) {
                g.id = String::new();
                g.title = "A grown-up game".into();
            }
            for pl in &mut r.players {
                if let Some(g) = pl.top_game.as_mut().filter(|g| !ok(&g.id)) {
                    g.id = String::new();
                    g.title = "A grown-up game".into();
                }
            }
            Ok(r)
        })
        .await
        .map(Json)
}

impl AppState {
    /// Closes whatever a profile is playing, with a reason on its screen (presence tells the PCs).
    pub async fn close_games_of(&self, user_id: i64, text: &str) {
        let presence = self.presence.clone();
        let text = text.to_string();
        let _ = self
            .with_db(move |c, _| {
                presence.close_games_of(c, user_id, &text);
                Ok(())
            })
            .await;
    }

    /// Earned games changed: Den Duty hears about it.
    fn after_earners_changed(&self) {
        self.denduty_sync_soon();
    }

    /// Answers an ask for more time: yes (optionally with different minutes) or no.
    pub async fn decide_time_request(
        &self,
        id: i64,
        approve: bool,
        minutes: Option<Value>,
    ) -> Result<TimeRequest, AppError> {
        let t = self
            .with_db(move |c, _| decide_time(c, id, approve, minutes.as_ref()))
            .await?;
        self.time_decided(&t);
        Ok(t)
    }

    /// An ask for more time was answered: the kid hears back on their phone.
    fn time_decided(&self, t: &TimeRequest) {
        self.push_later(
            t.user_id,
            crate::push::PushMessage {
                title: if t.state == "approved" {
                    format!("You got {} more minutes", t.minutes)
                } else {
                    "No extra time today".into()
                },
                body: t.note.clone(),
                link: Some("/".into()),
                tag: Some(format!("time-{}", t.id)),
            },
        );
    }
}
