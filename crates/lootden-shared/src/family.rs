//! Family features shared by the server and the apps: play time limits and bedtimes, the
//! allowance, achievements, XP and levels, and the weekly recap. Port of
//! packages/shared/src/family.ts (the raccoon builder parts are in [`crate::raccoon`]).
//!
//! Time zones are worked out by the caller (the server uses the household's zone), so this
//! module takes the local date, time of day and weekday as [`ZonedParts`].

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::GameSummary;

// ---- Play time limits -------------------------------------------------------------------

/// No play between two local times, like 21:00 to 07:00.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bedtime {
    pub from: String,
    pub to: String,
}

/// A person's play time rules, set by an admin.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayLimits {
    /// Minutes a day Monday to Friday; None for no limit.
    pub weekday_minutes: Option<i64>,
    /// Minutes a day on Saturday and Sunday; None for no limit.
    pub weekend_minutes: Option<i64>,
    pub bedtime: Option<Bedtime>,
    /// Close the game when time runs out, instead of only warning.
    pub hard_stop: bool,
}

impl PlayLimits {
    /// Any limit or bedtime is set (TS `hasLimits`).
    pub fn any(&self) -> bool {
        self.weekday_minutes.is_some() || self.weekend_minutes.is_some() || self.bedtime.is_some()
    }
}

/// Where a person stands today: how much they've played and how much is left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Allowance {
    pub limited: bool,
    /// Today in the household's time zone, YYYY-MM-DD.
    pub date: String,
    pub time_zone: String,
    pub used_seconds: i64,
    pub bonus_seconds: i64,
    pub allowed_seconds: Option<i64>,
    pub remaining_seconds: Option<i64>,
    pub bedtime: Option<Bedtime>,
    pub bedtime_now: bool,
    pub bedtime_in_seconds: Option<i64>,
    pub hard_stop: bool,
    pub can_play: bool,
    pub reason: Option<String>,
    /// Den Duty: a time-out that locks Roblox only, in words. Absent unless set, as in TS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roblox_lock: Option<Option<String>>,
}

/// A bonus time request: a kid asks for more minutes today, an admin says yes or no.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeRequest {
    pub id: i64,
    pub user_id: i64,
    pub name: String,
    pub minutes: i64,
    pub note: Option<String>,
    /// pending, approved or declined.
    pub state: String,
    /// The day the time is for, YYYY-MM-DD in the household's time zone.
    pub date: String,
    pub created_at: String,
    pub decided_at: Option<String>,
}

/// A moment in a time zone: the local date, seconds after midnight and weekday (0 = Sunday).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZonedParts {
    pub date: String,
    pub seconds: i64,
    pub weekday: u8,
}

/// Minutes after midnight for "HH:MM" (one- or two-digit hour), or None when it isn't a time.
pub fn minutes_of(time: &str) -> Option<i64> {
    let (h, m) = time.trim().split_once(':')?;
    let ok = |s: &str, max: i64, lens: &[usize]| {
        (lens.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<i64>().ok())
            .flatten()
            .filter(|n| *n <= max)
    };
    Some(ok(h, 23, &[1, 2])? * 60 + ok(m, 59, &[2])?)
}

/// A number as JS `Number(x)` reads a JSON value: numbers, numeric strings, true/false; None for NaN.
pub fn js_number(x: &Value) -> Option<f64> {
    match x {
        Value::Number(n) => n.as_f64(),
        Value::String(s) if s.trim().is_empty() => Some(0.0),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|n| !n.is_nan()),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::Null => Some(0.0),
        _ => None,
    }
}

/// JS `String(x ?? "")` of a JSON value: text as it is, numbers as JS prints them, arrays
/// joined with commas, objects as "[object Object]", missing and null as "".
pub fn js_string(x: Option<&Value>) -> String {
    match x {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e21 => format!("{}", f as i128),
            _ => n.to_string(),
        },
        Some(Value::Array(a)) => a.iter().map(|v| js_string(Some(v))).collect::<Vec<_>>().join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

/// JS truthiness of a JSON value.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// Play limits from anything (a request body, a stored row), with nonsense dropped (TS `cleanLimits`).
pub fn clean_limits(x: &Value) -> PlayLimits {
    let minutes = |v: Option<&Value>| -> Option<i64> {
        let v = v?;
        if v.is_null() || v.as_str() == Some("") {
            return None;
        }
        let n = js_number(v)?.round();
        (n.is_finite() && n >= 0.0).then(|| (n as i64).min(24 * 60))
    };
    let b = x.get("bedtime").filter(|b| b.is_object());
    let text = |k: &str| {
        b.and_then(|b| b.get(k))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    let (from, to) = (text("from"), text("to"));
    let pad = |t: &str| {
        let m = minutes_of(t).unwrap_or(0);
        format!("{:02}:{:02}", m / 60, m % 60)
    };
    PlayLimits {
        weekday_minutes: minutes(x.get("weekdayMinutes")),
        weekend_minutes: minutes(x.get("weekendMinutes")),
        bedtime: (minutes_of(&from).is_some() && minutes_of(&to).is_some() && from != to).then(|| Bedtime {
            from: pad(&from),
            to: pad(&to),
        }),
        hard_stop: x.get("hardStop").and_then(|v| v.as_bool()) == Some(true),
    }
}

/// Is a time of day (seconds after midnight) inside a bedtime that may run past midnight?
pub fn in_bedtime(bedtime: &Bedtime, seconds: i64) -> bool {
    let from = minutes_of(&bedtime.from).unwrap_or(0) * 60;
    let to = minutes_of(&bedtime.to).unwrap_or(0) * 60;
    if from < to {
        seconds >= from && seconds < to
    } else {
        seconds >= from || seconds < to
    }
}

/// Today's allowance from the limits, the play that ended today (local date) and the bonus time
/// granted for today. `extra_seconds` is a session still running.
pub fn compute_allowance(
    limits: &PlayLimits,
    used_today: i64,
    bonus_seconds: i64,
    at: &ZonedParts,
    time_zone: &str,
    extra_seconds: i64,
) -> Allowance {
    let weekend = at.weekday == 0 || at.weekday == 6;
    let daily = if weekend {
        limits.weekend_minutes
    } else {
        limits.weekday_minutes
    };
    let used = (used_today + extra_seconds).max(0);
    let allowed = daily.map(|d| d * 60 + bonus_seconds);
    let remaining = allowed.map(|a| (a - used).max(0));
    let bedtime_now = limits.bedtime.as_ref().is_some_and(|b| in_bedtime(b, at.seconds));
    let bedtime_in = match &limits.bedtime {
        Some(b) if !bedtime_now => {
            let from = minutes_of(&b.from).unwrap_or(0) * 60;
            (from > at.seconds).then_some(from - at.seconds)
        }
        _ => None,
    };
    let out_of_time = remaining.is_some_and(|r| r <= 0);
    let reason = if bedtime_now {
        let to = limits.bedtime.as_ref().map(|b| b.to.as_str()).unwrap_or_default();
        Some(format!("It's bedtime until {to}. Games are back tomorrow!"))
    } else if out_of_time {
        Some("That's all the play time for today. Ask for bonus time, or come back tomorrow!".to_string())
    } else {
        None
    };
    Allowance {
        limited: limits.any(),
        date: at.date.clone(),
        time_zone: time_zone.to_string(),
        used_seconds: used,
        bonus_seconds,
        allowed_seconds: allowed,
        remaining_seconds: remaining,
        bedtime: limits.bedtime.clone(),
        bedtime_now,
        bedtime_in_seconds: bedtime_in,
        hard_stop: limits.hard_stop,
        can_play: !bedtime_now && !out_of_time,
        reason,
        roblox_lock: None,
    }
}

/// Seconds left before play has to stop: the daily time or bedtime, whichever comes first
/// (0 during bedtime); None for no end.
pub fn seconds_left(a: &Allowance) -> Option<i64> {
    if a.bedtime_now {
        return Some(0);
    }
    [a.remaining_seconds, a.bedtime_in_seconds].into_iter().flatten().min()
}

// ---- Achievements, XP and levels ----------------------------------------------------------

/// What achievements are worked out from, per person.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerStats {
    pub play_seconds: i64,
    pub games_played: i64,
    pub installs: i64,
    pub finished: i64,
    pub sorted: i64,
    pub journal_entries: i64,
    pub ratings: i64,
    pub requests: i64,
    pub requests_granted: i64,
    pub save_backups: i64,
    pub shelves: i64,
    pub roulette_spins: i64,
    pub night_owl: bool,
    pub early_bird: bool,
    pub longest_session_seconds: i64,
    pub days_played: i64,
    pub best_streak: i64,
    pub genres: i64,
    pub systems: i64,
    pub together_games: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AchievementTier {
    Bronze,
    Silver,
    Gold,
    Legendary,
}

impl AchievementTier {
    pub fn xp(self) -> i64 {
        match self {
            Self::Bronze => 50,
            Self::Silver => 100,
            Self::Gold => 200,
            Self::Legendary => 400,
        }
    }
}

/// How an achievement's progress is measured.
#[derive(Debug, Clone, Copy)]
pub enum Goal {
    Installs(i64),
    GamesPlayed(i64),
    Genres(i64),
    Finished(i64),
    Hours(i64),
    LongestHours(i64),
    BestStreak(i64),
    NightOwl,
    EarlyBird,
    Sorted(i64),
    Ratings(i64),
    JournalEntries(i64),
    Requests(i64),
    RequestsGranted(i64),
    SaveBackups(i64),
    Shelves(i64),
    RouletteSpins(i64),
    Systems(i64),
    TogetherGames(i64),
}

impl Goal {
    /// [current, goal], for a progress bar; met when current >= goal.
    pub fn progress(self, s: &PlayerStats) -> (i64, i64) {
        let count = |v: i64, goal: i64| (v.min(goal), goal);
        let flag = |b: bool| (i64::from(b), 1);
        match self {
            Self::Installs(g) => count(s.installs, g),
            Self::GamesPlayed(g) => count(s.games_played, g),
            Self::Genres(g) => count(s.genres, g),
            Self::Finished(g) => count(s.finished, g),
            Self::Hours(g) => count(s.play_seconds / 3600, g),
            Self::LongestHours(g) => count(s.longest_session_seconds / 3600, g),
            Self::BestStreak(g) => count(s.best_streak, g),
            Self::NightOwl => flag(s.night_owl),
            Self::EarlyBird => flag(s.early_bird),
            Self::Sorted(g) => count(s.sorted, g),
            Self::Ratings(g) => count(s.ratings, g),
            Self::JournalEntries(g) => count(s.journal_entries, g),
            Self::Requests(g) => count(s.requests, g),
            Self::RequestsGranted(g) => count(s.requests_granted, g),
            Self::SaveBackups(g) => count(s.save_backups, g),
            Self::Shelves(g) => count(s.shelves, g),
            Self::RouletteSpins(g) => count(s.roulette_spins, g),
            Self::Systems(g) => count(s.systems, g),
            Self::TogetherGames(g) => count(s.together_games, g),
        }
    }
}

pub struct AchievementDef {
    pub id: &'static str,
    pub icon: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub tier: AchievementTier,
    pub goal: Goal,
}

impl AchievementDef {
    pub fn xp(&self) -> i64 {
        self.tier.xp()
    }
}

const fn a(
    id: &'static str,
    icon: &'static str,
    name: &'static str,
    description: &'static str,
    tier: AchievementTier,
    goal: Goal,
) -> AchievementDef {
    AchievementDef {
        id,
        icon,
        name,
        description,
        tier,
        goal,
    }
}

use AchievementTier::{Bronze, Gold, Legendary, Silver};

/// Every household achievement, in the TS order.
pub const ACHIEVEMENTS: &[AchievementDef] = &[
    a(
        "first-install",
        "📦",
        "Loot Acquired",
        "Install your first game",
        Bronze,
        Goal::Installs(1),
    ),
    a(
        "first-play",
        "🎮",
        "Press Start",
        "Play your first game",
        Bronze,
        Goal::GamesPlayed(1),
    ),
    a(
        "collector",
        "🗃️",
        "Collector",
        "Install 10 games",
        Silver,
        Goal::Installs(10),
    ),
    a(
        "explorer",
        "🧭",
        "Den Explorer",
        "Play 5 different games",
        Bronze,
        Goal::GamesPlayed(5),
    ),
    a(
        "globetrotter",
        "🌍",
        "Genre Hopper",
        "Play games from 5 different genres",
        Silver,
        Goal::Genres(5),
    ),
    a(
        "finisher",
        "🏁",
        "Credits Roll",
        "Mark a game as done",
        Bronze,
        Goal::Finished(1),
    ),
    a(
        "completionist",
        "🏆",
        "Completionist",
        "Finish 10 games",
        Gold,
        Goal::Finished(10),
    ),
    a(
        "ten-hours",
        "⏱️",
        "Warming Up",
        "Play for 10 hours",
        Bronze,
        Goal::Hours(10),
    ),
    a(
        "fifty-hours",
        "🔥",
        "On Fire",
        "Play for 50 hours",
        Silver,
        Goal::Hours(50),
    ),
    a(
        "hundred-hours",
        "💎",
        "Diamond Hands",
        "Play for 100 hours",
        Gold,
        Goal::Hours(100),
    ),
    a(
        "marathon",
        "🏃",
        "Marathon",
        "Play one game for 3 hours straight",
        Silver,
        Goal::LongestHours(3),
    ),
    a(
        "streak-3",
        "📅",
        "Regular",
        "Play 3 days in a row",
        Bronze,
        Goal::BestStreak(3),
    ),
    a(
        "streak-7",
        "⚡",
        "Unstoppable",
        "Play 7 days in a row",
        Gold,
        Goal::BestStreak(7),
    ),
    a(
        "night-owl",
        "🦉",
        "Night Owl",
        "Start a game after 10 pm",
        Bronze,
        Goal::NightOwl,
    ),
    a(
        "early-bird",
        "🐦",
        "Early Bird",
        "Start a game before 8 am",
        Bronze,
        Goal::EarlyBird,
    ),
    a(
        "organiser",
        "🗂️",
        "Organiser",
        "Sort 10 games into your backlog",
        Bronze,
        Goal::Sorted(10),
    ),
    a("critic", "⭐", "Critic", "Rate 5 games", Bronze, Goal::Ratings(5)),
    a(
        "storyteller",
        "📓",
        "Storyteller",
        "Write 5 journal entries",
        Silver,
        Goal::JournalEntries(5),
    ),
    a(
        "wishmaker",
        "🌠",
        "Wishmaker",
        "Ask for a game",
        Bronze,
        Goal::Requests(1),
    ),
    a(
        "wish-granted",
        "🎁",
        "Wish Granted",
        "Have a requested game arrive",
        Silver,
        Goal::RequestsGranted(1),
    ),
    a(
        "safe-keeper",
        "💾",
        "Safe Keeper",
        "Back up your saves 5 times",
        Bronze,
        Goal::SaveBackups(5),
    ),
    a(
        "curator",
        "🖼️",
        "Curator",
        "Make a shelf of your own",
        Bronze,
        Goal::Shelves(1),
    ),
    a(
        "lucky",
        "🎰",
        "Feeling Lucky",
        "Spin the game roulette 5 times",
        Bronze,
        Goal::RouletteSpins(5),
    ),
    a(
        "time-traveller",
        "🕹️",
        "Time Traveller",
        "Play games on 3 retro systems",
        Gold,
        Goal::Systems(3),
    ),
    a(
        "better-together",
        "🤝",
        "Better Together",
        "Play 3 co-op or party games",
        Silver,
        Goal::TogetherGames(3),
    ),
    a(
        "den-legend",
        "👑",
        "Den Legend",
        "Play 250 hours",
        Legendary,
        Goal::Hours(250),
    ),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementView {
    pub id: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub tier: AchievementTier,
    pub xp: i64,
    pub progress: i64,
    pub goal: i64,
    pub unlocked_at: Option<String>,
}

/// XP from achievements plus a little for every hour played, game finished and game tried.
pub fn xp_for<'a>(stats: &PlayerStats, unlocked: impl IntoIterator<Item = &'a str>) -> i64 {
    let ids: std::collections::HashSet<&str> = unlocked.into_iter().collect();
    let badges: i64 = ACHIEVEMENTS.iter().filter(|x| ids.contains(x.id)).map(|x| x.xp()).sum();
    badges + (stats.play_seconds / 3600) * 10 + stats.finished * 50 + stats.games_played * 15
}

/// Total XP needed to reach a level: 0, 100, 300, 600, 1000...
pub fn xp_for_level(level: i64) -> i64 {
    50 * level * (level - 1)
}

const RANKS: &[(i64, &str)] = &[
    (1, "Rookie Raccoon"),
    (3, "Den Explorer"),
    (5, "Loot Hunter"),
    (8, "Arcade Ace"),
    (12, "Neon Legend"),
    (16, "Den Master"),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Level {
    pub level: i64,
    pub rank: String,
    pub xp: i64,
    /// XP at the start of this level and at the next one.
    pub floor: i64,
    pub next: i64,
}

pub fn level_for(xp: i64) -> Level {
    let mut level = 1;
    while xp_for_level(level + 1) <= xp {
        level += 1;
    }
    let rank = RANKS
        .iter()
        .rev()
        .find(|(at, _)| level >= *at)
        .map(|r| r.1)
        .unwrap_or("Rookie Raccoon");
    Level {
        level,
        rank: rank.into(),
        xp,
        floor: xp_for_level(level),
        next: xp_for_level(level + 1),
    }
}

// ---- Weekly recap ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecapGame {
    pub id: String,
    pub title: String,
    pub seconds: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecapPlayer {
    pub user_id: i64,
    pub name: String,
    pub avatar: String,
    pub kid: bool,
    pub seconds: i64,
    pub sessions: i64,
    pub games: i64,
    pub top_game: Option<RecapGame>,
    pub finished: i64,
    pub badges: i64,
    pub level: i64,
    pub rank: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecapTopGame {
    pub id: String,
    pub title: String,
    pub seconds: i64,
    pub players: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecapDay {
    pub date: String,
    pub seconds: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeeklyRecap {
    /// Monday and Sunday of the week, YYYY-MM-DD.
    pub from: String,
    pub to: String,
    pub players: Vec<RecapPlayer>,
    pub total_seconds: i64,
    pub top_game: Option<RecapTopGame>,
    pub busiest_day: Option<RecapDay>,
}

/// Games with a play-together tag count toward Better Together.
pub fn is_together(g: &GameSummary) -> bool {
    !g.together.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_and_ranks() {
        assert_eq!(level_for(0).level, 1);
        assert_eq!(level_for(100).level, 2);
        assert_eq!(level_for(299).level, 2);
        assert_eq!(level_for(300).rank, "Den Explorer");
    }

    #[test]
    fn times_of_day() {
        assert_eq!(minutes_of("7:00"), Some(420));
        assert_eq!(minutes_of("21:30"), Some(1290));
        assert_eq!(minutes_of("25:00"), None);
        assert_eq!(minutes_of("21:5"), None);
    }
}
