//! The keyed and keyless web sources: ports of igdb.ts, rawg.ts, steam.ts, pcgamingwiki.ts and
//! steamgriddb.ts (ScreenScraper, TheGamesDB and LaunchBox have their own modules).

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use lootden_shared::{AgeRating, ControllerSupport};
use serde::Deserialize;
use serde_json::Value;

use super::http::{Fetch, HttpError, RateLimiter, Req, limited_json, query};
use super::types::{Candidate, ProviderResult, System};

fn iso_date(secs: i64) -> String {
    crate::scanner::iso_time(std::time::UNIX_EPOCH + Duration::from_secs(secs.max(0) as u64))[..10].to_string()
}

fn year_of(date: &str) -> Option<i32> {
    date.get(..4).and_then(|y| y.parse().ok()).filter(|y| *y != 0)
}

// ---- IGDB ---------------------------------------------------------------------------------

// IGDB allows 4 requests per second per client; stay a little under it.
static IGDB_LIMIT: LazyLock<RateLimiter> = LazyLock::new(|| RateLimiter::new(300));
static TWITCH_LIMIT: LazyLock<RateLimiter> = LazyLock::new(|| RateLimiter::new(1000));

// Current schema (2025+): age ratings and external games reference lookup tables.
const FIELDS: &str = "name,summary,first_release_date,total_rating,cover.image_id,screenshots.image_id,genres.name,themes.name,game_modes.name,platforms,age_ratings.organization.name,age_ratings.rating_category.rating,external_games.uid,external_games.external_game_source";
// Older schema with enum fields, used if the current one is rejected.
const LEGACY_FIELDS: &str = "name,summary,first_release_date,total_rating,cover.image_id,screenshots.image_id,genres.name,themes.name,game_modes.name,platforms,age_ratings.category,age_ratings.rating,external_games.uid,external_games.category";
const IGDB_PC: u32 = 6;
const STEAM_SOURCE: i64 = 1;

fn legacy_org(n: i64) -> Option<&'static str> {
    Some(match n {
        1 => "ESRB",
        2 => "PEGI",
        3 => "CERO",
        4 => "USK",
        5 => "GRAC",
        6 => "CLASS_IND",
        7 => "ACB",
        _ => return None,
    })
}

fn legacy_rating(n: i64) -> Option<&'static str> {
    const R: [&str; 39] = [
        "3", "7", "12", "16", "18", "RP", "EC", "E", "E10+", "T", "M", "AO", "A", "B", "C", "D", "Z", "0", "6", "12",
        "16", "18", "ALL", "12", "15", "18", "TESTING", "L", "10", "12", "14", "16", "18", "G", "PG", "M", "MA15+",
        "R18+", "RC",
    ];
    usize::try_from(n - 1).ok().and_then(|i| R.get(i).copied())
}

fn word_rating(r: &str) -> Option<&'static str> {
    Some(match r.to_uppercase().as_str() {
        "THREE" => "3",
        "SEVEN" => "7",
        "TWELVE" => "12",
        "SIXTEEN" => "16",
        "EIGHTEEN" => "18",
        "E10" => "E10+",
        _ => return None,
    })
}

pub fn igdb_image(id: &str, size: &str) -> String {
    format!("https://images.igdb.com/igdb/image/upload/{size}/{id}.jpg")
}

#[derive(Debug, Deserialize, Clone)]
struct ImageId {
    image_id: String,
}

#[derive(Debug, Deserialize, Clone)]
struct Named {
    name: String,
}

#[derive(Debug, Deserialize, Clone, Default)]
struct IgdbAge {
    organization: Option<Value>,
    rating_category: Option<Value>,
    category: Option<i64>,
    rating: Option<Value>,
}

#[derive(Debug, Deserialize, Clone)]
struct IgdbExternal {
    uid: Option<String>,
    external_game_source: Option<i64>,
    category: Option<i64>,
}

#[derive(Debug, Deserialize, Clone)]
struct IgdbGame {
    id: i64,
    name: String,
    summary: Option<String>,
    first_release_date: Option<i64>,
    total_rating: Option<f64>,
    cover: Option<ImageId>,
    #[serde(default)]
    screenshots: Vec<ImageId>,
    #[serde(default)]
    genres: Vec<Named>,
    #[serde(default)]
    themes: Vec<Named>,
    #[serde(default)]
    game_modes: Vec<Named>,
    #[serde(default)]
    platforms: Vec<u32>,
    #[serde(default)]
    age_ratings: Vec<IgdbAge>,
    #[serde(default)]
    external_games: Vec<IgdbExternal>,
}

pub struct Igdb {
    client_id: String,
    client_secret: String,
    token: tokio::sync::Mutex<Option<(String, Instant)>>,
    legacy: std::sync::atomic::AtomicBool,
}

impl Igdb {
    pub fn new(client_id: &str, client_secret: &str) -> Self {
        Self {
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            token: tokio::sync::Mutex::new(None),
            legacy: Default::default(),
        }
    }

    pub fn enabled(&self) -> bool {
        !self.client_id.is_empty() && !self.client_secret.is_empty()
    }

    async fn access_token(&self, f: &dyn Fetch) -> Result<String, HttpError> {
        let mut t = self.token.lock().await;
        if let Some((v, until)) = t
            .as_ref()
            .filter(|(_, until)| *until > Instant::now() + Duration::from_secs(60))
        {
            let _ = until;
            return Ok(v.clone());
        }
        let url = format!(
            "https://id.twitch.tv/oauth2/token?client_id={}&client_secret={}&grant_type=client_credentials",
            crate::http::uri_component(&self.client_id),
            crate::http::uri_component(&self.client_secret)
        );
        #[derive(Deserialize)]
        struct Tok {
            access_token: String,
            expires_in: u64,
        }
        let r: Tok = limited_json(f, &TWITCH_LIMIT, Req::post(url, Vec::new())).await?;
        *t = Some((
            r.access_token.clone(),
            Instant::now() + Duration::from_secs(r.expires_in),
        ));
        Ok(r.access_token)
    }

    pub(crate) async fn post(&self, f: &dyn Fetch, endpoint: &str, body: &str) -> Result<Vec<Value>, HttpError> {
        let token = self.access_token(f).await?;
        let req = Req::post(format!("https://api.igdb.com/v4/{endpoint}"), body.as_bytes().to_vec())
            .header("Client-ID", self.client_id.clone())
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "text/plain");
        limited_json(f, &IGDB_LIMIT, req).await
    }

    async fn query(&self, f: &dyn Fetch, body: impl Fn(&str) -> String) -> Result<Vec<IgdbGame>, HttpError> {
        use std::sync::atomic::Ordering;
        let fields = || {
            if self.legacy.load(Ordering::Relaxed) {
                LEGACY_FIELDS
            } else {
                FIELDS
            }
        };
        let parse = |v: Vec<Value>| v.into_iter().filter_map(|g| serde_json::from_value(g).ok()).collect();
        match self.post(f, "games", &body(fields())).await {
            Ok(v) => Ok(parse(v)),
            Err(e) if e.status == 401 => {
                *self.token.lock().await = None;
                Ok(parse(self.post(f, "games", &body(fields())).await?))
            }
            Err(e) if e.status == 400 && !self.legacy.load(Ordering::Relaxed) => {
                self.legacy.store(true, Ordering::Relaxed);
                Ok(parse(self.post(f, "games", &body(fields())).await?))
            }
            Err(e) => Err(e),
        }
    }

    pub async fn search(&self, f: &dyn Fetch, q: &str, system: Option<System>) -> Result<Vec<Candidate>, HttpError> {
        let q = q.replace(['"', '\\'], " ");
        let only = system
            .and_then(|s| s.igdb)
            .filter(|p| *p != IGDB_PC)
            .map(|p| format!(" & platforms = ({p})"))
            .unwrap_or_default();
        let mut games = self
            .query(f, |fl| {
                format!("search \"{q}\"; fields {fl}; where version_parent = null{only}; limit 15;")
            })
            .await?;
        // PC releases first for PC games.
        if only.is_empty() {
            games.sort_by_key(|g| !g.platforms.contains(&IGDB_PC));
        }
        Ok(games
            .into_iter()
            .map(|g| Candidate {
                provider: "igdb".into(),
                provider_id: g.id.to_string(),
                year: g.first_release_date.and_then(|d| year_of(&iso_date(d))),
                cover_url: g.cover.map(|c| igdb_image(&c.image_id, "t_cover_big")),
                name: g.name,
                exact: false,
            })
            .collect())
    }

    pub async fn fetch(&self, f: &dyn Fetch, id: &str) -> Result<Option<ProviderResult>, HttpError> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(None);
        }
        let games = self.query(f, |fl| format!("fields {fl}; where id = {id};")).await?;
        Ok(games.into_iter().next().map(igdb_result))
    }
}

fn str_or_num(v: &Option<Value>, key: &str) -> Option<String> {
    let v = v.as_ref()?;
    let inner = if key.is_empty() { Some(v) } else { v.get(key) }?;
    inner.as_str().map(String::from)
}

fn igdb_result(g: IgdbGame) -> ProviderResult {
    let mut ages = Vec::new();
    for a in &g.age_ratings {
        let mut org = str_or_num(&a.organization, "name");
        let mut rating = str_or_num(&a.rating_category, "rating");
        if org.is_none() {
            org = a.category.and_then(legacy_org).map(String::from);
        }
        if rating.is_none() {
            rating = a
                .rating
                .as_ref()
                .and_then(Value::as_i64)
                .and_then(legacy_rating)
                .map(String::from);
        }
        let (Some(org), Some(rating)) = (org, rating) else {
            continue;
        };
        // "PEGI 12" / "ESRB_T" -> "12" / "T"
        let lower = rating.to_lowercase();
        let prefix = org.to_lowercase();
        let rating = match lower.strip_prefix(&prefix) {
            Some(rest) => {
                let cut = rating.len() - rest.len();
                let r = &rating[cut..];
                r.strip_prefix([' ', '_']).unwrap_or(r).to_string()
            }
            None => rating,
        };
        let rating = word_rating(&rating).map(String::from).unwrap_or(rating);
        ages.push(AgeRating {
            organization: org.to_uppercase(),
            rating,
        });
    }
    let steam = g
        .external_games
        .iter()
        .find(|e| {
            e.external_game_source.or(e.category) == Some(STEAM_SOURCE)
                && e.uid.as_deref().is_some_and(|u| !u.is_empty())
        })
        .and_then(|e| e.uid.clone());
    ProviderResult {
        provider: "igdb".into(),
        provider_id: g.id.to_string(),
        name: g.name,
        summary: g.summary,
        cover_url: g.cover.map(|c| igdb_image(&c.image_id, "t_cover_big")),
        screenshots: g
            .screenshots
            .iter()
            .take(8)
            .map(|s| igdb_image(&s.image_id, "t_screenshot_big"))
            .collect(),
        genres: g.genres.into_iter().map(|x| x.name).collect(),
        themes: g.themes.into_iter().map(|x| x.name).collect(),
        game_modes: g.game_modes.into_iter().map(|x| x.name).collect(),
        release_date: g.first_release_date.map(iso_date),
        rating: g.total_rating,
        age_ratings: ages,
        controller_support: None,
        steam_app_id: steam,
    }
}

// ---- RAWG ---------------------------------------------------------------------------------

// RAWG's free key allows 20,000 requests a month; matching uses two per game.
static RAWG_LIMIT: LazyLock<RateLimiter> = LazyLock::new(|| RateLimiter::new(250));

pub struct Rawg {
    key: String,
}

impl Rawg {
    pub fn new(key: &str) -> Self {
        Self { key: key.into() }
    }

    pub fn enabled(&self) -> bool {
        !self.key.is_empty()
    }

    pub(crate) async fn get(&self, f: &dyn Fetch, path: &str, params: &[(&str, &str)]) -> Result<Value, HttpError> {
        let mut all = vec![("key", self.key.as_str())];
        all.extend_from_slice(params);
        limited_json(
            f,
            &RAWG_LIMIT,
            Req::get(format!("https://api.rawg.io/api{path}?{}", query(&all))),
        )
        .await
    }

    pub async fn search(&self, f: &dyn Fetch, q: &str, system: Option<System>) -> Result<Vec<Candidate>, HttpError> {
        // A console RAWG has no id for yet (Switch 2) searches every platform rather than PC's.
        let platform = match system {
            Some(s) => s.rawg.or(if s.id == "pc" { Some(4) } else { None }),
            None => Some(4),
        }
        .map(|p| p.to_string());
        let mut params = vec![("search", q), ("page_size", "10")];
        if let Some(p) = &platform {
            params.push(("platforms", p));
        }
        let r = self.get(f, "/games", &params).await?;
        Ok(r["results"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|g| {
                Some(Candidate {
                    provider: "rawg".into(),
                    provider_id: g["id"].as_i64()?.to_string(),
                    name: g["name"].as_str()?.to_string(),
                    year: g["released"].as_str().and_then(year_of),
                    cover_url: g["background_image"].as_str().map(String::from),
                    exact: false,
                })
            })
            .collect())
    }

    pub async fn fetch(&self, f: &dyn Fetch, id: &str) -> Result<Option<ProviderResult>, HttpError> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(None);
        }
        let g = self.get(f, &format!("/games/{id}"), &[]).await?;
        let s = |k: &str| g[k].as_str().map(String::from);
        let esrb = match g["esrb_rating"]["slug"].as_str() {
            Some("everyone") => Some("E"),
            Some("everyone-10-plus") => Some("E10+"),
            Some("teen") => Some("T"),
            Some("mature") => Some("M"),
            Some("adults-only") => Some("AO"),
            Some("rating-pending") => Some("RP"),
            _ => None,
        };
        let names = |k: &str| -> Vec<String> {
            g[k].as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x["name"].as_str().map(String::from))
                .collect()
        };
        let modes = g["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["language"].as_str() != Some("rus"))
            .filter_map(|t| t["name"].as_str())
            .filter(|n| {
                let l = n.to_lowercase();
                l.contains("player") || l.contains("co-op") || l.contains("multiplayer")
            })
            .take(4)
            .map(String::from)
            .collect();
        let rating = g["metacritic"]
            .as_f64()
            .or_else(|| g["rating"].as_f64().filter(|r| *r != 0.0).map(|r| (r * 20.0).round()));
        Ok(Some(ProviderResult {
            provider: "rawg".into(),
            provider_id: g["id"].as_i64().map(|i| i.to_string()).unwrap_or_else(|| id.into()),
            name: s("name").unwrap_or_default(),
            summary: s("description_raw")
                .map(|d| d.trim().to_string())
                .filter(|d| !d.is_empty()),
            cover_url: s("background_image"),
            screenshots: [s("background_image"), s("background_image_additional")]
                .into_iter()
                .flatten()
                .collect(),
            genres: names("genres"),
            themes: Vec::new(),
            game_modes: modes,
            release_date: s("released"),
            rating,
            age_ratings: esrb
                .map(|r| {
                    vec![AgeRating {
                        organization: "ESRB".into(),
                        rating: r.into(),
                    }]
                })
                .unwrap_or_default(),
            controller_support: None,
            steam_app_id: None,
        }))
    }
}

// ---- Steam store --------------------------------------------------------------------------

// The store API allows roughly 200 requests per 5 minutes per IP.
static STEAM_LIMIT: LazyLock<RateLimiter> = LazyLock::new(|| RateLimiter::new(1600));

pub fn controller_from_categories(categories: &Value) -> Option<ControllerSupport> {
    let ids: Vec<i64> = categories.as_array()?.iter().filter_map(|c| c["id"].as_i64()).collect();
    if ids.contains(&28) {
        Some(ControllerSupport::Full)
    } else if ids.contains(&18) {
        Some(ControllerSupport::Partial)
    } else {
        // Steam only tags support, so a missing tag is "unknown", not "none".
        None
    }
}

/// "18 Apr, 2011" / "Apr 18, 2011" / "2011" as `new Date("... UTC")` reads them.
fn steam_date(s: &str) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let words: Vec<&str> = s
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| !w.is_empty())
        .collect();
    let mut day = None;
    let mut month = None;
    let mut year = None;
    for w in &words {
        let l = w.to_lowercase();
        if let Some(m) = MONTHS.iter().position(|m| l.starts_with(m)) {
            month = Some(m as u32 + 1);
        } else if let Ok(n) = w.parse::<u32>() {
            if n > 31 {
                year = Some(n);
            } else {
                day = Some(n);
            }
        }
    }
    let (y, m) = (year?, month?);
    Some(format!("{y:04}-{m:02}-{:02}", day.unwrap_or(1)))
}

pub struct Steam;

impl Steam {
    pub async fn search(&self, f: &dyn Fetch, q: &str, system: Option<System>) -> Result<Vec<Candidate>, HttpError> {
        // The Steam store only sells PC games.
        if system.is_some_and(|s| s.id != "pc") {
            return Ok(Vec::new());
        }
        let url = format!(
            "https://store.steampowered.com/api/storesearch/?term={}&cc=us&l=english",
            crate::http::uri_component(q)
        );
        let r: Value = limited_json(f, &STEAM_LIMIT, Req::get(url)).await?;
        Ok(r["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|i| i["type"].as_str().is_none_or(|t| t == "app"))
            .filter_map(|i| {
                let id = i["id"].as_i64()?.to_string();
                Some(Candidate {
                    provider: "steam".into(),
                    cover_url: Some(crate::images::steam_cover(&id)),
                    provider_id: id,
                    name: i["name"].as_str()?.to_string(),
                    year: None,
                    exact: false,
                })
            })
            .collect())
    }

    pub async fn details(&self, f: &dyn Fetch, app_id: &str) -> Result<Option<Value>, HttpError> {
        if app_id.is_empty() || !app_id.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(None);
        }
        let url = format!("https://store.steampowered.com/api/appdetails?appids={app_id}&l=english");
        let r: Value = limited_json(f, &STEAM_LIMIT, Req::get(url)).await?;
        let entry = &r[app_id];
        Ok((entry["success"].as_bool() == Some(true) && entry["data"].is_object()).then(|| entry["data"].clone()))
    }

    pub async fn fetch(&self, f: &dyn Fetch, id: &str) -> Result<Option<ProviderResult>, HttpError> {
        let Some(d) = self.details(f, id).await? else {
            return Ok(None);
        };
        let app = d["steam_appid"]
            .as_i64()
            .map(|i| i.to_string())
            .unwrap_or_else(|| id.into());
        let age = d["required_age"]
            .as_i64()
            .or_else(|| d["required_age"].as_str().and_then(|s| s.parse().ok()))
            .unwrap_or(0);
        let summary = d["short_description"].as_str().map(|s| {
            let mut out = String::new();
            let mut tag = false;
            for c in s.chars() {
                match c {
                    '<' => tag = true,
                    '>' if tag => tag = false,
                    _ if !tag => out.push(c),
                    _ => {}
                }
            }
            out.trim().to_string()
        });
        Ok(Some(ProviderResult {
            provider: "steam".into(),
            name: d["name"].as_str().unwrap_or_default().to_string(),
            summary: summary.filter(|s| !s.is_empty()),
            cover_url: Some(crate::images::steam_cover(&app)),
            screenshots: d["screenshots"]
                .as_array()
                .into_iter()
                .flatten()
                .take(8)
                .filter_map(|s| s["path_full"].as_str().map(String::from))
                .collect(),
            genres: d["genres"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|g| g["description"].as_str().map(String::from))
                .collect(),
            themes: Vec::new(),
            game_modes: d["categories"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["description"].as_str())
                .filter(|c| {
                    let l = c.to_lowercase();
                    ["single-player", "multi-player", "co-op", "pvp", "online", "lan"]
                        .iter()
                        .any(|k| l.contains(k))
                })
                .map(String::from)
                .collect(),
            release_date: d["release_date"]["date"].as_str().and_then(steam_date),
            rating: d["metacritic"]["score"].as_f64(),
            age_ratings: if age > 0 {
                vec![AgeRating {
                    organization: "STEAM".into(),
                    rating: format!("{age}+"),
                }]
            } else {
                Vec::new()
            },
            controller_support: controller_from_categories(&d["categories"]),
            steam_app_id: Some(app.clone()),
            provider_id: app,
        }))
    }
}

// ---- PCGamingWiki -------------------------------------------------------------------------

static PCGW_LIMIT: LazyLock<RateLimiter> = LazyLock::new(|| RateLimiter::new(1000));

/// Controller support from PCGamingWiki's Input table, looked up by Steam app id.
pub async fn pcgw_controller_support(
    f: &dyn Fetch,
    steam_app_id: &str,
) -> Result<Option<ControllerSupport>, HttpError> {
    if steam_app_id.is_empty() || !steam_app_id.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    let where_ = format!("Infobox_game.Steam_AppID HOLDS \"{steam_app_id}\"");
    let params = query(&[
        ("action", "cargoquery"),
        ("tables", "Infobox_game,Input"),
        ("join_on", "Infobox_game._pageID=Input._pageID"),
        (
            "fields",
            "Input.Controller_support=controller,Input.Full_controller_support=full",
        ),
        ("where", &where_),
        ("format", "json"),
        ("limit", "1"),
    ]);
    let r: Value = limited_json(
        f,
        &PCGW_LIMIT,
        Req::get(format!("https://www.pcgamingwiki.com/w/api.php?{params}")),
    )
    .await?;
    let row = &r["cargoquery"][0]["title"];
    if row.is_null() {
        return Ok(None);
    }
    Ok(match (row["full"].as_str(), row["controller"].as_str()) {
        (Some("true"), _) => Some(ControllerSupport::Full),
        (_, Some("true" | "limited")) => Some(ControllerSupport::Partial),
        (_, Some("false")) => Some(ControllerSupport::None),
        _ => None,
    })
}

/// Save locations PCGamingWiki lists for a game (its {{Game data/saves|Windows|...}} rows), as
/// client templates. Looked up by Steam app id when there is one, else by page title.
pub async fn pcgw_save_paths(f: &dyn Fetch, steam_app_id: Option<&str>, title: &str) -> Result<Vec<String>, HttpError> {
    let where_ = match steam_app_id.filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())) {
        Some(id) => format!("Infobox_game.Steam_AppID HOLDS \"{id}\""),
        None => format!("Infobox_game._pageName=\"{}\"", title.replace(['"', '\\'], "")),
    };
    let params = query(&[
        ("action", "cargoquery"),
        ("tables", "Infobox_game"),
        ("fields", "Infobox_game._pageName=page"),
        ("where", &where_),
        ("format", "json"),
        ("limit", "1"),
    ]);
    let r: Value = limited_json(
        f,
        &PCGW_LIMIT,
        Req::get(format!("https://www.pcgamingwiki.com/w/api.php?{params}")),
    )
    .await?;
    let Some(page) = r["cargoquery"][0]["title"]["page"].as_str() else {
        return Ok(vec![]);
    };
    let params = query(&[
        ("action", "parse"),
        ("page", page),
        ("prop", "wikitext"),
        ("format", "json"),
        ("redirects", "1"),
    ]);
    let r: Value = limited_json(
        f,
        &PCGW_LIMIT,
        Req::get(format!("https://www.pcgamingwiki.com/w/api.php?{params}")),
    )
    .await?;
    let text = r["parse"]["wikitext"]["*"].as_str().unwrap_or("");
    static SAVES: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
        fancy_regex::Regex::new(r"(?i)\{\{Game data/saves\|Windows\|((?:[^{}]|\{\{[^{}]*\}\})*)\}\}").unwrap()
    });
    let mut out: Vec<String> = Vec::new();
    for m in SAVES.captures_iter(text).flatten() {
        for part in split_top_level(&m[1]) {
            if let Some(t) = crate::saves::store::pcgw_path_to_template(&part)
                && !out.contains(&t)
            {
                out.push(t);
            }
        }
    }
    Ok(out)
}

/// Splits "a|{{p|b}}|c" on pipes that aren't inside a template.
fn split_top_level(s: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for (i, c) in s.char_indices() {
        if s[i..].starts_with("{{") {
            depth += 1;
        }
        if s[i..].starts_with("}}") {
            depth -= 1;
        }
        if c == '|' && depth == 0 {
            parts.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    parts.push(cur);
    parts
        .into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

// ---- SteamGridDB -----------------------------------------------------------------------------

static SGDB_LIMIT: LazyLock<RateLimiter> = LazyLock::new(|| RateLimiter::new(250));

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ArtworkOption {
    pub url: String,
    pub thumb: String,
    pub width: i64,
    pub height: i64,
    pub source: String,
}

/// SteamGridDB: community artwork (portrait covers, wide backgrounds).
pub struct SteamGridDb {
    key: String,
}

impl SteamGridDb {
    pub fn new(key: &str) -> Self {
        Self { key: key.into() }
    }

    pub fn enabled(&self) -> bool {
        !self.key.is_empty()
    }

    async fn get(&self, f: &dyn Fetch, path: &str) -> Result<Value, HttpError> {
        let req = Req::get(format!("https://www.steamgriddb.com/api/v2{path}"))
            .header("Authorization", format!("Bearer {}", self.key));
        limited_json(f, &SGDB_LIMIT, req).await
    }

    /// SteamGridDB's game id, by Steam app id when known (exact), else by name.
    pub async fn game_id(
        &self,
        f: &dyn Fetch,
        name: &str,
        steam_app_id: Option<&str>,
    ) -> Result<Option<i64>, HttpError> {
        if let Some(app) = steam_app_id
            && let Ok(r) = self
                .get(f, &format!("/games/steam/{}", crate::http::uri_component(app)))
                .await
            && let Some(id) = r["data"]["id"].as_i64()
        {
            return Ok(Some(id));
        }
        Ok(self.search(f, name).await?.first().map(|(id, _)| *id))
    }

    pub async fn search(&self, f: &dyn Fetch, name: &str) -> Result<Vec<(i64, String)>, HttpError> {
        let r = self
            .get(f, &format!("/search/autocomplete/{}", crate::http::uri_component(name)))
            .await?;
        Ok(r["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|g| Some((g["id"].as_i64()?, g["name"].as_str().unwrap_or("").to_string())))
            .collect())
    }

    async fn assets(&self, f: &dyn Fetch, path: &str) -> Result<Vec<ArtworkOption>, HttpError> {
        let r = self.get(f, path).await?;
        Ok(r["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| {
                Some(ArtworkOption {
                    url: a["url"].as_str()?.into(),
                    thumb: a["thumb"].as_str().unwrap_or("").into(),
                    width: a["width"].as_i64().unwrap_or(0),
                    height: a["height"].as_i64().unwrap_or(0),
                    source: "steamgriddb".into(),
                })
            })
            .collect())
    }

    pub async fn covers(&self, f: &dyn Fetch, game: i64) -> Result<Vec<ArtworkOption>, HttpError> {
        self.assets(
            f,
            &format!("/grids/game/{game}?dimensions=600x900,342x482,660x930&types=static"),
        )
        .await
    }

    pub async fn backgrounds(&self, f: &dyn Fetch, game: i64) -> Result<Vec<ArtworkOption>, HttpError> {
        self.assets(f, &format!("/heroes/game/{game}?types=static")).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_dates_like_js_date() {
        assert_eq!(steam_date("18 Apr, 2011").as_deref(), Some("2011-04-18"));
        assert_eq!(steam_date("Apr 18, 2011").as_deref(), Some("2011-04-18"));
        assert_eq!(steam_date("Coming soon"), None);
    }

    #[test]
    fn igdb_ratings_old_and_new() {
        let g: IgdbGame = serde_json::from_value(serde_json::json!({
            "id": 1, "name": "x",
            "age_ratings": [
                { "organization": { "name": "ESRB" }, "rating_category": { "rating": "T" } },
                { "organization": { "name": "PEGI" }, "rating_category": { "rating": "Twelve" } },
                { "category": 1, "rating": 8 },
                { "organization": { "name": "PEGI" }, "rating_category": { "rating": "PEGI 16" } }
            ]
        }))
        .unwrap();
        let r = igdb_result(g);
        let got: Vec<(String, String)> = r.age_ratings.into_iter().map(|a| (a.organization, a.rating)).collect();
        assert_eq!(
            got,
            [("ESRB", "T"), ("PEGI", "12"), ("ESRB", "E"), ("PEGI", "16")].map(|(a, b)| (a.to_string(), b.to_string()))
        );
        assert_eq!(iso_date(1409616000), "2014-09-02");
    }
}
