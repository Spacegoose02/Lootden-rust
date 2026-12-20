//! The link to Dendrop, the family's self-hosted chat (github.com/Spacegoose02/dendrop): the TS
//! `integrations/chat.ts` and `routes/chat.ts`.
//!
//! A webhook is enough for one-way posts (Share to chat, alerts); a bot adds buttons people click
//! (approve a request, give more time, install on my PC, I'm in) and Bandit answering in a
//! channel. The bot hears clicks and messages through Dendrop's gateway, a WebSocket.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use futures_util::future::BoxFuture;
use lootden_shared::family::{js_number, js_string, truthy};
use lootden_shared::organize::slice_utf16;
use lootden_shared::stardewmods::js_number_text;
use lootden_shared::{PackageKind, Role};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use crate::alerts::Sent;
use crate::auth::Principal;
use crate::http::{Admin, AppError, Body, uri_component};
use crate::metadata::http::Req;
use crate::presence::{self, ToPc};
use crate::users::{self, UserRecord};
use crate::{AppState, settings_row};

const KEY: &str = "chat";
pub const CHAT_MASK: &str = "********";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPosts {
    /// LootDen's alerts (the kinds switched on under Scanning & alerts) go to the grown-ups channel.
    pub alerts: bool,
    pub requests: bool,
    pub time_asks: bool,
    pub achievements: bool,
    pub finished: bool,
    pub new_games: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSettings {
    pub enabled: bool,
    /// Dendrop's address, e.g. https://chat.example.com
    pub url: String,
    /// A Dendrop bot's token (Server settings, Bots).
    pub bot_token: String,
    /// An incoming webhook address (Server settings, Webhooks), used when there's no bot.
    pub webhook_url: String,
    /// Where everyone's posts go: shares, looking for a group, achievements, finished games.
    pub family_channel_id: Option<i64>,
    /// Where grown-ups' posts go: requests, more-time asks, alerts.
    pub grownups_channel_id: Option<i64>,
    /// Bandit answers questions asked here (the bot needs "reads messages").
    pub helper_channel_id: Option<i64>,
    /// The LootDen profile whose Bandit allowance chat answers use.
    pub helper_user_id: Option<i64>,
    /// Bandit's answers in chat are kid-safe (on unless the channel is grown-ups only).
    pub helper_kid_safe: bool,
    pub post: ChatPosts,
}

fn defaults() -> Value {
    json!({
        "enabled": false, "url": "", "botToken": "", "webhookUrl": "",
        "familyChannelId": null, "grownupsChannelId": null, "helperChannelId": null, "helperUserId": null,
        "helperKidSafe": true,
        "post": { "alerts": true, "requests": true, "timeAsks": true, "achievements": true, "finished": true, "newGames": true },
    })
}

impl Default for ChatSettings {
    fn default() -> Self {
        serde_json::from_value(defaults()).expect("defaults")
    }
}

/// The saved settings over the defaults (`{ ...DEFAULTS, ...s, post: { ...DEFAULTS.post, ...s.post } }`).
pub fn settings(c: &Connection) -> ChatSettings {
    let mut merged = defaults();
    if let Value::Object(saved) = settings_row::load(c, KEY) {
        for (k, v) in saved {
            if k == "post" {
                if let Value::Object(p) = v {
                    for (pk, pv) in p {
                        merged["post"][pk] = pv;
                    }
                }
            } else {
                merged[k] = v;
            }
        }
    }
    serde_json::from_value(merged).unwrap_or_default()
}

fn has_bot(s: &ChatSettings) -> bool {
    s.enabled && !s.url.is_empty() && !s.bot_token.is_empty()
}

/// Whether anything can be posted at all (Share to chat shows only then).
pub fn ready(s: &ChatSettings) -> bool {
    s.enabled
        && ((!s.url.is_empty() && !s.bot_token.is_empty() && s.family_channel_id.is_some())
            || !s.webhook_url.is_empty())
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatButton {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<&'static str>,
}

fn button(id: impl Into<String>, label: impl Into<String>, style: Option<&'static str>) -> ChatButton {
    ChatButton {
        id: Some(id.into()),
        label: label.into(),
        style,
        ..Default::default()
    }
}

/// A click on one of the bot's buttons, as Dendrop sends it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatInteraction {
    pub id: i64,
    pub message_id: i64,
    #[serde(default)]
    pub channel_id: i64,
    pub button_id: String,
    #[serde(default)]
    pub role: String,
    pub user: ChatUser,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatUser {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub display_name: String,
}

/// What a click handler answers: a private reply to the clicker, and a new look for the message.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ChatAnswer {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<Value>,
}

impl ChatAnswer {
    fn reply(text: impl Into<String>) -> Self {
        Self {
            reply: Some(text.into()),
            update: None,
        }
    }
}

/// One thing Dendrop's gateway said, as the socket hands it over.
#[derive(Debug, Clone)]
pub enum SocketEvent {
    Open,
    Message(String),
    Error,
    Closed,
}

/// Opens the gateway socket: `(url, headers)` to the events it brings. The socket sends its own
/// pings and closes when the receiver is dropped. Tests swap in a fake with [`ChatLink::set_socket`].
pub type SocketFactory =
    Arc<dyn Fn(String, Vec<(String, String)>) -> mpsc::UnboundedReceiver<SocketEvent> + Send + Sync>;

/// Bandit's answer to one question asked as a profile (kid-safe or not), or a reason he can't.
pub type HelperHook = Arc<dyn Fn(AppState, i64, bool, String) -> BoxFuture<'static, String> + Send + Sync>;

struct Lfg {
    title: String,
    starter: String,
    players: Vec<String>,
}

#[derive(Default)]
struct Inner {
    connected: bool,
    last_error: Option<String>,
    bot_user_id: Option<i64>,
    helper_conversation: Option<i64>,
    failures: u32,
    stopped: bool,
    /// Bumped by every stop, so a socket or retry from before it goes quiet.
    generation: u64,
    pump: Option<AbortHandle>,
    retry: Option<AbortHandle>,
    lfg: HashMap<i64, Lfg>,
    /// The games the last scan found; None until the first scan, which only remembers.
    seen: Option<std::collections::HashSet<String>>,
}

/// The gateway connection and what the bot remembers between clicks.
pub struct ChatLink {
    inner: Mutex<Inner>,
    socket: RwLock<SocketFactory>,
    helper: RwLock<Option<HelperHook>>,
}

impl Default for ChatLink {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                stopped: true,
                ..Default::default()
            }),
            socket: RwLock::new(Arc::new(real_socket)),
            helper: RwLock::new(None),
        }
    }
}

impl ChatLink {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_socket(&self, f: SocketFactory) {
        *self.socket.write().unwrap_or_else(|e| e.into_inner()) = f;
    }

    /// Lets Bandit answer in his channel (set where the helper lives).
    pub fn set_helper(&self, f: HelperHook) {
        *self.helper.write().unwrap_or_else(|e| e.into_inner()) = Some(f);
    }

    pub fn connected(&self) -> bool {
        self.lock().connected
    }

    fn stop(&self) {
        let mut i = self.lock();
        i.stopped = true;
        i.generation += 1;
        for h in [i.pump.take(), i.retry.take()].into_iter().flatten() {
            h.abort();
        }
        i.connected = false;
    }
}

/// The real gateway: a WebSocket with a ping every 25 seconds, as Dendrop expects.
fn real_socket(url: String, headers: Vec<(String, String)>) -> mpsc::UnboundedReceiver<SocketEvent> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest, http::HeaderValue};

    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut req = match url.into_client_request() {
            Ok(r) => r,
            Err(_) => {
                let _ = tx.send(SocketEvent::Error);
                let _ = tx.send(SocketEvent::Closed);
                return;
            }
        };
        for (k, v) in headers {
            if let (Ok(name), Ok(value)) = (
                tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(&v),
            ) {
                req.headers_mut().insert(name, value);
            }
        }
        let mut ws = match tokio_tungstenite::connect_async(req).await {
            Ok((ws, _)) => ws,
            Err(_) => {
                let _ = tx.send(SocketEvent::Error);
                let _ = tx.send(SocketEvent::Closed);
                return;
            }
        };
        let _ = tx.send(SocketEvent::Open);
        let mut ping = tokio::time::interval(Duration::from_secs(25));
        ping.tick().await;
        loop {
            tokio::select! {
                msg = ws.next() => match msg {
                    Some(Ok(Message::Text(t))) => {
                        if tx.send(SocketEvent::Message(t.to_string())).is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => {
                        let _ = tx.send(SocketEvent::Error);
                        break;
                    }
                    Some(Ok(_)) => {}
                },
                _ = ping.tick() => {
                    // A failed ping shows up as a read error or close next.
                    let _ = ws.send(Message::text(json!({ "type": "ping" }).to_string())).await;
                }
                _ = tx.closed() => break,
            }
        }
        let _ = ws.close(None).await;
        let _ = tx.send(SocketEvent::Closed);
    });
    rx
}

/// `s.length > n ? s.slice(0, n - 1) + "…" : s`, in UTF-16 units like JS.
fn clip_text(s: &str, n: usize) -> String {
    if s.encode_utf16().count() > n {
        format!("{}…", slice_utf16(s, n - 1))
    } else {
        s.to_string()
    }
}

/// `String(v)` (null is "null"), for patch fields the TS reads with `String(v).trim()`.
fn js_text(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        other => js_string(Some(other)),
    }
}

/// A positive whole id, or null (`idOrNull`).
fn id_or_null(v: &Value) -> Option<i64> {
    if v.is_null() || v.as_str() == Some("") {
        return None;
    }
    js_number(v).filter(|n| n.fract() == 0.0 && *n > 0.0).map(|n| n as i64)
}

/// The LootDen profile behind a Dendrop account: same username, else same email-like name.
pub fn match_user<'a>(users: &'a [UserRecord], who: &ChatUser) -> Option<&'a UserRecord> {
    let name = who.username.trim().to_lowercase();
    if name.is_empty() {
        return None;
    }
    let email = |u: &UserRecord| u.email.clone().unwrap_or_default().to_lowercase();
    users
        .iter()
        .find(|u| u.username.to_lowercase() == name)
        .or_else(|| users.iter().find(|u| email(u) == name))
        .or_else(|| {
            users
                .iter()
                .find(|u| email(u).split('@').next().unwrap_or_default() == name)
        })
}

fn error_text(e: AppError) -> String {
    match e {
        AppError::BadRequest(m) | AppError::NotFound(m) | AppError::Status(_, m) => m,
        AppError::Internal(e) => e.to_string(),
    }
}

/// Where a post goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Room {
    Family,
    Grownups,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Posted {
    pub ok: bool,
    pub message_id: Option<i64>,
    pub error: Option<String>,
}

/// A game as the chat posts mention it.
#[derive(Debug, Clone)]
pub struct ChatGame {
    pub id: String,
    pub title: String,
    pub kid_safe: Option<bool>,
}

fn room_for(kid_safe: Option<bool>) -> Room {
    if kid_safe == Some(true) {
        Room::Family
    } else {
        Room::Grownups
    }
}

impl AppState {
    async fn chat_settings(&self) -> ChatSettings {
        self.with_db(|c, _| Ok(settings(c))).await.unwrap_or_default()
    }

    pub async fn chat_view(&self) -> Value {
        let s = self.chat_settings().await;
        let (connected, error) = {
            let i = self.chat.lock();
            (i.connected, i.last_error.clone())
        };
        let mut v = serde_json::to_value(&s).unwrap_or_default();
        v["botToken"] = json!(if s.bot_token.is_empty() { "" } else { CHAT_MASK });
        v["webhookUrl"] = json!(if s.webhook_url.is_empty() { "" } else { CHAT_MASK });
        v["hasBot"] = json!(!s.url.is_empty() && !s.bot_token.is_empty());
        v["hasWebhook"] = json!(!s.webhook_url.is_empty());
        v["connected"] = json!(connected);
        v["error"] = json!(error);
        v
    }

    pub async fn chat_ready(&self) -> bool {
        ready(&self.chat_settings().await)
    }

    pub async fn chat_save(&self, patch: Value) -> Result<Value, String> {
        let cur = self.chat_settings().await;
        let field = |k: &str| patch.get(k);
        let text = |k: &str, keep: &str| match field(k) {
            None => keep.to_string(),
            Some(v) => slice_utf16(js_text(v).trim(), 500),
        };
        let secret = |k: &str, keep: &str| match field(k) {
            None => keep.to_string(),
            Some(v) if v.as_str() == Some(CHAT_MASK) => keep.to_string(),
            Some(v) => slice_utf16(js_text(v).trim(), 500),
        };
        let url = text("url", &cur.url).trim_end_matches('/').to_string();
        let url_ok = fancy_regex::Regex::new(r"(?i)^https?://[^\s/]+").expect("pattern");
        if !url.is_empty() && !url_ok.is_match(&url).unwrap_or(false) {
            return Err("Dendrop's address looks like https://chat.example.com".into());
        }
        let webhook_url = secret("webhookUrl", &cur.webhook_url);
        let hook_ok = fancy_regex::Regex::new(r"(?i)^https?://[^\s]+/api/hooks/\d+/\S+$").expect("pattern");
        if !webhook_url.is_empty() && !hook_ok.is_match(&webhook_url).unwrap_or(false) {
            return Err("A Dendrop webhook address looks like https://chat.example.com/api/hooks/3/…".into());
        }
        let flag = |k: &str, keep: bool| field(k).map_or(keep, |v| truthy(v));
        let id = |k: &str, keep: Option<i64>| field(k).map_or(keep, id_or_null);
        let post = patch.get("post");
        let pick = |k: &str, keep: bool| post.and_then(|p| p.get(k)).map_or(keep, truthy);
        let next = ChatSettings {
            enabled: flag("enabled", cur.enabled),
            url,
            bot_token: secret("botToken", &cur.bot_token),
            webhook_url,
            family_channel_id: id("familyChannelId", cur.family_channel_id),
            grownups_channel_id: id("grownupsChannelId", cur.grownups_channel_id),
            helper_channel_id: id("helperChannelId", cur.helper_channel_id),
            helper_user_id: id("helperUserId", cur.helper_user_id),
            helper_kid_safe: flag("helperKidSafe", cur.helper_kid_safe),
            post: ChatPosts {
                alerts: pick("alerts", cur.post.alerts),
                requests: pick("requests", cur.post.requests),
                time_asks: pick("timeAsks", cur.post.time_asks),
                achievements: pick("achievements", cur.post.achievements),
                finished: pick("finished", cur.post.finished),
                new_games: pick("newGames", cur.post.new_games),
            },
        };
        if next.enabled && next.webhook_url.is_empty() && !(!next.url.is_empty() && !next.bot_token.is_empty()) {
            return Err("Add a webhook address, or Dendrop's address and a bot token".into());
        }
        if !next.bot_token.is_empty() && next.url.is_empty() {
            return Err("Add Dendrop's address for the bot".into());
        }
        let value = serde_json::to_value(&next).unwrap_or_default();
        self.with_db(move |c, _| Ok(settings_row::save(c, KEY, &value)?))
            .await
            .map_err(error_text)?;
        self.chat_restart().await;
        Ok(self.chat_view().await)
    }

    // ---- Bot API ---------------------------------------------------------------------------

    async fn bot(&self, method: &'static str, path: &str, body: Option<Value>) -> Result<Value, String> {
        let s = self.chat_settings().await;
        let url = format!("{}/api/bot/v1{path}", s.url);
        let mut req = match &body {
            Some(b) => Req::post(url, b.to_string()).header("content-type", "application/json"),
            None => Req::get(url),
        };
        req.method = method;
        let req = req
            .header("authorization", format!("Bot {}", s.bot_token))
            .timeout(Duration::from_secs(15));
        let res = self.metadata.fetch.fetch(req).await?;
        if !res.ok() {
            let text = String::from_utf8_lossy(&res.body).to_string();
            let mut msg = slice_utf16(&text, 200);
            if let Ok(v) = serde_json::from_str::<Value>(&text)
                && let Some(e) = v.get("error").filter(|e| !e.is_null())
            {
                msg = js_string(Some(e));
            }
            return Err(if res.status == 401 {
                "Dendrop doesn't accept the bot token (make a new one under Server settings, Bots)".into()
            } else {
                format!("Dendrop answered {}: {msg}", res.status)
            });
        }
        if res.status == 204 {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&res.body).map_err(|e| e.to_string())
    }

    /// The text channels the bot can post in, for the settings page.
    pub async fn chat_channels(&self) -> Result<Vec<Value>, String> {
        if !has_bot(&self.chat_settings().await) {
            return Err("Link a Dendrop bot first".into());
        }
        let servers = self.bot("GET", "/servers", None).await?;
        let mut out = Vec::new();
        for sv in servers.as_array().into_iter().flatten() {
            for c in sv["channels"].as_array().into_iter().flatten() {
                if c["kind"] == "text" {
                    out.push(json!({
                        "id": c["id"], "serverId": sv["id"], "serverName": sv["name"], "name": c["name"],
                        "kind": c["kind"], "conversationId": c["conversationId"],
                    }));
                }
            }
        }
        Ok(out)
    }

    /// The family channel's last messages, for the in-game menu. Needs the bot to read messages
    /// (Dendrop, Server settings, Bots). Encrypted and deleted messages are left out.
    pub async fn chat_family_messages(&self, limit: i64) -> Result<Vec<Value>, String> {
        let s = self.chat_settings().await;
        let Some(channel) = s.family_channel_id.filter(|_| has_bot(&s)) else {
            return Err("The family chat isn't linked".into());
        };
        let list = self
            .bot(
                "GET",
                &format!("/channels/{channel}/messages?limit={}", limit.clamp(1, 50)),
                None,
            )
            .await?;
        let bot_id = self.chat.lock().bot_user_id;
        Ok(list
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| {
                !truthy(&m["deleted"]) && m["keyVersion"].is_null() && !js_string(m.get("body")).trim().is_empty()
            })
            .map(|m| {
                let mine = bot_id.is_some() && m["authorId"].as_i64() == bot_id;
                let author = |k: &str| m["author"][k].as_str().filter(|s| !s.is_empty()).map(String::from);
                let from = match m["webhook"]["name"].as_str() {
                    Some(n) => n.to_string(),
                    None if mine => "LootDen".into(),
                    None => author("displayName")
                        .or_else(|| author("username"))
                        .unwrap_or_else(|| "Someone".into()),
                };
                json!({
                    "id": m["id"], "from": from, "text": slice_utf16(&js_string(m.get("body")), 500),
                    "at": m["createdAt"], "mine": mine,
                })
            })
            .collect())
    }

    /// A line from the in-game menu, posted by the bot under the player's name.
    pub async fn chat_say_in_family(&self, by: &str, text: &str) -> Result<(), String> {
        let s = self.chat_settings().await;
        let t = slice_utf16(text.trim(), 500);
        if t.is_empty() {
            return Err("Write something first".into());
        }
        let Some(channel) = s.family_channel_id.filter(|_| has_bot(&s)) else {
            return Err("The family chat isn't linked".into());
        };
        self.chat_post_to(channel, &format!("🎮 {by}: {t}"), &[]).await?;
        Ok(())
    }

    /// Posts in a channel through the bot. Answers the new message's id.
    async fn chat_post_to(&self, channel: i64, content: &str, buttons: &[ChatButton]) -> Result<Option<i64>, String> {
        let mut body = json!({ "content": clip_text(content, 3900) });
        if !buttons.is_empty() {
            body["buttons"] = json!(buttons);
        }
        let m = self
            .bot("POST", &format!("/channels/{channel}/messages"), Some(body))
            .await?;
        Ok(m["id"].as_i64())
    }

    async fn chat_webhook_post(&self, url: &str, content: &str) -> Result<(), String> {
        let body = json!({ "content": clip_text(content, 3900), "username": "LootDen" });
        let req = Req::post(url, body.to_string())
            .header("content-type", "application/json")
            .timeout(Duration::from_secs(15));
        let res = self.metadata.fetch.fetch(req).await?;
        if !res.ok() {
            return Err(if res.status == 404 {
                "Dendrop doesn't know that webhook address any more".into()
            } else {
                format!("Dendrop answered {}", res.status)
            });
        }
        Ok(())
    }

    /// Posts to the family (or grown-ups) channel: through the bot when there is one (with
    /// buttons), else the webhook (text only). Never fails; answers whether it was posted.
    pub async fn chat_post(&self, room: Room, content: &str, buttons: &[ChatButton]) -> Posted {
        let s = self.chat_settings().await;
        let fail = |e: String| Posted {
            ok: false,
            message_id: None,
            error: Some(e),
        };
        if !s.enabled {
            return fail("Chat isn't linked".into());
        }
        let channel = match room {
            Room::Family => s.family_channel_id,
            Room::Grownups => s.grownups_channel_id.or(s.family_channel_id),
        };
        let result = if let Some(channel) = channel.filter(|_| has_bot(&s)) {
            self.chat_post_to(channel, content, buttons).await
        } else if !s.webhook_url.is_empty() && (room == Room::Family || s.grownups_channel_id.is_none()) {
            let mut lines = vec![content.to_string()];
            lines.extend(
                buttons
                    .iter()
                    .filter_map(|b| b.url.as_ref().map(|u| format!("{}: {u}", b.label))),
            );
            self.chat_webhook_post(&s.webhook_url, &lines.join("\n"))
                .await
                .map(|_| None)
        } else {
            return fail("Pick a channel for this under Settings, Chat".into());
        };
        match result {
            Ok(message_id) => Posted {
                ok: true,
                message_id,
                error: None,
            },
            Err(e) => {
                tracing::warn!(err = %e, "Posting to Dendrop failed");
                fail(e)
            }
        }
    }

    fn public_base(&self) -> String {
        self.config.public_url.trim_end_matches('/').to_string()
    }

    pub fn chat_game_link(&self, game_id: &str) -> String {
        format!("{}/games/{}", self.public_base(), uri_component(game_id))
    }

    async fn chat_has_bot(&self) -> bool {
        has_bot(&self.chat_settings().await)
    }

    async fn install_button(&self, game_id: &str, style: Option<&'static str>) -> Vec<ChatButton> {
        if self.chat_has_bot().await {
            vec![button(format!("install:{game_id}"), "Install on my PC", style)]
        } else {
            Vec::new()
        }
    }

    // ---- What LootDen posts ----------------------------------------------------------------

    /// Share to chat: a game (Surprise us, a game's page). Dendrop turns the link into a card.
    pub async fn chat_share(&self, by: &str, game: &ChatGame, note: Option<&str>) -> Result<(), String> {
        let note = note.map(str::trim).filter(|n| !n.is_empty());
        let line = match note {
            Some(n) => format!("{by}: {}", slice_utf16(n, 300)),
            None => format!("{by} shared {}", game.title),
        };
        let buttons = self.install_button(&game.id, Some("primary")).await;
        let r = self
            .chat_post(
                Room::Family,
                &format!("{line}\n{}", self.chat_game_link(&game.id)),
                &buttons,
            )
            .await;
        if r.ok { Ok(()) } else { Err(r.error.unwrap_or_default()) }
    }

    /// Looking for a group: "Who wants to play X?" with an I'm in button. Grown-up games go to
    /// the grown-ups channel.
    pub async fn chat_looking_for_group(
        &self,
        by: &str,
        game: &ChatGame,
        installed_on: &[String],
        note: Option<&str>,
    ) -> Result<(), String> {
        let mut lines = vec![format!("🎮 {by} wants to play **{}**! Who's in?", game.title)];
        if let Some(n) = note.map(str::trim).filter(|n| !n.is_empty()) {
            lines.push(slice_utf16(n, 300));
        }
        if !installed_on.is_empty() {
            lines.push(format!("Installed on: {}", installed_on.join(", ")));
        }
        lines.push(self.chat_game_link(&game.id));
        let buttons = if self.chat_has_bot().await {
            vec![
                button("lfg:join", "I'm in", Some("success")),
                button(format!("install:{}", game.id), "Install on my PC", None),
            ]
        } else {
            Vec::new()
        };
        let r = self
            .chat_post(room_for(game.kid_safe), &lines.join("\n"), &buttons)
            .await;
        if let (true, Some(id)) = (r.ok, r.message_id) {
            self.chat.lock().lfg.insert(
                id,
                Lfg {
                    title: game.title.clone(),
                    starter: by.to_string(),
                    players: vec![by.to_string()],
                },
            );
        }
        if r.ok { Ok(()) } else { Err(r.error.unwrap_or_default()) }
    }

    /// A request someone made, with Approve and Decline.
    pub async fn chat_request_made(&self, id: i64, by: &str, title: &str, note: Option<&str>) {
        if !self.chat_settings().await.post.requests {
            return;
        }
        let mut text = format!("📬 {by} asked for **{title}**");
        if let Some(n) = note.filter(|n| !n.is_empty()) {
            text = format!("{text}\n{n}");
        }
        let buttons = [
            button(format!("req:approve:{id}"), "Approve", Some("success")),
            button(format!("req:decline:{id}"), "Decline", Some("danger")),
            ChatButton {
                url: Some(format!("{}/requests", self.public_base())),
                label: "Open requests".into(),
                ..Default::default()
            },
        ];
        self.chat_post(Room::Grownups, &text, &buttons).await;
    }

    /// A kid asked for more time, with +15, +30, the asked minutes and No.
    pub async fn chat_time_asked(&self, id: i64, by: &str, minutes: i64, note: Option<&str>) {
        if !self.chat_settings().await.post.time_asks {
            return;
        }
        let mut options = vec![15, 30, minutes];
        options.sort_unstable();
        options.dedup();
        options.truncate(3);
        let mut buttons: Vec<ChatButton> = options
            .iter()
            .map(|m| {
                let style = if *m == minutes { "success" } else { "secondary" };
                button(format!("time:yes:{id}:{m}"), format!("+{m} min"), Some(style))
            })
            .collect();
        buttons.push(button(format!("time:no:{id}"), "Not now", Some("danger")));
        let mut text = format!("⏰ {by} asked for {minutes} more minutes");
        if let Some(n) = note.filter(|n| !n.is_empty()) {
            text = format!("{text}\n\"{n}\"");
        }
        self.chat_post(Room::Grownups, &text, &buttons).await;
    }

    /// An alert from the bell, for the grown-ups channel. Requests and time asks have their own posts.
    pub async fn chat_alert(&self, title: &str, body: Option<&str>, link: Option<&str>) {
        if !self.chat_settings().await.post.alerts {
            return;
        }
        let full = link
            .filter(|l| !l.is_empty())
            .map(|l| format!("{}{l}", self.public_base()));
        let lines: Vec<String> = [Some(format!("🔔 {title}")), body.map(String::from), full]
            .into_iter()
            .flatten()
            .filter(|l| !l.is_empty())
            .collect();
        self.chat_post(Room::Grownups, &lines.join("\n"), &[]).await;
    }

    pub async fn chat_new_game(&self, game: &ChatGame) {
        if !self.chat_settings().await.post.new_games {
            return;
        }
        let buttons = self.install_button(&game.id, Some("primary")).await;
        let text = format!(
            "🆕 **{}** is in the library\n{}",
            game.title,
            self.chat_game_link(&game.id)
        );
        self.chat_post(room_for(game.kid_safe), &text, &buttons).await;
    }

    /// Rare achievements (10% of players or fewer) someone just unlocked.
    pub async fn chat_achievements(
        &self,
        by: &str,
        kid: bool,
        game: &str,
        items: &[(String, Option<f64>)],
        game_kid_safe: bool,
    ) {
        if !self.chat_settings().await.post.achievements || items.is_empty() {
            return;
        }
        let list: Vec<String> = items
            .iter()
            .take(5)
            .map(|(name, rarity)| match rarity {
                Some(r) => format!("🏆 {name} ({}% of players)", js_number_text(*r)),
                None => format!("🏆 {name}"),
            })
            .collect();
        let room = if game_kid_safe || kid {
            Room::Family
        } else {
            Room::Grownups
        };
        self.chat_post(room, &format!("{by} unlocked in **{game}**:\n{}", list.join("\n")), &[])
            .await;
    }

    pub async fn chat_finished(&self, by: &str, game: &ChatGame, completed: bool) {
        if !self.chat_settings().await.post.finished {
            return;
        }
        let what = if completed { "100% completed" } else { "finished" };
        let text = format!("🎉 {by} {what} **{}**!\n{}", game.title, self.chat_game_link(&game.id));
        self.chat_post(room_for(game.kid_safe), &text, &[]).await;
    }

    /// Sends a test post to each channel that's set.
    pub async fn chat_test(&self) -> Result<Vec<&'static str>, String> {
        let s = self.chat_settings().await;
        let a = self
            .chat_post(Room::Family, "👋 LootDen is linked to this channel.", &[])
            .await;
        if !a.ok {
            return Err(a.error.unwrap_or_else(|| "Couldn't post".into()));
        }
        let mut out = vec!["family"];
        if has_bot(&s)
            && let Some(g) = s.grownups_channel_id
            && Some(g) != s.family_channel_id
        {
            let b = self
                .chat_post(
                    Room::Grownups,
                    "👋 LootDen's grown-up posts (requests, more time, alerts) come here.",
                    &[],
                )
                .await;
            if !b.ok {
                return Err(b.error.unwrap_or_else(|| "Couldn't post".into()));
            }
            out.push("grownups");
        }
        Ok(out)
    }

    // ---- Clicks and messages ---------------------------------------------------------------

    /// What a click on one of the bot's buttons does.
    pub async fn chat_click(&self, i: &ChatInteraction) -> ChatAnswer {
        let all = self.with_db(|c, _| Ok(users::list(c)?)).await.unwrap_or_default();
        let me = match_user(&all, &i.user).cloned();
        let grown_up = match &me {
            Some(u) => u.role == Role::Admin,
            None => i.role == "owner" || i.role == "admin",
        };
        let parts: Vec<&str> = i.button_id.split(':').collect();
        let part = |n: usize| parts.get(n).copied();
        let (kind, action) = (part(0).unwrap_or_default(), part(1));
        let id = part(2).map_or(f64::NAN, |t| js_number(&json!(t)).unwrap_or(f64::NAN));
        let id = if id.fract() == 0.0 { id as i64 } else { -1 };
        let who = &i.user.display_name;
        match kind {
            "req" => {
                if !grown_up {
                    return ChatAnswer::reply("Only LootDen admins can answer requests");
                }
                let approve = action == Some("approve");
                let done = if approve {
                    self.approve_request(id).await
                } else {
                    self.decline_request(id, None).await
                };
                match done {
                    Ok(r) => ChatAnswer {
                        reply: None,
                        update: Some(json!({
                            "content": format!(
                                "{} {}: {} by {who}",
                                if approve { "✅" } else { "❌" },
                                r.title,
                                if approve { "approved" } else { "declined" }
                            ),
                            "buttons": [],
                        })),
                    },
                    Err(e) => ChatAnswer::reply(error_text(e)),
                }
            }
            "time" => {
                if !grown_up {
                    return ChatAnswer::reply("Only grown-ups can give more time");
                }
                let yes = action == Some("yes");
                let minutes = yes.then(|| part(3).map_or(f64::NAN, |m| js_number(&json!(m)).unwrap_or(f64::NAN)));
                match self.decide_time_request(id, yes, minutes.map(|m| json!(m))).await {
                    Ok(t) => {
                        let content = if yes {
                            let m = minutes.map(js_number_text).unwrap_or_default();
                            format!("✅ {} got {m} more minutes from {who}", t.name)
                        } else {
                            format!("❌ {who} said not now to {}", t.name)
                        };
                        ChatAnswer {
                            reply: None,
                            update: Some(json!({ "content": content, "buttons": [] })),
                        }
                    }
                    Err(e) => ChatAnswer::reply(error_text(e)),
                }
            }
            "install" => {
                let Some(me) = me else {
                    return ChatAnswer::reply(
                        "Your Dendrop name doesn't match a LootDen profile, so LootDen doesn't know your PC",
                    );
                };
                let game_id = parts[1..].join(":");
                ChatAnswer::reply(self.install_for_user(&me, &game_id).await)
            }
            "lfg" if action == Some("join") => {
                let mut inner = self.chat.lock();
                let Some(g) = inner.lfg.get_mut(&i.message_id) else {
                    return ChatAnswer::reply("That invite is too old; ask them to post a new one");
                };
                if g.players.contains(who) {
                    return ChatAnswer::reply("You're already in!");
                }
                g.players.push(who.clone());
                ChatAnswer {
                    reply: Some(format!("You're in for {}!", g.title)),
                    update: Some(json!({
                        "content": format!("🎮 {} wants to play **{}**!\nIn: {}", g.starter, g.title, g.players.join(", ")),
                    })),
                }
            }
            _ => ChatAnswer::reply("LootDen doesn't know that button"),
        }
    }

    /// Sends a game to this person's PC (the one they used last, online ones first).
    async fn install_for_user(&self, user: &UserRecord, game_id: &str) -> String {
        let (uid, kid, name, gid) = (user.id, user.kid_mode, user.display_name.clone(), game_id.to_string());
        let st = self.clone();
        self.with_db(move |c, lib| {
            let game = lib.get(c, &gid)?.map(|g| g.summary);
            let Some(game) = game.filter(|g| !kid || g.kid_safe == Some(true)) else {
                return Ok("That game isn't available to you".to_string());
            };
            if game.kind != PackageKind::Game {
                return Ok("Updates and DLC are applied from LootDen's Updates page".to_string());
            }
            let mut mine = Vec::new();
            for pc in st.presence.pcs(c)? {
                if presence::last_user_of(c, &pc.name)? == Some(uid) {
                    mine.push(pc);
                }
            }
            let Some(pc) = mine.iter().find(|p| p.online).or(mine.first()) else {
                return Ok("LootDen doesn't know a PC of yours yet: sign in to LootDen's app on it first".to_string());
            };
            st.presence.send(
                c,
                &pc.name,
                &name,
                ToPc::Install {
                    game_id: game.id.clone(),
                    title: game.title.clone(),
                },
            )?;
            Ok(if pc.online {
                format!("{} is downloading on {}", game.title, pc.name)
            } else {
                format!("{} will install when {} next comes on", game.title, pc.name)
            })
        })
        .await
        .unwrap_or_else(error_text)
    }

    /// A message in Bandit's channel: answer it there.
    async fn chat_message(&self, m: &Value) {
        let s = self.chat_settings().await;
        let (conversation, bot_id) = {
            let i = self.chat.lock();
            (i.helper_conversation, i.bot_user_id)
        };
        let Some(channel) = s.helper_channel_id else { return };
        if conversation.is_none() || m["conversationId"].as_i64() != conversation {
            return;
        }
        let mine = bot_id.is_some() && m["authorId"].as_i64() == bot_id;
        if mine || truthy(&m["webhook"]) || !m["keyVersion"].is_null() {
            return;
        }
        let question = js_string(m.get("body")).trim().to_string();
        if question.is_empty() {
            return;
        }
        // Bandit (the helper) isn't in the Rust server yet; until it is, his channel stays quiet.
        let Some(helper) = self.chat.helper.read().unwrap_or_else(|e| e.into_inner()).clone() else {
            return;
        };
        let Some(as_user) = s.helper_user_id else {
            let _ = self
                .chat_post_to(
                    channel,
                    "Bandit needs a LootDen profile to answer as: pick one under Settings, Chat.",
                    &[],
                )
                .await;
            return;
        };
        let ask = helper(self.clone(), as_user, s.helper_kid_safe, slice_utf16(&question, 2000));
        let answer = match tokio::time::timeout(Duration::from_secs(120), ask).await {
            Ok(a) => a,
            Err(_) => "The operation was aborted due to timeout".to_string(),
        };
        if let Err(e) = self.chat_post_to(channel, &format!("🦝 {answer}"), &[]).await {
            tracing::warn!(err = %e, "Bandit's chat answer failed");
        }
    }

    /// One gateway event: a click or a message.
    pub async fn chat_event(&self, raw: &str) {
        let Ok(e) = serde_json::from_str::<Value>(raw) else {
            return;
        };
        match e["type"].as_str() {
            Some("interaction.created") => {
                let Ok(i) = serde_json::from_value::<ChatInteraction>(e["interaction"].clone()) else {
                    return;
                };
                let a = self.chat_click(&i).await;
                if let Some(update) = a.update
                    && let Err(err) = self
                        .bot("PATCH", &format!("/messages/{}", i.message_id), Some(update))
                        .await
                {
                    tracing::warn!(err = %err, "Updating a Dendrop message failed");
                }
                if let Some(reply) = a.reply {
                    let _ = self
                        .bot(
                            "POST",
                            &format!("/interactions/{}/reply", i.id),
                            Some(json!({ "content": reply })),
                        )
                        .await;
                }
            }
            Some("message.created") if e["message"].is_object() => self.chat_message(&e["message"]).await,
            _ => {}
        }
    }

    // ---- Gateway ---------------------------------------------------------------------------

    /// Reconnects the bot with the saved settings (at start, and after each save).
    pub async fn chat_restart(&self) {
        self.chat.stop();
        {
            let mut i = self.chat.lock();
            i.failures = 0;
            i.last_error = None;
        }
        if !self.chat_has_bot().await {
            return;
        }
        let generation = {
            let mut i = self.chat.lock();
            i.stopped = false;
            i.generation
        };
        let _ = self.chat_connect(generation).await;
    }

    /// Boxed so a reconnect can call it again from inside its own task.
    fn chat_connect(&self, generation: u64) -> BoxFuture<'static, Result<(), String>> {
        let st = self.clone();
        Box::pin(async move {
            let s = st.chat_settings().await;
            let hello = async {
                let me = st.bot("GET", "/me", None).await?;
                let conversation = match s.helper_channel_id {
                    Some(h) => st
                        .chat_channels()
                        .await?
                        .iter()
                        .find(|c| c["id"].as_i64() == Some(h))
                        .and_then(|c| c["conversationId"].as_i64()),
                    None => None,
                };
                Ok::<_, String>((me["id"].as_i64(), conversation))
            };
            match hello.await {
                Ok((bot, conversation)) => {
                    let mut i = st.chat.lock();
                    if i.generation != generation {
                        return Ok(());
                    }
                    i.bot_user_id = bot;
                    i.helper_conversation = conversation;
                }
                Err(e) => {
                    st.chat.lock().last_error = Some(e.clone());
                    st.chat_reconnect_soon(generation);
                    return Err(e);
                }
            }
            let url = format!(
                "{}/api/bot/v1/gateway",
                fancy_regex::Regex::new("(?i)^http")
                    .expect("pattern")
                    .replace(&s.url, "ws")
            );
            let factory = st.chat.socket.read().unwrap_or_else(|e| e.into_inner()).clone();
            let mut rx = factory(url, vec![("authorization".into(), format!("Bot {}", s.bot_token))]);
            let pumped = st.clone();
            let pump = tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    let current = pumped.chat.lock().generation == generation;
                    if !current {
                        return;
                    }
                    match ev {
                        SocketEvent::Open => {
                            let mut i = pumped.chat.lock();
                            i.connected = true;
                            i.failures = 0;
                            i.last_error = None;
                        }
                        SocketEvent::Message(raw) => {
                            let st = pumped.clone();
                            tokio::spawn(async move { st.chat_event(&raw).await });
                        }
                        SocketEvent::Error => {
                            pumped.chat.lock().last_error = Some("Couldn't reach Dendrop's bot gateway".into());
                        }
                        SocketEvent::Closed => break,
                    }
                }
                pumped.chat.lock().connected = false;
                pumped.chat_reconnect_soon(generation);
            });
            let mut i = st.chat.lock();
            if i.generation == generation {
                i.pump = Some(pump.abort_handle());
            } else {
                pump.abort();
            }
            Ok(())
        })
    }

    /// Tries again after 5 s, doubling each failure up to 5 minutes.
    fn chat_reconnect_soon(&self, generation: u64) {
        let mut i = self.chat.lock();
        if i.stopped || i.generation != generation || i.retry.as_ref().is_some_and(|r| !r.is_finished()) {
            return;
        }
        let wait = 5_000u64.saturating_mul(2u64.saturating_pow(i.failures)).min(300_000);
        i.failures += 1;
        let st = self.clone();
        let task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            st.chat.lock().retry = None;
            let _ = st.chat_connect(generation).await;
        });
        i.retry = Some(task.abort_handle());
    }

    /// After a scan: games that weren't there last time are posted once their details have had a
    /// few minutes to arrive. The first scan only remembers.
    pub(crate) async fn chat_scanned(&self) {
        let Ok(ids) = self
            .with_db(|c, lib| {
                Ok(lib
                    .list(c, &Default::default())?
                    .into_iter()
                    .filter(|g| g.kind == PackageKind::Game)
                    .map(|g| g.id)
                    .collect::<Vec<_>>())
            })
            .await
        else {
            return;
        };
        let fresh: Vec<String> = {
            let mut i = self.chat.lock();
            let fresh = match &i.seen {
                Some(seen) => ids.iter().filter(|id| !seen.contains(*id)).cloned().collect(),
                None => Vec::new(),
            };
            i.seen = Some(ids.into_iter().collect());
            fresh
        };
        if fresh.is_empty() || !self.chat_ready().await {
            return;
        }
        let st = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5 * 60)).await;
            for id in fresh.into_iter().take(10) {
                let game = st
                    .with_db(move |c, lib| Ok(lib.get(c, &id)?.map(|g| g.summary)))
                    .await
                    .ok()
                    .flatten();
                if let Some(g) = game
                    && st.chat_ready().await
                {
                    st.chat_new_game(&ChatGame {
                        id: g.id,
                        title: g.title,
                        kid_safe: g.kid_safe,
                    })
                    .await;
                }
            }
        });
    }

    /// The alert hook: requests and time asks get their own posts with buttons, other wanted
    /// alerts go to the grown-ups channel.
    pub(crate) fn chat_on_alert(&self, a: &Sent) {
        let (st, a) = (self.clone(), a.clone());
        let text = |v: &Value, k: &str| v[k].as_str().map(String::from);
        tokio::spawn(async move {
            if let Some(r) = &a.meta.request {
                let id = r["id"].as_i64().unwrap_or_default();
                let (by, title) = (text(r, "by").unwrap_or_default(), text(r, "title").unwrap_or_default());
                st.chat_request_made(id, &by, &title, text(r, "note").as_deref()).await;
            } else if let Some(t) = &a.meta.time {
                let id = t["id"].as_i64().unwrap_or_default();
                let minutes = t["minutes"].as_i64().unwrap_or_default();
                let by = text(t, "by").unwrap_or_default();
                st.chat_time_asked(id, &by, minutes, text(t, "note").as_deref()).await;
            } else if a.wanted && a.kind != "test" {
                st.chat_alert(&a.title, a.body.as_deref(), a.link.as_deref()).await;
            }
        });
    }
}

// ---- Routes -------------------------------------------------------------------------------

fn problem(status: u16) -> impl Fn(String) -> AppError {
    move |e| AppError::status(status, e)
}

async fn view(State(state): State<AppState>, _: Admin) -> Json<Value> {
    Json(state.chat_view().await)
}

async fn save(State(state): State<AppState>, _: Admin, Body(b): Body) -> Result<Json<Value>, AppError> {
    let patch = if b.is_object() { b } else { json!({}) };
    state.chat_save(patch).await.map(Json).map_err(problem(400))
}

async fn channels(State(state): State<AppState>, _: Admin) -> Result<Json<Vec<Value>>, AppError> {
    state.chat_channels().await.map(Json).map_err(problem(502))
}

async fn test(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    let posted = state.chat_test().await.map_err(problem(502))?;
    Ok(Json(json!({ "posted": posted })))
}

/// Whether the Share to chat and Looking for a group buttons show.
async fn status(State(state): State<AppState>, _: Principal) -> Json<Value> {
    let s = state.chat_settings().await;
    Json(json!({ "ready": ready(&s), "buttons": !s.url.is_empty() && !s.bot_token.is_empty() }))
}

/// The family channel in the in-game menu.
async fn family_read(State(state): State<AppState>, _: Principal) -> Result<Json<Vec<Value>>, AppError> {
    state.chat_family_messages(15).await.map(Json).map_err(problem(502))
}

/// Kid profiles read only, so Dendrop's kid rules can't be sidestepped.
async fn family_say(State(state): State<AppState>, p: Principal, Body(b): Body) -> Result<Json<Value>, AppError> {
    let Some(user) = &p.user else {
        return Err(AppError::BadRequest(
            "The service token has no name to post under".into(),
        ));
    };
    if p.kid_mode {
        return Err(AppError::status(
            403,
            "Kid profiles can read the family chat here; send messages from Dendrop",
        ));
    }
    let name = if user.display_name.is_empty() {
        &user.username
    } else {
        &user.display_name
    };
    state
        .chat_say_in_family(name, &js_string(b.get("text")))
        .await
        .map_err(problem(502))?;
    Ok(Json(json!({ "ok": true })))
}

/// The game a share or invite is about, when this person may see it and chat is linked.
async fn game_for(state: &AppState, p: &Principal, id: Option<&Value>) -> Result<(ChatGame, String), AppError> {
    let id = js_string(id);
    let kid = p.kid_mode;
    let game = state
        .with_db(move |c, lib| Ok(lib.get(c, &id)?.map(|g| g.summary)))
        .await?
        .filter(|g| !kid || g.kid_safe == Some(true))
        .ok_or_else(|| AppError::NotFound("No such game".into()))?;
    if !state.chat_ready().await {
        return Err(AppError::BadRequest(
            "Chat isn't linked; an admin links Dendrop under Settings, Chat".into(),
        ));
    }
    let name = p
        .user
        .as_ref()
        .map_or_else(|| "Someone".to_string(), |u| u.display_name.clone());
    Ok((
        ChatGame {
            id: game.id,
            title: game.title,
            kid_safe: game.kid_safe,
        },
        name,
    ))
}

/// `req.body?.note ?? null`: a note that isn't text is read as text, like the template string would.
fn note(b: &Value) -> Option<String> {
    match b.get("note") {
        None | Some(Value::Null) => None,
        Some(v) => Some(js_string(Some(v))),
    }
}

async fn share(State(state): State<AppState>, p: Principal, Body(b): Body) -> Result<Json<Value>, AppError> {
    let (game, name) = game_for(&state, &p, b.get("gameId")).await?;
    state.chat_share(&name, &game, note(&b).as_deref()).await.map_err(|e| {
        AppError::status(
            502,
            if e.is_empty() {
                "Couldn't post to chat".into()
            } else {
                e
            },
        )
    })?;
    Ok(Json(json!({ "ok": true })))
}

async fn lfg(State(state): State<AppState>, p: Principal, Body(b): Body) -> Result<Json<Value>, AppError> {
    let (game, name) = game_for(&state, &p, b.get("gameId")).await?;
    let gid = game.id.clone();
    let installed_on = state
        .with_db(move |c, _| {
            let names: HashMap<i64, String> = users::list(c)?.into_iter().map(|u| (u.id, u.display_name)).collect();
            let mut out = Vec::new();
            for (device, _, copies) in presence::copies_by_pc(c)? {
                if !copies.iter().any(|x| x.game_id == gid) {
                    continue;
                }
                let who = presence::last_user_of(c, &device)?.and_then(|id| names.get(&id).cloned());
                out.push(match who {
                    Some(w) => format!("{device} ({w})"),
                    None => device,
                });
            }
            Ok(out)
        })
        .await?;
    state
        .chat_looking_for_group(&name, &game, &installed_on, note(&b).as_deref())
        .await
        .map_err(|e| {
            AppError::status(
                502,
                if e.is_empty() {
                    "Couldn't post to chat".into()
                } else {
                    e
                },
            )
        })?;
    Ok(Json(json!({ "ok": true })))
}

/// Dendrop, the family chat: settings for admins, Share to chat and Looking for a group for everyone.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat", get(view).put(save))
        .route("/api/chat/channels", get(channels))
        .route("/api/chat/test", post(test))
        .route("/api/chat/status", get(status))
        .route("/api/chat/family", get(family_read).post(family_say))
        .route("/api/chat/share", post(share))
        .route("/api/chat/lfg", post(lfg))
}
