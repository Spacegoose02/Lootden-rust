//! Posts to a family Discord channel through a webhook: games added to the library, game nights,
//! achievements and finished games. Like the Den Duty link, but one-way and needing no bot.
//! Port of the TS `integrations/discord.ts`.

use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use fancy_regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::metadata::http::Req;
use crate::{AppError, AppState};

const KEY: &str = "discord";
const MASK: &str = "********";
const ACHIEVEMENTS: [&str; 3] = ["off", "rare", "all"];

#[derive(Debug, Clone, PartialEq)]
pub struct DiscordSettings {
    /// A Discord channel's webhook (Server settings, Integrations, Webhooks).
    pub webhook_url: String,
    pub new_games: bool,
    pub game_nights: bool,
    /// "rare": only achievements fewer than 10% of players have; "all": every unlock; "off".
    pub achievements: String,
    pub finished: bool,
    /// Leave out games that aren't known to be kid-safe (when kids read the channel).
    pub kid_safe_only: bool,
}

impl DiscordSettings {
    fn to_json(&self) -> Value {
        json!({
            "webhookUrl": self.webhook_url,
            "newGames": self.new_games,
            "gameNights": self.game_nights,
            "achievements": self.achievements,
            "finished": self.finished,
            "kidSafeOnly": self.kid_safe_only,
        })
    }

    fn allowed(&self, kid_safe: Option<bool>) -> bool {
        !self.kid_safe_only || kid_safe == Some(true)
    }
}

/// The last failure, for the settings page.
/// The library's games at the last scan (for spotting new ones).
#[derive(Default)]
pub struct Discord {
    last_error: Mutex<Option<String>>,
    seen: Mutex<Option<std::collections::HashSet<String>>>,
}

pub fn settings(c: &Connection) -> rusqlite::Result<DiscordSettings> {
    let raw: Option<String> = c
        .query_row("SELECT value FROM settings WHERE key = ?", [KEY], |r| r.get(0))
        .optional()?;
    let v: Value = raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or(Value::Null);
    let b = |k: &str, d: bool| v[k].as_bool().unwrap_or(d);
    Ok(DiscordSettings {
        webhook_url: v["webhookUrl"].as_str().unwrap_or_default().to_string(),
        new_games: b("newGames", true),
        game_nights: b("gameNights", true),
        achievements: v["achievements"].as_str().unwrap_or("rare").to_string(),
        finished: b("finished", true),
        kid_safe_only: b("kidSafeOnly", false),
    })
}

fn webhook_ok(url: &str) -> bool {
    static WEBHOOK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^https://(?:(?:ptb|canary)\.)?discord(?:app)?\.com/api/webhooks/\d+/[\w-]+$")
            .expect("valid pattern")
    });
    WEBHOOK.is_match(url).unwrap_or(false)
}

impl Discord {
    pub fn view(&self, s: &DiscordSettings) -> Value {
        let mut v = s.to_json();
        let connected = !s.webhook_url.is_empty();
        v["webhookUrl"] = json!(if connected { MASK } else { "" });
        v["connected"] = json!(connected);
        v["error"] = json!(*self.last_error.lock().expect("discord error"));
        v
    }

    pub fn save(&self, c: &Connection, patch: &Value) -> Result<Value, AppError> {
        let cur = settings(c)?;
        let mut url = cur.webhook_url.clone();
        if let Some(p) = patch["webhookUrl"].as_str()
            && p != MASK
        {
            let t = p.trim();
            url = t.split_once('?').map_or(t, |(u, _)| u).to_string();
            if !url.is_empty() && !webhook_ok(&url) {
                return Err(AppError::BadRequest(
                    "Paste a Discord webhook URL (https://discord.com/api/webhooks/…)".into(),
                ));
            }
        }
        let b = |k: &str, keep: bool| patch[k].as_bool().unwrap_or(keep);
        let next = DiscordSettings {
            webhook_url: url,
            new_games: b("newGames", cur.new_games),
            game_nights: b("gameNights", cur.game_nights),
            achievements: patch["achievements"]
                .as_str()
                .filter(|a| ACHIEVEMENTS.contains(a))
                .map_or(cur.achievements.clone(), String::from),
            finished: b("finished", cur.finished),
            kid_safe_only: b("kidSafeOnly", cur.kid_safe_only),
        };
        c.execute(
            "INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![KEY, next.to_json().to_string()],
        )?;
        *self.last_error.lock().expect("discord error") = None;
        Ok(self.view(&next))
    }
}

/// `config.publicUrl` + path, or None when no public address is set.
fn link(state: &AppState, path: &str) -> Option<String> {
    let base = state.settings.get().public_url.trim_end_matches('/').to_string();
    (!base.is_empty()).then(|| format!("{base}{path}"))
}

async fn current(state: &AppState) -> Option<DiscordSettings> {
    state.with_db(|c, _| Ok(settings(c)?)).await.ok()
}

/// Sends one message; never fails (the reason is kept for the settings page).
pub async fn post(state: &AppState, embed: Value) -> bool {
    let Some(s) = current(state).await.filter(|s| !s.webhook_url.is_empty()) else {
        return false;
    };
    let mut e = json!({ "color": 0x8b5cf6 });
    if let (Some(e), Some(add)) = (e.as_object_mut(), embed.as_object()) {
        for (k, v) in add {
            if !v.is_null() {
                e.insert(k.clone(), v.clone());
            }
        }
    }
    let body = json!({ "username": "LootDen", "embeds": [e], "allowed_mentions": { "parse": [] } });
    let req = Req::post(format!("{}?wait=true", s.webhook_url), body.to_string())
        .header("content-type", "application/json")
        .timeout(Duration::from_secs(15));
    let err = match state.metadata.fetch.fetch(req).await {
        Ok(r) if r.ok() => None,
        Ok(r) => Some(format!("Discord answered {}", r.status)),
        Err(e) => Some(e),
    };
    if let Some(e) = &err {
        tracing::warn!("Discord webhook failed: {e}");
    }
    let ok = err.is_none();
    *state.discord.last_error.lock().expect("discord error") = err;
    ok
}

pub async fn new_game(
    state: &AppState,
    id: &str,
    title: &str,
    kid_safe: Option<bool>,
    cover_url: Option<&str>,
    summary: Option<&str>,
) {
    let Some(s) = current(state).await else { return };
    if !s.new_games || !s.allowed(kid_safe) {
        return;
    }
    let cover = cover_url.and_then(|c| link(state, c));
    let description: Option<String> = summary.filter(|s| !s.is_empty()).map(|s| s.chars().take(300).collect());
    post(
        state,
        json!({
            "title": format!("🆕 {title} is in the library"),
            "description": description,
            "url": link(state, &format!("/games/{id}")),
            "thumbnail": cover.map(|url| json!({ "url": url })),
        }),
    )
    .await;
}

/// After a scan: games new since the last one are posted once their details have had five
/// minutes to arrive. The first scan only remembers.
pub fn scanned(state: &AppState) {
    let ids: std::collections::HashSet<String> = state
        .library
        .all_scanned()
        .into_iter()
        .filter(|g| g.kind == lootden_shared::PackageKind::Game)
        .map(|g| g.id)
        .collect();
    let fresh: Vec<String> = {
        let mut seen = state.discord.seen.lock().expect("discord seen");
        let fresh = seen
            .as_ref()
            .map(|s| ids.iter().filter(|id| !s.contains(*id)).cloned().collect())
            .unwrap_or_default();
        *seen = Some(ids);
        fresh
    };
    if fresh.is_empty() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        if current(&state).await.is_none_or(|s| s.webhook_url.is_empty()) {
            return;
        }
        tokio::time::sleep(Duration::from_secs(5 * 60)).await;
        for id in fresh.into_iter().take(10) {
            let key = id.clone();
            let Ok(Some(g)) = state.with_db(move |c, lib| Ok(lib.get(c, &key)?)).await else {
                continue;
            };
            let summary = g.metadata.as_ref().and_then(|m| m.summary.clone());
            new_game(
                &state,
                &id,
                &g.summary.title,
                g.summary.kid_safe,
                g.summary.cover_url.as_deref(),
                summary.as_deref(),
            )
            .await;
        }
    });
}

/// "Saturday 20 December", as `toLocaleDateString("en-GB", { weekday, day, month })`.
fn long_date(date: &str) -> String {
    match date.parse::<jiff::civil::Date>() {
        Ok(d) => d.strftime("%A %-d %B").to_string(),
        Err(_) => "Invalid Date".into(),
    }
}

pub async fn game_night(state: &AppState, n: &crate::gamenight::GameNight, reminder: Option<i64>) {
    let Some(s) = current(state).await else { return };
    if !s.game_nights {
        return;
    }
    let mut lines = vec![format!("{} at {}", long_date(&n.date), n.time)];
    if let Some(g) = &n.game {
        lines.push(format!("Playing {}", g.title));
    }
    if !n.players.is_empty() {
        let names: Vec<_> = n.players.iter().map(|p| p.name.as_str()).collect();
        lines.push(format!("With {}", names.join(", ")));
    }
    let title = match reminder {
        Some(m) if m != 0 => format!("⏰ {} starts in {m} minutes", n.title),
        _ => format!("📅 {}", n.title),
    };
    post(
        state,
        json!({ "title": title, "description": lines.join("\n"), "url": link(state, "/game-night") }),
    )
    .await;
}

/// An unlocked achievement and the share of players who have it.
pub struct Unlock {
    pub name: String,
    pub rarity: Option<f64>,
}

pub async fn achievements(state: &AppState, by: &str, title: &str, kid_safe: Option<bool>, items: &[Unlock]) {
    let Some(s) = current(state).await else { return };
    if s.achievements == "off" || !s.allowed(kid_safe) {
        return;
    }
    let shown: Vec<&Unlock> = items
        .iter()
        .filter(|a| s.achievements != "rare" || a.rarity.is_some_and(|r| r <= 10.0))
        .collect();
    let Some(first) = shown.first() else { return };
    let what = if shown.len() == 1 {
        format!("\"{}\"", first.name)
    } else {
        format!("{} achievements", shown.len())
    };
    let description = if shown.len() > 1 {
        Some(
            shown
                .iter()
                .take(10)
                .map(|a| match a.rarity {
                    Some(r) => format!("• {} ({r:.1}% of players)", a.name),
                    None => format!("• {}", a.name),
                })
                .collect::<Vec<_>>()
                .join("\n"),
        )
    } else {
        first.rarity.map(|r| format!("Only {r:.1}% of players have it."))
    };
    post(
        state,
        json!({ "title": format!("🏆 {by} unlocked {what} in {title}"), "description": description }),
    )
    .await;
}

pub async fn finished(state: &AppState, by: &str, id: &str, title: &str, kid_safe: Option<bool>, status: &str) {
    let Some(s) = current(state).await else { return };
    if !s.finished || !s.allowed(kid_safe) {
        return;
    }
    let title = if status == "completed" {
        format!("💯 {by} completed {title}")
    } else {
        format!("🎉 {by} finished {title}")
    };
    post(
        state,
        json!({ "title": title, "url": link(state, &format!("/games/{id}")) }),
    )
    .await;
}

pub async fn test(state: &AppState) -> Result<(), String> {
    if current(state).await.is_none_or(|s| s.webhook_url.is_empty()) {
        return Err("Paste the webhook URL first".into());
    }
    let ok = post(
        state,
        json!({ "title": "👋 LootDen is connected", "description": "New games, game nights and achievements will show up here." }),
    )
    .await;
    if ok {
        Ok(())
    } else {
        Err(state
            .discord
            .last_error
            .lock()
            .expect("discord error")
            .clone()
            .unwrap_or_else(|| "Discord didn't take the message".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_webhook_addresses() {
        assert!(webhook_ok("https://discord.com/api/webhooks/123/abc-DEF_9"));
        assert!(webhook_ok("https://canary.discordapp.com/api/webhooks/1/x"));
        assert!(!webhook_ok("https://example.com/api/webhooks/1/x"));
    }

    #[test]
    fn writes_dates_like_en_gb() {
        assert_eq!(long_date("2026-12-20"), "Sunday 20 December");
    }
}
