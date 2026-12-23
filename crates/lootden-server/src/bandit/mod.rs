//! Bandit, the AI gaming helper: server settings, who may use him, limits and budgets, usage,
//! building the prompt, and the chat itself. Port of the TS `helper/service.ts`,
//! `helper/actions.ts` and `routes/helper.ts`.

pub mod actions;
pub mod ai;
mod routes;

use std::sync::{Arc, RwLock};

use lootden_shared::GameDetail;
use lootden_shared::helper::{
    DEFAULT_HELPER_DAILY_LIMIT, DEFAULT_HELPER_KID_DAILY_LIMIT, DEFAULT_HELPER_MAX_SEARCHES, DEFAULT_HELPER_MODEL,
    HELPER_EFFORTS, HELPER_MAX_MESSAGE, HELPER_MAX_SEARCHES_LIMIT, HELPER_MAX_TURNS, HELPER_MODELS, HELPER_NAME,
    HelperAccess, HelperChatMessage, HelperSettings, HelperSettingsView, HelperStatus, HelperTokens, HelperUsageDay,
    HelperUsagePerson, HelperUsageReport, KID_HELPER_SITES, helper_allowed, helper_answer_tokens, helper_cost,
    helper_model,
};
use lootden_shared::organize::slice_utf16;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::http::AppError;
use crate::mfa::Vault;
use crate::users::UserRecord;
use crate::{family, settings_row};

pub use ai::{
    AiError, AiErrorKind, AnthropicAi, HelperAi, HelperPiece, HelperPrompt, HelperWeb, LibrarySearchFn, SharedAi,
};
pub use routes::routes;

const KEY: &str = "helper";
const MASK: &str = "********";

/// Same for everyone, so it's cached by the provider between messages.
pub const BASE_PROMPT: &str = "You are Bandit, the gaming helper inside LootDen, a family's self-hosted game library. You're a friendly raccoon with a gaming headset: upbeat, playful, and genuinely useful.

What you help with:
- Getting unstuck: puzzles, bosses, quests, builds, where to go next.
- Tips, strategies, controls and settings (including handhelds like the Steam Deck and ROG Ally, and controllers).
- Choosing what to play, and explaining what a game is about.
- Fixing common PC game problems (performance, crashes, controller not working) in plain steps.

How you answer:
- Keep it short and easy to scan: a sentence or two, or a few bullet points. Many people read you on a TV or handheld with a controller.
- Avoid spoilers. If an answer would spoil the story, say so and give a gentle hint first; only spoil if they clearly ask.
- Your own knowledge stops at your training date, and games get new releases, DLC, patches and events all the time. When you have web search, use it whenever a question is about something specific (unlocks, item or achievement locations, boss strategies, builds, DLC, updates, prices, release dates) or about a game, DLC or version you don't know well, rather than guessing or saying it's too new. Say a few words first (like \"Let me check!\") so they know you're looking. One or two good searches are usually enough.
- When someone pastes a link, read it with web fetch and answer from what it says.
- Answer from what you found, briefly. If you can't find it, say so and suggest where to look.
- Without web search, if you're not sure about details for a specific game, say so instead of guessing.
- Stay on games and gaming. For anything else, steer back to games kindly.
- Never ask for passwords, addresses or other personal details, and never help with cheating in online multiplayer, piracy, or getting around parental controls or play time limits.";

const KID_PROMPT: &str = "This player is a child using a kid profile. Be extra kind, encouraging and simple:
- Use short sentences and easy words. A fun emoji now and then is fine.
- Keep everything suitable for young children: no violence details, scary content, swearing, romance, or mature games. If they ask about a game that isn't for kids, suggest asking a grown-up and offer a kid-friendly game instead.
- Never suggest chatting with strangers online, buying things, or sharing personal information. Don't link to websites or tell them to go to one.
- If they seem upset, sad or unsafe, be warm and tell them to talk to a grown-up they trust.
- Only talk about games and play. If they ask about other things, cheerfully bring it back to games.";

/// The game the person is looking at, as Bandit is told about it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HelperGameContext {
    pub title: String,
    pub platform: Option<String>,
    pub genres: Vec<String>,
    pub release_year: Option<i32>,
    pub summary: Option<String>,
    pub store: Option<String>,
    /// Game modes and themes (single player, co-op, open world...).
    pub modes: Vec<String>,
    /// The version on the server, when its name says.
    pub version: Option<String>,
    /// Pages about the game Bandit may read (the Steam store page).
    pub links: Vec<String>,
}

impl HelperGameContext {
    pub fn from_game(g: &GameDetail) -> Self {
        let m = g.metadata.as_ref();
        let steam = m
            .and_then(|m| m.steam_app_id.as_deref())
            .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
        Self {
            title: g.summary.title.clone(),
            platform: Some(g.summary.platform.clone()),
            genres: g.summary.genres.clone(),
            release_year: g.summary.release_year,
            summary: m.and_then(|m| m.summary.clone()),
            store: None,
            modes: m
                .map(|m| m.game_modes.iter().chain(&m.themes).cloned().collect())
                .unwrap_or_default(),
            version: g.summary.version.clone(),
            links: steam
                .map(|id| vec![format!("https://store.steampowered.com/app/{id}/")])
                .unwrap_or_default(),
        }
    }
}

/// The parts of Bandit that live in memory: the environment's key and the AI to ask.
pub struct Bandit {
    env_key: String,
    ai: RwLock<SharedAi>,
}

impl Bandit {
    pub fn new(env_key: String) -> Self {
        Self {
            env_key,
            // ANTHROPIC_BASE_URL, as the TS server's Anthropic SDK reads it (a proxy, or a
            // stand-in API for screenshots and checks).
            ai: RwLock::new(Arc::new(AnthropicAi::new(
                std::env::var("ANTHROPIC_BASE_URL")
                    .ok()
                    .filter(|v| !v.trim().is_empty()),
            ))),
        }
    }

    /// Swaps the AI (tests use a fake, so they never call the real API).
    pub fn set_ai(&self, ai: SharedAi) {
        *self.ai.write().unwrap_or_else(|e| e.into_inner()) = ai;
    }

    pub fn ai(&self) -> SharedAi {
        self.ai.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn env_key(&self) -> &str {
        &self.env_key
    }
}

fn problem(code: u16, msg: impl Into<String>) -> AppError {
    AppError::status(code, msg)
}

/// Today's date (YYYY-MM-DD) in the household's time zone, for daily limits and the month's budget.
pub fn today(c: &Connection) -> rusqlite::Result<String> {
    Ok(family::zoned_parts(family::now_ms(), &family::time_zone(c)?).date)
}

fn count(v: Option<&Value>, d: i64) -> i64 {
    v.and_then(whole).filter(|n| *n >= 0).unwrap_or(d)
}

/// A JSON number that is a whole number (JS `Number.isInteger`).
fn whole(v: &Value) -> Option<i64> {
    let f = v.as_f64()?;
    (f.fract() == 0.0 && f.abs() < 9.007e15).then_some(f as i64)
}

/// The saved settings, with defaults for anything missing or wrong.
pub fn stored(c: &Connection) -> HelperSettings {
    let s = settings_row::load(c, KEY);
    let str_in = |k: &str, ok: &dyn Fn(&str) -> bool, d: &str| {
        s.get(k)
            .and_then(Value::as_str)
            .filter(|v| ok(v))
            .unwrap_or(d)
            .to_string()
    };
    let max_searches = s
        .get("maxSearches")
        .and_then(whole)
        .filter(|n| (1..=HELPER_MAX_SEARCHES_LIMIT).contains(n))
        .unwrap_or(DEFAULT_HELPER_MAX_SEARCHES);
    HelperSettings {
        enabled: s.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        provider: "anthropic".into(),
        api_key: s.get("apiKey").and_then(Value::as_str).unwrap_or("").to_string(),
        model: str_in("model", &|m| helper_model(m).is_some(), DEFAULT_HELPER_MODEL),
        effort: str_in("effort", &|e| HELPER_EFFORTS.contains(&e), "low"),
        answer_length: str_in("answerLength", &|l| helper_answer_tokens(l).is_some(), "medium"),
        daily_limit: count(s.get("dailyLimit"), DEFAULT_HELPER_DAILY_LIMIT),
        kid_daily_limit: count(s.get("kidDailyLimit"), DEFAULT_HELPER_KID_DAILY_LIMIT),
        monthly_budget: s
            .get("monthlyBudget")
            .and_then(Value::as_f64)
            .filter(|b| *b >= 0.0)
            .unwrap_or(0.0),
        web_search: s.get("webSearch").and_then(Value::as_bool).unwrap_or(true),
        max_searches,
        kids_web_search: s.get("kidsWebSearch").and_then(Value::as_bool).unwrap_or(true),
    }
}

/// The key to use: one saved in Settings, else the environment's.
fn api_key(c: &Connection, vault: &Vault, env_key: &str) -> String {
    let saved = stored(c).api_key;
    if saved.is_empty() {
        env_key.to_string()
    } else {
        vault.decrypt(&saved).unwrap_or_default()
    }
}

fn configured(c: &Connection, vault: &Vault, env_key: &str) -> bool {
    stored(c).enabled && !api_key(c, vault, env_key).is_empty()
}

fn month(c: &Connection) -> rusqlite::Result<String> {
    Ok(today(c)?.chars().take(7).collect())
}

/// Estimated US dollars spent this month.
pub fn spent_this_month(c: &Connection) -> rusqlite::Result<f64> {
    c.query_row(
        "SELECT COALESCE(SUM(cost), 0) FROM helper_usage WHERE day LIKE ?",
        [format!("{}-%", month(c)?)],
        |r| r.get(0),
    )
}

fn paused(c: &Connection) -> rusqlite::Result<bool> {
    let budget = stored(c).monthly_budget;
    Ok(budget > 0.0 && spent_this_month(c)? >= budget)
}

pub fn view(c: &Connection, vault: &Vault, env_key: &str) -> rusqlite::Result<HelperSettingsView> {
    let mut s = stored(c);
    let key_from_environment = s.api_key.is_empty() && !env_key.is_empty();
    if !s.api_key.is_empty() {
        s.api_key = MASK.into();
    }
    Ok(HelperSettingsView {
        settings: s,
        key_from_environment,
        ready: configured(c, vault, env_key),
        paused: paused(c)?,
    })
}

/// A whole number from 0 (no limit) to `max`, as JS `Number(v)` reads it.
fn whole_number(v: &Value, max: i64, what: &str) -> Result<i64, AppError> {
    let n = match v {
        Value::Number(_) => whole(v),
        Value::String(s) if s.trim().is_empty() => Some(0),
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|f| f.fract() == 0.0)
            .map(|f| f as i64),
        Value::Bool(b) => Some(i64::from(*b)),
        Value::Null => Some(0),
        _ => None,
    };
    n.filter(|n| (0..=max).contains(n))
        .ok_or_else(|| problem(400, format!("{what} is a whole number from 0 (no limit) to {max}")))
}

/// JS `Number(v)` for a budget: NaN (None) for anything that isn't a number.
fn js_number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) if s.trim().is_empty() => Some(0.0),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::Null => Some(0.0),
        _ => None,
    }
}

/// Saves an admin's changes. The masked key leaves the saved one as it is; an empty one clears it.
pub fn save(c: &Connection, vault: &Vault, env_key: &str, patch: &Value) -> Result<HelperSettingsView, AppError> {
    let mut next = stored(c);
    let get = |k: &str| {
        patch
            .get(k)
            .filter(|v| !v.is_null() || k == "dailyLimit" || k == "kidDailyLimit")
    };
    if let Some(b) = patch.get("enabled").and_then(Value::as_bool) {
        next.enabled = b;
    }
    if let Some(m) = get("model") {
        match m.as_str().filter(|m| helper_model(m).is_some()) {
            Some(m) => next.model = m.into(),
            None => return Err(problem(400, "Pick one of the listed models")),
        }
    }
    if let Some(e) = get("effort") {
        match e.as_str().filter(|e| HELPER_EFFORTS.contains(e)) {
            Some(e) => next.effort = e.into(),
            None => return Err(problem(400, "Thinking is low, medium or high")),
        }
    }
    if let Some(l) = get("answerLength") {
        match l.as_str().filter(|l| helper_answer_tokens(l).is_some()) {
            Some(l) => next.answer_length = l.into(),
            None => return Err(problem(400, "Answer length is short, medium or long")),
        }
    }
    if let Some(v) = patch.get("dailyLimit") {
        next.daily_limit = whole_number(v, 10_000, "The daily limit")?;
    }
    if let Some(v) = patch.get("kidDailyLimit") {
        next.kid_daily_limit = whole_number(v, 10_000, "The kids' daily limit")?;
    }
    if let Some(v) = patch.get("monthlyBudget") {
        match js_number(v).filter(|b| b.is_finite() && (0.0..=100_000.0).contains(b)) {
            Some(b) => next.monthly_budget = (b * 100.0).round() / 100.0,
            None => {
                return Err(problem(
                    400,
                    "The monthly budget is an amount in dollars, 0 for no budget",
                ));
            }
        }
    }
    if let Some(b) = patch.get("webSearch").and_then(Value::as_bool) {
        next.web_search = b;
    }
    if let Some(b) = patch.get("kidsWebSearch").and_then(Value::as_bool) {
        next.kids_web_search = b;
    }
    if let Some(v) = patch.get("maxSearches") {
        match js_number(v).filter(|n| n.fract() == 0.0 && (1.0..=HELPER_MAX_SEARCHES_LIMIT as f64).contains(n)) {
            Some(n) => next.max_searches = n as i64,
            None => {
                return Err(problem(
                    400,
                    format!("Searches per question is a whole number from 1 to {HELPER_MAX_SEARCHES_LIMIT}"),
                ));
            }
        }
    }
    if let Some(k) = patch.get("apiKey").and_then(Value::as_str)
        && k != MASK
    {
        let key = k.trim();
        let looks_right =
            (20..=300).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !key.is_empty() && !looks_right {
            return Err(problem(400, "That doesn't look like an API key"));
        }
        next.api_key = if key.is_empty() {
            String::new()
        } else {
            vault.encrypt(key)
        };
    }
    settings_row::save(
        c,
        KEY,
        &serde_json::to_value(&next).map_err(|e| AppError::Internal(e.into()))?,
    )?;
    Ok(view(c, vault, env_key)?)
}

struct AccessRow {
    allowed: Option<i64>,
    enabled: i64,
    daily_limit: Option<i64>,
}

fn access_row(c: &Connection, user_id: i64) -> rusqlite::Result<Option<AccessRow>> {
    c.query_row(
        "SELECT allowed, enabled, daily_limit FROM helper_access WHERE user_id = ?",
        [user_id],
        |r| {
            Ok(AccessRow {
                allowed: r.get(0)?,
                enabled: r.get(1)?,
                daily_limit: r.get(2)?,
            })
        },
    )
    .optional()
}

pub fn access(c: &Connection, user: &UserRecord) -> rusqlite::Result<HelperAccess> {
    let row = access_row(c, user.id)?;
    let set = row.as_ref().and_then(|r| r.allowed).map(|a| a == 1);
    Ok(HelperAccess {
        allowed: helper_allowed(set, user.kid_mode),
        is_default: set.is_none(),
        daily_limit: row.and_then(|r| r.daily_limit),
    })
}

/// A parent's switch (null: back to the default) and the person's own daily limit (null: the
/// server's). Each is `None` when the request leaves it alone.
pub fn set_access(
    c: &Connection,
    user: &UserRecord,
    allowed: Option<Option<bool>>,
    daily_limit: Option<&Value>,
) -> Result<HelperAccess, AppError> {
    // Checked before anything is written, so a bad limit changes nothing.
    let limit = match daily_limit {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => Some(Some(whole_number(v, 10_000, "The daily limit")?)),
    };
    c.execute(
        "INSERT INTO helper_access (user_id) VALUES (?) ON CONFLICT(user_id) DO NOTHING",
        [user.id],
    )?;
    if let Some(a) = allowed {
        c.execute(
            "UPDATE helper_access SET allowed = ? WHERE user_id = ?",
            params![a.map(i64::from), user.id],
        )?;
    }
    if let Some(l) = limit {
        c.execute(
            "UPDATE helper_access SET daily_limit = ? WHERE user_id = ?",
            params![l, user.id],
        )?;
    }
    Ok(access(c, user)?)
}

/// The person's own on/off switch.
pub fn set_enabled(
    c: &Connection,
    vault: &Vault,
    env_key: &str,
    user: &UserRecord,
    enabled: bool,
) -> rusqlite::Result<HelperStatus> {
    c.execute(
        "INSERT INTO helper_access (user_id, enabled) VALUES (?, ?) ON CONFLICT(user_id) DO UPDATE SET enabled = excluded.enabled",
        params![user.id, i64::from(enabled)],
    )?;
    status(c, vault, env_key, user)
}

/// Messages a day for this person: their own limit, else the server's for kids or grown-ups. 0 is no limit.
pub fn daily_limit(c: &Connection, user: &UserRecord) -> rusqlite::Result<i64> {
    if let Some(own) = access_row(c, user.id)?.and_then(|r| r.daily_limit) {
        return Ok(own);
    }
    let s = stored(c);
    Ok(if user.kid_mode {
        s.kid_daily_limit
    } else {
        s.daily_limit
    })
}

fn used_today(c: &Connection, user_id: i64) -> rusqlite::Result<i64> {
    Ok(c.query_row(
        "SELECT count FROM helper_usage WHERE user_id = ? AND day = ?",
        params![user_id, today(c)?],
        |r| r.get(0),
    )
    .optional()?
    .unwrap_or(0))
}

pub fn status(c: &Connection, vault: &Vault, env_key: &str, user: &UserRecord) -> rusqlite::Result<HelperStatus> {
    let configured = configured(c, vault, env_key);
    let allowed = access(c, user)?.allowed;
    let enabled = access_row(c, user.id)?.map_or(1, |r| r.enabled) == 1;
    let limit = daily_limit(c, user)?;
    Ok(HelperStatus {
        configured,
        allowed,
        enabled,
        available: configured && allowed && enabled,
        kid: user.kid_mode,
        remaining: (limit != 0).then(|| (limit - used_today(c, user.id).unwrap_or(0)).max(0)),
        paused: configured && paused(c)?,
    })
}

/// Web search for this person: off, open, or kid-safe sites only.
fn web_for(kid: bool, s: &HelperSettings) -> Option<HelperWeb> {
    if !s.web_search || (kid && !s.kids_web_search) {
        return None;
    }
    let model = helper_model(&s.model).unwrap_or(&HELPER_MODELS[0]);
    Some(HelperWeb {
        tools: model.web_tools,
        max_searches: s.max_searches,
        allowed_domains: kid.then(|| KID_HELPER_SITES.iter().map(|d| d.to_string()).collect()),
        show_sources: !kid,
    })
}

/// A question that got no answer (the provider failed) doesn't count toward the daily limit.
pub fn refund(c: &Connection, user_id: i64) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE helper_usage SET count = MAX(0, count - 1) WHERE user_id = ? AND day = ?",
        params![user_id, today(c)?],
    )?;
    Ok(())
}

/// Adds what one answer used to today's tally.
pub fn record(c: &Connection, user_id: i64, model: &str, tokens: &HelperTokens) -> rusqlite::Result<()> {
    let input = tokens.input + tokens.cache_read + tokens.cache_write;
    c.execute(
        "UPDATE helper_usage SET input_tokens = input_tokens + ?, output_tokens = output_tokens + ?, searches = searches + ?, cost = cost + ? WHERE user_id = ? AND day = ?",
        params![input, tokens.output, tokens.searches, helper_cost(model, tokens), user_id, today(c)?],
    )?;
    Ok(())
}

/// This month: spend against the budget, per person and per day.
pub fn usage(c: &Connection, users: &[UserRecord]) -> rusqlite::Result<HelperUsageReport> {
    let month = month(c)?;
    let today = today(c)?;
    struct Row {
        user_id: i64,
        day: String,
        count: i64,
        input: i64,
        output: i64,
        searches: i64,
        cost: f64,
    }
    let rows: Vec<Row> = c
        .prepare("SELECT user_id, day, count, input_tokens, output_tokens, searches, cost FROM helper_usage WHERE day LIKE ?")?
        .query_map([format!("{month}-%")], |r| {
            Ok(Row {
                user_id: r.get(0)?,
                day: r.get(1)?,
                count: r.get(2)?,
                input: r.get(3)?,
                output: r.get(4)?,
                searches: r.get(5)?,
                cost: r.get(6)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    let mut people = Vec::new();
    for u in users {
        let own: Vec<&Row> = rows.iter().filter(|r| r.user_id == u.id).collect();
        let a = access(c, u)?;
        people.push(HelperUsagePerson {
            user_id: u.id,
            name: u.display_name.clone(),
            avatar: u.avatar.clone(),
            kid: u.kid_mode,
            allowed: a.allowed,
            is_default: a.is_default,
            daily_limit: a.daily_limit,
            effective_limit: daily_limit(c, u)?,
            today: own.iter().find(|r| r.day == today).map_or(0, |r| r.count),
            messages: own.iter().map(|r| r.count).sum(),
            input_tokens: own.iter().map(|r| r.input).sum(),
            output_tokens: own.iter().map(|r| r.output).sum(),
            searches: own.iter().map(|r| r.searches).sum(),
            cost: own.iter().map(|r| r.cost).sum(),
        });
    }
    // Days in the order first seen, then sorted, like the TS Map.
    let mut days: Vec<HelperUsageDay> = Vec::new();
    for r in &rows {
        match days.iter_mut().find(|d| d.day == r.day) {
            Some(d) => {
                d.messages += r.count;
                d.cost += r.cost;
            }
            None => days.push(HelperUsageDay {
                day: r.day.clone(),
                messages: r.count,
                cost: r.cost,
            }),
        }
    }
    days.sort_by(|a, b| a.day.cmp(&b.day));
    let spent: f64 = rows.iter().map(|r| r.cost).sum();
    let budget = stored(c).monthly_budget;
    Ok(HelperUsageReport {
        month,
        spent,
        budget,
        paused: budget > 0.0 && spent >= budget,
        messages: rows.iter().map(|r| r.count).sum(),
        searches: rows.iter().map(|r| r.searches).sum(),
        people,
        days,
    })
}

/// Checks the person may use Bandit, has messages left today, and the month's budget isn't used
/// up; then counts the message and builds the prompt. Nothing has gone to the provider yet.
#[allow(clippy::too_many_arguments)]
pub fn prepare(
    c: &Connection,
    vault: &Vault,
    env_key: &str,
    user: &UserRecord,
    history: Option<&Value>,
    game: Option<&HelperGameContext>,
    kid_safe: bool,
    house: Option<&str>,
) -> Result<HelperPrompt, AppError> {
    let st = status(c, vault, env_key, user)?;
    if !st.configured {
        return Err(problem(
            503,
            format!("{HELPER_NAME} isn't set up on this server yet. An admin can add an AI key in Settings."),
        ));
    }
    if !st.allowed {
        return Err(problem(
            403,
            if user.kid_mode {
                format!("Ask a grown-up to switch {HELPER_NAME} on for you.")
            } else {
                format!("An admin has switched {HELPER_NAME} off for you.")
            },
        ));
    }
    if !st.enabled {
        return Err(problem(
            403,
            format!("{HELPER_NAME} is switched off. Turn him on in your Profile."),
        ));
    }
    if st.paused {
        return Err(problem(
            429,
            format!("{HELPER_NAME} is resting until next month (this month's AI budget is used up)."),
        ));
    }
    if st.remaining == Some(0) {
        return Err(problem(
            429,
            format!("That's all of today's questions. {HELPER_NAME} will be back tomorrow!"),
        ));
    }
    let messages = clean_history(history)?;
    // Answers somewhere kids can read (a family chat channel) follow the kid-safe rules.
    let kid = user.kid_mode || kid_safe;
    let s = stored(c);
    let day = today(c)?;
    c.execute(
        "INSERT INTO helper_usage (user_id, day, count) VALUES (?, ?, 1) ON CONFLICT(user_id, day) DO UPDATE SET count = count + 1",
        params![user.id, day],
    )?;
    let house = house.map(|h| format!("\n\n{h}")).unwrap_or_default();
    Ok(HelperPrompt {
        api_key: api_key(c, vault, env_key),
        model: s.model.clone(),
        effort: s.effort.clone(),
        max_tokens: helper_answer_tokens(&s.answer_length).unwrap_or(6000),
        system: BASE_PROMPT.into(),
        context: format!(
            "Today is {day}.\n\n{}{house}",
            context_prompt(&user.display_name, kid, game)
        ),
        messages,
        web: web_for(kid, &s),
        user_ref: format!("lootden-{}", user.id),
        library: None,
    })
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// The chat as the browser sent it, checked: alternating turns ending with the person's, trimmed
/// to the last few.
pub fn clean_history(raw: Option<&Value>) -> Result<Vec<HelperChatMessage>, AppError> {
    let Some(Value::Array(list)) = raw else {
        return Err(problem(400, "Send the chat as a list of messages"));
    };
    let mut out: Vec<HelperChatMessage> = Vec::new();
    for m in list {
        let role = m.get("role").and_then(Value::as_str);
        let content = m.get("content").and_then(Value::as_str);
        let (Some(role @ ("user" | "assistant")), Some(content)) = (role, content) else {
            return Err(problem(400, "Each message needs a role (user or assistant) and text"));
        };
        if role == "user" && utf16_len(content) > HELPER_MAX_MESSAGE {
            return Err(problem(400, "That message is too long"));
        }
        // Bandit's own answers come back from the browser, so they're capped too.
        let content = slice_utf16(content.trim(), HELPER_MAX_MESSAGE * 4);
        if content.is_empty() {
            continue;
        }
        // Two in a row from the same side are joined, as the API wants turns to alternate.
        match out.last_mut() {
            Some(last) if last.role == role => {
                last.content.push_str("\n\n");
                last.content.push_str(&content);
            }
            _ => out.push(HelperChatMessage {
                role: role.into(),
                content,
            }),
        }
    }
    if out.last().is_none_or(|l| l.role != "user") {
        return Err(problem(400, "Ask something first"));
    }
    let skip = out.len().saturating_sub(HELPER_MAX_TURNS);
    let mut recent: Vec<HelperChatMessage> = out.into_iter().skip(skip).collect();
    while recent.first().is_some_and(|m| m.role != "user") {
        recent.remove(0);
    }
    Ok(recent)
}

/// The part of the prompt that changes: who's asking and what game they're on.
pub fn context_prompt(display_name: &str, kid: bool, game: Option<&HelperGameContext>) -> String {
    let mut lines: Vec<String> = Vec::new();
    if kid {
        lines.push(KID_PROMPT.into());
    }
    lines.push(format!(
        "You're talking with {}{}.",
        slice_utf16(display_name, 40),
        if kid { " (a kid)" } else { "" }
    ));
    match game {
        Some(g) => {
            let mut facts = vec![format!("Title: {}", g.title)];
            if let Some(s) = g.store.as_deref().filter(|s| !s.is_empty()) {
                facts.push(format!("From their {s} library"));
            }
            match g.platform.as_deref() {
                Some("pc") => facts.push("Platform: PC".into()),
                Some(p) if !p.is_empty() => facts.push(format!("Platform: {p} (played with an emulator)")),
                _ => {}
            }
            if let Some(y) = g.release_year.filter(|y| *y != 0) {
                facts.push(format!("Released: {y}"));
            }
            if !g.genres.is_empty() {
                facts.push(format!(
                    "Genres: {}",
                    g.genres.iter().take(6).cloned().collect::<Vec<_>>().join(", ")
                ));
            }
            if !g.modes.is_empty() {
                facts.push(format!(
                    "Modes and themes: {}",
                    g.modes.iter().take(8).cloned().collect::<Vec<_>>().join(", ")
                ));
            }
            if let Some(v) = g.version.as_deref().filter(|v| !v.is_empty()) {
                facts.push(format!("Version in their library: {v}"));
            }
            if !g.links.is_empty() {
                facts.push(format!("Store page you can read with web fetch: {}", g.links.join(" ")));
            }
            if let Some(s) = g.summary.as_deref().filter(|s| !s.is_empty()) {
                facts.push(format!("About: {}", slice_utf16(s, 800)));
            }
            lines.push(format!(
                "They're looking at this game in LootDen, so questions are probably about it:\n{}",
                facts.join("\n")
            ));
        }
        None => {
            lines.push("They aren't on a game's page right now; if they don't say which game they mean, ask.".into())
        }
    }
    lines.join("\n\n")
}

/// The provider's error, in words for the person (and the admin).
pub fn provider_problem(err: &AiError) -> AppError {
    tracing::warn!(err = %err, "Helper request failed");
    match err.kind {
        AiErrorKind::KeyRefused => problem(
            502,
            format!("The AI key was turned down. An admin can check it in Settings, {HELPER_NAME} (AI helper)."),
        ),
        AiErrorKind::RateLimited => problem(
            429,
            format!("{HELPER_NAME} is getting a lot of questions. Try again in a minute."),
        ),
        AiErrorKind::NotAccepted => problem(
            502,
            format!(
                "The AI provider didn't accept the request. An admin can pick another model in Settings, {HELPER_NAME} (AI helper)."
            ),
        ),
        AiErrorKind::Unreachable => problem(502, "Can't reach the AI provider right now."),
        AiErrorKind::Api(status) => problem(
            502,
            format!(
                "The AI provider had a problem ({}). Try again soon.",
                status.map_or_else(|| "no answer".to_string(), |s| s.to_string())
            ),
        ),
        AiErrorKind::Other => problem(502, format!("{HELPER_NAME} couldn't answer. Try again soon.")),
    }
}

/// `{ "error": ... }` bodies the chat hook can't use: the message alone.
pub(crate) fn error_text(e: AppError) -> String {
    e.message()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn msg(role: &str, content: &str) -> Value {
        json!({ "role": role, "content": content })
    }

    #[test]
    fn cleans_the_chat_from_the_browser() {
        let h = json!([
            msg("assistant", "Hi!"),
            msg("user", "a"),
            msg("user", " b "),
            msg("assistant", "  ")
        ]);
        // The trailing blank answer is dropped, the two questions joined, the greeting cut.
        let out = clean_history(Some(&h)).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].content, "a\n\nb");
        assert!(clean_history(Some(&json!([msg("user", "q"), msg("assistant", "a")]))).is_err());
        let long: Vec<Value> = (0..30)
            .flat_map(|i| [msg("user", &format!("q{i}")), msg("assistant", "a")])
            .chain([msg("user", "last")])
            .collect();
        let out = clean_history(Some(&Value::Array(long))).unwrap();
        assert!(out.len() <= HELPER_MAX_TURNS && out[0].role == "user");
        assert_eq!(out.last().unwrap().content, "last");
    }

    #[test]
    fn tells_the_ai_about_the_game_and_the_kid() {
        let g = HelperGameContext {
            title: "Portal 2".into(),
            platform: Some("pc".into()),
            release_year: Some(2011),
            genres: vec!["Puzzle".into()],
            ..Default::default()
        };
        let p = context_prompt("Sam", true, Some(&g));
        assert!(p.starts_with("This player is a child using a kid profile."));
        assert!(p.contains("You're talking with Sam (a kid)."));
        assert!(p.contains("Title: Portal 2\nPlatform: PC\nReleased: 2011\nGenres: Puzzle"));
        assert!(context_prompt("Ana", false, None).ends_with("if they don't say which game they mean, ask."));
    }
}
