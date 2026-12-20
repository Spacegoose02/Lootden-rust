//! Now Playing, parents' controls for games running on the household's PCs, Send to PC, LAN
//! copies, game streaming hosts and the PCs page (Wake-on-LAN): port of
//! packages/server/src/users/presence.ts and routes/presence.ts.
//!
//! Who is playing what is kept in memory from the desktop apps' heartbeats; the PCs themselves
//! (for Wake-on-LAN and free space) are kept in the database. Parents' messages and "close the
//! game" wait here until that PC's next heartbeat.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::{delete, get, post, put},
};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use lootden_shared::family::{js_number, js_string, truthy};
use lootden_shared::organize::slice_utf16;
use lootden_shared::packages::PackageKind;
use lootden_shared::presence::{
    DlcItem, NowPlaying, PRESENCE_INTERVAL_SECONDS, PRESENCE_TIMEOUT_SECONDS, PcCopy, PcDisk, PcDlc, PcInfo, PcPlaying,
    PeerSource, RunningGame, StreamHost, clean_mac, clean_pc_message, js_json_number, magic_packet,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;

use crate::auth::Principal;
use crate::family::{self, iso, now_ms, parse_ms};
use crate::http::{Admin, AppError, Body, Person, uri_component};
use crate::library::Library;
use crate::{AppState, users};

const SOURCES: [&str; 4] = ["lootden", "emulated", "roblox", "store"];
const MAX_GAMES_PER_PC: usize = 8;
const DAY_MS: i64 = 86_400_000;

/// Sends a Wake-on-LAN packet to these broadcast addresses; swapped out in tests.
pub type WakeSender = Arc<dyn Fn(&[u8], &[String]) -> std::io::Result<()> + Send + Sync>;

/// A parent's message, "close the game", Send to PC, or a library job's ask, as the app reads it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PcCommand {
    pub id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub names: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub from: String,
}

/// What a caller asks to send to a PC (TS `send`'s `cmd`).
pub enum ToPc {
    /// `text` as the request gave it: cleaned, and refused when empty.
    Message(Option<Value>),
    Close {
        game_id: Option<Value>,
        text: Option<Value>,
    },
    Install {
        game_id: String,
        title: String,
    },
    RefreshCopy {
        game_id: String,
        title: String,
        version: String,
        ticket: String,
    },
    ShareDlc {
        game_id: String,
        title: String,
        names: Vec<String>,
        ticket: String,
    },
}

struct Live {
    key: String,
    user_id: i64,
    device: String,
    game: RunningGame,
    last_seen: i64,
}

#[derive(Default)]
struct Inner {
    /// In the order games were first seen, like the TS `Map` (ties on the board keep it).
    live: Vec<Live>,
    commands: HashMap<String, Vec<(PcCommand, i64)>>,
    /// Earned-game closes already sent, once per launch; oldest first.
    earn_closed: Vec<String>,
}

/// Who is viewing Now Playing.
#[derive(Debug, Clone, Copy)]
pub struct Viewer {
    pub id: Option<i64>,
    pub admin: bool,
    pub kid: bool,
}

impl Viewer {
    pub const ADMIN: Viewer = Viewer {
        id: None,
        admin: true,
        kid: false,
    };

    fn of(p: &Principal) -> Self {
        Self {
            id: p.user.as_ref().map(|u| u.id),
            admin: p.is_admin(),
            kid: p.kid_mode,
        }
    }
}

pub struct Presence {
    inner: Mutex<Inner>,
    wake: RwLock<WakeSender>,
}

impl Default for Presence {
    fn default() -> Self {
        Self {
            inner: Mutex::default(),
            wake: RwLock::new(Arc::new(udp_wake)),
        }
    }
}

/// x.y.z.255 for each IPv4 address, and the all-hosts broadcast.
pub fn broadcast_addresses(addresses: &[String]) -> Vec<String> {
    let mut out = vec!["255.255.255.255".to_string()];
    for a in addresses {
        if is_ipv4(a) {
            let mut parts: Vec<&str> = a.split('.').collect();
            parts[3] = "255";
            let b = parts.join(".");
            if !out.contains(&b) {
                out.push(b);
            }
        }
    }
    out
}

/// Four groups of 1 to 3 digits, as the TS regex checks (not that each is at most 255).
fn is_ipv4(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

fn udp_wake(packet: &[u8], addresses: &[String]) -> std::io::Result<()> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0")?;
    sock.set_broadcast(true)?;
    // Port 9 (discard) and 7 (echo) are the two network cards listen on.
    for addr in addresses {
        for port in [9, 7] {
            sock.send_to(packet, (addr.as_str(), port))?;
        }
    }
    Ok(())
}

fn random_uuid() -> String {
    let mut b = crate::auth::random_bytes::<16>();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

fn parse_json<T: serde::de::DeserializeOwned + Default>(text: &str) -> T {
    serde_json::from_str(text).unwrap_or_default()
}

struct PcRow {
    name: String,
    macs: String,
    addresses: String,
    platform: Option<String>,
    app_version: Option<String>,
    disks: String,
    sunshine: i64,
    moonlight: i64,
    stream_games: String,
    copies: String,
    peer_port: Option<i64>,
    peer_key: Option<String>,
    key_bound: i64,
    last_seen: String,
    last_user: Option<i64>,
}

fn pc_from(r: &rusqlite::Row) -> rusqlite::Result<PcRow> {
    Ok(PcRow {
        name: r.get("name")?,
        macs: r.get("macs")?,
        addresses: r.get("addresses")?,
        platform: r.get("platform")?,
        app_version: r.get("app_version")?,
        disks: r.get("disks")?,
        sunshine: r.get("sunshine")?,
        moonlight: r.get("moonlight")?,
        stream_games: r.get("stream_games")?,
        copies: r.get("copies")?,
        peer_port: r.get("peer_port")?,
        peer_key: r.get("peer_key")?,
        key_bound: r.get("key_bound")?,
        last_seen: r.get("last_seen")?,
        last_user: r.get("last_user")?,
    })
}

fn pc_row(c: &Connection, name: &str) -> rusqlite::Result<Option<PcRow>> {
    c.query_row("SELECT * FROM pcs WHERE name = ?", [name], pc_from)
        .optional()
}

fn seen_ms(r: &PcRow) -> i64 {
    parse_ms(&r.last_seen).unwrap_or(i64::MIN)
}

/// A library game as presence needs it: id, title, cover, kid-safe, kind, platform, version.
fn library_game(c: &Connection, lib: &Library, id: &str) -> rusqlite::Result<Option<lootden_shared::GameSummary>> {
    if id.is_empty() {
        return Ok(None);
    }
    Ok(lib.get(c, id)?.map(|d| d.summary))
}

impl Presence {
    /// Tests swap the Wake-on-LAN sender for one that records what it would send.
    pub fn set_wake(&self, wake: WakeSender) {
        *self.wake.write().expect("wake lock") = wake;
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A heartbeat from a desktop app: what runs there now, and what it says about the PC.
    pub fn report(&self, c: &Connection, user_id: i64, input: &Value) -> Result<Value, AppError> {
        let device = slice_utf16(js_string(input.get("device")).trim(), 100);
        if device.is_empty() {
            return Err(AppError::BadRequest("device is required".into()));
        }
        let key_ok = check_pc_key(c, &device, input.get("pcKey"))?;
        let t = now_ms();
        let games: Vec<RunningGame> = input
            .get("playing")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .take(MAX_GAMES_PER_PC)
                    .filter_map(|g| running_game(g, t))
                    .collect()
            })
            .unwrap_or_default();

        let mut inner = self.inner();
        let mut seen = Vec::new();
        for game in &games {
            let key = format!("{device}\n{}", game.game_id);
            seen.push(key.clone());
            let fresh = Live {
                key: key.clone(),
                user_id,
                device: device.clone(),
                game: game.clone(),
                last_seen: t,
            };
            match inner.live.iter_mut().find(|l| l.key == key) {
                Some(before) => {
                    let mut fresh = fresh;
                    // A game keeps the time it started while the same person plays it.
                    if before.user_id == user_id {
                        fresh.game.started_at = before.game.started_at.clone();
                    }
                    *before = fresh;
                }
                None => inner.live.push(fresh),
            }
        }
        // Games this PC no longer reports have stopped.
        inner.live.retain(|l| l.device != device || seen.contains(&l.key));
        drop(inner);

        save_pc(c, &device, user_id, input.get("pc").filter(|p| p.is_object()), t)?;

        // Games a kid has to earn in Den Duty first: closed, with the reason, once per launch.
        for game in games.iter().filter(|g| g.source == "lootden") {
            let (reason, _) = family::game_lock(c, user_id, &game.game_id)?;
            let Some(reason) = reason else { continue };
            let started = self
                .inner()
                .live
                .iter()
                .find(|l| l.device == device && l.game.game_id == game.game_id)
                .map(|l| l.game.started_at.clone())
                .unwrap_or_default();
            let key = format!("{device}\n{}\n{started}", game.game_id);
            {
                let mut inner = self.inner();
                if inner.earn_closed.contains(&key) {
                    continue;
                }
                inner.earn_closed.push(key);
                if inner.earn_closed.len() > 500 {
                    inner.earn_closed.remove(0);
                }
            }
            let close = ToPc::Close {
                game_id: Some(Value::String(game.game_id.clone())),
                text: Some(Value::String(reason)),
            };
            let _ = self.send(c, &device, "LootDen", close);
        }

        // The key goes to the app that holds the PC's name: the first one to report it, or the
        // one that sent it back. Once sent back, the name is that app's alone (check_pc_key).
        let peer_key = peer_key(c, &device)?;
        if key_ok {
            c.execute(
                "UPDATE pcs SET key_bound = 1 WHERE name = ? AND key_bound = 0",
                [&device],
            )?;
        }
        // Messages and closes go stale in ten minutes; Send to PC waits a day for the PC to come on.
        let queue = self.inner().commands.remove(&device).unwrap_or_default();
        let commands: Vec<PcCommand> = queue
            .into_iter()
            .filter(|(cmd, at)| {
                let long = matches!(cmd.kind.as_str(), "install" | "refresh-copy" | "share-dlc");
                t - at < if long { DAY_MS } else { 10 * 60_000 }
            })
            .map(|(cmd, _)| cmd)
            .collect();
        Ok(json!({ "commands": commands, "nextInSeconds": PRESENCE_INTERVAL_SECONDS, "peerKey": peer_key }))
    }

    /// Drops games from PCs that went quiet (switched off, app closed, network gone).
    fn sweep(&self) {
        let cutoff = now_ms() - PRESENCE_TIMEOUT_SECONDS * 1000;
        self.inner().live.retain(|l| l.last_seen >= cutoff);
    }

    /// Everything being played now, as this viewer may see it.
    pub fn now_playing(&self, c: &Connection, lib: &Library, viewer: Viewer) -> rusqlite::Result<Vec<NowPlaying>> {
        self.sweep();
        let live: Vec<(i64, String, RunningGame)> = self
            .inner()
            .live
            .iter()
            .map(|l| (l.user_id, l.device.clone(), l.game.clone()))
            .collect();
        let mut out = Vec::new();
        for (user_id, device, g) in live {
            let Some(user) = users::by_id(c, user_id)? else {
                continue;
            };
            let own = viewer.id == Some(user_id);
            let mut title = g.title.clone();
            let mut cover_url = None;
            let mut href = None;
            let mut game_id = g.game_id.clone();
            let mut hidden = None;
            if g.source == "lootden" || g.source == "emulated" {
                let game = library_game(c, lib, &g.game_id)?;
                if let Some(game) = &game {
                    title = game.title.clone();
                    cover_url = game.cover_url.clone();
                    href = Some(format!("/games/{}", uri_component(&game.id)));
                }
                if viewer.kid && !own && game.and_then(|g| g.kid_safe) != Some(true) {
                    hidden = Some("A grown-up game");
                }
            } else {
                if let Some((addon, ext)) = store_parts(&g.game_id) {
                    cover_url = Some(format!(
                        "/api/store-games/{}/{}/cover?title={}",
                        uri_component(addon),
                        uri_component(ext),
                        uri_component(&g.title)
                    ));
                    href = Some(format!("/store/{}/{}", uri_component(addon), uri_component(ext)));
                }
                // Other launchers' and Roblox games carry no age rating LootDen trusts.
                if viewer.kid && !own {
                    hidden = Some(if g.source == "roblox" { "Roblox" } else { "A game" });
                }
            }
            if let Some(label) = hidden {
                (title, cover_url, href) = (label.into(), None, None);
                game_id.clear();
            }
            let mut remaining = None;
            if user.kid_mode || viewer.admin || own {
                let a = family::allowance(c, user_id)?;
                remaining = a
                    .remaining_seconds
                    .map(|r| (r - self.unreported_seconds(user_id)).max(0));
            }
            out.push(NowPlaying {
                user_id,
                name: user.display_name.clone(),
                avatar: user.avatar.clone(),
                kid: user.kid_mode,
                device,
                game_id,
                title,
                source: g.source.clone(),
                store: g.store.clone(),
                cover_url,
                href,
                started_at: g.started_at.clone(),
                remaining_seconds: if viewer.admin || own { remaining } else { None },
                can_control: viewer.admin,
            });
        }
        out.sort_by(|a, b| a.started_at.cmp(&b.started_at));
        Ok(out)
    }

    /// Play time of games still running: sessions are only recorded when a game closes.
    fn unreported_seconds(&self, user_id: i64) -> i64 {
        let t = now_ms();
        let total: f64 = self
            .inner()
            .live
            .iter()
            .filter(|l| l.user_id == user_id)
            .map(|l| ((t - parse_ms(&l.game.started_at).unwrap_or(t)) as f64 / 1000.0).max(0.0))
            .sum();
        (total + 0.5).floor() as i64
    }

    /// A parent's message or "close the game", for that PC's next heartbeat.
    pub fn send(&self, c: &Connection, device: &str, from: &str, cmd: ToPc) -> Result<PcCommand, AppError> {
        let known = self.inner().live.iter().any(|l| l.device == device) || pc_row(c, device)?.is_some();
        if !known {
            return Err(AppError::BadRequest("No such PC".into()));
        }
        let base = |kind: &str| PcCommand {
            id: random_uuid(),
            kind: kind.into(),
            game_id: None,
            title: None,
            version: None,
            ticket: None,
            names: None,
            text: None,
            from: from.into(),
        };
        let command = match cmd {
            ToPc::Install { game_id, title } => PcCommand {
                game_id: Some(game_id),
                title: Some(title),
                ..base("install")
            },
            ToPc::RefreshCopy {
                game_id,
                title,
                version,
                ticket,
            } => PcCommand {
                game_id: Some(game_id),
                title: Some(title),
                version: Some(version),
                ticket: Some(ticket),
                ..base("refresh-copy")
            },
            ToPc::ShareDlc {
                game_id,
                title,
                names,
                ticket,
            } => PcCommand {
                game_id: Some(game_id),
                title: Some(title),
                names: Some(names),
                ticket: Some(ticket),
                ..base("share-dlc")
            },
            ToPc::Message(text) => PcCommand {
                text: Some(clean_pc_message(&js_string(text.as_ref())).map_err(AppError::BadRequest)?),
                ..base("message")
            },
            ToPc::Close { game_id, text } => {
                let game_id = js_string(game_id.as_ref());
                let running = self
                    .inner()
                    .live
                    .iter()
                    .any(|l| l.device == device && l.game.game_id == game_id);
                if !running {
                    return Err(AppError::BadRequest("That game isn't running there any more".into()));
                }
                let text = match text {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) if s.is_empty() => None,
                    Some(t) => Some(clean_pc_message(&js_string(Some(&t))).map_err(AppError::BadRequest)?),
                };
                PcCommand {
                    game_id: Some(game_id),
                    text,
                    ..base("close")
                }
            }
        };
        let mut inner = self.inner();
        let queue = inner.commands.entry(device.to_string()).or_default();
        queue.push((command.clone(), now_ms()));
        if queue.len() > 20 {
            let extra = queue.len() - 20;
            queue.drain(..extra);
        }
        Ok(command)
    }

    /// Closes whatever a profile is playing, with a reason on its screen.
    pub fn close_games_of(&self, c: &Connection, user_id: i64, text: &str) {
        self.sweep();
        let running: Vec<(String, String)> = self
            .inner()
            .live
            .iter()
            .filter(|l| l.user_id == user_id && !l.game.game_id.is_empty())
            .map(|l| (l.device.clone(), l.game.game_id.clone()))
            .collect();
        for (device, game_id) in running {
            let close = ToPc::Close {
                game_id: Some(Value::String(game_id)),
                text: Some(Value::String(text.into())),
            };
            // A game that stopped meanwhile needs no closing.
            let _ = self.send(c, &device, "LootDen", close);
        }
    }

    /// The PC a game runs on, for parents' buttons on the board.
    pub fn running_on(&self, user_id: i64, game_id: &str) -> Option<String> {
        self.inner()
            .live
            .iter()
            .find(|l| l.user_id == user_id && l.game.game_id == game_id)
            .map(|l| l.device.clone())
    }

    fn busy(&self, device: &str) -> bool {
        self.inner().live.iter().any(|l| l.device == device)
    }

    pub fn pcs(&self, c: &Connection) -> rusqlite::Result<Vec<PcInfo>> {
        self.sweep();
        let rows: Vec<PcRow> = c
            .prepare("SELECT * FROM pcs ORDER BY last_seen DESC")?
            .query_map([], pc_from)?
            .collect::<Result<_, _>>()?;
        let cutoff = now_ms() - PRESENCE_TIMEOUT_SECONDS * 1000;
        let live: Vec<(String, i64, String, String)> = self
            .inner()
            .live
            .iter()
            .map(|l| {
                (
                    l.device.clone(),
                    l.user_id,
                    l.game.title.clone(),
                    l.game.started_at.clone(),
                )
            })
            .collect();
        let mut out = Vec::new();
        for r in rows {
            let last_user = match r.last_user {
                Some(id) => users::by_id(c, id)?.map(|u| u.display_name),
                None => None,
            };
            let mut playing = Vec::new();
            for (device, user_id, title, started_at) in live.iter().filter(|l| l.0 == r.name) {
                let _ = device;
                playing.push(PcPlaying {
                    title: title.clone(),
                    name: users::by_id(c, *user_id)?
                        .map(|u| u.display_name)
                        .unwrap_or_else(|| "Someone".into()),
                    started_at: started_at.clone(),
                });
            }
            out.push(PcInfo {
                online: seen_ms(&r) >= cutoff,
                last_seen_at: r.last_seen.clone(),
                last_user,
                macs: parse_json(&r.macs),
                addresses: parse_json(&r.addresses),
                platform: r.platform.clone(),
                app_version: r.app_version.clone(),
                disks: parse_json(&r.disks),
                sunshine: r.sunshine == 1,
                moonlight: r.moonlight == 1,
                stream_games: parse_json(&r.stream_games),
                playing,
                name: r.name,
            });
        }
        Ok(out)
    }

    /// PCs that stream this game with Sunshine, best first: on and free, then off (it can be
    /// woken), then busy.
    pub fn stream_hosts(
        &self,
        c: &Connection,
        game_id: &str,
        except: Option<&str>,
    ) -> rusqlite::Result<Vec<StreamHost>> {
        let rank = |h: &StreamHost| {
            if h.busy.is_some() {
                3
            } else if h.online {
                0
            } else if h.can_wake {
                1
            } else {
                2
            }
        };
        let mut hosts: Vec<StreamHost> = self
            .pcs(c)?
            .into_iter()
            .filter(|p| p.sunshine && p.stream_games.iter().any(|g| g == game_id) && Some(p.name.as_str()) != except)
            .map(|p| StreamHost {
                busy: p
                    .playing
                    .first()
                    .filter(|_| p.online)
                    .map(|now| format!("{}: {}", now.name, now.title)),
                can_wake: !p.macs.is_empty(),
                online: p.online,
                addresses: p.addresses,
                name: p.name,
            })
            .collect();
        hosts.sort_by_key(|h| rank(h));
        Ok(hosts)
    }

    /// Streaming without picking a PC: a free PC that's on straight away, else one that's off
    /// gets woken (Wake-on-LAN) and the caller waits for it.
    pub fn pick_stream_host(
        &self,
        c: &Connection,
        game_id: &str,
        except: Option<&str>,
    ) -> Result<Option<Value>, AppError> {
        let hosts = self.stream_hosts(c, game_id, except)?;
        if let Some(free) = hosts.iter().find(|h| h.online && h.busy.is_none()) {
            return Ok(Some(json!({ "host": free, "waking": false })));
        }
        if let Some(off) = hosts.iter().find(|h| !h.online && h.can_wake) {
            self.wake_pc(c, &off.name)?;
            return Ok(Some(json!({ "host": off, "waking": true })));
        }
        Ok(hosts.first().map(|h| json!({ "host": h, "waking": false })))
    }

    /// Admin: set the MAC address to wake a PC with, when the app didn't report the right card.
    pub fn set_mac(&self, c: &Connection, name: &str, mac: Option<&Value>) -> Result<PcInfo, AppError> {
        let Some(row) = pc_row(c, name)? else {
            return Err(AppError::BadRequest("No such PC".into()));
        };
        let Some(clean) = clean_mac(&js_string(mac)) else {
            return Err(AppError::BadRequest(
                "That isn't a MAC address (like 1c:69:7a:0b:22:41)".into(),
            ));
        };
        let mut macs = vec![clean.clone()];
        macs.extend(parse_json::<Vec<String>>(&row.macs).into_iter().filter(|m| *m != clean));
        c.execute(
            "UPDATE pcs SET macs = ? WHERE name = ?",
            params![serde_json::to_string(&macs).unwrap_or_default(), name],
        )?;
        Ok(self.pcs(c)?.into_iter().find(|p| p.name == name).expect("just updated"))
    }

    /// Wake-on-LAN: the magic packet for each of the PC's network cards, broadcast on the home network.
    pub fn wake_pc(&self, c: &Connection, name: &str) -> Result<Value, AppError> {
        let Some(row) = pc_row(c, name)? else {
            return Err(AppError::BadRequest("No such PC".into()));
        };
        let macs: Vec<String> = parse_json(&row.macs);
        if macs.is_empty() {
            return Err(AppError::BadRequest(
                "LootDen doesn't know this PC's network card yet. Open the app on it once, or type its MAC address."
                    .into(),
            ));
        }
        let targets = broadcast_addresses(&parse_json::<Vec<String>>(&row.addresses));
        let wake = self.wake.read().expect("wake lock").clone();
        for mac in &macs {
            let Some(packet) = magic_packet(mac) else {
                return Err(AppError::BadRequest("That isn't a MAC address".into()));
            };
            wake(&packet, &targets).map_err(|e| AppError::BadRequest(e.to_string()))?;
        }
        Ok(json!({ "sent": macs.len() }))
    }

    /// LAN copies: another PC that's on, shares games, and has this game at the library's
    /// version (or any version when the library doesn't know one), with a ticket for it.
    pub fn peer_source(
        &self,
        c: &Connection,
        game_id: &str,
        asking_device: &str,
        version: Option<&str>,
        asking_user: Option<i64>,
        hours: i64,
    ) -> rusqlite::Result<Option<PeerSource>> {
        let t = now_ms();
        let cutoff = t - PRESENCE_TIMEOUT_SECONDS * 1000;
        let rows: Vec<PcRow> = c
            .prepare("SELECT * FROM pcs WHERE peer_port IS NOT NULL AND peer_key IS NOT NULL")?
            .query_map([], pc_from)?
            .collect::<Result<_, _>>()?;
        let want = version.map(|v| v.trim().to_lowercase()).filter(|v| !v.is_empty());
        let mut candidates = Vec::new();
        for r in rows {
            if r.name == asking_device || seen_ms(&r) < cutoff || !trusted_sharer(c, &r, asking_user)? {
                continue;
            }
            let copy = parse_json::<Vec<PcCopy>>(&r.copies)
                .into_iter()
                .find(|c| c.game_id == game_id);
            let Some(copy) = copy else { continue };
            if copy.from_exe || want.as_ref().is_some_and(|w| copy.version.trim().to_lowercase() != *w) {
                continue;
            }
            candidates.push((self.busy(&r.name), r, copy));
        }
        // Nobody playing on it first: copying slows a game down.
        candidates.sort_by_key(|(busy, ..)| *busy);
        let Some((_, pick, copy)) = candidates.into_iter().next() else {
            return Ok(None);
        };
        let addresses: Vec<String> = parse_json(&pick.addresses);
        if addresses.is_empty() {
            return Ok(None);
        }
        let payload_json = format!(
            "{{\"g\":{},\"d\":{},\"exp\":{}}}",
            json!(game_id),
            json!(asking_device),
            t.div_euclid(1000) + hours * 3600
        );
        let payload = URL_SAFE_NO_PAD.encode(payload_json);
        let key = decode_base64url(pick.peer_key.as_deref().unwrap_or_default());
        let mut mac = Hmac::<Sha256>::new_from_slice(&key).expect("any key length");
        mac.update(payload.as_bytes());
        let sig = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
        let port = pick.peer_port.unwrap_or_default();
        Ok(Some(PeerSource {
            device: pick.name.clone(),
            urls: addresses.iter().map(|a| format!("http://{a}:{port}")).collect(),
            ticket: format!("{payload}.{sig}"),
            version: Some(copy.version),
        }))
    }
}

/// Node's lenient `Buffer.from(s, "base64url")`: padding and stray characters are ignored.
fn decode_base64url(s: &str) -> Vec<u8> {
    let clean: String = s
        .chars()
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            c => c,
        })
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let usable = clean.len() - clean.len() % 4 + if clean.len() % 4 == 1 { 0 } else { clean.len() % 4 };
    URL_SAFE_NO_PAD.decode(&clean[..usable]).unwrap_or_default()
}

/// `store:<addon>:<externalId>` split into its parts (TS `/^store:([^:]+):(.+)$/`).
fn store_parts(id: &str) -> Option<(&str, &str)> {
    let rest = id.strip_prefix("store:")?;
    let (addon, ext) = rest.split_once(':')?;
    (!addon.is_empty() && !ext.is_empty()).then_some((addon, ext))
}

/// One reported game, cleaned (TS `report`'s flatMap); None when it has no id.
fn running_game(g: &Value, t: i64) -> Option<RunningGame> {
    let game_id = slice_utf16(&js_string(g.get("gameId")), 300);
    if game_id.is_empty() {
        return None;
    }
    let started = parse_ms(&js_string(g.get("startedAt")));
    let title = slice_utf16(js_string(g.get("title")).trim(), 200);
    let source = g
        .get("source")
        .and_then(Value::as_str)
        .filter(|s| SOURCES.contains(s))
        .unwrap_or("lootden");
    Some(RunningGame {
        game_id,
        title: if title.is_empty() { "A game".into() } else { title },
        source: source.into(),
        store: g.get("store").and_then(Value::as_str).map(|s| slice_utf16(s, 40)),
        // Never in the future, never more than a day ago.
        started_at: iso(started.map_or(t, |s| t.min(s.max(t - DAY_MS)))),
    })
}

/// Whether a heartbeat proves it comes from the PC that holds this name. A PC whose app has
/// sent its key back is bound to it: heartbeats for that name without the key are refused, so
/// another account can't pose as the PC to pick up its commands and upload tickets, get its LAN
/// copy key, or point other PCs' LAN copies at a different computer. PCs whose app hasn't sent
/// a key yet (older apps) work as before. An admin who forgets the PC frees the name again.
fn check_pc_key(c: &Connection, device: &str, sent: Option<&Value>) -> Result<bool, AppError> {
    let row = pc_row(c, device)?;
    let have = row.as_ref().and_then(|r| r.peer_key.clone()).unwrap_or_default();
    let given = sent.and_then(Value::as_str).unwrap_or_default();
    let ok = !have.is_empty()
        && !given.is_empty()
        && given.len() == have.len()
        && crate::auth::safe_equal(given.as_bytes(), have.as_bytes());
    if row.is_some_and(|r| r.key_bound != 0) && !ok {
        return Err(AppError::status(
            403,
            format!(
                "Another computer already uses the name {device} in LootDen. If this is that PC after a reinstall, an admin can remove it from the PCs page so it can sign in again."
            ),
        ));
    }
    Ok(ok)
}

/// The key a PC checks LAN copy tickets with; made on its first heartbeat.
fn peer_key(c: &Connection, name: &str) -> rusqlite::Result<Option<String>> {
    let have: Option<Option<String>> = c
        .query_row("SELECT peer_key FROM pcs WHERE name = ?", [name], |r| r.get(0))
        .optional()?;
    if let Some(Some(k)) = &have
        && !k.is_empty()
    {
        return Ok(Some(k.clone()));
    }
    let key = URL_SAFE_NO_PAD.encode(crate::auth::random_bytes::<32>());
    c.execute("UPDATE pcs SET peer_key = ? WHERE name = ?", params![key, name])?;
    Ok(Some(key))
}

/// Whether a PC may hand games to the asking person's PC. The copying PC installs and runs what
/// it gets (there are no per-file hashes to check it against), and any signed-in account can
/// report a PC that "has" a game. So only PCs last signed in by an admin or by the asking person
/// themselves; otherwise the game comes from the server as usual.
fn trusted_sharer(c: &Connection, row: &PcRow, asking: Option<i64>) -> rusqlite::Result<bool> {
    let Some(last) = row.last_user else {
        return Ok(false);
    };
    if asking == Some(last) {
        return Ok(true);
    }
    Ok(users::by_id(c, last)?.is_some_and(|u| u.is_admin()))
}

/// Who signed in to a PC's app last (Send to PC: people may send to their own PCs).
pub fn last_user_of(c: &Connection, device: &str) -> rusqlite::Result<Option<i64>> {
    Ok(pc_row(c, device)?.and_then(|r| r.last_user))
}

/// Admin: forget a PC (an old one, or a renamed one).
pub fn forget_pc(c: &Connection, name: &str) -> rusqlite::Result<bool> {
    Ok(c.execute("DELETE FROM pcs WHERE name = ?", [name])? > 0)
}

/// Each PC's installed LootDen games with their versions, as last reported, and whether it's on now.
pub fn copies_by_pc(c: &Connection) -> rusqlite::Result<Vec<(String, bool, Vec<PcCopy>)>> {
    let cutoff = now_ms() - PRESENCE_TIMEOUT_SECONDS * 1000;
    c.prepare("SELECT name, copies, last_seen FROM pcs")?
        .query_map([], |r| {
            let seen: String = r.get(2)?;
            Ok((
                r.get(0)?,
                parse_ms(&seen).unwrap_or(i64::MIN) >= cutoff,
                parse_json(&r.get::<_, String>(1)?),
            ))
        })?
        .collect()
}

/// Each PC's DLC installed outside LootDen, as last reported, and whether it's on now.
pub fn dlc_by_pc(c: &Connection) -> rusqlite::Result<Vec<(String, bool, Vec<PcDlc>)>> {
    let cutoff = now_ms() - PRESENCE_TIMEOUT_SECONDS * 1000;
    c.prepare("SELECT name, dlc, last_seen FROM pcs")?
        .query_map([], |r| {
            let seen: String = r.get(2)?;
            Ok((
                r.get(0)?,
                parse_ms(&seen).unwrap_or(i64::MIN) >= cutoff,
                parse_json(&r.get::<_, String>(1)?),
            ))
        })?
        .collect()
}

/// A list the app reported, cut to 8 and cleaned, without repeats; None when it sent none.
fn clean_list(x: Option<&Value>, clean: impl Fn(&str) -> Option<String>) -> Option<Vec<String>> {
    let a = x?.as_array()?;
    let mut out: Vec<String> = Vec::new();
    for v in a.iter().take(8) {
        if let Some(s) = clean(&js_string(Some(v))).filter(|s| !s.is_empty())
            && !out.contains(&s)
        {
            out.push(s);
        }
    }
    Some(out)
}

fn to_json<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".into())
}

/// Stores what the app says about its PC; anything it didn't send keeps its old value.
fn save_pc(c: &Connection, name: &str, user_id: i64, pc: Option<&Value>, t: i64) -> rusqlite::Result<()> {
    let before = pc_row(c, name)?;
    let field = |k: &str| pc.and_then(|p| p.get(k));
    let macs = clean_list(field("macs"), clean_mac)
        .unwrap_or_else(|| before.as_ref().map(|b| parse_json(&b.macs)).unwrap_or_default());
    let addresses = clean_list(field("addresses"), |s| is_ipv4(s).then(|| s.to_string()))
        .unwrap_or_else(|| before.as_ref().map(|b| parse_json(&b.addresses)).unwrap_or_default());
    let disks: Vec<PcDisk> = match field("disks").and_then(Value::as_array) {
        Some(a) => a
            .iter()
            .take(12)
            .filter_map(|d| {
                let free = d.get("freeBytes").map_or(Some(f64::NAN), js_number)?;
                let total = d.get("totalBytes").map_or(Some(f64::NAN), js_number)?;
                let path = d.get("path")?.as_str()?;
                (free.is_finite() && total.is_finite() && total > 0.0).then(|| PcDisk {
                    path: slice_utf16(path, 200),
                    free_bytes: js_json_number(free).unwrap_or_else(|| 0.into()),
                    total_bytes: js_json_number(total).unwrap_or_else(|| 0.into()),
                })
            })
            .collect(),
        None => before.as_ref().map(|b| parse_json(&b.disks)).unwrap_or_default(),
    };
    let stream_games: Vec<String> = match field("streamGames").and_then(Value::as_array) {
        Some(a) => {
            let mut out: Vec<String> = Vec::new();
            for v in a.iter().take(2000) {
                let s = slice_utf16(&js_string(Some(v)), 300);
                if !out.contains(&s) {
                    out.push(s);
                }
            }
            out
        }
        None => before.as_ref().map(|b| parse_json(&b.stream_games)).unwrap_or_default(),
    };
    let copies: Vec<PcCopy> = match field("copies").and_then(Value::as_array) {
        Some(a) => a
            .iter()
            .take(2000)
            .filter_map(|v| {
                let game_id = v.get("gameId")?.as_str()?;
                let version = v.get("version")?.as_str()?.trim();
                (!version.is_empty()).then(|| PcCopy {
                    game_id: slice_utf16(game_id, 300),
                    version: slice_utf16(version, 40),
                    from_exe: v.get("fromExe").is_some_and(truthy),
                })
            })
            .collect(),
        None => before.as_ref().map(|b| parse_json(&b.copies)).unwrap_or_default(),
    };
    let text = |k: &str, keep: Option<String>| match field(k) {
        Some(Value::String(s)) => Some(slice_utf16(s, 40)),
        _ => keep,
    };
    let flag = |k: &str, keep: Option<i64>| match field(k) {
        Some(Value::Bool(b)) => i64::from(*b),
        _ => keep.unwrap_or(0),
    };
    c.execute(
        "INSERT INTO pcs (name, macs, addresses, platform, app_version, disks, sunshine, moonlight, stream_games, copies, last_seen, last_user) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(name) DO UPDATE SET macs = excluded.macs, addresses = excluded.addresses, platform = excluded.platform, app_version = excluded.app_version,
           disks = excluded.disks, sunshine = excluded.sunshine, moonlight = excluded.moonlight, stream_games = excluded.stream_games, copies = excluded.copies, last_seen = excluded.last_seen, last_user = excluded.last_user",
        params![
            name,
            to_json(&macs),
            to_json(&addresses),
            text("platform", before.as_ref().and_then(|b| b.platform.clone())),
            text("appVersion", before.as_ref().and_then(|b| b.app_version.clone())),
            to_json(&disks),
            flag("sunshine", before.as_ref().map(|b| b.sunshine)),
            flag("moonlight", before.as_ref().map(|b| b.moonlight)),
            to_json(&stream_games),
            to_json(&copies),
            iso(t),
            user_id,
        ],
    )?;
    if let Some(a) = field("dlc").and_then(Value::as_array) {
        let text = |x: Option<&Value>, n: usize| slice_utf16(js_string(x).trim(), n);
        let dlc: Vec<PcDlc> = a
            .iter()
            .take(500)
            .filter_map(|d| {
                let game_id = d.get("gameId")?.as_str()?;
                let items: Vec<DlcItem> = d
                    .get("items")?
                    .as_array()?
                    .iter()
                    .take(100)
                    .filter_map(|i| {
                        let key = text(i.get("key"), 100);
                        let name = text(i.get("name"), 200);
                        (!key.is_empty() && !name.is_empty()).then_some(DlcItem { key, name })
                    })
                    .collect();
                (!items.is_empty()).then(|| PcDlc {
                    game_id: slice_utf16(game_id, 300),
                    items,
                    shareable: d.get("shareable") == Some(&Value::Bool(true)),
                })
            })
            .collect();
        c.execute("UPDATE pcs SET dlc = ? WHERE name = ?", params![to_json(&dlc), name])?;
    }
    if let Some(p) = pc.and_then(Value::as_object).filter(|p| p.contains_key("peerPort")) {
        let port = js_number(&p["peerPort"]).filter(|n| n.fract() == 0.0 && (1024.0..=65535.0).contains(n));
        c.execute(
            "UPDATE pcs SET peer_port = ? WHERE name = ?",
            params![port.map(|p| p as i64), name],
        )?;
    }
    Ok(())
}

// ---- Routes ---------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/me/presence", post(report))
        .route("/api/family/now-playing", get(now_playing))
        .route("/api/pcs/{device}/message", post(message))
        .route("/api/pcs/{device}/close", post(close))
        .route("/api/family/now-playing/{id}/bonus", post(bonus))
        .route("/api/pcs/{device}/install", post(install))
        .route("/api/games/{id}/peer-source", post(peer_source))
        .route("/api/pcs/targets", get(targets))
        .route("/api/games/{id}/stream-hosts", get(stream_hosts))
        .route("/api/games/{id}/stream-pick", post(stream_pick))
        .route("/api/pcs", get(list_pcs))
        .route("/api/pcs/{device}/wake", post(wake))
        .route("/api/pcs/{device}/mac", put(set_mac))
        .route("/api/pcs/{device}", delete(forget))
}

fn display_name(p: &Principal) -> String {
    p.user
        .as_ref()
        .map_or_else(|| "A grown-up".into(), |u| u.display_name.clone())
}

/// A game the viewer may see, else 404 "No such game".
fn visible_game(
    c: &Connection,
    lib: &Library,
    p: &Principal,
    id: &str,
) -> Result<lootden_shared::GameSummary, AppError> {
    library_game(c, lib, id)?
        .filter(|g| !p.kid_mode || g.kid_safe == Some(true))
        .ok_or_else(|| AppError::NotFound("No such game".into()))
}

/// The desktop app's heartbeat: what runs on this PC; the answer carries parents' messages for it.
async fn report(State(state): State<AppState>, Person(me): Person, Body(body): Body) -> Result<Json<Value>, AppError> {
    let presence = state.presence.clone();
    let out = state.with_db(move |c, _| presence.report(c, me.id, &body)).await?;
    // Home Assistant's "playing" sensors and open pages follow along (debounced there).
    crate::integrations::homeassistant::changed(&state);
    state.tell_pages("playing", false);
    Ok(Json(out))
}

/// Who is playing what right now.
async fn now_playing(State(state): State<AppState>, p: Principal) -> Result<Json<Vec<NowPlaying>>, AppError> {
    let presence = state.presence.clone();
    let viewer = Viewer::of(&p);
    state
        .with_db(move |c, lib| Ok(presence.now_playing(c, lib, viewer)?))
        .await
        .map(Json)
}

/// A parent's message on a PC ("Dinner in 5 minutes!").
async fn message(
    State(state): State<AppState>,
    Admin(p): Admin,
    Path(device): Path<String>,
    Body(body): Body,
) -> Result<Json<PcCommand>, AppError> {
    let presence = state.presence.clone();
    let from = display_name(&p);
    state
        .with_db(move |c, _| presence.send(c, &device, &from, ToPc::Message(body.get("text").cloned())))
        .await
        .map(Json)
}

/// Close a game on a PC, with an optional note. The app warns first, then closes it a minute later.
async fn close(
    State(state): State<AppState>,
    Admin(p): Admin,
    Path(device): Path<String>,
    Body(body): Body,
) -> Result<Json<PcCommand>, AppError> {
    let presence = state.presence.clone();
    let from = display_name(&p);
    let cmd = ToPc::Close {
        game_id: body.get("gameId").cloned(),
        text: body.get("text").cloned(),
    };
    state
        .with_db(move |c, _| presence.send(c, &device, &from, cmd))
        .await
        .map(Json)
}

/// Bonus time from the Now Playing board, with a note on the PC the person plays on.
async fn bonus(
    State(state): State<AppState>,
    Admin(p): Admin,
    Path(id): Path<String>,
    Body(body): Body,
) -> Result<Json<Value>, AppError> {
    let presence = state.presence.clone();
    let from = display_name(&p);
    let minutes = body.get("minutes").cloned();
    state
        .with_db(move |c, lib| {
            let user = family::person(c, &id)?;
            // `Number(undefined)` is NaN: a missing amount is refused like a bad one.
            let granted = family::give_time(c, user.id, Some(minutes.as_ref().unwrap_or(&Value::String("x".into()))))?;
            for np in presence.now_playing(c, lib, Viewer::ADMIN)? {
                if np.user_id == user.id {
                    let text = format!("{from} gave you {} more minutes!", granted.minutes);
                    presence.send(c, &np.device, &from, ToPc::Message(Some(Value::String(text))))?;
                }
            }
            Ok(json!({ "allowance": family::allowance(c, user.id)? }))
        })
        .await
        .map(Json)
}

/// Send to PC: the game downloads and installs on that PC as soon as its app hears about it
/// (within half a minute, or when it next comes on). Admins send to any PC, others to PCs they use.
async fn install(
    State(state): State<AppState>,
    p: Principal,
    Path(device): Path<String>,
    Body(body): Body,
) -> Result<Json<PcCommand>, AppError> {
    let presence = state.presence.clone();
    state
        .with_db(move |c, lib| {
            let mine = match &p.user {
                Some(u) => last_user_of(c, &device)? == Some(u.id),
                None => false,
            };
            if !p.is_admin() && !mine {
                return Err(AppError::status(403, "You can send games to PCs you use"));
            }
            let game = visible_game(c, lib, &p, &js_string(body.get("gameId")))?;
            if game.kind != PackageKind::Game {
                return Err(AppError::BadRequest(
                    "Updates and DLC are applied from the Updates page".into(),
                ));
            }
            // The Android app plays console games in emulators; PC games stream to it instead.
            if game.platform == "pc"
                && presence
                    .pcs(c)?
                    .iter()
                    .find(|pc| pc.name == device)
                    .is_some_and(|pc| pc.platform.as_deref() == Some("android"))
            {
                return Err(AppError::BadRequest(format!(
                    "{device} is an Android handheld: PC games can't run there. Stream it with Moonlight instead."
                )));
            }
            let cmd = ToPc::Install {
                game_id: game.id,
                title: game.title,
            };
            presence.send(c, &device, &display_name(&p), cmd)
        })
        .await
        .map(Json)
}

/// LAN copies: a PC in the house that has this game installed (at the library's version),
/// shares it, and was last signed in by an admin or the asking person, with a ticket for the
/// asking PC. 404 when no PC can, and the app downloads from the server as usual.
async fn peer_source(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
    Body(body): Body,
) -> Result<Json<PeerSource>, AppError> {
    let presence = state.presence.clone();
    state
        .with_db(move |c, lib| {
            let game = visible_game(c, lib, &p, &id)?;
            let device = slice_utf16(js_string(body.get("device")).trim(), 100);
            if device.is_empty() {
                return Err(AppError::BadRequest("device is required".into()));
            }
            let user = p.user.as_ref().map(|u| u.id);
            presence
                .peer_source(c, &game.id, &device, game.version.as_deref(), user, 6)?
                .ok_or_else(|| AppError::NotFound("No PC on the network has this game to share".into()))
        })
        .await
        .map(Json)
}

/// PCs a game can be sent to: every PC for admins, the ones they use for others.
async fn targets(State(state): State<AppState>, p: Principal) -> Result<Json<Vec<Value>>, AppError> {
    let presence = state.presence.clone();
    state
        .with_db(move |c, _| {
            let mut out = Vec::new();
            for pc in presence.pcs(c)? {
                let mine = match &p.user {
                    Some(u) => last_user_of(c, &pc.name)? == Some(u.id),
                    None => false,
                };
                if !p.is_admin() && !mine {
                    continue;
                }
                let free = pc
                    .disks
                    .iter()
                    .filter_map(|d| d.free_bytes.as_f64())
                    .fold(0.0_f64, f64::max);
                out.push(json!({
                    "name": pc.name,
                    "online": pc.online,
                    "lastUser": pc.last_user,
                    "freeBytes": js_json_number(free),
                    "platform": pc.platform,
                }));
            }
            Ok(out)
        })
        .await
        .map(Json)
}

#[derive(Deserialize)]
struct FromQuery {
    from: Option<String>,
}

/// Game streaming: PCs that have this game in Sunshine. `from` leaves the asking PC out.
async fn stream_hosts(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
    Query(q): Query<FromQuery>,
) -> Result<Json<Vec<StreamHost>>, AppError> {
    let presence = state.presence.clone();
    state
        .with_db(move |c, lib| {
            let game = visible_game(c, lib, &p, &id)?;
            Ok(presence.stream_hosts(c, &game.id, q.from.as_deref())?)
        })
        .await
        .map(Json)
}

/// Stream on the best PC for this game, waking one that's off.
async fn stream_pick(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
    Body(body): Body,
) -> Result<Json<Value>, AppError> {
    let presence = state.presence.clone();
    state
        .with_db(move |c, lib| {
            let game = visible_game(c, lib, &p, &id)?;
            let from = body.get("from").and_then(Value::as_str);
            presence
                .pick_stream_host(c, &game.id, from)?
                .ok_or_else(|| AppError::NotFound("No PC streams this game yet".into()))
        })
        .await
        .map(Json)
}

async fn list_pcs(State(state): State<AppState>, _: Admin) -> Result<Json<Vec<PcInfo>>, AppError> {
    let presence = state.presence.clone();
    state.with_db(move |c, _| Ok(presence.pcs(c)?)).await.map(Json)
}

async fn wake(State(state): State<AppState>, _: Admin, Path(device): Path<String>) -> Result<Json<Value>, AppError> {
    let presence = state.presence.clone();
    state.with_db(move |c, _| presence.wake_pc(c, &device)).await.map(Json)
}

async fn set_mac(
    State(state): State<AppState>,
    _: Admin,
    Path(device): Path<String>,
    Body(body): Body,
) -> Result<Json<PcInfo>, AppError> {
    let presence = state.presence.clone();
    state
        .with_db(move |c, _| presence.set_mac(c, &device, body.get("mac")))
        .await
        .map(Json)
}

async fn forget(State(state): State<AppState>, _: Admin, Path(device): Path<String>) -> Result<Json<Value>, AppError> {
    state
        .with_db(move |c, _| {
            if !forget_pc(c, &device)? {
                return Err(AppError::NotFound("No such PC".into()));
            }
            Ok(json!({ "ok": true }))
        })
        .await
        .map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadcasts_on_each_home_network() {
        assert_eq!(
            broadcast_addresses(&["192.168.4.7".into(), "fe80::1".into()]),
            ["255.255.255.255", "192.168.4.255"]
        );
    }

    #[test]
    fn reads_store_ids() {
        assert_eq!(store_parts("store:steam:620"), Some(("steam", "620")));
        assert_eq!(store_parts("store:steam:a:b"), Some(("steam", "a:b")));
        assert_eq!(store_parts("roblox:1"), None);
    }

    #[test]
    fn makes_v4_uuids() {
        let u = random_uuid();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
    }
}
