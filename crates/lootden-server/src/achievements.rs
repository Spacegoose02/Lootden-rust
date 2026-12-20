//! Game achievements (Steam, RetroAchievements, Xbox through OpenXBL) and play history: port of
//! packages/server/src/users/achievements.ts and routes/achievements.ts.
//!
//! Achievements are looked up for the account each person connected under Game libraries (the
//! add-on registry) when a game page asks, kept six hours in `achievement_cache`, and summed up
//! for the profile and the family board from what has been looked up.

use std::collections::{BTreeMap, HashMap};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::get,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::addons::registry::{self, Config};
use crate::auth::Principal;
use crate::family::{iso, now_ms, parse_ms};
use crate::http::{AppError, Person, uri_component};
use crate::metadata::http::{Req, query};
use crate::scanner::now;
use crate::{AppState, users};

/// How long looked-up achievements are reused before asking the source again.
const FRESH_MS: i64 = 6 * 60 * 60 * 1000;
const RA_API: &str = "https://retroachievements.org/API";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameAchievement {
    pub id: String,
    pub name: String,
    pub description: String,
    pub icon_url: Option<String>,
    /// ISO date, None while locked.
    pub unlocked_at: Option<String>,
    /// Share of players who have it (0-100), when the source says.
    pub rarity: Option<f64>,
    /// RetroAchievements: points it's worth.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<Option<i64>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameAchievements {
    pub source: String,
    pub source_id: String,
    pub title: String,
    pub unlocked: i64,
    pub total: i64,
    pub items: Vec<GameAchievement>,
    pub fetched_at: String,
    pub url: Option<String>,
}

struct CacheRow {
    source: String,
    source_id: String,
    title: String,
    link: Option<String>,
    data: String,
    unlocked: i64,
    total: i64,
    last_unlocked_at: Option<String>,
    fetched_at: String,
}

fn cache_row(r: &rusqlite::Row) -> rusqlite::Result<CacheRow> {
    Ok(CacheRow {
        source: r.get("source")?,
        source_id: r.get("source_id")?,
        title: r.get("title")?,
        link: r.get("link")?,
        data: r.get("data")?,
        unlocked: r.get("unlocked")?,
        total: r.get("total")?,
        last_unlocked_at: r.get("last_unlocked_at")?,
        fetched_at: r.get("fetched_at")?,
    })
}

fn cached(c: &Connection, user_id: i64, source: &str, source_id: &str) -> rusqlite::Result<Option<CacheRow>> {
    c.query_row(
        "SELECT * FROM achievement_cache WHERE user_id = ? AND source = ? AND source_id = ?",
        params![user_id, source, source_id],
        cache_row,
    )
    .optional()
}

fn fresh(row: &CacheRow) -> bool {
    parse_ms(&row.fetched_at).is_some_and(|t| now_ms() - t < FRESH_MS)
}

/// Titles compared loosely: "Super Mario World (USA)" matches "Super Mario World".
pub fn loose_title(t: &str) -> String {
    let lower = t.to_lowercase();
    // Drop (...) and [...] groups.
    let mut s = String::new();
    let mut close: Option<char> = None;
    for ch in lower.chars() {
        match close {
            Some(c) if ch == c => {
                close = None;
                s.push(' ');
            }
            Some(_) => {}
            None if ch == '(' || ch == '[' => close = Some(if ch == '(' { ')' } else { ']' }),
            None => s.push(ch),
        }
    }
    if let Some(open) = close {
        // An unclosed bracket stays, as the TS regex leaves it.
        let at = lower.rfind(if open == ')' { '(' } else { '[' }).unwrap_or(0);
        s.push_str(&lower[at..]);
    }
    let re_the = fancy_regex::Regex::new(r"^the\s+|,\s*the\b").expect("valid");
    let s = re_the.replace_all(&s, " ").replace('&', "and");
    let mut out = String::new();
    let mut gap = false;
    for ch in s.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            if gap && !out.is_empty() {
                out.push(' ');
            }
            gap = false;
            out.push(ch);
        } else {
            gap = true;
        }
    }
    out
}

fn unix_iso(secs: Option<i64>) -> Option<String> {
    secs.filter(|s| *s != 0).map(|s| iso(s * 1000))
}

/// RetroAchievements dates: "2024-01-31 18:20:00" in UTC.
fn ra_date(d: Option<&str>) -> Option<String> {
    let d = d.filter(|d| !d.is_empty())?;
    parse_ms(&format!("{}Z", d.replacen(' ', "T", 1))).map(iso)
}

fn summarise(
    source: &str,
    source_id: &str,
    title: &str,
    mut items: Vec<GameAchievement>,
    url: Option<String>,
) -> GameAchievements {
    // Unlocked first, newest first; then locked, most common first.
    items.sort_by(|a, b| match (&a.unlocked_at, &b.unlocked_at) {
        (Some(x), Some(y)) => y.cmp(x),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => b
            .rarity
            .unwrap_or(0.0)
            .partial_cmp(&a.rarity.unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal),
    });
    GameAchievements {
        source: source.into(),
        source_id: source_id.into(),
        title: title.into(),
        unlocked: items.iter().filter(|i| i.unlocked_at.is_some()).count() as i64,
        total: items.len() as i64,
        items,
        fetched_at: now(),
        url,
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0 + 0.5).floor() / 10.0
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Sources this person has connected.
pub fn connected(c: &Connection, vault: &crate::mfa::Vault, user_id: i64) -> rusqlite::Result<Vec<String>> {
    let mut out = Vec::new();
    let has = |id: &str, key: &str| -> rusqlite::Result<bool> {
        Ok(registry::account_config(c, vault, user_id, id)?
            .and_then(|cfg| cfg.get(key).cloned())
            .is_some_and(|v| !v.is_empty()))
    };
    if has("steam", "steamId")? {
        out.push("steam".into());
    }
    if has("retroachievements", "username")? {
        out.push("retroachievements".into());
    }
    if has("xbox", "apiKey")? {
        out.push("xbox".into());
    }
    Ok(out)
}

/// Caches a lookup. Answers the achievements that weren't unlocked the last time this game was
/// looked up (none on the first look, so connecting an account doesn't announce old unlocks).
fn store(
    c: &Connection,
    user_id: i64,
    a: &GameAchievements,
    link: Option<&str>,
) -> rusqlite::Result<Vec<GameAchievement>> {
    let fresh = match cached(c, user_id, &a.source, &a.source_id)? {
        Some(before) => {
            let had: std::collections::HashSet<String> = serde_json::from_str::<GameAchievements>(&before.data)
                .map(|b| {
                    b.items
                        .into_iter()
                        .filter(|i| i.unlocked_at.is_some())
                        .map(|i| i.id)
                        .collect()
                })
                .unwrap_or_default();
            a.items
                .iter()
                .filter(|i| i.unlocked_at.is_some() && !had.contains(&i.id))
                .cloned()
                .collect()
        }
        None => Vec::new(),
    };
    let last = a.items.iter().filter_map(|i| i.unlocked_at.clone()).max();
    c.execute(
        "INSERT INTO achievement_cache (user_id, source, source_id, title, link, data, unlocked, total, last_unlocked_at, fetched_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(user_id, source, source_id) DO UPDATE SET title = excluded.title, link = COALESCE(excluded.link, achievement_cache.link), data = excluded.data,
           unlocked = excluded.unlocked, total = excluded.total, last_unlocked_at = excluded.last_unlocked_at, fetched_at = excluded.fetched_at",
        params![
            user_id,
            a.source,
            a.source_id,
            a.title,
            link,
            serde_json::to_string(a).unwrap_or_default(),
            a.unlocked,
            a.total,
            last,
            a.fetched_at
        ],
    )?;
    Ok(fresh)
}

type Loaded = Result<Option<GameAchievements>, String>;

impl AppState {
    async fn account(&self, user_id: i64, addon: &'static str) -> Option<Config> {
        let st = self.clone();
        self.with_db(move |c, _| Ok(registry::account_config(c, &st.vault, user_id, addon)?))
            .await
            .ok()
            .flatten()
    }

    async fn get_json(&self, req: Req) -> Result<(u16, Value), String> {
        let res = self.metadata.fetch.fetch(req).await?;
        let body = serde_json::from_slice(&res.body).unwrap_or(Value::Null);
        Ok((res.status, body))
    }

    /// From the cache while fresh, else from the source (and the cache again if the source fails).
    async fn achievements_get<F>(
        &self,
        user_id: i64,
        source: &'static str,
        source_id: &str,
        link: Option<&str>,
        refresh: bool,
        load: F,
    ) -> Loaded
    where
        F: std::future::Future<Output = Loaded>,
    {
        let sid = source_id.to_string();
        let row = self
            .with_db(move |c, _| Ok(cached(c, user_id, source, &sid)?))
            .await
            .map_err(|e| format!("{e:?}"))?;
        if let Some(r) = &row
            && !refresh
            && fresh(r)
        {
            return Ok(serde_json::from_str(&r.data).ok());
        }
        match load.await {
            Ok(Some(a)) => {
                let (a2, link) = (a.clone(), link.map(String::from));
                let fresh = self
                    .with_db(move |c, _| Ok(store(c, user_id, &a2, link.as_deref())?))
                    .await
                    .unwrap_or_default();
                if !fresh.is_empty() {
                    self.achievements_unlocked(user_id, &a, fresh).await;
                }
                Ok(Some(a))
            }
            Ok(None) => Ok(None),
            Err(e) => match row {
                Some(r) => Ok(serde_json::from_str(&r.data).ok()),
                None => Err(e),
            },
        }
    }

    /// Achievements that weren't unlocked at the last look: the rare ones (10% of players or
    /// fewer) go to the family chat.
    async fn achievements_unlocked(&self, user_id: i64, game: &GameAchievements, fresh: Vec<GameAchievement>) {
        if fresh.is_empty() {
            return;
        }
        let title = game.title.to_lowercase();
        let Ok(Some((user, kid_safe))) = self
            .with_db(move |c, lib| {
                let Some(user) = users::by_id(c, user_id)? else {
                    return Ok(None);
                };
                let kid_safe = lib
                    .list(c, &Default::default())?
                    .iter()
                    .any(|g| g.title.to_lowercase() == title && g.kid_safe == Some(true));
                Ok(Some((user, kid_safe)))
            })
            .await
        else {
            return;
        };
        // Discord picks rare ones or all of them, as its settings say.
        let unlocks: Vec<crate::integrations::discord::Unlock> = fresh
            .iter()
            .map(|a| crate::integrations::discord::Unlock {
                name: a.name.clone(),
                rarity: a.rarity,
            })
            .collect();
        crate::integrations::discord::achievements(self, &user.display_name, &game.title, Some(kid_safe), &unlocks)
            .await;
        let rare: Vec<(String, Option<f64>)> = fresh
            .into_iter()
            .filter(|a| a.rarity.is_some_and(|r| r <= 10.0))
            .map(|a| (a.name, a.rarity))
            .collect();
        if rare.is_empty() {
            return;
        }
        self.chat_achievements(&user.display_name, user.kid_mode, &game.title, &rare, kid_safe)
            .await;
    }

    // ---- Steam --------------------------------------------------------------------------

    pub async fn steam_achievements(&self, user_id: i64, app_id: &str, link: Option<&str>, refresh: bool) -> Loaded {
        let Some(cfg) = self.account(user_id, "steam").await else {
            return Ok(None);
        };
        let steam_id_input = cfg.get("steamId").cloned().unwrap_or_default();
        if steam_id_input.is_empty() || !all_digits(app_id) {
            return Ok(None);
        }
        let mut key = cfg.get("apiKey").cloned().unwrap_or_default();
        if key.is_empty() {
            let st = self.clone();
            key = self
                .with_db(move |c, _| Ok(registry::steam_key(c, &st.vault, Some(user_id))?))
                .await
                .unwrap_or_default();
        }
        if key.is_empty() {
            return Ok(None);
        }
        let load = async {
            let steam_id = self.resolve_steam_id(&steam_id_input).await?;
            let api = "https://api.steampowered.com/ISteamUserStats";
            let schema_url = format!(
                "{api}/GetSchemaForGame/v2/?{}",
                query(&[("key", &key), ("appid", app_id), ("l", "english")])
            );
            let (status, schema) = self.get_json(Req::get(schema_url)).await?;
            if !(200..300).contains(&status) {
                return Err(format!("Steam answered {status}"));
            }
            let game_name = schema["game"]["gameName"].as_str().unwrap_or_default().to_string();
            let defs = schema["game"]["availableGameStats"]["achievements"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            // No achievements at all: nothing to show (and nothing to ask for).
            if defs.is_empty() {
                let url = format!("https://steamcommunity.com/stats/{app_id}/achievements");
                return Ok(Some(summarise("steam", app_id, &game_name, vec![], Some(url))));
            }
            let mine_url = format!(
                "{api}/GetPlayerAchievements/v1/?{}",
                query(&[("key", &key), ("steamid", &steam_id), ("appid", app_id)])
            );
            let (status, mine) = self.get_json(Req::get(mine_url)).await?;
            if !(200..300).contains(&status) || mine["playerstats"]["success"] == Value::Bool(false) {
                let why = mine["playerstats"]["error"].as_str().unwrap_or_default();
                if why.to_lowercase().contains("private") || status == 403 {
                    return Err("Steam keeps this profile's game details private. In Steam, Edit Profile, Privacy Settings, set Game details to Public".into());
                }
                // "Requested app has no stats": not owned or never played; everything is locked.
            }
            let got: HashMap<String, Value> = mine["playerstats"]["achievements"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|x| (x["apiname"].as_str().unwrap_or_default().to_string(), x.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let pct_url = format!(
                "{api}/GetGlobalAchievementPercentagesForApp/v2/?{}",
                query(&[("gameid", app_id)])
            );
            let rarity: HashMap<String, f64> = match self.get_json(Req::get(pct_url)).await {
                Ok((s, v)) if (200..300).contains(&s) => v["achievementpercentages"]["achievements"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| {
                                let p = lootden_shared::family::js_number(&x["percent"])?;
                                Some((x["name"].as_str()?.to_string(), round1(p)))
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                _ => HashMap::new(),
            };
            let items = defs
                .iter()
                .map(|d| {
                    let name = d["name"].as_str().unwrap_or_default().to_string();
                    let m = got.get(&name);
                    let achieved = m.is_some_and(|m| lootden_shared::family::truthy(&m["achieved"]));
                    let unlocked =
                        achieved.then(|| unix_iso(m.and_then(|m| m["unlocktime"].as_i64())).unwrap_or_else(now));
                    let hidden = lootden_shared::family::truthy(&d["hidden"]);
                    let icon = d["icon"].as_str().map(String::from);
                    let gray = d["icongray"].as_str().map(String::from);
                    GameAchievement {
                        id: name.clone(),
                        name: d["displayName"].as_str().map_or(name.clone(), String::from),
                        // Hidden achievements keep their secret until unlocked.
                        description: if hidden && unlocked.is_none() {
                            "Hidden achievement".into()
                        } else {
                            d["description"].as_str().unwrap_or_default().into()
                        },
                        icon_url: if unlocked.is_some() { icon.clone() } else { gray }.or(icon),
                        unlocked_at: unlocked,
                        rarity: rarity.get(&name).copied(),
                        points: None,
                    }
                })
                .collect();
            let url = format!("https://steamcommunity.com/profiles/{steam_id}/stats/{app_id}/achievements");
            Ok(Some(summarise("steam", app_id, &game_name, items, Some(url))))
        };
        self.achievements_get(user_id, "steam", app_id, link, refresh, load)
            .await
    }

    // ---- RetroAchievements --------------------------------------------------------------

    fn ra_url(endpoint: &str, cfg: &Config, params: &[(&str, &str)]) -> String {
        let mut pairs: Vec<(&str, &str)> = vec![
            ("u", cfg.get("username").map_or("", String::as_str)),
            ("y", cfg.get("apiKey").map_or("", String::as_str)),
        ];
        pairs.extend_from_slice(params);
        format!("{RA_API}/{endpoint}?{}", query(&pairs))
    }

    /// Every game this person has RetroAchievements progress in, kept like a game's achievements.
    async fn ra_games(&self, user_id: i64, cfg: &Config) -> Result<Vec<Value>, String> {
        let row = self
            .with_db(move |c, _| Ok(cached(c, user_id, "retroachievements", "_games")?))
            .await
            .map_err(|e| format!("{e:?}"))?;
        if let Some(r) = row.filter(fresh) {
            return Ok(serde_json::from_str(&r.data).unwrap_or_default());
        }
        let url = Self::ra_url("API_GetUserCompletionProgress.php", cfg, &[("c", "500")]);
        let (status, body) = self.get_json(Req::get(url)).await?;
        if !(200..300).contains(&status) {
            return Err(format!("RetroAchievements answered {status}"));
        }
        let games: Vec<Value> = body["Results"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|r| {
                        json!({
                            "id": lootden_shared::family::js_string(Some(&r["GameID"])),
                            "title": r["Title"],
                            "console": r["ConsoleName"].as_str().unwrap_or_default(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let data = serde_json::to_string(&games).unwrap_or_default();
        // Kept out of the summary: total 0 and a title that never shows.
        let _ = self
            .with_db(move |c, _| {
                c.execute(
                    "INSERT INTO achievement_cache (user_id, source, source_id, title, link, data, unlocked, total, last_unlocked_at, fetched_at) VALUES (?, 'retroachievements', '_games', '', NULL, ?, 0, 0, NULL, ?)
                     ON CONFLICT(user_id, source, source_id) DO UPDATE SET data = excluded.data, fetched_at = excluded.fetched_at",
                    params![user_id, data, now()],
                )?;
                Ok(())
            })
            .await;
        Ok(games)
    }

    /// An emulated game's RetroAchievements, found by its title among the games this person has played there.
    pub async fn retro_achievements(&self, user_id: i64, title: &str, link: Option<&str>, refresh: bool) -> Loaded {
        let Some(cfg) = self.account(user_id, "retroachievements").await else {
            return Ok(None);
        };
        if cfg.get("username").is_none_or(String::is_empty) || cfg.get("apiKey").is_none_or(String::is_empty) {
            return Ok(None);
        }
        let want = loose_title(title);
        let games = self.ra_games(user_id, &cfg).await?;
        let Some(m) = games
            .iter()
            .find(|g| loose_title(g["title"].as_str().unwrap_or_default()) == want)
        else {
            return Ok(None);
        };
        let id = m["id"].as_str().unwrap_or_default().to_string();
        self.ra_game(user_id, &id, link, refresh).await
    }

    pub async fn ra_game(&self, user_id: i64, game_id: &str, link: Option<&str>, refresh: bool) -> Loaded {
        let Some(cfg) = self.account(user_id, "retroachievements").await else {
            return Ok(None);
        };
        if cfg.get("username").is_none_or(String::is_empty)
            || cfg.get("apiKey").is_none_or(String::is_empty)
            || !all_digits(game_id)
        {
            return Ok(None);
        }
        let load = async {
            let url = Self::ra_url("API_GetGameInfoAndUserProgress.php", &cfg, &[("g", game_id)]);
            let (status, body) = self.get_json(Req::get(url)).await?;
            if status == 401 || status == 403 {
                return Err("RetroAchievements refused the key".to_string());
            }
            if !(200..300).contains(&status) {
                return Err(format!("RetroAchievements answered {status}"));
            }
            let players = body["NumDistinctPlayers"].as_f64().unwrap_or(0.0);
            let items = body["Achievements"]
                .as_object()
                .map(|o| {
                    o.values()
                        .map(|a| {
                            let earned = a["DateEarnedHardcore"].as_str().or(a["DateEarned"].as_str());
                            let unlocked = ra_date(earned);
                            let badge = a["BadgeName"].as_str().filter(|b| !b.is_empty());
                            GameAchievement {
                                id: lootden_shared::family::js_string(Some(&a["ID"])),
                                name: a["Title"].as_str().unwrap_or_default().into(),
                                description: a["Description"].as_str().unwrap_or_default().into(),
                                icon_url: badge.map(|b| {
                                    let lock = if unlocked.is_some() { "" } else { "_lock" };
                                    format!("https://media.retroachievements.org/Badge/{b}{lock}.png")
                                }),
                                unlocked_at: unlocked,
                                rarity: match a["NumAwarded"].as_f64() {
                                    Some(n) if players > 0.0 => Some(((n / players) * 1000.0 + 0.5).floor() / 10.0),
                                    _ => None,
                                },
                                points: Some(a["Points"].as_i64()),
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            let title = body["Title"].as_str().unwrap_or_default();
            let url = format!("https://retroachievements.org/game/{game_id}");
            Ok(Some(summarise("retroachievements", game_id, title, items, Some(url))))
        };
        self.achievements_get(user_id, "retroachievements", game_id, link, refresh, load)
            .await
    }

    // ---- Xbox (OpenXBL) -----------------------------------------------------------------

    pub async fn xbox_achievements(&self, user_id: i64, title_id: &str, link: Option<&str>, refresh: bool) -> Loaded {
        let Some(cfg) = self.account(user_id, "xbox").await else {
            return Ok(None);
        };
        let key = cfg.get("apiKey").cloned().unwrap_or_default();
        if key.is_empty() || !all_digits(title_id) {
            return Ok(None);
        }
        let load = async {
            let req = Req::get(format!("https://api.xbl.io/v2/achievements/title/{title_id}"))
                .header("X-Authorization", key.clone())
                .header("Accept", "application/json");
            let (status, body) = self.get_json(req).await?;
            match status {
                401 | 403 => return Err("OpenXBL refused the key; copy it again from xbl.io".to_string()),
                429 => return Err("OpenXBL's hourly limit was reached; try again later".into()),
                s if !(200..300).contains(&s) => return Err(format!("OpenXBL answered {s}")),
                _ => {}
            }
            let list = body["achievements"].as_array().cloned().unwrap_or_default();
            let items = list
                .iter()
                .map(|a| {
                    let unlocked = (a["progressState"] == "Achieved").then(|| {
                        a["progression"]["timeUnlocked"]
                            .as_str()
                            .filter(|t| !t.is_empty() && !t.starts_with("0001"))
                            .and_then(parse_ms)
                            .map(iso)
                            .unwrap_or_else(now)
                    });
                    let text = |k: &str| a[k].as_str().map(String::from);
                    GameAchievement {
                        id: lootden_shared::family::js_string(Some(&a["id"])),
                        name: text("name").unwrap_or_default(),
                        description: if unlocked.is_some() {
                            text("description").unwrap_or_default()
                        } else {
                            text("lockedDescription")
                                .or_else(|| text("description"))
                                .unwrap_or_default()
                        },
                        icon_url: a["mediaAssets"][0]["url"]
                            .as_str()
                            .map(|u| match u.strip_prefix("http:") {
                                Some(rest) => format!("https:{rest}"),
                                None => u.to_string(),
                            }),
                        unlocked_at: unlocked,
                        rarity: a["rarity"]["currentPercentage"].as_f64(),
                        points: None,
                    }
                })
                .collect();
            let title = list
                .first()
                .and_then(|a| a["titleAssociations"][0]["name"].as_str())
                .unwrap_or_default();
            Ok(Some(summarise("xbox", title_id, title, items, None)))
        };
        self.achievements_get(user_id, "xbox", title_id, link, refresh, load)
            .await
    }
}

/// A person's achievement summary from what has been looked up so far.
pub fn summary(c: &Connection, vault: &crate::mfa::Vault, user_id: i64) -> rusqlite::Result<Value> {
    let rows: Vec<CacheRow> = c
        .prepare(
            "SELECT * FROM achievement_cache WHERE user_id = ? AND total > 0 ORDER BY COALESCE(last_unlocked_at, '') DESC",
        )?
        .query_map([user_id], cache_row)?
        .collect::<Result<_, _>>()?;
    let games: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({ "source": r.source, "sourceId": r.source_id, "title": r.title, "link": r.link,
                    "unlocked": r.unlocked, "total": r.total, "lastUnlockedAt": r.last_unlocked_at })
        })
        .collect();
    let mut recent: Vec<(String, Value)> = Vec::new();
    for r in &rows {
        let Ok(a) = serde_json::from_str::<GameAchievements>(&r.data) else {
            continue;
        };
        for i in a.items {
            if let Some(at) = i.unlocked_at {
                let v = json!({ "title": r.title, "name": i.name, "iconUrl": i.icon_url, "unlockedAt": at,
                                "link": r.link, "source": r.source });
                recent.push((at, v));
            }
        }
    }
    recent.sort_by(|a, b| b.0.cmp(&a.0));
    recent.truncate(12);
    Ok(json!({
        "connected": connected(c, vault, user_id)?,
        "games": games,
        "recent": recent.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
        "unlocked": rows.iter().map(|r| r.unlocked).sum::<i64>(),
        "perfectGames": rows.iter().filter(|r| r.total > 0 && r.unlocked == r.total).count(),
    }))
}

// ---- Routes ---------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/games/{id}/achievements", get(game_achievements))
        .route("/api/store-games/{addon}/{id}/achievements", get(store_achievements))
        .route("/api/me/achievements", get(my_summary))
        .route("/api/family/achievements", get(family_board))
        .route("/api/games/{id}/sessions", get(sessions))
        .route("/api/me/play-history", get(play_history))
}

#[derive(Deserialize)]
struct RefreshQuery {
    refresh: Option<String>,
}

impl RefreshQuery {
    fn on(&self) -> bool {
        matches!(self.refresh.as_deref(), Some("1" | "true"))
    }
}

/// A source's error is shown on the page instead of failing it.
fn attempt(r: Loaded) -> (Value, Value) {
    match r {
        Ok(a) => (json!(a), Value::Null),
        Err(e) => (Value::Null, json!(e)),
    }
}

async fn connected_of(state: &AppState, user_id: i64) -> Result<Vec<String>, AppError> {
    let st = state.clone();
    state.with_db(move |c, _| Ok(connected(c, &st.vault, user_id)?)).await
}

async fn game_achievements(
    State(state): State<AppState>,
    p: Principal,
    Person(me): Person,
    Path(id): Path<String>,
    Query(q): Query<RefreshQuery>,
) -> Result<Json<Value>, AppError> {
    let game = state.visible_game(&p, id).await?;
    let connected = connected_of(&state, me.id).await?;
    let has = |s: &str| connected.iter().any(|c| c == s);
    let link = format!("/games/{}", game.summary.id);
    let emulated = game.summary.platform != "pc";
    let app_id = game.metadata.as_ref().and_then(|m| m.steam_app_id.clone());
    let (achievements, error) = if emulated {
        if has("retroachievements") {
            let title = game
                .metadata
                .as_ref()
                .map_or_else(|| game.summary.title.clone(), |m| m.name.clone());
            attempt(state.retro_achievements(me.id, &title, Some(&link), q.on()).await)
        } else {
            (Value::Null, Value::Null)
        }
    } else {
        match &app_id {
            Some(app) if has("steam") => attempt(state.steam_achievements(me.id, app, Some(&link), q.on()).await),
            _ => (Value::Null, Value::Null),
        }
    };
    // Which account would show them, when none is connected yet.
    let wants = if emulated {
        let name = lootden_shared::platforms::platform_info(&game.summary.platform).name;
        (!name.is_empty()).then_some("retroachievements")
    } else {
        app_id.as_ref().map(|_| "steam")
    };
    let wants = wants.filter(|w| !has(w));
    Ok(Json(
        json!({ "achievements": achievements, "error": error, "connected": connected, "wants": wants }),
    ))
}

async fn store_achievements(
    State(state): State<AppState>,
    Person(me): Person,
    Path((addon, id)): Path<(String, String)>,
    Query(q): Query<RefreshQuery>,
) -> Result<Json<Value>, AppError> {
    let connected = connected_of(&state, me.id).await?;
    let has = connected.contains(&addon);
    let link = format!("/store/{}/{}", uri_component(&addon), uri_component(&id));
    let (achievements, error) = match (addon.as_str(), has) {
        ("steam", true) => attempt(state.steam_achievements(me.id, &id, Some(&link), q.on()).await),
        ("xbox", true) => attempt(state.xbox_achievements(me.id, &id, Some(&link), q.on()).await),
        _ => (Value::Null, Value::Null),
    };
    let wants = match addon.as_str() {
        "steam" | "xbox" if !has => Some(addon.clone()),
        _ => None,
    };
    Ok(Json(
        json!({ "achievements": achievements, "error": error, "connected": connected, "wants": wants }),
    ))
}

async fn my_summary(State(state): State<AppState>, Person(me): Person) -> Result<Json<Value>, AppError> {
    let st = state.clone();
    state
        .with_db(move |c, _| Ok(summary(c, &st.vault, me.id)?))
        .await
        .map(Json)
}

/// Everyone's unlocked achievements, for the family board.
async fn family_board(State(state): State<AppState>, _: Principal) -> Result<Json<Vec<Value>>, AppError> {
    state
        .with_db(|c, _| {
            let totals: HashMap<i64, (i64, i64)> = c
                .prepare(
                    "SELECT user_id, SUM(unlocked) AS u, SUM(CASE WHEN total > 0 AND unlocked = total THEN 1 ELSE 0 END) AS p FROM achievement_cache GROUP BY user_id",
                )?
                .query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        (r.get::<_, Option<i64>>(1)?.unwrap_or(0), r.get::<_, Option<i64>>(2)?.unwrap_or(0)),
                    ))
                })?
                .collect::<Result<_, _>>()?;
            let mut out: Vec<(i64, Value)> = users::list(c)?
                .into_iter()
                .filter_map(|u| {
                    let (unlocked, perfect) = totals.get(&u.id).copied().unwrap_or((0, 0));
                    (unlocked > 0).then(|| {
                        (
                            unlocked,
                            json!({ "userId": u.id, "name": u.display_name, "avatar": u.avatar, "unlocked": unlocked, "perfect": perfect }),
                        )
                    })
                })
                .collect();
            out.sort_by_key(|x| std::cmp::Reverse(x.0));
            Ok(out.into_iter().map(|(_, v)| v).collect())
        })
        .await
        .map(Json)
}

// ---- Play session history -------------------------------------------------------------------

struct Session {
    game_id: String,
    device: Option<String>,
    seconds: i64,
    started_at: String,
    ended_at: String,
    energy_wh: Option<f64>,
}

fn session_rows(c: &Connection, sql: &str, args: impl rusqlite::Params) -> rusqlite::Result<Vec<Session>> {
    c.prepare(sql)?
        .query_map(args, |r| {
            Ok(Session {
                game_id: r.get(0)?,
                device: r.get(1)?,
                seconds: r.get(2)?,
                started_at: r.get(3)?,
                ended_at: r.get(4)?,
                energy_wh: r.get(5)?,
            })
        })?
        .collect()
}

/// Watt-hours added up, None when no session had a plug reading.
fn sum_wh(rows: &[Session]) -> Option<i64> {
    rows.iter()
        .any(|r| r.energy_wh.is_some())
        .then(|| (rows.iter().filter_map(|r| r.energy_wh).sum::<f64>() + 0.5).floor() as i64)
}

async fn sessions(
    State(state): State<AppState>,
    p: Principal,
    Person(me): Person,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    state.visible_game(&p, id.clone()).await?;
    state
        .with_db(move |c, _| {
            let rows = session_rows(
                c,
                "SELECT game_id, device, seconds, started_at, ended_at, energy_wh FROM play_sessions WHERE user_id = ? AND game_id = ? ORDER BY ended_at DESC",
                params![me.id, id],
            )?;
            let total: i64 = rows.iter().map(|r| r.seconds).sum();
            let n = rows.len() as i64;
            Ok(json!({
                "sessions": rows.iter().take(50).map(|r| json!({ "device": r.device, "seconds": r.seconds, "startedAt": r.started_at, "endedAt": r.ended_at, "energyWh": r.energy_wh })).collect::<Vec<_>>(),
                "count": n,
                "totalSeconds": total,
                "totalWh": sum_wh(&rows),
                "averageSeconds": if n > 0 { (total as f64 / n as f64 + 0.5).floor() as i64 } else { 0 },
                "longestSeconds": rows.iter().map(|r| r.seconds).max().unwrap_or(0),
                "firstPlayedAt": rows.last().map(|r| r.started_at.clone()),
            }))
        })
        .await
        .map(Json)
}

#[derive(Deserialize)]
struct HistoryQuery {
    days: Option<String>,
    everyone: Option<String>,
    tz: Option<String>,
}

/// `^[A-Za-z_]+(\/[A-Za-z_+-]+){0,2}$`: a zone name the browser sent.
fn tz_name(s: &str) -> bool {
    let parts: Vec<&str> = s.split('/').collect();
    (1..=3).contains(&parts.len())
        && !parts[0].is_empty()
        && parts[0].chars().all(|c| c.is_ascii_alphabetic() || c == '_')
        && parts[1..]
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphabetic() || "_+-".contains(c)))
}

/// This person's play over the last `days` days (or everyone's for admins with ?everyone=1):
/// per day, weekday and hour, per genre and per PC, and the latest sessions.
async fn play_history(
    State(state): State<AppState>,
    p: Principal,
    Person(me): Person,
    Query(q): Query<HistoryQuery>,
) -> Result<Json<Value>, AppError> {
    let days = q
        .days
        .as_deref()
        .and_then(|d| lootden_shared::family::js_number(&json!(d)))
        .filter(|n| *n != 0.0 && !n.is_nan())
        .unwrap_or(30.0)
        .clamp(7.0, 365.0);
    let everyone = p.is_admin() && q.everyone.as_deref() == Some("1");
    let kid = p.kid_mode;
    // Days follow the browser's time zone when it says, so evening play lands on the right day.
    let tz =
        q.tz.filter(|t| tz_name(t))
            .and_then(|t| jiff::tz::TimeZone::get(&t).ok())
            .unwrap_or_else(jiff::tz::TimeZone::system);
    state
        .with_db(move |c, lib| {
            let t = now_ms();
            let since = iso(t - (days * 86_400_000.0) as i64);
            let rows = if everyone {
                session_rows(
                    c,
                    "SELECT game_id, device, seconds, started_at, ended_at, energy_wh FROM play_sessions WHERE ended_at >= ? ORDER BY ended_at DESC",
                    [&since],
                )?
            } else {
                session_rows(
                    c,
                    "SELECT game_id, device, seconds, started_at, ended_at, energy_wh FROM play_sessions WHERE user_id = ? AND ended_at >= ? ORDER BY ended_at DESC",
                    params![me.id, since],
                )?
            };
            let parts = |ms: i64| {
                let z = jiff::Timestamp::from_millisecond(ms)
                    .unwrap_or_default()
                    .to_zoned(tz.clone());
                (
                    z.strftime("%Y-%m-%d").to_string(),
                    z.hour() as usize,
                    z.strftime("%a").to_string(),
                )
            };
            let mut per_day: Vec<(String, i64)> = Vec::new();
            for i in (0..days as i64).rev() {
                let d = parts(t - i * 86_400_000).0;
                if !per_day.iter().any(|(x, _)| *x == d) {
                    per_day.push((d, 0));
                }
            }
            const WEEK: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
            let mut per_weekday: BTreeMap<String, i64> = BTreeMap::new();
            let mut per_hour = [0_i64; 24];
            let mut per_genre: Vec<(String, i64)> = Vec::new();
            let mut per_device: Vec<(String, i64)> = Vec::new();
            let mut wh_device: HashMap<String, f64> = HashMap::new();
            let mut per_game: Vec<(String, i64)> = Vec::new();
            let mut titles: HashMap<String, String> = HashMap::new();
            fn add(v: &mut Vec<(String, i64)>, k: &str, n: i64) {
                match v.iter_mut().find(|(x, _)| x == k) {
                    Some(e) => e.1 += n,
                    None => v.push((k.to_string(), n)),
                }
            }
            for r in &rows {
                let (day, hour, weekday) = parts(parse_ms(&r.started_at).unwrap_or(t));
                if let Some(e) = per_day.iter_mut().find(|(x, _)| *x == day) {
                    e.1 += r.seconds;
                }
                *per_weekday.entry(weekday).or_default() += r.seconds;
                per_hour[hour % 24] += r.seconds;
                let device = r.device.clone().filter(|d| !d.is_empty()).unwrap_or_else(|| "Unknown PC".into());
                add(&mut per_device, &device, r.seconds);
                if let Some(wh) = r.energy_wh {
                    *wh_device.entry(device).or_default() += wh;
                }
                add(&mut per_game, &r.game_id, r.seconds);
                if let Some(g) = lib.get(c, &r.game_id)?
                    && !(kid && g.summary.kid_safe != Some(true))
                {
                    titles.insert(r.game_id.clone(), g.summary.title.clone());
                    for genre in g.metadata.map(|m| m.genres).unwrap_or_default() {
                        add(&mut per_genre, &genre, r.seconds);
                    }
                }
            }
            let top = |m: &[(String, i64)], n: usize| {
                let mut v: Vec<(String, i64)> = m.iter().filter(|(_, s)| *s > 0).cloned().collect();
                v.sort_by_key(|x| std::cmp::Reverse(x.1));
                v.truncate(n);
                v
            };
            let round = |x: f64| (x + 0.5).floor() as i64;
            Ok(json!({
                "days": lootden_shared::presence::js_json_number(days),
                "totalSeconds": rows.iter().map(|r| r.seconds).sum::<i64>(),
                "totalWh": sum_wh(&rows),
                "sessionCount": rows.len(),
                "perDay": per_day.iter().map(|(day, seconds)| json!({ "day": day, "seconds": seconds })).collect::<Vec<_>>(),
                "perWeekday": WEEK.iter().map(|d| json!({ "day": d, "seconds": per_weekday.get(*d).copied().unwrap_or(0) })).collect::<Vec<_>>(),
                "perHour": per_hour.iter().enumerate().map(|(hour, seconds)| json!({ "hour": hour, "seconds": seconds })).collect::<Vec<_>>(),
                "genres": top(&per_genre, 10).into_iter().map(|(name, seconds)| json!({ "name": name, "seconds": seconds })).collect::<Vec<_>>(),
                "devices": top(&per_device, 10).into_iter().map(|(name, seconds)| {
                    let wh = wh_device.get(&name).map(|w| round(*w));
                    json!({ "name": name, "seconds": seconds, "wh": wh })
                }).collect::<Vec<_>>(),
                "games": top(&per_game, 10).into_iter()
                    .filter(|(id, _)| titles.contains_key(id) || id.starts_with("roblox:") || id.starts_with("store:"))
                    .map(|(id, seconds)| {
                        let title = titles.get(&id).cloned().unwrap_or_else(|| if id.starts_with("roblox:") { "Roblox".into() } else { id.clone() });
                        json!({ "id": id, "title": title, "seconds": seconds })
                    }).collect::<Vec<_>>(),
                "recent": rows.iter().take(20).filter_map(|r| {
                    let title = titles.get(&r.game_id).cloned().or_else(|| r.game_id.starts_with("roblox:").then(|| "Roblox".to_string()))?;
                    Some(json!({ "gameId": r.game_id, "title": title, "device": r.device, "seconds": r.seconds, "startedAt": r.started_at, "energyWh": r.energy_wh }))
                }).collect::<Vec<_>>(),
            }))
        })
        .await
        .map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_titles_loosely() {
        assert_eq!(
            loose_title("Super Mario World (USA) [!]"),
            loose_title("Super Mario World")
        );
        assert_eq!(loose_title("Legend of Zelda, The"), loose_title("The Legend of Zelda"));
        assert_eq!(loose_title("Ratchet & Clank"), "ratchet and clank");
    }

    #[test]
    fn reads_browser_time_zones() {
        assert!(tz_name("Europe/London"));
        assert!(tz_name("America/Argentina/Buenos_Aires"));
        // The TS pattern has no digits, so offset zones fall back to the server's zone there too.
        assert!(!tz_name("Etc/GMT+5"));
        assert!(!tz_name("../etc"));
    }
}
