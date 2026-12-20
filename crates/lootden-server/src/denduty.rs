//! Den Duty link: port of packages/server/src/users/denduty.ts and routes/denduty.ts.
//!
//! Den Duty is the family's chore tracker (a sibling app). LootDen polls its /api/v1 gaming
//! endpoint with a control token and
//!   - locks a kid's games while a Den Duty time-out says so (all games, or just Roblox),
//!   - can keep games closed until the kid's chores for today are done,
//!   - hands out game time a kid bought in Den Duty's rewards shop, and marks it given there,
//!   - lets family goals reached in Den Duty unlock a game night,
//!   - reports each kid's play time today back to Den Duty, with the games a reward can unlock,
//!   - unlocks a game a kid bought in the shop ("Fortnite for the weekend").

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use lootden_shared::collate::locale_compare;
use lootden_shared::family::js_string;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::family::{self, now_ms, parse_ms};
use crate::http::{Admin, AppError, Body, uri_component};
use crate::metadata::http::Req;
use crate::presence::{ToPc, Viewer};
use crate::{AppState, users};

const KEY: &str = "denduty";
const TOKEN_KEY: &str = "denduty_token";

/// The link's settings, as stored under the `denduty` settings key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DenDutySettings {
    /// Den Duty's address, like http://192.168.1.10:8081
    pub url: String,
    pub home_id: String,
    /// LootDen profile id to Den Duty kid id.
    pub kids: BTreeMap<String, String>,
    /// Time-outs that lock games lock them here.
    pub locks: bool,
    /// No games until today's chores are done (waiting for a grown-up counts).
    pub chores_first: bool,
    /// Game time bought in Den Duty's shop is added as bonus time.
    pub game_time: bool,
}

impl Default for DenDutySettings {
    fn default() -> Self {
        Self {
            url: String::new(),
            home_id: String::new(),
            kids: BTreeMap::new(),
            locks: true,
            chores_first: false,
            game_time: true,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Chores {
    left: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Lock {
    id: String,
    what: String,
    games: String,
    #[serde(rename = "endsAt")]
    ends_at: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct GameTime {
    order_id: String,
    icon: String,
    minutes: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct GameUnlock {
    order_id: String,
    title: String,
    icon: String,
    game_id: String,
    game_title: String,
    hours: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct GamingKid {
    id: String,
    name: String,
    chores: Option<Chores>,
    locks: Vec<Lock>,
    game_time: Vec<GameTime>,
    /// Shop rewards that unlock one game for a while (Den Duty 0.6+).
    game_unlocks: Vec<GameUnlock>,
}

/// A family goal reached in Den Duty.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Goal {
    pub id: String,
    pub title: String,
    pub icon: String,
    pub reward: Option<String>,
    pub reached_at: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct GamingState {
    kids: Vec<GamingKid>,
    family_goals_reached: Vec<Goal>,
}

/// What the link knows besides the gaming state: sync errors and what it already acted on.
#[derive(Default)]
struct Status {
    error: Option<String>,
    last_sync_at: Option<String>,
    /// Locks already acted on, so "close the game" goes out once per new time-out.
    closed_for: HashSet<String>,
    /// Den Duty is too old to take LootDen's report; don't keep asking.
    no_report: bool,
}

#[derive(Default)]
pub struct DenDuty {
    status: Mutex<Status>,
    /// One sync at a time; a caller that arrives during one waits for it instead.
    syncing: tokio::sync::Mutex<()>,
}

impl DenDuty {
    fn status(&self) -> std::sync::MutexGuard<'_, Status> {
        self.status.lock().unwrap_or_else(|e| e.into_inner())
    }
}

// The last gaming state Den Duty sent lives in a TEMP table: it belongs to this server's
// connection only (never written to lootden.db, so the schema stays the TS app's), and the
// play-time checks in `family`, which only get a connection, can read it.

fn ensure_state_table(c: &Connection) -> rusqlite::Result<()> {
    c.execute(
        "CREATE TEMP TABLE IF NOT EXISTS denduty_state (id INTEGER PRIMARY KEY, body TEXT NOT NULL)",
        [],
    )?;
    Ok(())
}

fn load_state(c: &Connection) -> rusqlite::Result<Option<GamingState>> {
    ensure_state_table(c)?;
    let body: Option<String> = c
        .query_row("SELECT body FROM temp.denduty_state WHERE id = 1", [], |r| r.get(0))
        .optional()?;
    Ok(body.map(|b| serde_json::from_str(&b).unwrap_or_default()))
}

fn store_state(c: &Connection, body: Option<&Value>) -> rusqlite::Result<()> {
    ensure_state_table(c)?;
    match body {
        Some(b) => c.execute(
            "INSERT INTO temp.denduty_state (id, body) VALUES (1, ?) ON CONFLICT(id) DO UPDATE SET body = excluded.body",
            [b.to_string()],
        )?,
        None => c.execute("DELETE FROM temp.denduty_state", [])?,
    };
    Ok(())
}

fn setting(c: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    c.query_row("SELECT value FROM settings WHERE key = ?", [key], |r| r.get(0))
        .optional()
}

fn put_setting(c: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn settings(c: &Connection) -> rusqlite::Result<DenDutySettings> {
    Ok(setting(c, KEY)?
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default())
}

/// Lock reasons in words, the way a kid reads them: (all games, Roblox only).
pub fn lock_for(c: &Connection, user_id: i64) -> rusqlite::Result<(Option<String>, Option<String>)> {
    let Some(state) = load_state(c)? else {
        return Ok((None, None));
    };
    let s = settings(c)?;
    let kid = s
        .kids
        .get(&user_id.to_string())
        .and_then(|kid_id| state.kids.iter().find(|k| &k.id == kid_id));
    let Some(kid) = kid else {
        return Ok((None, None));
    };
    let now = now_ms();
    let live: Vec<&Lock> = kid
        .locks
        .iter()
        .filter(|l| parse_ms(&l.ends_at).is_some_and(|t| t > now))
        .collect();
    let find = |games: &str| live.iter().find(|l| s.locks && l.games == games);
    let tz = family::time_zone(c)?;
    let until = |iso: &str| {
        let ts = parse_ms(iso).and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok());
        let zone = jiff::tz::TimeZone::get(&tz).unwrap_or(jiff::tz::TimeZone::UTC);
        ts.map(|t| t.to_zoned(zone).strftime("%a %H:%M").to_string())
            .unwrap_or_else(|| "Invalid Date".into())
    };
    if let Some(all) = find("all") {
        let text = format!("Time-out: {}. Games are back {}.", all.what, until(&all.ends_at));
        return Ok((Some(text), None));
    }
    if let Some(left) = kid
        .chores
        .as_ref()
        .map(|c| c.left)
        .filter(|n| s.chores_first && *n > 0.0)
    {
        let s = if left == 1.0 { "" } else { "s" };
        return Ok((
            Some(format!(
                "Chores first! {left} chore{s} left today in Den Duty, then the games unlock."
            )),
            None,
        ));
    }
    let roblox = find("roblox").map(|r| format!("Time-out: {}. Roblox is back {}.", r.what, until(&r.ends_at)));
    Ok((None, roblox))
}

/// Family goals reached in Den Duty lately.
pub fn goals_reached(c: &Connection) -> rusqlite::Result<Vec<Goal>> {
    Ok(load_state(c)?.map(|s| s.family_goals_reached).unwrap_or_default())
}

fn token(state: &AppState, c: &Connection) -> rusqlite::Result<String> {
    Ok(setting(c, TOKEN_KEY)?
        .map(|v| state.vault.decrypt(&v).unwrap_or_default())
        .unwrap_or_default())
}

fn configured(state: &AppState, c: &Connection) -> rusqlite::Result<bool> {
    let s = settings(c)?;
    Ok(!s.url.is_empty() && !s.home_id.is_empty() && !token(state, c)?.is_empty())
}

/// JS `String(n)` for a count in a message.
fn num(n: f64) -> String {
    js_string(Some(&json!(n)))
}

/// Matches JS `/^[\w-]{1,64}$/`.
fn is_home_id(s: &str) -> bool {
    (1..=64).contains(&s.chars().count()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The home id out of a pasted Den Duty link (the part after /homes/), as JS
/// `/homes\/([\w-]+)/` finds it.
fn home_from_link(s: &str) -> Option<String> {
    let mut rest = s;
    while let Some(i) = rest.find("homes/") {
        let after = &rest[i + 6..];
        let id: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if !id.is_empty() {
            return Some(id);
        }
        rest = after;
    }
    None
}

/// `url && !/^https?:\/\/[^/\s]+/i.test(url)`: refused addresses.
fn looks_like_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let rest = lower.strip_prefix("http://").or_else(|| lower.strip_prefix("https://"));
    rest.and_then(|r| r.chars().next())
        .is_some_and(|c| c != '/' && !c.is_whitespace())
}

impl AppState {
    /// What the settings page shows; the token never comes back.
    pub async fn denduty_view(&self) -> Result<Value, AppError> {
        let st = self.clone();
        let (s, has_token, game) = self
            .with_db(move |c, _| Ok((settings(c)?, !token(&st, c)?.is_empty(), load_state(c)?)))
            .await?;
        let status = self.denduty.status();
        let mut v = serde_json::to_value(&s).unwrap_or_default();
        v["hasToken"] = json!(has_token);
        v["connected"] = json!(game.is_some() && status.error.is_none());
        v["error"] = json!(status.error);
        v["lastSyncAt"] = json!(status.last_sync_at);
        let game = game.unwrap_or_default();
        v["denKids"] = json!(
            game.kids
                .iter()
                .map(|k| json!({ "id": k.id, "name": k.name }))
                .collect::<Vec<_>>()
        );
        v["goals"] = json!(game.family_goals_reached);
        Ok(v)
    }

    /// Admin saves the link. A blank token keeps the one saved; `token: null` removes it.
    pub async fn denduty_save(&self, patch: Value) -> Result<Value, AppError> {
        let st = self.clone();
        self.with_db(move |c, _| {
            let cur = settings(c)?;
            let mut url = match patch.get("url") {
                None => cur.url.clone(),
                Some(u) => js_string(Some(u)).trim().trim_end_matches('/').to_string(),
            };
            if !url.is_empty() && !looks_like_url(&url) {
                return Err(AppError::BadRequest(
                    "Den Duty's address starts with http:// or https://".into(),
                ));
            }
            // A pasted page address works too: keep the server part.
            if !url.is_empty() {
                url = reqwest::Url::parse(&url)
                    .map_err(|_| AppError::BadRequest("Invalid URL".into()))?
                    .origin()
                    .ascii_serialization();
            }
            let mut home_id = match patch.get("homeId") {
                None => cur.home_id.clone(),
                Some(h) => js_string(Some(h)).trim().to_string(),
            };
            // People paste a whole Den Duty link; the home id is the part after /homes/.
            if let Some(id) = home_from_link(&home_id) {
                home_id = id;
            }
            if !home_id.is_empty() && !is_home_id(&home_id) {
                return Err(AppError::BadRequest("That doesn't look like a Den Duty home id".into()));
            }
            let src: Vec<(String, Value)> = match patch.get("kids") {
                None => cur.kids.iter().map(|(k, v)| (k.clone(), json!(v))).collect(),
                Some(Value::Object(m)) => m.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                Some(_) => Vec::new(),
            };
            let mut kids = BTreeMap::new();
            for (user_id, kid_id) in src {
                if !lootden_shared::family::truthy(&kid_id) {
                    continue;
                }
                let id = lootden_shared::family::js_number(&Value::String(user_id))
                    .filter(|n| n.fract() == 0.0)
                    .map(|n| n as i64);
                let Some(id) = id else { continue };
                if users::by_id(c, id)?.is_none() {
                    continue;
                }
                kids.insert(
                    id.to_string(),
                    lootden_shared::organize::slice_utf16(js_string(Some(&kid_id)).trim(), 64),
                );
            }
            let flag = |k: &str, keep: bool| patch.get(k).and_then(Value::as_bool).unwrap_or(keep);
            let next = DenDutySettings {
                url,
                home_id,
                kids,
                locks: flag("locks", cur.locks),
                chores_first: flag("choresFirst", cur.chores_first),
                game_time: flag("gameTime", cur.game_time),
            };
            put_setting(c, KEY, &serde_json::to_string(&next).unwrap_or_default())?;
            match patch.get("token") {
                Some(Value::Null) => {
                    c.execute("DELETE FROM settings WHERE key = ?", [TOKEN_KEY])?;
                }
                Some(Value::String(t)) if !t.trim().is_empty() => {
                    put_setting(c, TOKEN_KEY, &st.vault.encrypt(t.trim()))?;
                }
                _ => {}
            }
            store_state(c, None)?;
            Ok(())
        })
        .await?;
        self.denduty.status().error = None;
        self.denduty_sync().await;
        self.denduty_view().await
    }

    async fn denduty_call(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
        let st = self.clone();
        let (s, token) = self
            .with_db(move |c, _| Ok((settings(c)?, token(&st, c)?)))
            .await
            .map_err(|e| format!("{e:?}"))?;
        let url = format!("{}/api/v1/homes/{}{path}", s.url, uri_component(&s.home_id));
        let req = if method == "POST" {
            Req::post(url, body.unwrap_or_else(|| json!({})).to_string()).header("content-type", "application/json")
        } else {
            Req::get(url)
        }
        .header("authorization", format!("Bearer {token}"))
        .timeout(Duration::from_secs(10));
        let res = self.metadata.fetch.fetch(req).await?;
        match res.status {
            401 | 403 => {
                return Err(
                    "Den Duty refused the token. Make a control token in Den Duty, Settings, Home Assistant and API tokens."
                        .into(),
                );
            }
            404 => {
                return Err("Den Duty doesn't know that home, or it's too old for LootDen (update Den Duty).".into());
            }
            _ if !res.ok() => return Err(format!("Den Duty answered {}", res.status)),
            _ => {}
        }
        serde_json::from_slice(&res.body).map_err(|e| e.to_string())
    }

    /// One poll: fetch the kids' state, hand out game time, close games a new time-out locks.
    pub async fn denduty_sync(&self) {
        let Ok(_one) = self.denduty.syncing.try_lock() else {
            // A sync is running: wait for it rather than starting another.
            let _wait = self.denduty.syncing.lock().await;
            return;
        };
        let st = self.clone();
        let ready = self
            .with_db(move |c, _| {
                let ok = configured(&st, c)?;
                if !ok {
                    store_state(c, None)?;
                }
                Ok(ok)
            })
            .await
            .unwrap_or(false);
        if !ready {
            return;
        }
        let body = match self.denduty_call("GET", "/gaming", None).await {
            Ok(b) => b,
            Err(e) => {
                self.denduty.status().error = Some(e);
                return;
            }
        };
        let game: GamingState = serde_json::from_value(body.clone()).unwrap_or_default();
        let s = {
            let body = body.clone();
            self.with_db(move |c, _| {
                store_state(c, Some(&body))?;
                Ok(settings(c)?)
            })
            .await
        };
        let Ok(s) = s else { return };
        {
            let mut status = self.denduty.status();
            status.error = None;
            status.last_sync_at = Some(crate::scanner::now());
        }
        for (user_id, kid_id) in &s.kids {
            let Some(kid) = game.kids.iter().find(|k| &k.id == kid_id) else {
                continue;
            };
            let Ok(id) = user_id.parse::<i64>() else { continue };
            if s.game_time {
                self.denduty_hand_out(id, kid).await;
            }
            if s.locks {
                self.denduty_close_locked(id, kid).await;
            }
            self.denduty_unlock_bought(id, kid).await;
        }
        self.denduty_report().await;
    }

    /// Claims a shop order in Den Duty first, so it's never given twice. True when it's new.
    async fn denduty_claim(&self, order_id: &str) -> bool {
        let path = format!("/gaming/orders/{}/claim", uri_component(order_id));
        match self.denduty_call("POST", &path, None).await {
            Ok(v) => !lootden_shared::family::truthy(&v["already"]),
            Err(_) => false,
        }
    }

    /// A note on every PC this person plays on now.
    async fn denduty_tell(&self, user_id: i64, text: String) {
        let presence = self.presence.clone();
        let _ = self
            .with_db(move |c, lib| {
                for np in presence.now_playing(c, lib, Viewer::ADMIN)? {
                    if np.user_id == user_id {
                        let _ = presence.send(c, &np.device, "Den Duty", ToPc::Message(Some(json!(text))));
                    }
                }
                Ok(())
            })
            .await;
    }

    /// Game time bought in Den Duty's shop.
    async fn denduty_hand_out(&self, user_id: i64, kid: &GamingKid) {
        for g in &kid.game_time {
            if !self.denduty_claim(&g.order_id).await {
                continue;
            }
            let minutes = g.minutes.min(600.0);
            let given = self
                .with_db(move |c, _| family::give_time(c, user_id, Some(&json!(minutes))))
                .await;
            if given.is_err() {
                continue;
            }
            let text = format!(
                "{} {} minutes of game time from the Den Duty shop!",
                g.icon,
                num(g.minutes)
            );
            self.denduty_tell(user_id, text).await;
        }
    }

    /// A game bought in Den Duty's shop: claimed there first, then unlocked here for the kid.
    async fn denduty_unlock_bought(&self, user_id: i64, kid: &GamingKid) {
        for u in &kid.game_unlocks {
            let game_id = u.game_id.clone();
            let known = self
                .with_db(move |c, lib| Ok(lib.get(c, &game_id)?.is_some()))
                .await
                .unwrap_or(false);
            if !known || !self.denduty_claim(&u.order_id).await {
                continue;
            }
            let (game_id, hours) = (u.game_id.clone(), u.hours);
            let reason = format!("{} {} from the Den Duty shop", u.icon, u.title);
            let _ = self
                .with_db(move |c, _| Ok(family::unlock_game(c, user_id, &game_id, hours, Some(&reason))?))
                .await;
            let text = format!(
                "{} {} is unlocked! A reward from the Den Duty shop.",
                u.icon, u.game_title
            );
            self.denduty_tell(user_id, text).await;
        }
    }

    /// A time-out that locks games started while the kid plays: the game gets closed, once.
    async fn denduty_close_locked(&self, user_id: i64, kid: &GamingKid) {
        let presence = self.presence.clone();
        let playing = self
            .with_db(move |c, lib| Ok(presence.now_playing(c, lib, Viewer::ADMIN)?))
            .await
            .unwrap_or_default();
        let mut closes = Vec::new();
        for lock in &kid.locks {
            for np in playing
                .iter()
                .filter(|np| np.user_id == user_id && !np.game_id.is_empty())
            {
                if lock.games == "roblox" && np.source != "roblox" {
                    continue;
                }
                let key = format!("{}|{}|{}", lock.id, np.device, np.game_id);
                if !self.denduty.status().closed_for.insert(key) {
                    continue;
                }
                closes.push((
                    np.device.clone(),
                    np.game_id.clone(),
                    format!("Time-out: {}.", lock.what),
                ));
            }
        }
        if closes.is_empty() {
            return;
        }
        let presence = self.presence.clone();
        let _ = self
            .with_db(move |c, _| {
                for (device, game_id, text) in closes {
                    let close = ToPc::Close {
                        game_id: Some(json!(game_id)),
                        text: Some(json!(text)),
                    };
                    // The game may have stopped meanwhile.
                    let _ = presence.send(c, &device, "Den Duty", close);
                }
                Ok(())
            })
            .await;
    }

    /// What LootDen tells Den Duty: play time today per linked kid, and the games a reward can unlock.
    pub async fn denduty_report_body(&self) -> Result<Value, AppError> {
        let presence = self.presence.clone();
        self.with_db(move |c, lib| {
            let s = settings(c)?;
            let playing = presence.now_playing(c, lib, Viewer::ADMIN)?;
            let t = now_ms();
            // JS objects list whole-number keys in numeric order.
            let mut linked: Vec<(i64, &String)> = s
                .kids
                .iter()
                .filter_map(|(u, k)| u.parse().ok().map(|u| (u, k)))
                .collect();
            linked.sort_by_key(|(u, _)| *u);
            let mut kids = Vec::new();
            for (id, kid_id) in &linked {
                let a = family::allowance(c, *id)?;
                let now: Vec<_> = playing.iter().filter(|p| p.user_id == *id).collect();
                // Sessions count once they end, so add the one going on now.
                let live: f64 = now
                    .iter()
                    .map(|p| ((t - parse_ms(&p.started_at).unwrap_or(t)) as f64).max(0.0) / 1000.0)
                    .sum();
                let round = |x: f64| (x + 0.5).floor() as i64;
                kids.push(json!({
                    "kidId": kid_id,
                    "minutes": round((a.used_seconds as f64 + live) / 60.0),
                    "playing": now.first().map(|p| p.title.clone()),
                    "remaining": a.remaining_seconds.map(|r| round((r as f64 - live) / 60.0).max(0)),
                }));
            }
            let mut ids: Vec<String> = Vec::new();
            for (id, _) in &linked {
                for g in family::earned_games(c, *id)? {
                    if !ids.contains(&g) {
                        ids.push(g);
                    }
                }
            }
            let mut games = Vec::new();
            for id in ids {
                if let Some(g) = lib.get(c, &id)?.filter(|g| !g.summary.title.is_empty()) {
                    games.push((id, g.summary.title));
                }
            }
            games.sort_by(|a, b| locale_compare(&a.1, &b.1));
            let games: Vec<Value> = games
                .into_iter()
                .map(|(id, title)| json!({ "id": id, "title": title }))
                .collect();
            Ok(json!({ "kids": kids, "games": games }))
        })
        .await
    }

    async fn denduty_report(&self) {
        if self.denduty.status().no_report {
            return;
        }
        let Ok(body) = self.denduty_report_body().await else {
            return;
        };
        if body["kids"].as_array().is_none_or(Vec::is_empty) {
            return;
        }
        if let Err(e) = self.denduty_call("POST", "/gaming/report", Some(body)).await {
            // An older Den Duty doesn't have the report yet: the rest of the link still works.
            if e.contains("too old") || e.contains("answered 404") {
                self.denduty.status().no_report = true;
            }
        }
    }

    /// Den Duty hears about it when a game's earners change.
    pub(crate) fn denduty_sync_soon(&self) {
        let st = self.clone();
        tokio::spawn(async move { st.denduty_sync().await });
    }
}

// ---- Routes ---------------------------------------------------------------------------------

/// Settings, Den Duty: the link to the family's chore tracker.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/denduty", get(view).put(save))
        .route("/api/denduty/sync", post(sync_now))
}

async fn view(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    state.denduty_view().await.map(Json)
}

async fn save(State(state): State<AppState>, _: Admin, Body(body): Body) -> Result<Json<Value>, AppError> {
    state.denduty_save(body).await.map(Json)
}

/// Check now instead of waiting for the next minute.
async fn sync_now(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    state.denduty_sync().await;
    state.denduty_view().await.map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_home_ids_from_pasted_links() {
        assert_eq!(
            home_from_link("https://den.local/homes/home1").as_deref(),
            Some("home1")
        );
        assert_eq!(home_from_link("home1"), None);
        assert!(is_home_id("home-1_a"));
        assert!(!is_home_id("home 1"));
        assert!(looks_like_url("http://den.local:8081"));
        assert!(!looks_like_url("den.local"));
        assert!(!looks_like_url("http:///x"));
    }
}
