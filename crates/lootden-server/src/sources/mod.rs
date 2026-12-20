//! Release sources an admin switches on in Settings, Sources: their settings, a rate-limited
//! client each, a store of what they've listed, "a wishlist game showed up in a source"
//! alerts, and the releases they list for Discover. Port of packages/server/src/sources and
//! routes/sources.ts.

pub mod adapters;
pub mod client;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::routing::{get, post, put};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Map, Value, json};

use self::adapters::{ADAPTERS, Adapter, ReleaseDownload, ReleaseInfo, SourceConfig};
use self::client::{ClientOptions, Resolver, SourceClient};
use crate::auth::Principal;
use crate::http::{Admin, Body as JsonBody};
use crate::{AppError, AppState};

const KEY: &str = "sources";
const MASK: &str = "********";

/// When a source last ran, and its error then.
type LastRun = (Option<String>, Option<String>);

/// Clients, last runs and the run in progress.
pub struct Sources {
    clients: Mutex<HashMap<&'static str, (String, Arc<SourceClient>)>>,
    status: Mutex<HashMap<&'static str, LastRun>>,
    running: tokio::sync::Mutex<()>,
    resolve: Resolver,
}

impl Default for Sources {
    fn default() -> Self {
        Self::with_resolver(client::system_resolver())
    }
}

impl Sources {
    /// With a DNS of its own (tests).
    pub fn with_resolver(resolve: Resolver) -> Self {
        Self {
            clients: Default::default(),
            status: Default::default(),
            running: Default::default(),
            resolve,
        }
    }
}

fn adapter(id: &str) -> Result<&'static Adapter, String> {
    ADAPTERS
        .iter()
        .find(|a| a.id == id)
        .ok_or_else(|| "No such source".to_string())
}

fn stored(c: &Connection) -> Map<String, Value> {
    crate::settings_row::load(c, KEY)
        .as_object()
        .cloned()
        .unwrap_or_default()
}

/// A source's settings, with its defaults filled in.
pub fn config(c: &Connection, a: &Adapter) -> SourceConfig {
    let all = stored(c);
    let s = all.get(a.id).cloned().unwrap_or(Value::Null);
    let str_of = |k: &str| s[k].as_str().map(String::from);
    SourceConfig {
        enabled: s["enabled"].as_bool().unwrap_or(false),
        base_url: str_of("baseUrl")
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| a.default_base_url.to_string()),
        api_key: str_of("apiKey").unwrap_or_default(),
        per_minute: s["perMinute"].as_i64().unwrap_or(a.per_minute),
        per_hour: s["perHour"].as_i64().unwrap_or(a.per_hour),
        extra_hosts: s["extraHosts"]
            .as_array()
            .map(|h| h.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default(),
        on_my_network: s["onMyNetwork"].as_bool().unwrap_or(false),
        display_name: if a.nameable {
            str_of("displayName").unwrap_or_default()
        } else {
            String::new()
        },
    }
}

/// What to call a source: the admin's name for it, or the adapter's.
pub fn label(a: &Adapter, c: &SourceConfig) -> String {
    if c.display_name.is_empty() {
        a.name.to_string()
    } else {
        c.display_name.clone()
    }
}

fn clamp_num(v: Option<&Value>, cur: i64, max: i64) -> i64 {
    let n = match v {
        None | Some(Value::Null) => cur as f64,
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(f64::NAN),
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(other) => other.as_f64().unwrap_or(f64::NAN),
    };
    // `Math.round(n) || 1`: NaN and 0 become 1.
    let r = n.round();
    let r = if r.is_nan() || r == 0.0 { 1.0 } else { r };
    (r as i64).clamp(1, max)
}

/// Saves a source's settings; a masked key keeps the stored one.
pub fn save(c: &Connection, id: &str, patch: &Value) -> Result<SourceConfig, String> {
    let a = adapter(id)?;
    let cur = config(c, a);
    let text = |k: &str, cur: &str| patch.get(k).and_then(Value::as_str).unwrap_or(cur).to_string();
    let next = SourceConfig {
        enabled: patch.get("enabled").and_then(Value::as_bool).unwrap_or(cur.enabled),
        base_url: text("baseUrl", &cur.base_url).trim().to_string(),
        api_key: match patch.get("apiKey").and_then(Value::as_str) {
            None | Some(MASK) => cur.api_key.clone(),
            Some(k) => k.trim().to_string(),
        },
        per_minute: clamp_num(patch.get("perMinute"), cur.per_minute, 120),
        per_hour: clamp_num(patch.get("perHour"), cur.per_hour, 5000),
        extra_hosts: match patch.get("extraHosts").and_then(Value::as_array) {
            Some(h) => h
                .iter()
                .filter_map(|x| x.as_str())
                .map(|x| x.trim().to_lowercase())
                .collect(),
            None => cur.extra_hosts.clone(),
        }
        .into_iter()
        .filter(|h| {
            !h.is_empty()
                && h.chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '.' || ch == '-')
        })
        .collect(),
        on_my_network: patch
            .get("onMyNetwork")
            .and_then(Value::as_bool)
            .unwrap_or(cur.on_my_network),
        display_name: if a.nameable {
            let d = match patch.get("displayName") {
                None | Some(Value::Null) => cur.display_name.clone(),
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
            };
            d.trim().chars().take(80).collect()
        } else {
            String::new()
        },
    };
    let lower = next.base_url.to_lowercase();
    let starts = (lower.starts_with("http://") && next.base_url.len() > 7)
        || (lower.starts_with("https://") && next.base_url.len() > 8);
    if !next.base_url.is_empty() && !starts {
        return Err("The address must start with http:// or https://".into());
    }
    if next.enabled && next.base_url.is_empty() {
        return Err(format!("{} needs an address first", label(a, &next)));
    }
    let mut all = stored(c);
    all.insert(id.to_string(), serde_json::to_value(&next).unwrap_or_default());
    crate::settings_row::save(c, KEY, &Value::Object(all)).map_err(|e| e.to_string())?;
    Ok(next)
}

impl Sources {
    fn client(
        &self,
        a: &'static Adapter,
        c: &SourceConfig,
        fetch: crate::metadata::http::SharedFetch,
    ) -> Result<Arc<SourceClient>, String> {
        let host = url::Url::parse(&c.base_url)
            .ok()
            .and_then(|u| u.host_str().map(String::from))
            .ok_or("That address isn't a web address")?;
        let mut hosts = vec![host];
        hosts.extend(c.extra_hosts.iter().cloned());
        let sig = json!([hosts, c.per_minute, c.per_hour, c.on_my_network, c.display_name]).to_string();
        let mut map = self.clients.lock().expect("clients");
        if let Some((s, cl)) = map.get(a.id)
            && *s == sig
        {
            return Ok(cl.clone());
        }
        let cl = Arc::new(SourceClient::new(
            &label(a, c),
            ClientOptions {
                hosts,
                per_minute: c.per_minute as usize,
                per_hour: c.per_hour as usize,
                allow_private: c.on_my_network,
            },
            fetch,
            self.resolve.clone(),
        ));
        map.insert(a.id, (sig, cl.clone()));
        Ok(cl)
    }

    fn used(&self, id: &str) -> usize {
        self.clients
            .lock()
            .expect("clients")
            .get(id)
            .map(|(_, c)| c.used_this_hour())
            .unwrap_or(0)
    }
}

/// A source for Settings: its settings (key masked) and how it's doing.
fn view(state: &AppState, c: &Connection, a: &'static Adapter) -> rusqlite::Result<Value> {
    let cfg = config(c, a);
    let (last, error) = state
        .sources
        .status
        .lock()
        .expect("status")
        .get(a.id)
        .cloned()
        .unwrap_or((None, None));
    let items: i64 = c.query_row("SELECT COUNT(*) FROM source_items WHERE source = ?", [a.id], |r| {
        r.get(0)
    })?;
    let mut shown = serde_json::to_value(&cfg).unwrap_or_default();
    shown["apiKey"] = json!(if cfg.api_key.is_empty() { "" } else { MASK });
    Ok(json!({
        "id": a.id,
        "name": label(a, &cfg),
        "defaultName": a.name,
        "nameable": a.nameable,
        "description": a.description,
        "needsKey": a.needs_key,
        "defaultBaseUrl": a.default_base_url,
        "config": shown,
        "status": { "lastRunAt": last, "error": error, "items": items, "usedThisHour": state.sources.used(a.id) },
    }))
}

fn list(state: &AppState, c: &Connection) -> rusqlite::Result<Vec<Value>> {
    ADAPTERS.iter().map(|a| view(state, c, a)).collect()
}

/// Only magnet and http(s) links, empty entries dropped, at most 20.
pub fn clean_downloads(list: Option<&[ReleaseDownload]>) -> Option<Vec<ReleaseDownload>> {
    let out: Vec<ReleaseDownload> = list
        .unwrap_or_default()
        .iter()
        .map(|d| {
            let mut uris: Vec<String> = Vec::new();
            for u in d.uris.iter().map(|u| u.trim().to_string()) {
                let l = u.to_lowercase();
                if (l.starts_with("magnet:?") || l.starts_with("http://") || l.starts_with("https://"))
                    && !uris.contains(&u)
                {
                    uris.push(u);
                }
            }
            ReleaseDownload {
                title: d.title.as_ref().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()),
                uris,
                size: d.size.as_ref().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()),
            }
        })
        .filter(|d| !d.uris.is_empty())
        .take(20)
        .collect();
    (!out.is_empty()).then_some(out)
}

fn is_torrent(u: &str) -> bool {
    let l = u.to_lowercase();
    l.starts_with("magnet:")
        || ((l.starts_with("http://") || l.starts_with("https://"))
            && !l.contains(char::is_whitespace)
            && (l.ends_with(".torrent") || l.contains(".torrent?")))
}

/// How a release gets fetched: ("direct", url) for the Download Manager, ("torrent", url) for
/// the torrent client. The admin may name a link, but only one the source listed.
pub fn plan_download(
    downloads: Option<&[ReleaseDownload]>,
    uri: Option<&str>,
    torrents: bool,
) -> Result<(&'static str, String), String> {
    let all: Vec<String> = downloads
        .unwrap_or_default()
        .iter()
        .flat_map(|d| d.uris.clone())
        .collect();
    if all.is_empty() {
        return Err("This release has no download links".into());
    }
    let plan = |u: &str| (if is_torrent(u) { "torrent" } else { "direct" }, u.to_string());
    let support = crate::direct::hosts::host_support;
    if let Some(u) = uri.filter(|u| !u.is_empty()) {
        if !all.iter().any(|x| x == u) {
            return Err("That link isn't one this release lists".into());
        }
        let p = plan(u);
        if p.0 == "torrent" && !torrents {
            return Err("Set up a torrent client in Settings first".into());
        }
        if p.0 == "direct" && support(&p.1) == "unsupported" {
            return Err("LootDen can't download from that host on its own".into());
        }
        return Ok(p);
    }
    let web: Vec<&String> = all.iter().filter(|u| !is_torrent(u)).collect();
    if let Some(k) = web.iter().find(|u| support(u) == "known") {
        return Ok(plan(k));
    }
    let torrent = all.iter().find(|u| is_torrent(u));
    if let Some(t) = torrent.filter(|_| torrents) {
        return Ok(plan(t));
    }
    if let Some(g) = web.iter().find(|u| support(u) == "generic") {
        return Ok(plan(g));
    }
    if torrent.is_some() {
        return Err("This release only has torrent links; set up a torrent client in Settings first".into());
    }
    Err("This release's links are all on hosts that need an account or a browser (Gofile, MEGA, ...)".into())
}

fn title_key(t: &str) -> String {
    crate::titles::title_key(&crate::titles::clean_title(t).0)
}

/// Stores what's new (and a known release's current links); keeps the newest 500 per source.
fn store(c: &Connection, a: &Adapter, items: &[ReleaseInfo]) -> rusqlite::Result<Vec<ReleaseInfo>> {
    let mut fresh = Vec::new();
    let now = crate::family::iso(crate::family::now_ms());
    for r in items {
        let id: String = format!("{}|{}", a.id, r.id).chars().take(500).collect();
        let links = clean_downloads(r.downloads.as_deref()).map(|d| json!(d).to_string());
        let exists = c
            .query_row("SELECT 1 FROM source_items WHERE id = ?", [&id], |_| Ok(()))
            .optional()?
            .is_some();
        if exists {
            // Links change (mirrors die, new ones get added), so a release seen before still gets the current ones.
            c.execute("UPDATE source_items SET downloads = ? WHERE id = ?", params![links, id])?;
            continue;
        }
        c.execute(
            "INSERT INTO source_items (id, source, title, date, platform, url, image, summary, details, downloads, seen_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                id,
                a.id,
                r.title.chars().take(300).collect::<String>(),
                r.date,
                r.platform,
                r.url,
                r.image,
                r.summary,
                r.details.as_ref().map(|d| Value::Object(d.clone()).to_string()),
                links,
                now
            ],
        )?;
        fresh.push(r.clone());
    }
    c.execute(
        "DELETE FROM source_items WHERE source = ? AND id NOT IN (SELECT id FROM source_items WHERE source = ? ORDER BY seen_at DESC, rowid DESC LIMIT 500)",
        params![a.id, a.id],
    )?;
    Ok(fresh)
}

impl AppState {
    /// Fetches one source now and stores what's new; answers how many items it listed.
    pub async fn source_refresh(&self, id: &str) -> Result<usize, String> {
        let a = adapter(id)?;
        let c = self
            .with_db(move |db, _| Ok(config(db, a)))
            .await
            .map_err(|e| e.message())?;
        if c.base_url.is_empty() {
            return Err(format!("{} needs an address first", label(a, &c)));
        }
        let run = async {
            let client = self.sources.client(a, &c, self.metadata.fetch.clone())?;
            let mut items = adapters::latest(a.id, &client, &c).await?;
            items.truncate(200);
            let n = items.len();
            let fresh = self
                .with_db(move |db, _| Ok(store(db, a, &items)?))
                .await
                .map_err(|e| e.message())?;
            Ok::<_, String>((n, fresh))
        };
        let now = Some(crate::family::iso(crate::family::now_ms()));
        match run.await {
            Ok((n, fresh)) => {
                self.sources.status.lock().expect("status").insert(a.id, (now, None));
                self.source_alerts(a, &c, &fresh).await;
                Ok(n)
            }
            Err(e) => {
                self.sources
                    .status
                    .lock()
                    .expect("status")
                    .insert(a.id, (now, Some(e.clone())));
                Err(e)
            }
        }
    }

    /// A newly listed release whose title matches a wishlist game you don't own yet.
    async fn source_alerts(&self, a: &Adapter, c: &SourceConfig, fresh: &[ReleaseInfo]) {
        if fresh.is_empty() {
            return;
        }
        let Ok(wishes) = self.with_db(|db, lib| Ok(crate::wishlist::list(db, lib)?)).await else {
            return;
        };
        let wanted: HashMap<String, String> = wishes
            .into_iter()
            .filter(|w| w.library_id.is_none())
            .map(|w| (title_key(&w.title), w.title))
            .collect();
        for r in fresh {
            if let Some(title) = wanted.get(&title_key(&r.title)) {
                let body = [Some(r.title.clone()), r.date.clone()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · ");
                self.notify(
                    "sources",
                    &format!("{title} showed up in {}", label(a, c)),
                    Some(&body),
                    Some("/wishlist"),
                    Default::default(),
                )
                .await;
            }
        }
    }

    /// The scheduled pass over every switched-on source. One failing source doesn't stop the rest.
    pub async fn sources_run(&self) {
        let Ok(_one) = self.sources.running.try_lock() else {
            return;
        };
        for a in ADAPTERS.iter() {
            let on = self
                .with_db(move |db, _| Ok(config(db, a).enabled))
                .await
                .unwrap_or(false);
            if on {
                let _ = self.source_refresh(a.id).await;
            }
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredRelease {
    pub id: String,
    pub source: String,
    pub source_name: String,
    pub title: String,
    pub date: Option<String>,
    pub platform: Option<String>,
    pub url: Option<String>,
    pub image: Option<String>,
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloads: Option<Vec<ReleaseDownload>>,
    pub seen_at: String,
}

fn row(c: &Connection, r: &rusqlite::Row) -> rusqlite::Result<StoredRelease> {
    let source: String = r.get("source")?;
    let source_name = match adapter(&source) {
        Ok(a) => label(a, &config(c, a)),
        Err(_) => source.clone(),
    };
    let parse = |t: Option<String>| {
        t.and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .filter(|v| !v.is_null())
    };
    Ok(StoredRelease {
        id: r.get("id")?,
        source_name,
        source,
        title: r.get("title")?,
        date: r.get("date")?,
        platform: r.get("platform")?,
        url: r.get("url")?,
        image: r.get("image")?,
        summary: r.get("summary")?,
        details: parse(r.get("details")?),
        downloads: parse(r.get("downloads")?).and_then(|v| serde_json::from_value(v).ok()),
        seen_at: r.get("seen_at")?,
    })
}

/// The newest releases across switched-on sources.
pub fn latest(c: &Connection, limit: i64) -> rusqlite::Result<Vec<StoredRelease>> {
    let on: Vec<&str> = ADAPTERS.iter().filter(|a| config(c, a).enabled).map(|a| a.id).collect();
    if on.is_empty() {
        return Ok(Vec::new());
    }
    let marks = vec!["?"; on.len()].join(",");
    let sql = format!(
        "SELECT * FROM source_items WHERE source IN ({marks}) ORDER BY COALESCE(date, substr(seen_at, 1, 10)) DESC, seen_at DESC LIMIT ?"
    );
    let mut args: Vec<rusqlite::types::Value> =
        on.iter().map(|s| rusqlite::types::Value::Text(s.to_string())).collect();
    args.push(rusqlite::types::Value::Integer(limit));
    let mut stmt = c.prepare(&sql)?;
    stmt.query_map(rusqlite::params_from_iter(args), |r| row(c, r))?
        .collect()
}

pub fn item(c: &Connection, id: &str) -> rusqlite::Result<Option<StoredRelease>> {
    c.query_row("SELECT * FROM source_items WHERE id = ?", [id], |r| row(c, r))
        .optional()
}

// ---- Routes -------------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/sources", get(sources_list))
        .route("/api/sources/latest", get(latest_route))
        .route("/api/sources/for", get(for_title))
        .route("/api/sources/download", post(download))
        .route("/api/sources/{id}", put(sources_save))
        .route("/api/sources/{id}/test", post(sources_test))
}

async fn sources_list(State(state): State<AppState>, _: Admin) -> Result<Json<Vec<Value>>, AppError> {
    let st = state.clone();
    Ok(Json(state.with_db(move |c, _| Ok(list(&st, c)?)).await?))
}

async fn sources_save(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    JsonBody(b): JsonBody,
) -> Result<Json<Value>, AppError> {
    let st = state.clone();
    Ok(Json(
        state
            .with_db(move |c, _| {
                save(c, &id, &b).map_err(AppError::BadRequest)?;
                Ok(view(&st, c, adapter(&id).map_err(AppError::BadRequest)?)?)
            })
            .await?,
    ))
}

/// Fetches the source once now.
async fn sources_test(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let n = state.source_refresh(&id).await.map_err(AppError::BadRequest)?;
    let st = state.clone();
    let sources = state.with_db(move |c, _| Ok(list(&st, c)?)).await?;
    Ok(Json(
        json!({ "message": format!("Listed {n} releases"), "sources": sources }),
    ))
}

async fn latest_route(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Vec<StoredRelease>>, AppError> {
    if p.kid_mode {
        return Ok(Json(Vec::new()));
    }
    let n = q
        .get("limit")
        .and_then(|l| l.parse::<f64>().ok())
        .filter(|n| *n != 0.0 && !n.is_nan())
        .unwrap_or(40.0);
    let limit = (n.min(100.0)) as i64;
    Ok(Json(state.with_db(move |c, _| Ok(latest(c, limit)?)).await?))
}

async fn for_title(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Vec<StoredRelease>>, AppError> {
    let title = q.get("title").cloned().unwrap_or_default();
    if p.kid_mode || title.is_empty() {
        return Ok(Json(Vec::new()));
    }
    let k = title_key(&title);
    Ok(Json(
        state
            .with_db(move |c, _| {
                Ok(latest(c, 500)?
                    .into_iter()
                    .filter(|r| title_key(&r.title) == k)
                    .collect())
            })
            .await?,
    ))
}

/// Fetches a listed release with its own links: file-host links go to the Download Manager,
/// magnets and .torrent links to the torrent client. Only links the source listed are used.
async fn download(
    State(state): State<AppState>,
    Admin(p): Admin,
    JsonBody(b): JsonBody,
) -> Result<Json<Value>, AppError> {
    let id = b["id"].as_str().unwrap_or_default().to_string();
    let found = if id.is_empty() {
        None
    } else {
        state.with_db(move |c, _| Ok(item(c, &id)?)).await?
    };
    let Some(release) = found else {
        return Err(AppError::NotFound("No such release".into()));
    };
    let torrents = state.torrent_client_ready().await;
    let (via, url) =
        plan_download(release.downloads.as_deref(), b["uri"].as_str(), torrents).map_err(AppError::BadRequest)?;
    let platform = b["platform"].as_str().map(String::from).or(release.platform.clone());
    let user = p.user.as_ref().map(|u| u.id);
    if via == "torrent" {
        let d = state
            .download_grab(&url, &release.title, "torrent", platform.as_deref(), user)
            .await
            .map_err(AppError::BadRequest)?;
        return Ok(Json(
            json!({ "via": via, "message": format!("Sent {} to the torrent client", release.title), "download": d }),
        ));
    }
    let pkg = state
        .direct_add(&url, Some(&release.title), platform.as_deref(), user)
        .await?;
    Ok(Json(
        json!({ "via": via, "message": format!("Added {} to the Download Manager", release.title), "package": pkg }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dl(uris: &[&str]) -> Vec<ReleaseDownload> {
        vec![ReleaseDownload {
            title: Some("Game".into()),
            uris: uris.iter().map(|s| s.to_string()).collect(),
            size: None,
        }]
    }

    #[test]
    fn picks_a_releases_own_link() {
        let d = clean_downloads(Some(&[
            ReleaseDownload {
                title: Some("Game".into()),
                uris: [
                    "https://gofile.io/d/x",
                    "magnet:?xt=urn:btih:abc",
                    "https://www.mediafire.com/file/k/Game.rar/file",
                    "javascript:alert(1)",
                    " ",
                ]
                .iter()
                .map(|s| s.to_string())
                .collect(),
                size: None,
            },
            ReleaseDownload {
                title: Some("empty".into()),
                uris: vec![],
                size: None,
            },
        ]))
        .unwrap();
        assert_eq!(
            d[0].uris,
            [
                "https://gofile.io/d/x",
                "magnet:?xt=urn:btih:abc",
                "https://www.mediafire.com/file/k/Game.rar/file"
            ]
        );
        assert_eq!(
            plan_download(Some(&d), None, true).unwrap(),
            ("direct", "https://www.mediafire.com/file/k/Game.rar/file".into())
        );
        assert_eq!(
            plan_download(Some(&d), Some("magnet:?xt=urn:btih:abc"), true)
                .unwrap()
                .0,
            "torrent"
        );
        assert!(
            plan_download(Some(&d), Some("https://evil.example/x.rar"), true)
                .unwrap_err()
                .contains("isn't one this release lists")
        );
        assert!(
            plan_download(Some(&d), Some("https://gofile.io/d/x"), true)
                .unwrap_err()
                .contains("can't download from that host")
        );
        let t = dl(&["magnet:?xt=urn:btih:abc", "https://gofile.io/d/x"]);
        assert_eq!(plan_download(Some(&t), None, true).unwrap().0, "torrent");
        assert!(
            plan_download(Some(&t), None, false)
                .unwrap_err()
                .contains("set up a torrent client")
        );
        assert_eq!(
            plan_download(Some(&dl(&["https://cdn.example/Game.zip"])), None, false)
                .unwrap()
                .0,
            "direct"
        );
        assert!(
            plan_download(None, None, true)
                .unwrap_err()
                .contains("no download links")
        );
    }
}
