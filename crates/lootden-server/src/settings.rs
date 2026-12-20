//! API keys and single sign-on settings an admin can change in the web UI: port of
//! packages/server/src/settings/integrations.ts, routes/settings.ts and the source order
//! helpers of metadata/sources.ts. A value set here wins over the matching environment
//! variable; an empty one falls back to it. Stored as JSON in `settings` under "integrations",
//! the same row the TS server reads.

use std::sync::RwLock;

use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::AppState;
use crate::config::Config;
use crate::http::{Admin, AppError, Body};

const KEY: &str = "integrations";
pub const SECRET: &str = "********";
/// Fields that are never sent back, as `section.field`.
const SECRETS: [(&str, &str); 7] = [
    ("igdb", "clientSecret"),
    ("rawg", "apiKey"),
    ("steamgriddb", "apiKey"),
    ("screenscraper", "devPassword"),
    ("screenscraper", "password"),
    ("thegamesdb", "apiKey"),
    ("oidc", "clientSecret"),
];

// ---- Metadata source order (metadata/sources.ts) -------------------------------------------

/// Every metadata source an admin can turn on and put in order.
pub const METADATA_SOURCES: [&str; 6] = ["igdb", "screenscraper", "launchbox", "thegamesdb", "rawg", "steam"];

/// Out of the box PC games keep the old order (IGDB, RAWG, Steam) and emulated games try the
/// retro databases first. ScreenScraper is off for PC so its daily quota goes to ROMs.
const DEFAULT_PC: [&str; 5] = ["igdb", "rawg", "steam", "launchbox", "thegamesdb"];
const DEFAULT_EMULATED: [&str; 5] = ["screenscraper", "igdb", "launchbox", "thegamesdb", "rawg"];

/// One source in an admin's order: off keeps it configured but skips it when matching.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceEntry {
    pub id: String,
    pub on: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pc,
    Emulated,
}

fn default_entries(kind: Kind) -> Vec<SourceEntry> {
    let order: &[&str] = match kind {
        Kind::Pc => &DEFAULT_PC,
        Kind::Emulated => &DEFAULT_EMULATED,
    };
    order
        .iter()
        .map(|id| SourceEntry {
            id: id.to_string(),
            on: true,
        })
        .chain(
            METADATA_SOURCES
                .iter()
                .filter(|id| !order.contains(id))
                .map(|id| SourceEntry {
                    id: id.to_string(),
                    on: false,
                }),
        )
        .collect()
}

/// Drops unknown and repeated sources and appends any the list is missing (sources added in
/// later versions).
pub fn normalize_entries(list: Option<&Value>, kind: Kind) -> Vec<SourceEntry> {
    let Some(list) = list.and_then(Value::as_array) else {
        return default_entries(kind);
    };
    let mut out: Vec<SourceEntry> = Vec::new();
    for e in list {
        let Some(id) = e.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !METADATA_SOURCES.contains(&id) || out.iter().any(|o| o.id == id) {
            continue;
        }
        out.push(SourceEntry {
            id: id.into(),
            on: e.get("on") != Some(&Value::Bool(false)),
        });
    }
    for d in default_entries(kind) {
        if !out.iter().any(|o| o.id == d.id) {
            out.push(d);
        }
    }
    out
}

/// The ids to try, in order.
pub fn enabled_ids(entries: &[SourceEntry]) -> Vec<String> {
    entries.iter().filter(|e| e.on).map(|e| e.id.clone()).collect()
}

// ---- Stored settings ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationSettings {
    pub public_url: String,
    pub igdb: Igdb,
    pub rawg: ApiKey,
    pub steamgriddb: ApiKey,
    pub screenscraper: ScreenScraper,
    pub thegamesdb: ApiKey,
    pub launchbox: LaunchBox,
    /// Which metadata sources to try first, separately for PC and emulated games.
    pub metadata_order: SourceOrder,
    pub oidc: OidcSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Igdb {
    pub client_id: String,
    pub client_secret: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKey {
    pub api_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenScraper {
    pub dev_id: String,
    pub dev_password: String,
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LaunchBox {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceOrder {
    pub pc: Vec<SourceEntry>,
    pub emulated: Vec<SourceEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OidcSettings {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
    pub name: String,
    pub admin_group: String,
    pub auto_create: bool,
}

impl IntegrationSettings {
    /// The TS `EMPTY`, with LaunchBox as the environment says until an admin flips it.
    fn empty(launchbox_env: bool) -> Self {
        Self {
            public_url: String::new(),
            igdb: Igdb::default(),
            rawg: ApiKey::default(),
            steamgriddb: ApiKey::default(),
            screenscraper: ScreenScraper::default(),
            thegamesdb: ApiKey::default(),
            launchbox: LaunchBox { enabled: launchbox_env },
            metadata_order: SourceOrder {
                pc: default_entries(Kind::Pc),
                emulated: default_entries(Kind::Emulated),
            },
            oidc: OidcSettings {
                issuer: String::new(),
                client_id: String::new(),
                client_secret: String::new(),
                name: String::new(),
                admin_group: String::new(),
                auto_create: true,
            },
        }
    }

    /// Copies the fields `from` has (with the right JSON type) over these, section by
    /// section, as the TS `{ ...current.igdb, ...incoming.igdb }` spreads do.
    fn overlay(&mut self, from: &Value) {
        let mut me = serde_json::to_value(&*self).expect("settings serialize");
        if let Some(url) = from.get("publicUrl").and_then(Value::as_str) {
            me["publicUrl"] = url.into();
        }
        for section in [
            "igdb",
            "rawg",
            "steamgriddb",
            "screenscraper",
            "thegamesdb",
            "oidc",
            "launchbox",
        ] {
            let (Some(src), Some(dst)) = (
                from.get(section).and_then(Value::as_object),
                me.get_mut(section).and_then(Value::as_object_mut),
            ) else {
                continue;
            };
            for (k, v) in src {
                let fits = match dst.get(k) {
                    Some(Value::String(_)) => v.is_string(),
                    Some(Value::Bool(_)) => v.is_boolean(),
                    _ => false,
                };
                if fits {
                    dst.insert(k.clone(), v.clone());
                }
            }
        }
        if let Ok(next) = serde_json::from_value::<IntegrationSettings>(me) {
            let order = from.get("metadataOrder");
            *self = Self {
                metadata_order: SourceOrder {
                    pc: match order.and_then(|o| o.get("pc")) {
                        Some(list) => normalize_entries(Some(list), Kind::Pc),
                        None => next.metadata_order.pc.clone(),
                    },
                    emulated: match order.and_then(|o| o.get("emulated")) {
                        Some(list) => normalize_entries(Some(list), Kind::Emulated),
                        None => next.metadata_order.emulated.clone(),
                    },
                },
                ..next
            };
        }
    }

    fn secret_mut(&mut self, section: &str, field: &str) -> &mut String {
        match (section, field) {
            ("igdb", _) => &mut self.igdb.client_secret,
            ("rawg", _) => &mut self.rawg.api_key,
            ("steamgriddb", _) => &mut self.steamgriddb.api_key,
            ("screenscraper", "devPassword") => &mut self.screenscraper.dev_password,
            ("screenscraper", _) => &mut self.screenscraper.password,
            ("thegamesdb", _) => &mut self.thegamesdb.api_key,
            _ => &mut self.oidc.client_secret,
        }
    }
}

/// What is saved in the database, filled out with defaults.
pub fn stored(conn: &Connection, config: &Config) -> rusqlite::Result<IntegrationSettings> {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE key = ?", [KEY], |r| r.get(0))
        .optional()?;
    let saved: Value = raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or(Value::Null);
    let mut s = IntegrationSettings::empty(config.keys.launchbox);
    s.overlay(&saved);
    // A stored order is normalised again (sources added since it was saved).
    let order = saved.get("metadataOrder");
    s.metadata_order = SourceOrder {
        pc: normalize_entries(order.and_then(|o| o.get("pc")), Kind::Pc),
        emulated: normalize_entries(order.and_then(|o| o.get("emulated")), Kind::Emulated),
    };
    Ok(s)
}

// ---- The live values (UI first, then environment) ------------------------------------------

/// The settings in force: what `apply()` writes into the TS server's live config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effective {
    pub public_url: String,
    pub keys: crate::config::ServiceKeys,
    pub metadata_order_pc: Vec<String>,
    pub metadata_order_emulated: Vec<String>,
    pub oidc: crate::config::Oidc,
}

impl Effective {
    pub fn secure_cookies(&self) -> bool {
        self.public_url.starts_with("https://")
    }

    /// Metadata sources that have what they need (keys, or no key needed).
    fn ready(&self) -> Vec<&'static str> {
        let k = &self.keys;
        let mut out = Vec::new();
        if !k.igdb_client_id.is_empty() && !k.igdb_client_secret.is_empty() {
            out.push("igdb");
        }
        if !k.screenscraper_dev_id.is_empty() && !k.screenscraper_dev_password.is_empty() {
            out.push("screenscraper");
        }
        if k.launchbox {
            out.push("launchbox");
        }
        if !k.thegamesdb_api_key.is_empty() {
            out.push("thegamesdb");
        }
        if !k.rawg_api_key.is_empty() {
            out.push("rawg");
        }
        out.push("steam");
        out
    }
}

pub fn effective(s: &IntegrationSettings, config: &Config) -> Effective {
    let env = &config.keys;
    let pick = |ui: &str, env: &str| {
        let t = ui.trim();
        if t.is_empty() { env.to_string() } else { t.to_string() }
    };
    let ss = &s.screenscraper;
    // The developer pair and the account pair each come from one place, so halves never mix.
    let (dev_id, dev_password) = if !ss.dev_id.trim().is_empty() && !ss.dev_password.is_empty() {
        (ss.dev_id.trim().to_string(), ss.dev_password.clone())
    } else {
        (env.screenscraper_dev_id.clone(), env.screenscraper_dev_password.clone())
    };
    let (username, password) = if !ss.username.trim().is_empty() && !ss.password.is_empty() {
        (ss.username.trim().to_string(), ss.password.clone())
    } else {
        (env.screenscraper_username.clone(), env.screenscraper_password.clone())
    };
    let igdb_ui = !s.igdb.client_id.is_empty() && !s.igdb.client_secret.is_empty();
    let oidc = if !s.oidc.issuer.is_empty() && !s.oidc.client_id.is_empty() {
        crate::config::Oidc {
            issuer: s.oidc.issuer.clone(),
            client_id: s.oidc.client_id.clone(),
            client_secret: s.oidc.client_secret.clone(),
            name: if s.oidc.name.is_empty() {
                config.oidc.name.clone()
            } else {
                s.oidc.name.clone()
            },
            admin_group: s.oidc.admin_group.clone(),
            auto_create: s.oidc.auto_create,
            scopes: config.oidc.scopes.clone(),
        }
    } else {
        config.oidc.clone()
    };
    Effective {
        public_url: pick(&s.public_url, &config.public_url),
        keys: crate::config::ServiceKeys {
            igdb_client_id: if igdb_ui {
                s.igdb.client_id.clone()
            } else {
                env.igdb_client_id.clone()
            },
            igdb_client_secret: if igdb_ui {
                s.igdb.client_secret.clone()
            } else {
                env.igdb_client_secret.clone()
            },
            rawg_api_key: pick(&s.rawg.api_key, &env.rawg_api_key),
            steamgriddb_api_key: pick(&s.steamgriddb.api_key, &env.steamgriddb_api_key),
            screenscraper_dev_id: dev_id,
            screenscraper_dev_password: dev_password,
            screenscraper_username: username,
            screenscraper_password: password,
            thegamesdb_api_key: pick(&s.thegamesdb.api_key, &env.thegamesdb_api_key),
            launchbox: s.launchbox.enabled,
        },
        metadata_order_pc: enabled_ids(&s.metadata_order.pc),
        metadata_order_emulated: enabled_ids(&s.metadata_order.emulated),
        oidc,
    }
}

/// The live settings, shared by every request.
pub struct Live(RwLock<Effective>);

impl Live {
    pub fn load(conn: &Connection, config: &Config) -> rusqlite::Result<Self> {
        Ok(Self(RwLock::new(effective(&stored(conn, config)?, config))))
    }

    pub fn get(&self) -> Effective {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set(&self, e: Effective) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = e;
    }
}

// ---- View and save -----------------------------------------------------------------------------

/// What the UI gets: stored values with secrets masked, plus which fields the environment sets.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationsView {
    pub settings: IntegrationSettings,
    pub from_environment: Vec<&'static str>,
    pub callback_url: Option<String>,
    pub ready: Vec<&'static str>,
}

pub fn view(s: &IntegrationSettings, live: &Effective, config: &Config) -> IntegrationsView {
    let mut s = s.clone();
    for (section, field) in SECRETS {
        let v = s.secret_mut(section, field);
        if !v.is_empty() {
            *v = SECRET.into();
        }
    }
    let k = &config.keys;
    let from_environment = [
        ("publicUrl", !config.public_url.is_empty()),
        ("igdb", !k.igdb_client_id.is_empty()),
        ("rawg", !k.rawg_api_key.is_empty()),
        ("steamgriddb", !k.steamgriddb_api_key.is_empty()),
        ("screenscraper", !k.screenscraper_dev_id.is_empty()),
        ("thegamesdb", !k.thegamesdb_api_key.is_empty()),
        ("launchbox", k.launchbox),
        ("oidc", !config.oidc.issuer.is_empty()),
    ]
    .into_iter()
    .filter_map(|(name, set)| set.then_some(name))
    .collect();
    IntegrationsView {
        settings: s,
        from_environment,
        callback_url: (!live.public_url.is_empty()).then(|| format!("{}/api/auth/oidc/callback", live.public_url)),
        ready: live.ready(),
    }
}

/// `^https?://[^/]+`
fn looks_like_url(s: &str) -> bool {
    let rest = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty() && !r.starts_with('/'))
}

/// Saves what the admin sent; a masked secret keeps its stored value.
pub fn save(conn: &Connection, config: &Config, incoming: &Value) -> Result<IntegrationSettings, AppError> {
    let current = stored(conn, config)?;
    let mut next = current.clone();
    next.overlay(incoming);
    for (section, field) in SECRETS {
        if next.secret_mut(section, field) == SECRET {
            let kept = current.clone().secret_mut(section, field).clone();
            *next.secret_mut(section, field) = kept;
        }
    }
    next.public_url = next.public_url.trim().trim_end_matches('/').to_string();
    next.oidc.issuer = next.oidc.issuer.trim().trim_end_matches('/').to_string();
    if !next.public_url.is_empty() && !looks_like_url(&next.public_url) {
        return Err(AppError::BadRequest(
            "The public address must start with http:// or https://".into(),
        ));
    }
    if !next.oidc.issuer.is_empty() && !looks_like_url(&next.oidc.issuer) {
        return Err(AppError::BadRequest(
            "The OIDC issuer must start with http:// or https://".into(),
        ));
    }
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![KEY, serde_json::to_string(&next).map_err(anyhow::Error::from)?],
    )?;
    Ok(next)
}

// ---- Routes ------------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/settings/integrations",
            get(get_integrations).put(put_integrations),
        )
        .route("/api/settings/integrations/{name}/test", post(test))
}

async fn get_integrations(State(state): State<AppState>, _: Admin) -> Result<Json<IntegrationsView>, AppError> {
    let config = state.config.clone();
    let s = state.with_db(move |c, _| Ok(stored(c, &config)?)).await?;
    Ok(Json(view(&s, &state.settings.get(), &state.config)))
}

async fn put_integrations(
    State(state): State<AppState>,
    _: Admin,
    body: Body,
) -> Result<Json<IntegrationsView>, AppError> {
    let config = state.config.clone();
    let incoming = body.0;
    let s = state.with_db(move |c, _| save(c, &config, &incoming)).await?;
    let live = effective(&s, &state.config);
    state.settings.set(live.clone());
    // New keys: make the metadata sources again.
    state.metadata.configure(&live);
    state.discover.calendar.reset();
    // New issuer or client: discover the provider again.
    state.oidc.reset();
    Ok(Json(view(&s, &live, &state.config)))
}

/// Checks a service's settings: the "enter the key first" checks, then a real request.
async fn test(State(state): State<AppState>, _: Admin, Path(name): Path<String>) -> Result<Json<Value>, AppError> {
    let live = state.settings.get();
    let k = &live.keys;
    let missing = match name.as_str() {
        "oidc" if live.oidc.issuer.is_empty() || live.oidc.client_id.is_empty() => {
            Some("Enter the issuer and client ID first")
        }
        "igdb" if k.igdb_client_id.is_empty() || k.igdb_client_secret.is_empty() => {
            Some("Enter the IGDB client ID and secret first")
        }
        "rawg" if k.rawg_api_key.is_empty() => Some("Enter the RAWG API key first"),
        "steamgriddb" if k.steamgriddb_api_key.is_empty() => Some("Enter the SteamGridDB API key first"),
        "screenscraper" if k.screenscraper_dev_id.is_empty() || k.screenscraper_dev_password.is_empty() => {
            Some("Enter the ScreenScraper developer ID and password first")
        }
        "thegamesdb" if k.thegamesdb_api_key.is_empty() => Some("Enter the TheGamesDB API key first"),
        "launchbox" if !k.launchbox => Some("Turn on the LaunchBox games database first"),
        "oidc" | "igdb" | "rawg" | "steamgriddb" | "screenscraper" | "thegamesdb" | "launchbox" => None,
        _ => return Err(AppError::status(502, format!("Unknown service {name}"))),
    };
    if let Some(m) = missing {
        return Err(AppError::status(502, m));
    }
    if name == "oidc" {
        let found = state
            .oidc
            .test(&live.oidc)
            .await
            .map_err(|e| AppError::status(502, e))?;
        let message = if live.public_url.is_empty() {
            format!("{found}. Set the public address too, or the sign-in button stays hidden")
        } else {
            found
        };
        return Ok(Json(serde_json::json!({ "message": message })));
    }
    let message = state.test_source(&name).await.map_err(|e| AppError::status(502, e))?;
    Ok(Json(serde_json::json!({ "message": message })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn source_order_drops_unknowns_and_appends_missing() {
        let list = json!([{ "id": "thegamesdb", "on": true }, { "id": "launchbox" }, { "id": "nope" }, { "id": "launchbox", "on": false }, { "id": "screenscraper", "on": false }]);
        let got: Vec<String> = normalize_entries(Some(&list), Kind::Emulated)
            .iter()
            .map(|e| format!("{}:{}", e.id, e.on))
            .collect();
        assert_eq!(
            got,
            [
                "thegamesdb:true",
                "launchbox:true",
                "screenscraper:false",
                "igdb:true",
                "rawg:true",
                "steam:false"
            ]
        );
        let pc = normalize_entries(None, Kind::Pc);
        assert_eq!(enabled_ids(&pc), ["igdb", "rawg", "steam", "launchbox", "thegamesdb"]);
        assert!(!pc.iter().find(|e| e.id == "screenscraper").unwrap().on);
    }

    #[test]
    fn urls_need_a_scheme_and_host() {
        assert!(looks_like_url("https://games.example.com"));
        assert!(looks_like_url("http://10.0.0.2:8080"));
        assert!(!looks_like_url("games.example.com"));
        assert!(!looks_like_url("https:///x"));
    }
}
