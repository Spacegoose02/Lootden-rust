//! The household wishlist and the wanted list: port of packages/server/src/news/wishlist.ts,
//! news/wanted.ts, routes/wishlist.ts and the wishlist routes of routes/extras.ts.
//!
//! Sources: one Steam profile's public wishlist, any number of RSS/Atom list feeds, and titles
//! added by hand. The same game from two sources is one entry (matched on the Steam app id,
//! else the title key); removing an entry keeps it from coming back. Monitored entries (the
//! wanted list) are searched through Prowlarr on a schedule until they're in the library.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{delete, post, put},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::alerts::AlertMeta;
use crate::auth::Principal;
use crate::family::{now_ms, parse_ms};
use crate::http::{Admin, AppError, Body};
use crate::library::{GameQuery, Library};
use crate::metadata::http::Req;
use crate::scanner::now;
use crate::titles::{LibraryMatcher, list_title, title_key};
use crate::{AppState, downloads};

const UA: &str = "Mozilla/5.0 (LootDen)";
const STEAM_KEY: &str = "wishlist_steam";
/// Retry a cover lookup that found nothing after this long (new store pages appear).
const COVER_RETRY_MS: i64 = 24 * 3_600_000;
const STEAM_ASSETS: &str = "https://shared.akamai.steamstatic.com/store_item_assets/";

/// Where an entry came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WishSource {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub name: String,
}

impl WishSource {
    pub fn manual(name: &str) -> Self {
        Self {
            kind: "manual".into(),
            id: None,
            name: name.into(),
        }
    }

    fn same(&self, b: &WishSource) -> bool {
        self.kind == b.kind && (self.kind != "feed" || (b.kind == "feed" && self.id == b.id))
    }
}

/// The best release the last search found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundRelease {
    pub title: String,
    pub indexer: String,
    pub size_bytes: f64,
    pub protocol: String,
    pub seeders: Option<f64>,
    pub url: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WishItem {
    pub id: i64,
    pub title: String,
    pub steam_app_id: Option<i64>,
    pub url: Option<String>,
    pub image: Option<String>,
    pub release_date: Option<String>,
    pub date_text: Option<String>,
    pub sources: Vec<WishSource>,
    pub added_at: String,
    pub library_id: Option<String>,
    pub monitored: bool,
    pub searched_at: Option<String>,
    pub found: Option<Value>,
    pub download_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WishFeed {
    pub id: i64,
    pub url: String,
    pub name: String,
    pub checked_at: Option<String>,
    pub error: Option<String>,
    pub item_count: i64,
}

/// What a source says about a game.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WishInput {
    pub title: String,
    pub steam_app_id: Option<i64>,
    pub url: Option<String>,
    pub image: Option<String>,
    pub release_date: Option<String>,
    pub date_text: Option<String>,
}

/// Steam per-entry lookups that found nothing, so they aren't repeated on every sync.
#[derive(Default)]
pub struct WishlistState {
    cover_tried: Mutex<HashMap<i64, i64>>,
    syncing: tokio::sync::Mutex<()>,
    running: tokio::sync::Mutex<()>,
}

fn steam_app_in(s: Option<&str>) -> Option<i64> {
    let s = s?;
    let at = s.find("store.steampowered.com/app/")? + "store.steampowered.com/app/".len();
    let digits: String = s[at..].chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

// ---- Storage --------------------------------------------------------------------------------

pub fn steam(c: &Connection) -> rusqlite::Result<Option<Value>> {
    let row: Option<String> = c
        .query_row("SELECT value FROM settings WHERE key = ?", [STEAM_KEY], |r| r.get(0))
        .optional()?;
    Ok(row
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| !v.is_null()))
}

fn save_steam(c: &Connection, link: Option<&Value>) -> rusqlite::Result<()> {
    match link {
        None => c.execute("DELETE FROM settings WHERE key = ?", [STEAM_KEY])?,
        Some(v) => c.execute(
            "INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![STEAM_KEY, v.to_string()],
        )?,
    };
    Ok(())
}

pub fn feeds(c: &Connection) -> rusqlite::Result<Vec<WishFeed>> {
    let mut stmt =
        c.prepare("SELECT id, url, name, checked_at, error, item_count FROM wishlist_feeds ORDER BY name")?;
    stmt.query_map([], |r| {
        Ok(WishFeed {
            id: r.get(0)?,
            url: r.get(1)?,
            name: r.get(2)?,
            checked_at: r.get(3)?,
            error: r.get(4)?,
            item_count: r.get(5)?,
        })
    })?
    .collect()
}

fn matcher(c: &Connection, lib: &Library) -> rusqlite::Result<LibraryMatcher> {
    Ok(LibraryMatcher::new(&lib.list(c, &GameQuery::default())?))
}

/// Visible entries, newest first, each linked to the library game when there is one.
pub fn list(c: &Connection, lib: &Library) -> rusqlite::Result<Vec<WishItem>> {
    let m = matcher(c, lib)?;
    let mut stmt = c.prepare(
        "SELECT id, title, steam_app_id, url, image, release_date, date_text, sources, added_at, monitored, searched_at, found, download_id FROM wishlist WHERE hidden = 0 ORDER BY added_at DESC, id DESC",
    )?;
    stmt.query_map([], |r| {
        let title: String = r.get(1)?;
        Ok(WishItem {
            id: r.get(0)?,
            library_id: m.find(&title),
            title,
            steam_app_id: r.get(2)?,
            url: r.get(3)?,
            image: r.get(4)?,
            release_date: r.get(5)?,
            date_text: r.get(6)?,
            sources: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
            added_at: r.get(8)?,
            monitored: r.get::<_, i64>(9)? == 1,
            searched_at: r.get(10)?,
            found: r
                .get::<_, Option<String>>(11)?
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .filter(|v| !v.is_null()),
            download_id: r.get(12)?,
        })
    })?
    .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upserted {
    Added,
    Merged,
    Hidden,
}

/// Adds an entry or merges it into the one already there. Hidden means it was removed before.
pub fn upsert(c: &Connection, input: &WishInput, source: &WishSource) -> rusqlite::Result<Upserted> {
    let key = title_key(&input.title);
    if key.is_empty() {
        return Ok(Upserted::Hidden);
    }
    type Existing = (
        i64,
        String,
        Option<i64>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
        i64,
    );
    let read = |r: &rusqlite::Row| -> rusqlite::Result<Existing> {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
            r.get(7)?,
            r.get(8)?,
        ))
    };
    const COLS: &str = "id, title, steam_app_id, url, image, release_date, date_text, sources, hidden";
    let mut existing = None;
    if let Some(app) = input.steam_app_id.filter(|a| *a != 0) {
        existing = c
            .query_row(
                &format!("SELECT {COLS} FROM wishlist WHERE steam_app_id = ?"),
                [app],
                read,
            )
            .optional()?;
    }
    if existing.is_none() {
        existing = c
            .query_row(
                &format!("SELECT {COLS} FROM wishlist WHERE title_key = ?"),
                [&key],
                read,
            )
            .optional()?;
    }
    let Some((id, title, app, url, image, release, date_text, sources, hidden)) = existing else {
        c.execute(
            "INSERT INTO wishlist (title, title_key, steam_app_id, url, image, release_date, date_text, sources, added_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                input.title,
                key,
                input.steam_app_id,
                input.url,
                input.image,
                input.release_date,
                input.date_text,
                serde_json::to_string(&[source]).unwrap_or_default(),
                now()
            ],
        )?;
        return Ok(Upserted::Added);
    };
    let mut list: Vec<WishSource> = serde_json::from_str(&sources).unwrap_or_default();
    // Same source again: keep it once, under its current name (a renamed feed relabels its entries).
    match list.iter().position(|s| s.same(source)) {
        Some(at) => list[at] = source.clone(),
        None => list.push(source.clone()),
    }
    // Steam knows the real name and date best; other sources only fill gaps.
    let steam = source.kind == "steam";
    let pick = |mine: &Option<String>, theirs: &Option<String>| -> Option<String> {
        if steam {
            theirs.clone().or_else(|| mine.clone())
        } else {
            mine.clone().or_else(|| theirs.clone())
        }
    };
    c.execute(
        "UPDATE wishlist SET title = ?, steam_app_id = ?, url = ?, image = ?, release_date = ?, date_text = ?, sources = ? WHERE id = ?",
        params![
            if steam { input.title.clone() } else { title },
            app.or(input.steam_app_id),
            pick(&url, &input.url),
            pick(&image, &input.image),
            if steam { input.release_date.clone() } else { release.or_else(|| input.release_date.clone()) },
            if steam { input.date_text.clone() } else { date_text.or_else(|| input.date_text.clone()) },
            serde_json::to_string(&list).unwrap_or_default(),
            id
        ],
    )?;
    Ok(if hidden != 0 {
        Upserted::Hidden
    } else {
        Upserted::Merged
    })
}

/// Drops one source from entries that no longer have it; entries left with no source go.
fn drop_source(c: &Connection, matches: impl Fn(&WishSource) -> bool, keep: &[i64]) -> rusqlite::Result<()> {
    let mut stmt = c.prepare("SELECT id, sources FROM wishlist")?;
    let rows: Vec<(i64, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, sources) in rows {
        if keep.contains(&id) {
            continue;
        }
        let list: Vec<WishSource> = serde_json::from_str(&sources).unwrap_or_default();
        let left: Vec<&WishSource> = list.iter().filter(|s| !matches(s)).collect();
        if left.len() == list.len() {
            continue;
        }
        if left.is_empty() {
            c.execute("DELETE FROM wishlist WHERE id = ? AND hidden = 0", [id])?;
        } else {
            c.execute(
                "UPDATE wishlist SET sources = ? WHERE id = ?",
                params![serde_json::to_string(&left).unwrap_or_default(), id],
            )?;
        }
    }
    Ok(())
}

pub fn add_manual(c: &Connection, title: &str, url: Option<&str>) -> Result<(), String> {
    let t = title.trim();
    if t.is_empty() {
        return Err("Which game?".into());
    }
    let input = WishInput {
        title: t.into(),
        url: url.map(String::from),
        steam_app_id: steam_app_in(url),
        ..Default::default()
    };
    let db = |e: rusqlite::Error| e.to_string();
    upsert(c, &input, &WishSource::manual("Added by hand")).map_err(db)?;
    // Adding by hand brings back an entry removed earlier.
    c.execute("UPDATE wishlist SET hidden = 0 WHERE title_key = ?", [title_key(t)])
        .map_err(db)?;
    Ok(())
}

/// Brings back an entry removed earlier (an approved request asks for it again); returns its id.
pub fn restore(c: &Connection, lib: &Library, title: &str) -> rusqlite::Result<Option<WishItem>> {
    let key = title_key(title);
    c.execute("UPDATE wishlist SET hidden = 0 WHERE title_key = ?", [&key])?;
    Ok(list(c, lib)?.into_iter().find(|i| title_key(&i.title) == key))
}

pub fn remove(c: &Connection, id: i64) -> rusqlite::Result<()> {
    c.execute("UPDATE wishlist SET hidden = 1 WHERE id = ?", [id])?;
    Ok(())
}

pub fn set_monitored(c: &Connection, id: i64, on: bool) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE wishlist SET monitored = ? WHERE id = ?",
        params![i64::from(on), id],
    )?;
    Ok(())
}

/// The state every wishlist route answers with.
pub fn state_json(c: &Connection, lib: &Library) -> rusqlite::Result<Value> {
    Ok(json!({ "items": list(c, lib)?, "steam": steam(c)?, "feeds": feeds(c)? }))
}

// ---- Feeds ------------------------------------------------------------------------------------

/// Text of an element, as fast-xml-parser gives it (trimmed).
pub(crate) fn text_of(n: Option<roxmltree::Node>) -> String {
    n.map(|n| {
        n.descendants()
            .filter(|d| d.is_text())
            .filter_map(|d| d.text())
            .collect::<String>()
    })
    .unwrap_or_default()
    .trim()
    .to_string()
}

pub(crate) fn child<'a, 'i>(n: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    n.children().find(|c| c.is_element() && qname(c) == name)
}

/// "prefix:local" for namespaced elements, as written in the document.
pub(crate) fn qname(n: &roxmltree::Node) -> String {
    let local = n.tag_name().name();
    match n.tag_name().namespace().and_then(|ns| n.lookup_prefix(ns)) {
        Some(p) if !p.is_empty() => format!("{p}:{local}"),
        _ => local.to_string(),
    }
}

pub(crate) fn img_in_html(html: &str) -> Option<String> {
    static IMG: std::sync::LazyLock<fancy_regex::Regex> =
        std::sync::LazyLock::new(|| fancy_regex::Regex::new(r#"<img[^>]+src="([^"]+)""#).expect("valid"));
    IMG.captures(html).ok().flatten().map(|c| c[1].to_string())
}

/// Items of an RSS 2.0, RSS 1.0 or Atom feed, as wishlist entries.
pub fn parse_list_feed(xml: &str) -> Result<(String, Vec<WishInput>), String> {
    let bad = || "That address isn't an RSS or Atom feed".to_string();
    let doc = roxmltree::Document::parse(xml).map_err(|_| bad())?;
    let root = doc.root_element();
    let root_name = qname(&root);
    if root_name == "rss" || root_name == "rdf:RDF" {
        let channel = child(root, "channel");
        let items: Vec<roxmltree::Node> = if root_name == "rss" {
            channel
                .map(|c| c.children().filter(|i| i.is_element() && qname(i) == "item").collect())
                .unwrap_or_default()
        } else {
            root.children()
                .filter(|i| i.is_element() && qname(i) == "item")
                .collect()
        };
        if channel.is_some() || !items.is_empty() {
            let mut out = Vec::new();
            for i in items {
                let title = list_title(&text_of(child(i, "title")));
                if title.is_empty() {
                    continue;
                }
                let link = text_of(child(i, "link"));
                let url = Some(if link.is_empty() {
                    text_of(child(i, "guid"))
                } else {
                    link
                })
                .filter(|u| !u.is_empty());
                let description = text_of(child(i, "description"));
                let enclosure = child(i, "enclosure");
                let thumb = child(i, "media:thumbnail").or_else(|| child(i, "media:content"));
                let img = match enclosure {
                    Some(e) if e.attribute("type").is_some_and(|t| t.starts_with("image")) => {
                        e.attribute("url").map(String::from)
                    }
                    _ => thumb
                        .and_then(|t| t.attribute("url").map(String::from))
                        .or_else(|| img_in_html(&description)),
                };
                out.push(WishInput {
                    steam_app_id: steam_app_in(url.as_deref()).or_else(|| steam_app_in(Some(&description))),
                    title,
                    url,
                    image: img,
                    ..Default::default()
                });
            }
            return Ok((text_of(channel.and_then(|c| child(c, "title"))), out));
        }
    }
    if root_name == "feed" {
        let mut out = Vec::new();
        for e in root.children().filter(|e| e.is_element() && qname(e) == "entry") {
            let title = list_title(&text_of(child(e, "title")));
            if title.is_empty() {
                continue;
            }
            let links: Vec<roxmltree::Node> = e.children().filter(|l| l.is_element() && qname(l) == "link").collect();
            let url = links
                .iter()
                .find(|l| l.attribute("rel").is_none_or(|r| r.is_empty() || r == "alternate"))
                .or(links.first())
                .and_then(|l| l.attribute("href"))
                .map(String::from);
            let thumb = child(e, "media:group")
                .and_then(|g| child(g, "media:thumbnail"))
                .and_then(|t| t.attribute("url"))
                .map(String::from);
            out.push(WishInput {
                steam_app_id: steam_app_in(url.as_deref()),
                title,
                url,
                image: thumb,
                ..Default::default()
            });
        }
        return Ok((text_of(child(root, "title")), out));
    }
    Err(bad())
}

/// A wishlist title as a store search: "Rooted (2027)" searches for "Rooted".
pub fn cover_query(title: &str) -> String {
    static YEAR: std::sync::LazyLock<fancy_regex::Regex> =
        std::sync::LazyLock::new(|| fancy_regex::Regex::new(r"\s*\((?:19|20)\d{2}\)\s*$").expect("valid"));
    YEAR.replace(title, "").trim().to_string()
}

/// A store item's cover: the tall library capsule when it has one, else the header.
pub fn steam_art(item: Option<&Value>) -> Option<String> {
    let a = &item?["assets"];
    let file = ["library_capsule", "library_capsule_2x", "header", "main_capsule"]
        .iter()
        .find_map(|k| a[*k].as_str().filter(|s| !s.is_empty()))?;
    let format = a["asset_url_format"].as_str().filter(|s| !s.is_empty())?;
    Some(format!("{STEAM_ASSETS}{}", format.replacen("${FILENAME}", file, 1)))
}

fn steam_cover(app: i64) -> String {
    format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{app}/library_600x900.jpg")
}

fn day_of_unix(secs: i64) -> String {
    lootden_shared::organize::iso_day(secs * 1000)
}

/// A Steam store item's release: an exact day when the store has one, else its wording.
fn steam_dates(d: Option<&Value>) -> (Option<String>, Option<String>) {
    let release = d.map(|d| &d["release"]).filter(|r| r.is_object());
    let Some(r) = release else { return (None, None) };
    let custom = r["custom_release_date_message"].as_str().filter(|s| !s.is_empty());
    let date = match r["steam_release_date"].as_i64() {
        Some(t) if t != 0 && custom.is_none() => Some(day_of_unix(t)),
        _ => None,
    };
    let text = (r["is_coming_soon"].as_bool() == Some(true)).then(|| {
        r["custom_release_date_message"]
            .as_str()
            .or(r["coming_soon_display"].as_str())
            .unwrap_or("Coming soon")
            .to_string()
    });
    (date, text)
}

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn host_of(url: &str) -> String {
    url.split("://")
        .nth(1)
        .unwrap_or(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default()
        .to_string()
}

impl AppState {
    async fn fetch_text(&self, url: &str) -> Result<String, String> {
        let req = Req::get(url)
            .header("User-Agent", UA)
            .header(
                "Accept",
                "application/rss+xml, application/atom+xml, application/xml, text/xml, */*",
            )
            .timeout(Duration::from_secs(20));
        let res = self.metadata.fetch.fetch(req).await?;
        if !res.ok() {
            return Err(format!("{} answered {}", host_of(url), res.status));
        }
        Ok(String::from_utf8_lossy(&res.body).into_owned())
    }

    async fn fetch_json(&self, url: &str, timeout: Option<Duration>) -> Result<Option<Value>, String> {
        let mut req = Req::get(url).header("User-Agent", UA);
        if let Some(t) = timeout {
            req = req.timeout(t);
        }
        let res = self.metadata.fetch.fetch(req).await?;
        if !res.ok() {
            return Ok(None);
        }
        serde_json::from_slice(&res.body).map(Some).map_err(|e| e.to_string())
    }

    /// A Steam profile link, vanity name or 17-digit id, as the 64-bit id.
    pub async fn resolve_steam_id(&self, input: &str) -> Result<String, String> {
        let r = input.trim().trim_end_matches('/');
        static DIRECT: std::sync::LazyLock<fancy_regex::Regex> =
            std::sync::LazyLock::new(|| fancy_regex::Regex::new(r"(?:profiles/)?(7656\d{13})$").expect("valid"));
        static VANITY: std::sync::LazyLock<fancy_regex::Regex> =
            std::sync::LazyLock::new(|| fancy_regex::Regex::new(r"steamcommunity\.com/id/([^/?#]+)").expect("valid"));
        static NAME: std::sync::LazyLock<fancy_regex::Regex> =
            std::sync::LazyLock::new(|| fancy_regex::Regex::new(r"^[\w-]{2,32}$").expect("valid"));
        if let Ok(Some(m)) = DIRECT.captures(r) {
            return Ok(m[1].to_string());
        }
        let vanity = match VANITY.captures(r) {
            Ok(Some(m)) => Some(m[1].to_string()),
            _ => NAME.is_match(r).unwrap_or(false).then(|| r.to_string()),
        };
        let Some(vanity) = vanity else {
            return Err("Paste your Steam profile link, custom URL name or 17-digit Steam ID".into());
        };
        let res = self
            .metadata
            .fetch
            .fetch(
                Req::get(format!("https://steamcommunity.com/id/{}/?xml=1", encode(&vanity))).header("User-Agent", UA),
            )
            .await?;
        if !res.ok() {
            return Err(format!("Steam answered {}", res.status));
        }
        let body = String::from_utf8_lossy(&res.body);
        let id = body
            .split("<steamID64>")
            .nth(1)
            .and_then(|s| s.split("</steamID64>").next())
            .filter(|s| s.len() == 17 && s.bytes().all(|b| b.is_ascii_digit()));
        id.map(String::from)
            .ok_or_else(|| format!("No Steam profile called \"{vanity}\""))
    }

    /// Names and release dates for Steam apps, 100 at a time.
    async fn store_items(&self, ids: &[i64]) -> HashMap<i64, Value> {
        let mut out = HashMap::new();
        for chunk in ids.chunks(100) {
            let input = json!({
                "ids": chunk.iter().map(|a| json!({ "appid": a })).collect::<Vec<_>>(),
                "context": { "language": "english", "country_code": "US" },
                "data_request": { "include_release": true, "include_assets": true },
            });
            let url = format!(
                "https://api.steampowered.com/IStoreBrowseService/GetItems/v1/?input_json={}",
                encode(&input.to_string())
            );
            // Names fall back to "Steam app 123" and fill in on the next sync.
            let Ok(Some(v)) = self.fetch_json(&url, None).await else {
                continue;
            };
            for it in v["response"]["store_items"].as_array().into_iter().flatten() {
                let id = it["appid"].as_i64().or_else(|| it["id"].as_i64());
                let has = it["name"].as_str().is_some_and(|n| !n.is_empty()) || it["assets"].is_object();
                if let Some(id) = id.filter(|i| *i != 0)
                    && has
                {
                    out.insert(id, it.clone());
                }
            }
        }
        out
    }

    /// Mirrors the linked profile's public Steam wishlist.
    pub async fn sync_steam(&self) -> Result<usize, String> {
        let db = |e: AppError| format!("{e:?}");
        let Some(link) = self.with_db(|c, _| Ok(steam(c)?)).await.map_err(db)? else {
            return Ok(0);
        };
        let Some(steam_id) = link["steamId"].as_str().filter(|s| !s.is_empty()).map(String::from) else {
            return Ok(0);
        };
        let result: Result<usize, String> = async {
            let res = self
                .metadata
                .fetch
                .fetch(
                    Req::get(format!(
                        "https://api.steampowered.com/IWishlistService/GetWishlist/v1/?steamid={steam_id}"
                    ))
                    .header("User-Agent", UA),
                )
                .await?;
            if !res.ok() {
                return Err(format!("Steam answered {}", res.status));
            }
            let v: Value = serde_json::from_slice(&res.body).map_err(|e| e.to_string())?;
            let app_ids: Vec<i64> = v["response"]["items"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|i| i["appid"].as_i64())
                .collect();
            // A private wishlist looks the same as an empty one.
            if app_ids.is_empty() && link["count"].as_i64().unwrap_or(0) == 0 {
                return Err(
                    "The wishlist is empty or private; set Game details to Public in Steam's privacy settings".into(),
                );
            }
            let details = self.store_items(&app_ids).await;
            let ids = app_ids.clone();
            self.with_db(move |c, _| {
                let mut keep = Vec::new();
                for app in &ids {
                    let d = details.get(app);
                    let (release_date, date_text) = steam_dates(d);
                    let input = WishInput {
                        title: d
                            .and_then(|d| d["name"].as_str())
                            .map(String::from)
                            .unwrap_or_else(|| format!("Steam app {app}")),
                        steam_app_id: Some(*app),
                        url: Some(format!("https://store.steampowered.com/app/{app}/")),
                        image: Some(steam_art(d).unwrap_or_else(|| steam_cover(*app))),
                        release_date,
                        date_text,
                    };
                    let src = WishSource {
                        kind: "steam".into(),
                        id: None,
                        name: "Steam wishlist".into(),
                    };
                    upsert(c, &input, &src)?;
                    if let Some(id) = c
                        .query_row("SELECT id FROM wishlist WHERE steam_app_id = ?", [app], |r| {
                            r.get::<_, i64>(0)
                        })
                        .optional()?
                    {
                        keep.push(id);
                    }
                }
                // Games taken off the Steam wishlist leave here too (unless another source still has them).
                drop_source(c, |s| s.kind == "steam", &keep)?;
                Ok(())
            })
            .await
            .map_err(db)?;
            Ok(app_ids.len())
        }
        .await;
        let mut next = link.clone();
        next["syncedAt"] = json!(now());
        match &result {
            Ok(n) => {
                next["error"] = Value::Null;
                next["count"] = json!(n);
            }
            Err(e) => next["error"] = json!(e),
        }
        self.with_db(move |c, _| Ok(save_steam(c, Some(&next))?))
            .await
            .map_err(db)?;
        result
    }

    pub async fn link_steam(&self, profile: &str, auto_sync: Option<bool>) -> Result<(), String> {
        let db = |e: AppError| format!("{e:?}");
        if profile.trim().is_empty() {
            return self
                .with_db(|c, _| {
                    save_steam(c, None)?;
                    drop_source(c, |s| s.kind == "steam", &[])?;
                    Ok(())
                })
                .await
                .map_err(db);
        }
        let steam_id = self.resolve_steam_id(profile).await?;
        let profile = profile.trim().to_string();
        self.with_db(move |c, _| {
            let old = steam(c)?.and_then(|s| s["autoSync"].as_bool());
            let link = json!({
                "steamId": steam_id, "profile": profile, "syncedAt": null, "error": null, "count": 0,
                "autoSync": auto_sync.or(old).unwrap_or(true),
            });
            Ok(save_steam(c, Some(&link))?)
        })
        .await
        .map_err(db)?;
        self.sync_steam().await.map(|_| ())
    }

    /// Turns the six-hourly Steam sync on or off without touching the linked profile.
    async fn set_auto_sync(&self, on: bool) -> Result<(), AppError> {
        self.with_db(move |c, _| {
            if let Some(mut link) = steam(c)? {
                link["autoSync"] = json!(on);
                save_steam(c, Some(&link))?;
            }
            Ok(())
        })
        .await
    }

    pub async fn sync_feed(&self, feed: &WishFeed) -> Result<(), String> {
        let db = |e: AppError| format!("{e:?}");
        let parsed = match self.fetch_text(&feed.url).await.and_then(|x| parse_list_feed(&x)) {
            Ok(p) => p,
            Err(e) => {
                let (id, msg) = (feed.id, e.clone());
                self.with_db(move |c, _| {
                    Ok(c.execute(
                        "UPDATE wishlist_feeds SET checked_at = ?, error = ? WHERE id = ?",
                        params![now(), msg, id],
                    )?)
                })
                .await
                .map_err(db)?;
                return Err(e);
            }
        };
        let (id, name) = (feed.id, feed.name.clone());
        self.with_db(move |c, _| {
            let src = WishSource {
                kind: "feed".into(),
                id: Some(id),
                name,
            };
            for i in &parsed.1 {
                upsert(c, i, &src)?;
            }
            c.execute(
                "UPDATE wishlist_feeds SET checked_at = ?, error = NULL, item_count = ? WHERE id = ?",
                params![now(), parsed.1.len() as i64, id],
            )?;
            Ok(())
        })
        .await
        .map_err(db)
    }

    pub async fn add_feed(&self, url: &str, name: Option<&str>) -> Result<(), String> {
        let u = reqwest::Url::parse(url.trim()).map_err(|_| "Invalid URL".to_string())?;
        if u.scheme() != "http" && u.scheme() != "https" {
            return Err("Feeds need an http(s) address".into());
        }
        let href = u.to_string();
        let (title, _) = parse_list_feed(&self.fetch_text(&href).await?)?;
        let name = name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(String::from)
            .or_else(|| Some(title).filter(|t| !t.is_empty()))
            .unwrap_or_else(|| u.host_str().unwrap_or_default().to_string());
        let feed = self
            .with_db(move |c, _| {
                let id: i64 = c.query_row(
                    "INSERT INTO wishlist_feeds (url, name) VALUES (?, ?) ON CONFLICT(url) DO UPDATE SET name = excluded.name RETURNING id",
                    params![href, name],
                    |r| r.get(0),
                )?;
                Ok(feeds(c)?.into_iter().find(|f| f.id == id))
            })
            .await
            .map_err(|e| format!("{e:?}"))?;
        if let Some(f) = feed {
            self.sync_feed(&f).await?;
        }
        let _ = self.fill_covers().await;
        Ok(())
    }

    /// Re-reads Steam and every feed; runs on a timer and from the Sync button.
    pub async fn sync_wishlist(&self, scheduled: bool) {
        // A sync already running answers for this one too.
        let Ok(_guard) = self.wishlist.syncing.try_lock() else {
            let _wait = self.wishlist.syncing.lock().await;
            return;
        };
        let link = self.with_db(|c, _| Ok(steam(c)?)).await.ok().flatten();
        if let Some(l) = link
            && l["steamId"].as_str().is_some_and(|s| !s.is_empty())
            && (!scheduled || l["autoSync"].as_bool() != Some(false))
        {
            let _ = self.sync_steam().await;
        }
        for f in self.with_db(|c, _| Ok(feeds(c)?)).await.unwrap_or_default() {
            let _ = self.sync_feed(&f).await;
        }
        let _ = self.fill_covers().await;
    }

    /// The Steam app whose name is the title (ignoring case, punctuation and a trailing "(2026)").
    async fn steam_match(&self, title: &str) -> Option<i64> {
        let query = cover_query(title);
        if query.is_empty() {
            return None;
        }
        let url = format!(
            "https://store.steampowered.com/api/storesearch/?term={}&cc=us&l=english",
            encode(&query)
        );
        let v = self.fetch_json(&url, Some(Duration::from_secs(15))).await.ok()??;
        let key = title_key(&query);
        v["items"].as_array()?.iter().find(|i| {
            let t = i["type"].as_str().unwrap_or("");
            (t.is_empty() || t == "app") && i["name"].as_str().is_some_and(|n| title_key(n) == key)
        })?["id"]
            .as_i64()
    }

    /// Covers and release dates for entries that came without them: the Steam store's tall cover
    /// and release date for the game of the same name. Entries without an exact day are looked at
    /// again once a day, so "Coming soon" becomes a date once the store has one.
    pub async fn fill_covers(&self) -> Result<usize, AppError> {
        let rows: Vec<(i64, String, Option<i64>, Option<String>)> = self
            .with_db(|c, _| {
                let mut stmt = c.prepare(
                    "SELECT id, title, steam_app_id, image FROM wishlist WHERE hidden = 0 AND (image IS NULL OR image = '' OR release_date IS NULL)",
                )?;
                Ok(stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                    .collect::<rusqlite::Result<_>>()?)
            })
            .await?;
        let mut filled = 0;
        for (id, title, app, image) in rows {
            {
                let mut tried = self.wishlist.cover_tried.lock().unwrap_or_else(|e| e.into_inner());
                if tried.get(&id).is_some_and(|t| now_ms() - t < COVER_RETRY_MS) {
                    continue;
                }
                tried.insert(id, now_ms());
            }
            let app = match app {
                Some(a) => Some(a),
                None => self.steam_match(&title).await,
            };
            let Some(app) = app else { continue };
            let item = self.store_items(&[app]).await.remove(&app);
            let art = image
                .filter(|i| !i.is_empty())
                .unwrap_or_else(|| steam_art(item.as_ref()).unwrap_or_else(|| steam_cover(app)));
            let dates = item
                .as_ref()
                .filter(|i| i["release"].is_object())
                .map(|i| steam_dates(Some(i)));
            let (date, text) = dates.unwrap_or((None, None));
            self.with_db(move |c, _| {
                let taken = c
                    .query_row(
                        "SELECT 1 FROM wishlist WHERE steam_app_id = ? AND id != ?",
                        params![app, id],
                        |_| Ok(()),
                    )
                    .optional()?
                    .is_some();
                c.execute(
                    "UPDATE wishlist SET image = ?, steam_app_id = COALESCE(steam_app_id, ?), release_date = COALESCE(?, release_date), date_text = CASE WHEN ? IS NOT NULL THEN NULL ELSE COALESCE(?, date_text) END WHERE id = ?",
                    params![art, (!taken).then_some(app), date, date, text, id],
                )?;
                Ok(())
            })
            .await?;
            filled += 1;
        }
        Ok(filled)
    }

    // ---- The wanted list -----------------------------------------------------------------------

    /// Searches one game now; records (and announces) a new best match.
    pub async fn wanted_search(&self, id: i64) -> Result<Option<FoundRelease>, String> {
        let db = |e: AppError| format!("{e:?}");
        let w = self
            .with_db(move |c, lib| Ok(list(c, lib)?.into_iter().find(|x| x.id == id)))
            .await
            .map_err(db)?
            .ok_or("Not on the wishlist")?;
        let results = self.download_search_for(&w.title, Some(&w.title)).await?;
        let found = results.into_iter().find(|r| r.best).map(|b| FoundRelease {
            title: b.result.title,
            indexer: b.result.indexer,
            size_bytes: b.result.size_bytes,
            protocol: b.result.protocol,
            seeders: b.result.seeders,
            url: b.result.download_url,
        });
        let stored = found.as_ref().map(|f| serde_json::to_string(f).unwrap_or_default());
        self.with_db(move |c, _| {
            Ok(c.execute(
                "UPDATE wishlist SET searched_at = ?, found = ? WHERE id = ?",
                params![now(), stored, id],
            )?)
        })
        .await
        .map_err(db)?;
        if let Some(f) = &found
            && w.found.as_ref().and_then(|x| x["url"].as_str()) != Some(f.url.as_str())
        {
            self.notify(
                "found",
                &format!("Found a release of {}", w.title),
                Some(&format!("{} ({})", f.title, f.indexer)),
                Some("/wishlist"),
                AlertMeta::default(),
            )
            .await;
            let s = self
                .with_db(|c, _| Ok(downloads::settings::load(c)?))
                .await
                .map_err(db)?;
            if s.wanted["autoGrab"].as_bool() == Some(true) && w.download_id.is_none() {
                self.wanted_grab(id).await?;
            }
        }
        Ok(found)
    }

    /// Sends the found release to the download client.
    pub async fn wanted_grab(&self, id: i64) -> Result<i64, String> {
        let w = self
            .with_db(move |c, lib| Ok(list(c, lib)?.into_iter().find(|x| x.id == id)))
            .await
            .map_err(|e| format!("{e:?}"))?;
        let found = w
            .and_then(|w| w.found)
            .and_then(|f| serde_json::from_value::<FoundRelease>(f).ok())
            .ok_or("Search for it first")?;
        let d = self
            .download_grab(&found.url, &found.title, &found.protocol, None, None)
            .await?;
        let did = d.id;
        self.with_db(move |c, _| Ok(c.execute("UPDATE wishlist SET download_id = ? WHERE id = ?", params![did, id])?))
            .await
            .map_err(|e| format!("{e:?}"))?;
        Ok(did)
    }

    /// "It's out" alerts: once per game, only for dates that pass while it's on the list.
    pub async fn check_releases(&self) -> Result<(), AppError> {
        let today = lootden_shared::organize::iso_day(now_ms());
        let items = self.with_db(|c, lib| Ok(list(c, lib)?)).await?;
        for w in items {
            let Some(date) = w.release_date.clone() else { continue };
            if date > today || w.library_id.is_some() {
                continue;
            }
            let id = w.id;
            let first = self
                .with_db(move |c, _| {
                    let n: i64 = c.query_row("SELECT released_notified FROM wishlist WHERE id = ?", [id], |r| {
                        r.get(0)
                    })?;
                    if n != 0 {
                        return Ok(false);
                    }
                    c.execute("UPDATE wishlist SET released_notified = 1 WHERE id = ?", [id])?;
                    Ok(true)
                })
                .await?;
            // Games that were already out when they were added don't need an alert.
            if first && date.as_str() >= w.added_at.get(..10).unwrap_or_default() {
                self.notify(
                    "released",
                    &format!("{} is out", w.title),
                    Some(&format!("Released {date}")),
                    Some("/wishlist"),
                    AlertMeta::default(),
                )
                .await;
            }
        }
        Ok(())
    }

    /// The scheduled pass: release alerts, then searches that are due.
    pub async fn run_wanted(&self) -> Result<(), AppError> {
        let Ok(_guard) = self.wishlist.running.try_lock() else {
            return Ok(());
        };
        self.check_releases().await?;
        let s = self.with_db(|c, _| Ok(downloads::settings::load(c)?)).await?;
        let prowlarr = downloads::clients::Prowlarr::new(s.prowlarr.clone(), self.metadata.fetch.clone());
        if s.wanted["autoSearch"].as_bool() != Some(true) || !prowlarr.configured() {
            return Ok(());
        }
        let hours = s.wanted["intervalHours"].as_f64().unwrap_or(24.0);
        let due = now_ms() - (hours * 3_600_000.0) as i64;
        let only_released = s.wanted["onlyReleased"].as_bool() == Some(true);
        let delay = std::env::var("LOOTDEN_WANTED_DELAY_MS")
            .or_else(|_| std::env::var("GM_WANTED_DELAY_MS"))
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(3000);
        for w in self.with_db(|c, lib| Ok(list(c, lib)?)).await? {
            if !w.monitored || w.library_id.is_some() || w.download_id.is_some() {
                continue;
            }
            if only_released && !is_released(w.release_date.as_deref(), w.date_text.as_deref()) {
                continue;
            }
            if w.searched_at.as_deref().and_then(parse_ms).is_some_and(|t| t > due) {
                continue;
            }
            let _ = self.wanted_search(w.id).await;
            // Go easy on the indexers.
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        Ok(())
    }

    /// Whether Prowlarr is set up, so approving a request can search right away.
    pub async fn prowlarr_configured(&self) -> bool {
        match self.with_db(|c, _| Ok(downloads::settings::load(c)?)).await {
            Ok(s) => downloads::clients::Prowlarr::new(s.prowlarr, self.metadata.fetch.clone()).configured(),
            Err(_) => false,
        }
    }
}

/// Out yet? Exact dates decide; "Q4 2026" style text means not yet; no date at all counts as out.
pub fn is_released(release_date: Option<&str>, date_text: Option<&str>) -> bool {
    match release_date.filter(|d| !d.is_empty()) {
        Some(d) => d <= lootden_shared::organize::iso_day(now_ms()).as_str(),
        None => date_text.is_none_or(str::is_empty),
    }
}

// ---- Routes -------------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/wishlist", axum::routing::get(get_wishlist).post(add))
        .route("/api/wishlist/{id}", delete(remove_item).put(put_monitored))
        .route("/api/wishlist/sync", post(sync))
        .route("/api/wishlist/steam", put(put_steam))
        .route("/api/wishlist/steam/auto", put(put_auto))
        .route("/api/wishlist/feeds", post(post_feed))
        .route("/api/wishlist/feeds/{id}", delete(delete_feed))
        .route("/api/wishlist/{id}/search", post(search))
        .route("/api/wishlist/{id}/grab", post(grab))
        .route("/api/wanted/run", post(run))
}

/// Everyone sees the wishlist; everyone but kid profiles can add and remove games.
fn grown_up(p: &Principal) -> Result<(), AppError> {
    if p.kid_mode {
        return Err(AppError::status(403, "Not available on kid profiles"));
    }
    Ok(())
}

/// `Number(id)` for an id in the path: anything else matches no row.
fn num_id(id: &str) -> i64 {
    id.trim().parse().unwrap_or(-1)
}

async fn state_of(state: &AppState) -> Result<Json<Value>, AppError> {
    state.with_db(|c, lib| Ok(state_json(c, lib)?)).await.map(Json)
}

async fn get_wishlist(State(state): State<AppState>, _: Principal) -> Result<Json<Value>, AppError> {
    state_of(&state).await
}

async fn add(State(state): State<AppState>, p: Principal, body: Body) -> Result<Json<Value>, AppError> {
    grown_up(&p)?;
    let url = Some(body.text("url").trim().to_string()).filter(|u| !u.is_empty());
    if let Some(u) = &url
        && !u.to_ascii_lowercase().starts_with("http://")
        && !u.to_ascii_lowercase().starts_with("https://")
    {
        return Err(AppError::BadRequest(
            "Links need to start with http:// or https://".into(),
        ));
    }
    let title = body.text("title");
    state
        .with_db(move |c, _| add_manual(c, &title, url.as_deref()).map_err(AppError::BadRequest))
        .await?;
    state_of(&state).await
}

async fn remove_item(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    grown_up(&p)?;
    state.with_db(move |c, _| Ok(remove(c, num_id(&id))?)).await?;
    state_of(&state).await
}

async fn sync(State(state): State<AppState>, p: Principal) -> Result<Json<Value>, AppError> {
    grown_up(&p)?;
    state.sync_wishlist(false).await;
    state_of(&state).await
}

async fn put_steam(State(state): State<AppState>, _: Admin, body: Body) -> Result<Json<Value>, AppError> {
    let auto = body.get("autoSync").and_then(Value::as_bool);
    state
        .link_steam(&body.text("profile"), auto)
        .await
        .map_err(AppError::BadRequest)?;
    state_of(&state).await
}

async fn post_feed(State(state): State<AppState>, _: Admin, body: Body) -> Result<Json<Value>, AppError> {
    let name = body.str("name").map(String::from);
    state
        .add_feed(&body.text("url"), name.as_deref())
        .await
        .map_err(AppError::BadRequest)?;
    state_of(&state).await
}

async fn delete_feed(State(state): State<AppState>, _: Admin, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    let id = num_id(&id);
    state
        .with_db(move |c, _| {
            c.execute("DELETE FROM wishlist_feeds WHERE id = ?", [id])?;
            drop_source(c, |s| s.kind == "feed" && s.id == Some(id), &[])?;
            Ok(())
        })
        .await?;
    state_of(&state).await
}

async fn put_monitored(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    body: Body,
) -> Result<Json<Value>, AppError> {
    let on = body.get("monitored") != Some(&Value::Bool(false));
    state
        .with_db(move |c, _| Ok(set_monitored(c, num_id(&id), on)?))
        .await?;
    state_of(&state).await
}

async fn search(State(state): State<AppState>, _: Admin, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    let found = state.wanted_search(num_id(&id)).await.map_err(AppError::BadRequest)?;
    let mut v = state_of(&state).await?.0;
    v["found"] = serde_json::to_value(found).unwrap_or_default();
    Ok(Json(v))
}

async fn grab(State(state): State<AppState>, _: Admin, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    state.wanted_grab(num_id(&id)).await.map_err(AppError::BadRequest)?;
    state_of(&state).await
}

async fn put_auto(State(state): State<AppState>, _: Admin, body: Body) -> Result<Json<Value>, AppError> {
    state
        .set_auto_sync(body.get("autoSync") != Some(&Value::Bool(false)))
        .await?;
    state_of(&state).await
}

async fn run(State(state): State<AppState>, _: Admin) -> Json<Value> {
    let s = state.clone();
    tokio::spawn(async move {
        let _ = s.run_wanted().await;
    });
    Json(json!({ "ok": true }))
}
