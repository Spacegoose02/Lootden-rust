//! Publishes LootDen to Home Assistant over MQTT, with discovery so the sensors appear by
//! themselves: one "playing" sensor per person (the game's title, or Nothing), and how many
//! games, PCs online and downloads. Buttons and switches come back the other way (pause a kid's
//! games, give bonus time, wake or stop a PC), and smart plugs report each PC's watts. Port of
//! the TS `integrations/homeassistant.ts`.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::Duration;

use fancy_regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

use super::mqtt::{Incoming, Mqtt, MqttOptions, Will};
use super::power::read_watts;
use crate::metadata::http::BoxFuture;
use crate::presence::{ToPc, Viewer};
use crate::{AppError, AppState};

const KEY: &str = "homeassistant";
const MASK: &str = "********";

/// A PC's smart plug: the MQTT topic it reports power on, and the JSON field with the watts
/// ("" when the message is just the number).
#[derive(Debug, Clone, PartialEq)]
pub struct Plug {
    pub topic: String,
    pub field: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HomeAssistantSettings {
    pub enabled: bool,
    /// mqtt://host:1883
    pub url: String,
    pub username: String,
    pub password: String,
    /// LootDen's topics start with this.
    pub prefix: String,
    /// Home Assistant's discovery prefix (homeassistant unless changed).
    pub discovery: String,
    /// Buttons and switches in Home Assistant.
    pub controls: bool,
    pub power: BTreeMap<String, Plug>,
}

impl HomeAssistantSettings {
    fn to_json(&self) -> Value {
        let power: Map<String, Value> = self
            .power
            .iter()
            .map(|(pc, p)| (pc.clone(), json!({ "topic": p.topic, "field": p.field })))
            .collect();
        json!({
            "enabled": self.enabled,
            "url": self.url,
            "username": self.username,
            "password": self.password,
            "prefix": self.prefix,
            "discovery": self.discovery,
            "controls": self.controls,
            "power": power,
        })
    }
}

/// Who's playing what, and a few household numbers.
#[derive(Debug, Clone, Default)]
pub struct HouseState {
    pub people: Vec<HousePerson>,
    pub games: i64,
    pub pcs_online: i64,
    pub downloads: i64,
    pub pcs: Vec<HousePc>,
}

#[derive(Debug, Clone)]
pub struct HousePerson {
    pub id: i64,
    pub name: String,
    pub kid: bool,
    pub paused: bool,
    pub playing: Option<HousePlaying>,
}

#[derive(Debug, Clone)]
pub struct HousePlaying {
    pub title: String,
    pub device: String,
    pub started_at: String,
    pub remaining_minutes: Option<i64>,
    pub picture: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HousePc {
    pub name: String,
    pub online: bool,
    pub watts: Option<f64>,
    pub kwh_today: Option<f64>,
}

/// Where the state comes from and what Home Assistant's buttons and switches do. The app's
/// own is [`AppHouse`]; tests swap in their own.
pub trait House: Send + Sync {
    fn state<'a>(&'a self, app: &'a AppState) -> BoxFuture<'a, HouseState>;
    fn pause(&self, app: &AppState, user_id: i64, paused: bool);
    fn bonus(&self, app: &AppState, user_id: i64, minutes: i64);
    fn wake(&self, app: &AppState, pc: &str);
    fn stop(&self, app: &AppState, pc: &str);
    fn power(&self, app: &AppState, pc: &str, watts: f64);
}

/// The household as LootDen knows it.
pub struct AppHouse;

impl House for AppHouse {
    fn state<'a>(&'a self, app: &'a AppState) -> BoxFuture<'a, HouseState> {
        Box::pin(async move {
            let presence = app.presence.clone();
            let power = app.power.clone();
            app.with_db(move |c, lib| {
                let now = crate::family::now_ms();
                let playing = presence.now_playing(c, lib, Viewer::ADMIN)?;
                let paused = crate::family::paused(c)?;
                let tz = crate::family::time_zone(c)?;
                let midnight = crate::family::iso(now - crate::family::zoned_parts(now, &tz).seconds * 1000);
                let all_pcs = presence.pcs(c)?;
                let mut pcs = Vec::new();
                for pc in &all_pcs {
                    pcs.push(HousePc {
                        name: pc.name.clone(),
                        online: pc.online,
                        watts: power.watts(&pc.name, now),
                        kwh_today: Some(super::power::kwh_since(c, &pc.name, &midnight)?),
                    });
                }
                let people = crate::users::list(c)?
                    .into_iter()
                    .map(|u| {
                        let p = playing.iter().find(|x| x.user_id == u.id);
                        HousePerson {
                            id: u.id,
                            paused: paused.contains(&u.id),
                            kid: u.kid_mode,
                            name: u.display_name,
                            playing: p.map(|p| HousePlaying {
                                title: p.title.clone(),
                                device: p.device.clone(),
                                started_at: p.started_at.clone(),
                                remaining_minutes: p.remaining_seconds.map(|s| (s as f64 / 60.0).round() as i64),
                                picture: p.cover_url.clone(),
                            }),
                        }
                    })
                    .collect();
                let count = |sql: &str| c.query_row(sql, [], |r| r.get::<_, i64>(0));
                Ok(HouseState {
                    people,
                    games: count("SELECT COUNT(*) AS n FROM games")?,
                    pcs_online: all_pcs.iter().filter(|p| p.online).count() as i64,
                    downloads: count("SELECT COUNT(*) AS n FROM downloads WHERE status = 'downloading'")?,
                    pcs,
                })
            })
            .await
            .unwrap_or_default()
        })
    }

    fn pause(&self, app: &AppState, user_id: i64, paused: bool) {
        let app = app.clone();
        tokio::spawn(async move {
            let _ = app
                .with_db(move |c, _| Ok(crate::family::set_paused(c, user_id, paused)?))
                .await;
            if paused {
                app.close_games_of(user_id, "A grown-up paused games for now.").await;
            }
        });
    }

    fn bonus(&self, app: &AppState, user_id: i64, minutes: i64) {
        let app = app.clone();
        tokio::spawn(async move {
            let _ = app
                .with_db(move |c, _| crate::family::give_time(c, user_id, Some(&json!(minutes))).map(|_| ()))
                .await;
        });
    }

    fn wake(&self, app: &AppState, pc: &str) {
        let (app, pc) = (app.clone(), pc.to_string());
        tokio::spawn(async move {
            let presence = app.presence.clone();
            let _ = app.with_db(move |c, _| presence.wake_pc(c, &pc).map(|_| ())).await;
        });
    }

    fn stop(&self, app: &AppState, pc: &str) {
        let (app, pc) = (app.clone(), pc.to_string());
        tokio::spawn(async move {
            let presence = app.presence.clone();
            let _ = app
                .with_db(move |c, lib| {
                    for np in presence.now_playing(c, lib, Viewer::ADMIN)? {
                        if np.device == pc && !np.game_id.is_empty() {
                            let close = ToPc::Close {
                                game_id: Some(Value::String(np.game_id.clone())),
                                text: Some(Value::String("Time to stop: closed from Home Assistant.".into())),
                            };
                            let _ = presence.send(c, &pc, "Home Assistant", close);
                        }
                    }
                    Ok(())
                })
                .await;
        });
    }

    fn power(&self, app: &AppState, pc: &str, watts: f64) {
        let (app, pc) = (app.clone(), pc.to_string());
        tokio::spawn(async move {
            let power = app.power.clone();
            let _ = app
                .with_db(move |c, _| Ok(power.record(c, &pc, watts, crate::family::now_ms())?))
                .await;
        });
    }
}

pub fn topic_safe(s: &str) -> String {
    static NOT_SAFE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^A-Za-z0-9_-]+").expect("valid pattern"));
    let t = NOT_SAFE.replace_all(s, "_");
    let t = t.trim_matches('_');
    if t.is_empty() { "lootden".into() } else { t.to_string() }
}

fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        other => other.to_string(),
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// Smart plug settings as saved: PCs with a topic, without wildcards.
fn clean_power(raw: &Value) -> BTreeMap<String, Plug> {
    let mut out = BTreeMap::new();
    let Some(o) = raw.as_object() else { return out };
    for (pc, v) in o {
        let text = |k: &str| match &v[k] {
            Value::Null => String::new(),
            other => js_string(other),
        };
        let topic: String = text("topic").trim().chars().take(200).collect();
        if topic.is_empty() || topic.contains(['#', '+']) {
            continue;
        }
        let field: String = text("field").trim().chars().take(60).collect();
        out.insert(pc.chars().take(100).collect(), Plug { topic, field });
    }
    out
}

pub fn settings(c: &Connection) -> rusqlite::Result<HomeAssistantSettings> {
    let raw: Option<String> = c
        .query_row("SELECT value FROM settings WHERE key = ?", [KEY], |r| r.get(0))
        .optional()?;
    let v: Value = raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or(Value::Null);
    let text = |k: &str, d: &str| v[k].as_str().unwrap_or(d).to_string();
    Ok(HomeAssistantSettings {
        enabled: v["enabled"].as_bool().unwrap_or(false),
        url: text("url", ""),
        username: text("username", ""),
        password: text("password", ""),
        prefix: text("prefix", "lootden"),
        discovery: text("discovery", "homeassistant"),
        controls: v["controls"].as_bool().unwrap_or(true),
        power: v["power"]
            .as_object()
            .map(|o| {
                o.iter()
                    .map(|(pc, p)| {
                        (
                            pc.clone(),
                            Plug {
                                topic: p["topic"].as_str().unwrap_or_default().to_string(),
                                field: p["field"].as_str().unwrap_or_default().to_string(),
                            },
                        )
                    })
                    .collect()
            })
            .unwrap_or_default(),
    })
}

fn patched(cur: &HomeAssistantSettings, patch: &Value) -> Result<HomeAssistantSettings, String> {
    let has = |k: &str| patch.get(k).is_some();
    let url = if has("url") {
        js_string(&patch["url"]).trim().to_string()
    } else {
        cur.url.clone()
    };
    static URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^mqtts?://[^/\s]+/?$").expect("valid pattern"));
    if !url.is_empty() && !URL.is_match(&url).unwrap_or(false) {
        return Err("The broker address looks like mqtt://192.168.1.10:1883".into());
    }
    let next = HomeAssistantSettings {
        enabled: if has("enabled") {
            truthy(&patch["enabled"])
        } else {
            cur.enabled
        },
        url,
        username: if has("username") {
            js_string(&patch["username"]).trim().chars().take(100).collect()
        } else {
            cur.username.clone()
        },
        password: if !has("password") || patch["password"] == MASK {
            cur.password.clone()
        } else {
            js_string(&patch["password"]).chars().take(200).collect()
        },
        prefix: if has("prefix") {
            topic_safe(&js_string(&patch["prefix"]))
        } else {
            cur.prefix.clone()
        },
        discovery: if has("discovery") {
            topic_safe(&js_string(&patch["discovery"]))
        } else {
            cur.discovery.clone()
        },
        controls: if has("controls") {
            truthy(&patch["controls"])
        } else {
            cur.controls
        },
        power: if has("power") {
            clean_power(&patch["power"])
        } else {
            cur.power.clone()
        },
    };
    if next.enabled && next.url.is_empty() {
        return Err("Add the MQTT broker's address first".into());
    }
    Ok(next)
}

/// The connection and what's been announced on it.
#[derive(Default)]
pub struct HomeAssistant {
    client: Mutex<Option<Arc<Mqtt>>>,
    last_error: Mutex<Option<String>>,
    announced: Mutex<HashSet<String>>,
    failures: AtomicU32,
    /// Bumped by every restart and stop, so old retries and readers know to give up.
    generation: AtomicU64,
    retrying: AtomicBool,
    debouncing: AtomicBool,
    house: RwLock<Option<Arc<dyn House>>>,
}

impl HomeAssistant {
    /// Swaps where the household comes from (tests).
    pub fn set_house(&self, house: Arc<dyn House>) {
        *self.house.write().expect("house") = Some(house);
    }

    fn house(&self) -> Arc<dyn House> {
        self.house
            .read()
            .expect("house")
            .clone()
            .unwrap_or_else(|| Arc::new(AppHouse))
    }

    fn client(&self) -> Option<Arc<Mqtt>> {
        self.client
            .lock()
            .expect("mqtt client")
            .clone()
            .filter(|c| c.connected())
    }

    pub fn connected(&self) -> bool {
        self.client().is_some()
    }

    pub fn view(&self, s: &HomeAssistantSettings) -> Value {
        let mut v = s.to_json();
        v["password"] = json!(if s.password.is_empty() { "" } else { MASK });
        v["connected"] = json!(self.connected());
        v["error"] = json!(*self.last_error.lock().expect("ha error"));
        v
    }

    fn set_error(&self, e: Option<String>) {
        *self.last_error.lock().expect("ha error") = e;
    }
}

async fn load(app: &AppState) -> Option<HomeAssistantSettings> {
    app.with_db(|c, _| Ok(settings(c)?)).await.ok()
}

pub async fn view(app: &AppState) -> Result<Value, AppError> {
    let s = app.with_db(|c, _| Ok(settings(c)?)).await?;
    Ok(app.home_assistant.view(&s))
}

pub async fn save(app: &AppState, patch: &Value) -> Result<Value, AppError> {
    let patch = patch.clone();
    app.with_db(move |c, _| {
        let next = patched(&settings(c)?, &patch).map_err(AppError::BadRequest)?;
        c.execute(
            "INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![KEY, next.to_json().to_string()],
        )?;
        Ok(())
    })
    .await?;
    restart(app).await;
    view(app).await
}

/// Connects (again) with the saved settings; does nothing when switched off.
pub async fn restart(app: &AppState) {
    stop(app).await;
    let ha = &app.home_assistant;
    ha.failures.store(0, Ordering::SeqCst);
    ha.set_error(None);
    let Some(s) = load(app).await else { return };
    if !s.enabled || s.url.is_empty() {
        return;
    }
    let generation = ha.generation.load(Ordering::SeqCst);
    let _ = connect(app, generation).await;
}

fn connect(app: &AppState, generation: u64) -> BoxFuture<'_, Result<(), String>> {
    Box::pin(async move {
        let ha = &app.home_assistant;
        let s = load(app).await.ok_or("Couldn't read the settings")?;
        let opts = MqttOptions {
            url: s.url.clone(),
            username: Some(s.username.clone()).filter(|u| !u.is_empty()),
            password: Some(s.password.clone()).filter(|p| !p.is_empty()),
            client_id: format!("lootden-{}", topic_safe(&s.prefix)),
            will: Some(Will {
                topic: format!("{}/status", s.prefix),
                payload: "offline".into(),
                retain: true,
            }),
            keep_alive_seconds: Some(60),
        };
        let (client, mut incoming) = match Mqtt::connect(&opts).await {
            Ok(c) => c,
            Err(e) => {
                ha.set_error(Some(e.clone()));
                tracing::warn!("Home Assistant (MQTT) connection failed: {e}");
                reconnect_soon(app, generation).await;
                return Err(e);
            }
        };
        if ha.generation.load(Ordering::SeqCst) != generation {
            client.close();
            return Ok(());
        }
        let client = Arc::new(client);
        *ha.client.lock().expect("mqtt client") = Some(client.clone());
        ha.failures.store(0, Ordering::SeqCst);
        ha.set_error(None);
        ha.announced.lock().expect("announced").clear();
        let _ = client.publish(&format!("{}/status", s.prefix), "online", true);
        let mut filters: Vec<String> = Vec::new();
        if s.controls {
            filters.push(format!("{}/cmd/#", s.prefix));
        }
        filters.extend(s.power.values().map(|p| p.topic.clone()));
        client.subscribe(&filters);
        let reader = app.clone();
        tokio::spawn(async move {
            while let Some(m) = incoming.recv().await {
                if reader.home_assistant.generation.load(Ordering::SeqCst) != generation {
                    return;
                }
                match m {
                    Incoming::Message(topic, payload) => on_message(&reader, &topic, &payload).await,
                    Incoming::Closed => {
                        reconnect_soon(&reader, generation).await;
                        return;
                    }
                }
            }
        });
        publish_all(app).await;
        Ok(())
    })
}

async fn reconnect_soon(app: &AppState, generation: u64) {
    let ha = &app.home_assistant;
    *ha.client.lock().expect("mqtt client") = None;
    if ha.generation.load(Ordering::SeqCst) != generation || load(app).await.is_none_or(|s| !s.enabled) {
        return;
    }
    if ha.retrying.swap(true, Ordering::SeqCst) {
        return;
    }
    let n = ha.failures.fetch_add(1, Ordering::SeqCst).min(10);
    let wait = Duration::from_millis((5_000u64 << n).min(300_000));
    let app = app.clone();
    tokio::spawn(async move {
        tokio::time::sleep(wait).await;
        app.home_assistant.retrying.store(false, Ordering::SeqCst);
        if app.home_assistant.generation.load(Ordering::SeqCst) == generation {
            let _ = connect(&app, generation).await;
        }
    });
}

/// Something changed (a game started or stopped): publish shortly, once.
pub fn changed(app: &AppState) {
    let ha = &app.home_assistant;
    if ha.client().is_none() || ha.debouncing.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        app.home_assistant.debouncing.store(false, Ordering::SeqCst);
        publish_all(&app).await;
    });
}

/// A message from Home Assistant (a button or switch) or from a PC's smart plug.
pub async fn on_message(app: &AppState, topic: &str, payload: &str) {
    let Some(s) = load(app).await else { return };
    let house = app.home_assistant.house();
    for (pc, p) in &s.power {
        if p.topic != topic {
            continue;
        }
        if let Some(w) = read_watts(payload, &p.field) {
            house.power(app, pc, w);
        }
    }
    let cmd = format!("{}/cmd/", s.prefix);
    if !s.controls || !topic.starts_with(&cmd) {
        return;
    }
    let mut parts = topic[cmd.len()..].split('/');
    let (kind, id, what) = (parts.next(), parts.next().unwrap_or_default(), parts.next());
    let st = house.state(app).await;
    match kind {
        Some("kid") => {
            let Some(person) = st.people.iter().find(|p| p.id.to_string() == id && p.kid) else {
                return;
            };
            if what == Some("games") {
                house.pause(app, person.id, payload.trim().eq_ignore_ascii_case("OFF"));
            }
            if what == Some("bonus") {
                house.bonus(app, person.id, 30);
            }
            changed(app);
        }
        Some("pc") => {
            let Some(pc) = st.pcs.iter().find(|p| topic_safe(&p.name) == id) else {
                return;
            };
            if what == Some("wake") {
                house.wake(app, &pc.name);
            }
            if what == Some("stop") {
                house.stop(app, &pc.name);
            }
        }
        _ => {}
    }
}

/// Every sensor's state; also called every few minutes.
pub async fn publish_all(app: &AppState) {
    let ha = &app.home_assistant;
    let Some(c) = ha.client() else { return };
    let Some(s) = load(app).await else { return };
    let st = ha.house().state(app).await;
    let public = app.settings.get().public_url.trim_end_matches('/').to_string();
    let result = (|| -> Result<(), String> {
        let sensor = |id: &str, config: Value, component: &str| -> Result<(), String> {
            let key = format!("{component}/{id}");
            if !ha.announced.lock().expect("announced").insert(key) {
                return Ok(());
            }
            let mut device = json!({ "identifiers": [format!("lootden_{}", s.prefix)], "name": "LootDen", "manufacturer": "LootDen" });
            if !public.is_empty() {
                device["configuration_url"] = json!(app.settings.get().public_url);
            }
            let mut body = json!({
                "unique_id": format!("{}_{id}", s.prefix),
                "object_id": format!("{}_{id}", s.prefix),
                "availability_topic": format!("{}/status", s.prefix),
                "device": device,
            });
            if let (Some(b), Some(add)) = (body.as_object_mut(), config.as_object()) {
                for (k, v) in add {
                    b.insert(k.clone(), v.clone());
                }
            }
            c.publish(
                &format!("{}/{component}/{}/{id}/config", s.discovery, s.prefix),
                &body.to_string(),
                true,
            )
        };
        let p = &s.prefix;
        for person in &st.people {
            let id = format!("player_{}", person.id);
            let topic = format!("{p}/people/{}", person.id);
            sensor(
                &id,
                json!({ "name": format!("{} playing", person.name), "icon": "mdi:controller", "state_topic": format!("{topic}/state"), "json_attributes_topic": format!("{topic}/attributes") }),
                "sensor",
            )?;
            let state = person
                .playing
                .as_ref()
                .map_or("Nothing".to_string(), |g| g.title.chars().take(250).collect());
            c.publish(&format!("{topic}/state"), &state, true)?;
            let pic = person
                .playing
                .as_ref()
                .and_then(|g| g.picture.as_ref())
                .filter(|_| !public.is_empty())
                .map(|pic| format!("{public}{pic}"));
            let g = person.playing.as_ref();
            c.publish(
                &format!("{topic}/attributes"),
                &json!({
                    "playing": g.is_some(),
                    "device": g.map(|g| g.device.clone()),
                    "started_at": g.map(|g| g.started_at.clone()),
                    "minutes_left_today": g.and_then(|g| g.remaining_minutes),
                    "entity_picture": pic,
                })
                .to_string(),
                true,
            )?;
        }
        let nums = [
            ("games", "Games in the library", st.games, "mdi:gamepad-variant"),
            (
                "playing",
                "People playing",
                st.people.iter().filter(|p| p.playing.is_some()).count() as i64,
                "mdi:account-group",
            ),
            ("pcs_online", "PCs online", st.pcs_online, "mdi:desktop-tower-monitor"),
            ("downloads", "Downloads running", st.downloads, "mdi:download"),
        ];
        for (id, name, value, icon) in nums {
            sensor(
                id,
                json!({ "name": name, "icon": icon, "state_topic": format!("{p}/{id}"), "state_class": "measurement" }),
                "sensor",
            )?;
            c.publish(&format!("{p}/{id}"), &value.to_string(), true)?;
        }
        if s.controls {
            for person in st.people.iter().filter(|x| x.kid) {
                let base = format!("{p}/cmd/kid/{}", person.id);
                sensor(
                    &format!("games_allowed_{}", person.id),
                    json!({ "name": format!("{} games allowed", person.name), "icon": "mdi:gamepad-variant-outline", "command_topic": format!("{base}/games"), "state_topic": format!("{p}/people/{}/allowed", person.id) }),
                    "switch",
                )?;
                c.publish(
                    &format!("{p}/people/{}/allowed", person.id),
                    if person.paused { "OFF" } else { "ON" },
                    true,
                )?;
                sensor(
                    &format!("bonus_{}", person.id),
                    json!({ "name": format!("Give {} 30 minutes", person.name), "icon": "mdi:timer-plus-outline", "command_topic": format!("{base}/bonus"), "payload_press": "PRESS" }),
                    "button",
                )?;
            }
            for pc in &st.pcs {
                let slug = topic_safe(&pc.name);
                sensor(
                    &format!("wake_{slug}"),
                    json!({ "name": format!("Wake {}", pc.name), "icon": "mdi:power", "command_topic": format!("{p}/cmd/pc/{slug}/wake"), "payload_press": "PRESS" }),
                    "button",
                )?;
                sensor(
                    &format!("stop_{slug}"),
                    json!({ "name": format!("Close the game on {}", pc.name), "icon": "mdi:stop-circle-outline", "command_topic": format!("{p}/cmd/pc/{slug}/stop"), "payload_press": "PRESS" }),
                    "button",
                )?;
            }
        }
        for pc in &st.pcs {
            if !s.power.contains_key(&pc.name) {
                continue;
            }
            let slug = topic_safe(&pc.name);
            sensor(
                &format!("power_{slug}"),
                json!({ "name": format!("{} power", pc.name), "device_class": "power", "unit_of_measurement": "W", "state_class": "measurement", "state_topic": format!("{p}/pcs/{slug}/power") }),
                "sensor",
            )?;
            sensor(
                &format!("energy_{slug}"),
                json!({ "name": format!("{} energy today", pc.name), "device_class": "energy", "unit_of_measurement": "kWh", "state_class": "total_increasing", "state_topic": format!("{p}/pcs/{slug}/energy") }),
                "sensor",
            )?;
            if let Some(w) = pc.watts {
                c.publish(&format!("{p}/pcs/{slug}/power"), &format!("{}", w.round() as i64), true)?;
            }
            if let Some(k) = pc.kwh_today {
                c.publish(&format!("{p}/pcs/{slug}/energy"), &js_number(k), true)?;
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        ha.set_error(Some(e));
    }
}

/// `String(n)` for a number: no ".0" on whole numbers.
fn js_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// Sends the sensors once and says how it went.
pub async fn test(app: &AppState) -> Result<(), String> {
    if !app.home_assistant.connected() {
        restart(app).await;
    }
    if !app.home_assistant.connected() {
        return Err(app
            .home_assistant
            .last_error
            .lock()
            .expect("ha error")
            .clone()
            .unwrap_or_else(|| "Not connected; switch it on and check the address".into()));
    }
    publish_all(app).await;
    Ok(())
}

pub async fn stop(app: &AppState) {
    let ha = &app.home_assistant;
    ha.generation.fetch_add(1, Ordering::SeqCst);
    ha.debouncing.store(false, Ordering::SeqCst);
    let client = ha.client.lock().expect("mqtt client").take();
    if let Some(c) = client {
        if c.connected()
            && let Some(s) = load(app).await
        {
            let _ = c.publish(&format!("{}/status", s.prefix), "offline", true);
        }
        c.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_topics_safe() {
        assert_eq!(topic_safe("Den PC"), "Den_PC");
        assert_eq!(topic_safe("//"), "lootden");
        assert_eq!(topic_safe("_a b_"), "a_b");
    }

    #[test]
    fn checks_settings() {
        let cur = HomeAssistantSettings {
            enabled: false,
            url: String::new(),
            username: String::new(),
            password: "pw".into(),
            prefix: "lootden".into(),
            discovery: "homeassistant".into(),
            controls: true,
            power: BTreeMap::new(),
        };
        assert!(
            patched(&cur, &json!({ "enabled": true, "url": "http://nope" }))
                .unwrap_err()
                .contains("mqtt://")
        );
        assert!(
            patched(&cur, &json!({ "enabled": true }))
                .unwrap_err()
                .contains("broker's address")
        );
        let next = patched(
            &cur,
            &json!({ "url": "mqtt://10.0.0.2:1883", "password": "********", "power": { "Den PC": { "topic": "plug/+" }, "TV PC": { "topic": " plug/tv ", "field": "power" } } }),
        )
        .unwrap();
        assert_eq!(next.password, "pw");
        assert_eq!(next.power.len(), 1);
        assert_eq!(
            next.power["TV PC"],
            Plug {
                topic: "plug/tv".into(),
                field: "power".into()
            }
        );
    }
}
