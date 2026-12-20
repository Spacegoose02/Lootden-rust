//! People's store accounts and the games they own: connect, sync, and the store games list.
//! Port of the TS `AddonRegistry` (addons/registry.ts) past the stored settings in [`super::registry`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use lootden_shared::addons::{AddonAccount, AddonView, StoreGame};
use lootden_shared::collate::locale_compare_base;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::guard::{Guarded, Resolver, system_resolver};
use super::registry::{self, Config};
use super::signin::SteamSignIn;
use super::types::{AddonCtx, LibraryAddon};
use crate::http::uri_component;
use crate::library::{GameQuery, Library};
use crate::mfa::Vault;
use crate::scanner::now;
use crate::{AppError, AppState};

const MASK: &str = "********";

pub type AddonList = Vec<Arc<dyn LibraryAddon>>;
type Pending = Shared<BoxFuture<'static, Result<usize, String>>>;

/// Every library add-on, in the order the profile page lists them.
pub fn all() -> AddonList {
    use super::{consoles, stores};
    vec![
        Arc::new(stores::steam()),
        Arc::new(stores::gog()),
        Arc::new(stores::epic()),
        Arc::new(stores::xbox()),
        Arc::new(consoles::xbox_console()),
        Arc::new(consoles::playstation()),
        Arc::new(consoles::humble()),
        Arc::new(stores::itch()),
        Arc::new(stores::json_list()),
        Arc::new(stores::retro_achievements()),
    ]
}

/// The add-ons in use, syncs in flight and Steam sign-ins in progress.
pub struct Addons {
    list: RwLock<AddonList>,
    resolver: RwLock<Resolver>,
    syncing: Mutex<HashMap<String, Pending>>,
    pub steam_signin: SteamSignIn,
    /// Store game matches by title, one at a time.
    pub matching: super::details::Matching,
}

impl Default for Addons {
    fn default() -> Self {
        Self {
            list: RwLock::new(all()),
            resolver: RwLock::new(system_resolver()),
            syncing: Default::default(),
            steam_signin: Default::default(),
            matching: Default::default(),
        }
    }
}

impl Addons {
    pub fn list(&self) -> AddonList {
        self.list.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Replaces the add-ons (tests use fakes).
    pub fn set_list(&self, list: AddonList) {
        *self.list.write().unwrap_or_else(|e| e.into_inner()) = list;
    }

    /// Replaces the host name lookup the network guard uses (tests).
    pub fn set_resolver(&self, r: Resolver) {
        *self.resolver.write().unwrap_or_else(|e| e.into_inner()) = r;
    }

    fn resolver(&self) -> Resolver {
        self.resolver.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn find(&self, id: &str) -> Result<Arc<dyn LibraryAddon>, String> {
        self.list()
            .into_iter()
            .find(|a| a.info().id == id)
            .ok_or_else(|| "No such add-on".to_string())
    }

    fn names(&self) -> HashMap<String, String> {
        self.list()
            .iter()
            .map(|a| (a.info().id.to_string(), a.info().name.to_string()))
            .collect()
    }
}

/// An error's message, for errors shown to people as they are.
pub fn message(e: AppError) -> String {
    match e {
        AppError::BadRequest(m) | AppError::NotFound(m) | AppError::Status(_, m) => m,
        AppError::Internal(e) => e.to_string(),
    }
}

// ---- Stored accounts -------------------------------------------------------------------------

fn sealed(vault: &Vault, config: &Config) -> String {
    vault.encrypt(&serde_json::to_string(config).unwrap_or_else(|_| "{}".into()))
}

/// Accounts saved before their settings were encrypted get encrypted once.
pub fn encrypt_stored(conn: &Connection, vault: &Vault) -> rusqlite::Result<()> {
    let rows: Vec<(i64, String, String)> = conn
        .prepare("SELECT user_id, addon, config FROM addon_accounts")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (user, addon, config) in rows {
        if !Vault::is_encrypted(&config) {
            conn.execute(
                "UPDATE addon_accounts SET config = ? WHERE user_id = ? AND addon = ?",
                params![vault.encrypt(&config), user, addon],
            )?;
        }
    }
    Ok(())
}

struct AccountRow {
    connected_at: String,
    last_sync_at: Option<String>,
    error: Option<String>,
}

fn account(conn: &Connection, user: i64, id: &str) -> rusqlite::Result<Option<AccountRow>> {
    conn.query_row(
        "SELECT connected_at, last_sync_at, error FROM addon_accounts WHERE user_id = ? AND addon = ?",
        params![user, id],
        |r| {
            Ok(AccountRow {
                connected_at: r.get(0)?,
                last_sync_at: r.get(1)?,
                error: r.get(2)?,
            })
        },
    )
    .optional()
}

fn save_config(conn: &Connection, vault: &Vault, user: i64, id: &str, config: &Config) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO addon_accounts (user_id, addon, config, connected_at) VALUES (?, ?, ?, ?)
         ON CONFLICT(user_id, addon) DO UPDATE SET config = excluded.config, error = NULL",
        params![user, id, sealed(vault, config), now()],
    )?;
    Ok(())
}

/// The keys an admin filled in for everyone, in the add-on's field order.
fn shared_set(conn: &Connection, vault: &Vault, a: &dyn LibraryAddon) -> Vec<String> {
    let shared = registry::shared(conn, vault, a.info().id);
    let mut out: Vec<String> = a
        .info()
        .fields
        .iter()
        .filter(|f| shared.contains_key(&f.key))
        .map(|f| f.key.clone())
        .collect();
    out.extend(shared.keys().filter(|k| !out.contains(k)).cloned().collect::<Vec<_>>());
    out
}

/// The add-ons as this person sees them: secrets masked, one-time codes empty.
pub fn views(conn: &Connection, vault: &Vault, addons: &AddonList, user: i64) -> rusqlite::Result<Vec<AddonView>> {
    let counts: HashMap<String, i64> = conn
        .prepare("SELECT addon, COUNT(*) FROM store_games WHERE user_id = ? GROUP BY addon")?
        .query_map([user], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for a in addons {
        let info = a.info();
        let row = account(conn, user, info.id)?;
        let config = if row.is_some() {
            registry::own_config(conn, vault, user, info.id)?
        } else {
            Config::new()
        };
        let masked: Config = info
            .fields
            .iter()
            .map(|f| {
                let v = config.get(&f.key).cloned().unwrap_or_default();
                let shown = if f.one_time {
                    String::new()
                } else if f.secret && !v.is_empty() {
                    MASK.into()
                } else {
                    v
                };
                (f.key.clone(), shown)
            })
            .collect();
        out.push(AddonView {
            id: info.id.into(),
            name: info.name.into(),
            description: info.description.into(),
            homepage: info.homepage.map(String::from),
            fields: info.fields.clone(),
            enabled: registry::enabled(conn, info.id),
            shared_set: shared_set(conn, vault, a.as_ref()),
            sign_in: info.sign_in.clone(),
            account: row.map(|r| AddonAccount {
                config: masked,
                connected_at: r.connected_at,
                last_sync_at: r.last_sync_at,
                error: r.error,
                games: counts.get(info.id).copied().unwrap_or(0),
            }),
        });
    }
    Ok(out)
}

/// A string value from the request, trimmed; None when it isn't a string.
fn input_text(input: &Map<String, Value>, key: &str) -> Option<String> {
    input.get(key).and_then(Value::as_str).map(|s| s.trim().to_string())
}

/// Admins: switch an add-on off (or back on) for everyone.
pub fn set_enabled(conn: &Connection, addons: &Addons, id: &str, on: bool) -> Result<(), AppError> {
    addons.find(id).map_err(AppError::BadRequest)?;
    let mut all = registry::switches(conn);
    if !all.is_object() {
        all = Value::Object(Map::new());
    }
    let entry = &mut all[id];
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    entry["enabled"] = Value::Bool(on);
    crate::settings_row::save(conn, "addons", &all)?;
    Ok(())
}

/// Admins: values everyone's account uses when their own is empty. The masked value keeps the
/// saved one, empty clears it.
pub fn set_shared(
    conn: &Connection,
    vault: &Vault,
    addons: &Addons,
    id: &str,
    input: &Map<String, Value>,
) -> Result<(), AppError> {
    let a = addons.find(id).map_err(AppError::BadRequest)?;
    let cur = registry::shared(conn, vault, id);
    let mut next = Config::new();
    for f in a.info().fields.iter().filter(|f| f.shared) {
        let value = match input_text(input, &f.key) {
            Some(v) if v != MASK => v,
            _ => cur.get(&f.key).cloned().unwrap_or_default(),
        };
        if !value.is_empty() {
            next.insert(f.key.clone(), value);
        }
    }
    let mut all = registry::switches(conn);
    if !all.is_object() {
        all = Value::Object(Map::new());
    }
    let entry = &mut all[id];
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    let obj = entry.as_object_mut().expect("an object");
    if next.is_empty() {
        obj.remove("shared");
    } else {
        obj.insert("shared".into(), Value::String(sealed(vault, &next)));
    }
    crate::settings_row::save(conn, "addons", &all)?;
    Ok(())
}

pub fn disconnect(conn: &Connection, user: i64, id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM store_games WHERE user_id = ? AND addon = ?",
        params![user, id],
    )?;
    conn.execute(
        "DELETE FROM addon_accounts WHERE user_id = ? AND addon = ?",
        params![user, id],
    )?;
    Ok(())
}

// ---- Connecting and syncing ------------------------------------------------------------------

/// Saves the account's settings (a masked secret keeps the stored one), then syncs it.
pub async fn connect(
    state: &AppState,
    user: i64,
    id: &str,
    input: Map<String, Value>,
    allow_private: bool,
) -> Result<usize, String> {
    let a = state.addons.find(id)?;
    let (id_s, vault) = (id.to_string(), state.vault.clone());
    state
        .with_db(move |c, _| {
            let info = a.info();
            if !registry::enabled(c, &id_s) {
                return Err(AppError::BadRequest(format!(
                    "{} is switched off on this server",
                    info.name
                )));
            }
            let cur = registry::own_config(c, &vault, user, &id_s)?;
            let shared = registry::shared(c, &vault, &id_s);
            // Values the add-on saved itself (tokens) carry over; the fields are replaced.
            let mut config = cur.clone();
            for f in &info.fields {
                let v = input_text(&input, &f.key);
                let keep = match &v {
                    None => true,
                    Some(v) => (f.secret && v == MASK) || (f.one_time && v.is_empty()),
                };
                let value = if keep {
                    cur.get(&f.key).cloned().unwrap_or_default()
                } else {
                    v.unwrap_or_default()
                };
                if f.required && value.is_empty() && !(f.shared && shared.get(&f.key).is_some_and(|s| !s.is_empty())) {
                    return Err(AppError::BadRequest(format!("{} is needed", f.label)));
                }
                config.insert(f.key.clone(), value);
            }
            save_config(c, &vault, user, &id_s, &config)?;
            Ok(())
        })
        .await
        .map_err(message)?;
    sync(state, user, id, allow_private).await
}

/// Saves some of an account's fields without the checks Connect does (a sign-in on the store's
/// site gives one field, the key may come later), then syncs if it can. None when it couldn't.
pub async fn save_fields(
    state: &AppState,
    user: i64,
    id: &str,
    patch: Config,
    allow_private: bool,
) -> Result<Option<usize>, String> {
    let a = state.addons.find(id)?;
    let (id_s, vault) = (id.to_string(), state.vault.clone());
    let ready = state
        .with_db(move |c, _| {
            let info = a.info();
            if !registry::enabled(c, &id_s) {
                return Err(AppError::BadRequest(format!(
                    "{} is switched off on this server",
                    info.name
                )));
            }
            let mut config = registry::own_config(c, &vault, user, &id_s)?;
            config.extend(patch);
            save_config(c, &vault, user, &id_s, &config)?;
            let effective = registry::effective(c, &vault, &id_s, config);
            Ok(info
                .fields
                .iter()
                .all(|f| !f.required || effective.get(&f.key).is_some_and(|v| !v.is_empty())))
        })
        .await
        .map_err(message)?;
    if !ready {
        return Ok(None);
    }
    sync(state, user, id, allow_private).await.map(Some)
}

/// Fetches the account's games and replaces the stored list. Answers how many it owns. A sync
/// already running for the account is joined rather than started again.
pub async fn sync(state: &AppState, user: i64, id: &str, allow_private: bool) -> Result<usize, String> {
    let key = format!("{user}:{id}");
    let job = {
        let mut map = state.addons.syncing.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(key.clone())
            .or_insert_with(|| {
                run_sync(state.clone(), user, id.to_string(), allow_private)
                    .boxed()
                    .shared()
            })
            .clone()
    };
    let out = job.await;
    state
        .addons
        .syncing
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
    out
}

async fn run_sync(state: AppState, user: i64, id: String, allow_private: bool) -> Result<usize, String> {
    let a = state.addons.find(&id)?;
    let name = a.info().name;
    let (id_s, vault) = (id.clone(), state.vault.clone());
    let config = state
        .with_db(move |c, _| {
            if account(c, user, &id_s)?.is_none() {
                return Ok(None);
            }
            let own = registry::own_config(c, &vault, user, &id_s)?;
            let effective = registry::effective(c, &vault, &id_s, own.clone());
            Ok(Some((own, effective)))
        })
        .await
        .map_err(message)?;
    let Some((mut own, effective)) = config else {
        return Err(format!("Connect {name} first"));
    };
    let fetch = Arc::new(Guarded {
        inner: state.metadata.fetch.clone(),
        resolver: state.addons.resolver(),
        allow_private,
    });
    let ctx = AddonCtx::new(effective, fetch);
    let result = a.games(&ctx).await;
    // Saved even when the sync then fails: a sign-in code is used up and a refreshed token
    // replaces the old one.
    let saved = ctx.take_saved();
    let at = now();
    let (id_s, vault) = (id.clone(), state.vault.clone());
    let launch: Vec<Option<String>> = match &result {
        Ok(games) => games
            .iter()
            .map(|g| g.launch_url.clone().or_else(|| a.launch_url(&g.external_id)))
            .collect(),
        Err(_) => Vec::new(),
    };
    state
        .with_db(move |c, _| {
            if !saved.is_empty() {
                for patch in saved {
                    own.extend(patch);
                }
                c.execute(
                    "UPDATE addon_accounts SET config = ? WHERE user_id = ? AND addon = ?",
                    params![sealed(&vault, &own), user, id_s],
                )?;
            }
            let games = match result {
                Ok(g) => g,
                Err(e) => {
                    c.execute(
                        "UPDATE addon_accounts SET error = ?, last_sync_at = ? WHERE user_id = ? AND addon = ?",
                        params![e, at, user, id_s],
                    )?;
                    return Err(AppError::BadRequest(format!("{name}: {e}")));
                }
            };
            let tx = c.unchecked_transaction()?;
            let mut seen = std::collections::HashSet::new();
            for (g, launch) in games.iter().zip(launch) {
                if g.external_id.is_empty() || g.title.is_empty() || !seen.insert(g.external_id.clone()) {
                    continue;
                }
                tx.execute(
                    "INSERT INTO store_games (user_id, addon, external_id, title, cover_url, store_url, launch_url, playtime_seconds, last_played_at, synced_at)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                     ON CONFLICT(user_id, addon, external_id) DO UPDATE SET title = excluded.title, cover_url = excluded.cover_url, store_url = excluded.store_url,
                       launch_url = excluded.launch_url, playtime_seconds = excluded.playtime_seconds, last_played_at = excluded.last_played_at, synced_at = excluded.synced_at",
                    params![
                        user,
                        id_s,
                        g.external_id,
                        g.title,
                        g.cover_url,
                        g.store_url,
                        launch,
                        g.playtime_seconds,
                        g.last_played_at,
                        at
                    ],
                )?;
            }
            // Games the account no longer lists (refunded, removed from the list).
            tx.execute(
                "DELETE FROM store_games WHERE user_id = ? AND addon = ? AND synced_at <> ?",
                params![user, id_s, at],
            )?;
            tx.execute(
                "UPDATE addon_accounts SET error = NULL, last_sync_at = ? WHERE user_id = ? AND addon = ?",
                params![at, user, id_s],
            )?;
            tx.commit()?;
            Ok(seen.len())
        })
        .await
        .map_err(message)
}

/// Every connected account, for the twice-daily sync. Failures are kept on the account.
pub async fn sync_all(state: &AppState) {
    let rows: Vec<(i64, String, String)> = state
        .with_db(|c, _| {
            Ok(
                c.prepare("SELECT a.user_id, a.addon, u.role FROM addon_accounts a JOIN users u ON u.id = a.user_id")?
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<Result<Vec<_>, _>>()?,
            )
        })
        .await
        .unwrap_or_default();
    for (user, addon, role) in rows {
        let id = addon.clone();
        let on = state
            .with_db(move |c, _| Ok(registry::enabled(c, &id)))
            .await
            .unwrap_or(false);
        if state.addons.find(&addon).is_err() || !on {
            continue;
        }
        let _ = sync(state, user, &addon, role == "admin").await;
    }
}

// ---- The games -------------------------------------------------------------------------------

/// Where the server serves a store game's cover (and background), for img tags.
pub fn store_art_path(addon: &str, external_id: &str, kind: &str) -> String {
    format!(
        "/api/store-games/{}/{}/{kind}",
        uri_component(addon),
        uri_component(external_id)
    )
}

/// The art address with the custom value in it, so a browser drops its cached copy when it changes.
pub fn custom_art_url(addon: &str, external_id: &str, value: &str, kind: &str) -> String {
    let hash: String = Sha256::digest(value.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{}?v={}", store_art_path(addon, external_id, kind), &hash[..10])
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Play {
    pub addon: String,
    pub external_id: String,
    pub title: Option<String>,
    pub played_at: String,
}

/// The store games this person started from LootDen, last played first.
pub fn plays(conn: &Connection, user: i64) -> rusqlite::Result<Vec<Play>> {
    conn.prepare(
        "SELECT addon, external_id, title, played_at FROM store_game_plays WHERE user_id = ? ORDER BY played_at DESC",
    )?
    .query_map([user], |r| {
        Ok(Play {
            addon: r.get(0)?,
            external_id: r.get(1)?,
            title: r.get(2)?,
            played_at: r.get(3)?,
        })
    })?
    .collect()
}

/// Notes that this person started a store (or Xbox console) game from LootDen just now.
pub fn record_play(
    conn: &Connection,
    user: i64,
    addon: &str,
    external_id: &str,
    title: Option<&str>,
) -> rusqlite::Result<String> {
    let at = now();
    conn.execute(
        "INSERT INTO store_game_plays (user_id, addon, external_id, title, played_at) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(user_id, addon, external_id) DO UPDATE SET played_at = excluded.played_at, title = COALESCE(excluded.title, store_game_plays.title)",
        params![user, addon, external_id, title, at],
    )?;
    Ok(at)
}

fn match_key(title: &str) -> String {
    crate::titles::title_key(&crate::titles::clean_title(title).0)
}

/// This person's store games, with the LootDen library game of the same title when there is one.
/// `extra` are games that come from the server rather than an account (an admin's Roblox picks).
pub fn games(
    conn: &Connection,
    lib: &Library,
    addons: &Addons,
    user: i64,
    addon: Option<&str>,
    extra: Vec<StoreGame>,
) -> rusqlite::Result<Vec<StoreGame>> {
    let names = addons.names();
    let sql = "SELECT addon, external_id, title, cover_url, store_url, launch_url, playtime_seconds, last_played_at \
               FROM store_games WHERE user_id = ?1 AND (?2 IS NULL OR addon = ?2) ORDER BY title COLLATE NOCASE";
    type Row = (
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<String>,
    );
    let rows: Vec<Row> = conn
        .prepare(sql)?
        .query_map(params![user, addon], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut library: HashMap<String, String> = HashMap::new();
    for g in lib.list(conn, &GameQuery::default())? {
        library.insert(match_key(&g.title), g.id);
    }
    // The person's own titles and covers (store game pages keep them).
    let custom: HashMap<String, (Option<String>, Option<String>)> = conn
        .prepare("SELECT addon, external_id, title, cover FROM store_game_custom WHERE user_id = ?")?
        .query_map([user], |r| {
            Ok((
                format!("{}:{}", r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                (r.get(2)?, r.get(3)?),
            ))
        })?
        .collect::<Result<_, _>>()?;
    // Started from LootDen since the store last said: that's the newer last play.
    let played: HashMap<String, String> = plays(conn, user)?
        .into_iter()
        .map(|p| (format!("{}:{}", p.addon, p.external_id), p.played_at))
        .collect();
    let mut enabled_cache: HashMap<String, bool> = HashMap::new();
    let mut out: Vec<StoreGame> = Vec::new();
    for (a, ext, title, cover, store, launch, playtime, last) in rows {
        let Some(store_name) = names.get(&a) else { continue };
        if !*enabled_cache
            .entry(a.clone())
            .or_insert_with(|| registry::enabled(conn, &a))
        {
            continue;
        }
        let (own_title, own_cover) = custom.get(&format!("{a}:{ext}")).cloned().unwrap_or((None, None));
        let shown = own_title.unwrap_or_else(|| title.clone());
        let library_game_id = library
            .get(&match_key(&shown))
            .or_else(|| library.get(&match_key(&title)))
            .cloned();
        out.push(StoreGame {
            store: store_name.clone(),
            cover_url: match &own_cover {
                Some(c) => Some(custom_art_url(&a, &ext, c, "cover")),
                None => cover,
            },
            art_url: own_cover.is_none().then(|| store_art_path(&a, &ext, "cover")),
            addon: a,
            external_id: ext,
            title: shown,
            store_url: store,
            launch_url: launch,
            playtime_seconds: playtime,
            last_played_at: last,
            library_game_id,
        });
    }
    out.extend(extra.into_iter().filter(|g| addon.is_none_or(|a| g.addon == a)));
    for g in &mut out {
        if let Some(at) = played.get(&format!("{}:{}", g.addon, g.external_id))
            && at.as_str() > g.last_played_at.as_deref().unwrap_or("")
        {
            g.last_played_at = Some(at.clone());
        }
    }
    out.sort_by(|a, b| locale_compare_base(&a.title, &b.title));
    Ok(out)
}

/// One of this person's store games.
pub fn game(
    conn: &Connection,
    lib: &Library,
    addons: &Addons,
    user: i64,
    addon: &str,
    external_id: &str,
    extra: Vec<StoreGame>,
) -> rusqlite::Result<Option<StoreGame>> {
    Ok(games(conn, lib, addons, user, Some(addon), extra)?
        .into_iter()
        .find(|g| g.external_id == external_id))
}
