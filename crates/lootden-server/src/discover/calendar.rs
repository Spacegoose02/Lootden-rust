//! Upcoming releases and "what's new" lists for the calendar and Discover pages. Uses IGDB when
//! keys are set, then RAWG, then the keyless Steam store. Cached for 6 hours. A port of
//! `metadata/calendar.ts`.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fancy_regex::Regex;
use lootden_shared::gameinfo::{GameInfo, GameListing};
use serde::Serialize;
use serde_json::Value;

use crate::images::{steam_cover, steam_header};
use crate::metadata::Sources;
use crate::metadata::details::{game_info, steam_date};
use crate::metadata::http::{Fetch, RateLimiter, Req, limited_json, query};
use crate::metadata::sources::igdb_image;
use crate::titles::title_key;

const CACHE: Duration = Duration::from_secs(6 * 3600);
static STEAM_LIMIT: LazyLock<RateLimiter> = LazyLock::new(|| RateLimiter::new(1600));

/// A list and where it came from.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Listed {
    pub items: Vec<GameListing>,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// YYYY-MM-DD of a moment `days` from now (negative is the past).
pub fn day_from_now(days: i64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    day_of(now + days * 86_400)
}

/// YYYY-MM-DD (UTC) of a Unix time in seconds.
pub fn day_of(secs: i64) -> String {
    crate::scanner::iso_time(UNIX_EPOCH + Duration::from_secs(secs.max(0) as u64))[..10].to_string()
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

fn decode(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

/// One row of the Steam store's search results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamRow {
    pub app_id: String,
    pub name: String,
    pub released: String,
}

/// Pulls rows out of the Steam store search results HTML (the store has no JSON for this).
pub fn parse_steam_search(html: &str) -> Vec<SteamRow> {
    static SPLIT: LazyLock<Regex> = LazyLock::new(|| re(r#"<a\s+href="https://store\.steampowered\.com/app/"#));
    static APP: LazyLock<Regex> = LazyLock::new(|| re(r"^(\d+)"));
    static TITLE: LazyLock<Regex> = LazyLock::new(|| re(r#"<span class="title">([^<]*)</span>"#));
    static RELEASED: LazyLock<Regex> = LazyLock::new(|| re(r#"class="search_released[^"]*">\s*([^<]*?)\s*</div>"#));
    let cap = |r: &Regex, s: &str| {
        r.captures(s)
            .ok()
            .flatten()
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_string())
    };
    let mut out = Vec::new();
    for row in SPLIT.split(html).filter_map(Result::ok).skip(1) {
        let (Some(app_id), Some(name)) = (cap(&APP, row), cap(&TITLE, row)) else {
            continue;
        };
        out.push(SteamRow {
            app_id,
            name: decode(&name),
            released: decode(&cap(&RELEASED, row).unwrap_or_default()),
        });
    }
    out
}

fn listing(provider: &str, id: String, name: String) -> GameListing {
    GameListing {
        provider: provider.into(),
        provider_id: id,
        name,
        release_date: None,
        date_text: None,
        cover_url: None,
        image_url: None,
        platforms: vec![],
        genres: vec![],
        url: None,
        library_id: None,
        wishlisted: None,
        note: None,
        can_delete: None,
    }
}

fn names(v: &Value, f: impl Fn(&Value) -> Option<String>) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(f).collect()
}

fn from_igdb(g: &Value) -> GameListing {
    let mut l = listing(
        "igdb",
        g["id"].as_i64().map(|i| i.to_string()).unwrap_or_default(),
        g["name"].as_str().unwrap_or_default().into(),
    );
    let wide = g["artworks"][0]["image_id"]
        .as_str()
        .or(g["screenshots"][0]["image_id"].as_str());
    l.release_date = g["first_release_date"].as_i64().map(day_of);
    l.cover_url = g["cover"]["image_id"].as_str().map(|i| igdb_image(i, "t_cover_big"));
    l.image_url = wide.map(|i| igdb_image(i, "t_screenshot_big"));
    l.platforms = names(&g["platforms"], |p| {
        p["abbreviation"]
            .as_str()
            .or(p["name"].as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
    });
    l.genres = names(&g["genres"], |x| x["name"].as_str().map(String::from));
    l.url = g["url"].as_str().map(String::from);
    l
}

fn from_rawg(g: &Value) -> GameListing {
    let mut l = listing(
        "rawg",
        g["id"].as_i64().map(|i| i.to_string()).unwrap_or_default(),
        g["name"].as_str().unwrap_or_default().into(),
    );
    let released = g["released"].as_str().filter(|s| !s.is_empty()).map(String::from);
    l.date_text = released.is_none().then(|| "TBA".into());
    l.release_date = released;
    l.image_url = g["background_image"].as_str().map(String::from);
    l.platforms = names(&g["platforms"], |p| p["platform"]["name"].as_str().map(String::from));
    l.genres = names(&g["genres"], |x| x["name"].as_str().map(String::from));
    l.url = g["slug"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|s| format!("https://rawg.io/games/{s}"));
    l
}

const IGDB_FIELDS: &str = "fields name,first_release_date,cover.image_id,artworks.image_id,screenshots.image_id,platforms.abbreviation,platforms.name,genres.name,url;";

#[derive(Clone, Copy, PartialEq, Eq)]
enum SteamFilter {
    ComingSoon,
    PopularNew,
}

/// The lists and game pages, cached.
#[derive(Default)]
pub struct ReleaseCalendar {
    cache: Mutex<HashMap<String, (Instant, Listed)>>,
    info_cache: Mutex<HashMap<String, (Instant, Option<GameInfo>)>>,
}

impl ReleaseCalendar {
    /// Drops cached lists, e.g. after API keys change.
    pub fn reset(&self) {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.info_cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    async fn cached<F>(&self, key: String, load: F) -> Result<Listed, String>
    where
        F: std::future::Future<Output = Result<Listed, String>>,
    {
        if let Some((at, hit)) = self.cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key)
            && at.elapsed() < CACHE
        {
            return Ok(hit.clone());
        }
        let fresh = load.await?;
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, (Instant::now(), fresh.clone()));
        Ok(fresh)
    }

    /// Releases from `past_days` ago through the next `days` days, soonest first. Callers link
    /// them to the library (`mark_library`).
    pub async fn upcoming(
        &self,
        sources: &Sources,
        f: &dyn Fetch,
        days: i64,
        all_platforms: bool,
        past_days: i64,
    ) -> Result<Listed, String> {
        let next = self.between(sources, f, 0, days, all_platforms).await?;
        if past_days <= 0 {
            return Ok(next);
        }
        let past = self.between(sources, f, -past_days, 0, all_platforms).await?;
        let seen: std::collections::HashSet<String> = next
            .items
            .iter()
            .map(|i| format!("{}:{}", i.provider, i.provider_id))
            .collect();
        let mut items: Vec<GameListing> = past
            .items
            .into_iter()
            .filter(|i| !seen.contains(&format!("{}:{}", i.provider, i.provider_id)))
            .collect();
        items.extend(next.items);
        Ok(Listed { items, ..next })
    }

    /// Releases between two day offsets from today (negative is the past).
    async fn between(
        &self,
        sources: &Sources,
        f: &dyn Fetch,
        from_day: i64,
        to_day: i64,
        all_platforms: bool,
    ) -> Result<Listed, String> {
        let key = format!(
            "between:{from_day}:{to_day}:{}",
            if all_platforms { "all" } else { "pc" }
        );
        self.cached(key, async {
            let now = now_secs();
            let (from, to) = (now + from_day * 86_400, now + to_day * 86_400);
            if sources.igdb.enabled() {
                let mut wh = vec![
                    format!("first_release_date >= {from}"),
                    format!("first_release_date < {to}"),
                    "version_parent = null".into(),
                    "themes != (42)".into(),
                    "hypes >= 1".into(),
                ];
                if !all_platforms {
                    wh.push("platforms = (6)".into());
                }
                let rows = sources
                    .igdb
                    .post(
                        f,
                        "games",
                        &format!(
                            "{IGDB_FIELDS} where {}; sort first_release_date asc; limit 300;",
                            wh.join(" & ")
                        ),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                return Ok(Listed {
                    items: rows.iter().map(from_igdb).collect(),
                    source: "IGDB".into(),
                    error: None,
                });
            }
            if sources.rawg.enabled() {
                let mut items = Vec::new();
                let dates = format!("{},{}", day_of(from), day_of(to));
                for page in 1..=3 {
                    let page = page.to_string();
                    let mut params = vec![
                        ("dates", dates.as_str()),
                        ("ordering", "released"),
                        ("page_size", "40"),
                        ("page", page.as_str()),
                    ];
                    if !all_platforms {
                        params.push(("platforms", "4"));
                    }
                    let r = sources
                        .rawg
                        .get(f, "/games", &params)
                        .await
                        .map_err(|e| e.to_string())?;
                    let results = r["results"].as_array().cloned().unwrap_or_default();
                    items.extend(results.iter().map(from_rawg));
                    if results.len() < 40 {
                        break;
                    }
                }
                return Ok(Listed {
                    items,
                    source: "RAWG".into(),
                    error: None,
                });
            }
            // Steam has no date search: "coming soon" for the future, "popular new" for the past.
            let items = if from_day >= 0 {
                steam_search(f, SteamFilter::ComingSoon).await?
            } else {
                let since = day_of(from);
                steam_search(f, SteamFilter::PopularNew)
                    .await?
                    .into_iter()
                    .filter(|i| i.release_date.as_ref().is_some_and(|d| *d >= since))
                    .collect()
            };
            Ok(Listed {
                items,
                source: "Steam".into(),
                error: None,
            })
        })
        .await
    }

    /// Games released in the last few months that people are playing, newest and most popular first.
    pub async fn recent(&self, sources: &Sources, f: &dyn Fetch, days: i64) -> Result<Listed, String> {
        self.cached(format!("recent:{days}"), async {
            let to = now_secs();
            let from = to - days * 86_400;
            if sources.igdb.enabled() {
                let wh = [
                    format!("first_release_date >= {from}"),
                    format!("first_release_date <= {to}"),
                    "version_parent = null".into(),
                    "themes != (42)".into(),
                    "platforms = (6)".into(),
                    "(hypes >= 1 | total_rating_count >= 1)".into(),
                ];
                let rows = sources
                    .igdb
                    .post(
                        f,
                        "games",
                        &format!(
                            "{IGDB_FIELDS} where {}; sort first_release_date desc; limit 60;",
                            wh.join(" & ")
                        ),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                return Ok(Listed {
                    items: rows.iter().map(from_igdb).collect(),
                    source: "IGDB".into(),
                    error: None,
                });
            }
            if sources.rawg.enabled() {
                let dates = format!("{},{}", day_of(from), day_of(to));
                let r = sources
                    .rawg
                    .get(
                        f,
                        "/games",
                        &[
                            ("dates", dates.as_str()),
                            ("ordering", "-added"),
                            ("page_size", "40"),
                            ("platforms", "4"),
                        ],
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                return Ok(Listed {
                    items: r["results"].as_array().into_iter().flatten().map(from_rawg).collect(),
                    source: "RAWG".into(),
                    error: None,
                });
            }
            Ok(Listed {
                items: steam_search(f, SteamFilter::PopularNew).await?,
                source: "Steam".into(),
                error: None,
            })
        })
        .await
    }

    /// Full details for the Discover game page, cached like the lists.
    pub async fn info(
        &self,
        sources: &Sources,
        f: &dyn Fetch,
        provider: &str,
        id: &str,
    ) -> Result<Option<GameInfo>, String> {
        let key = format!("info:{provider}:{id}");
        let hit = self
            .info_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .filter(|(at, _)| at.elapsed() < CACHE)
            .map(|(_, i)| i.clone());
        let info = match hit {
            Some(i) => i,
            None => {
                let fresh = game_info(sources, f, provider, id).await?;
                self.info_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, (Instant::now(), fresh.clone()));
                fresh
            }
        };
        Ok(info)
    }
}

async fn steam_search(f: &dyn Fetch, filter: SteamFilter) -> Result<Vec<GameListing>, String> {
    let name = match filter {
        SteamFilter::ComingSoon => "comingsoon",
        SteamFilter::PopularNew => "popularnew",
    };
    let count = if filter == SteamFilter::PopularNew { "100" } else { "60" };
    let params = query(&[
        ("filter", name),
        ("category1", "998"),
        ("count", count),
        ("start", "0"),
        ("infinite", "1"),
        ("cc", "us"),
        ("l", "english"),
    ]);
    let r: Value = limited_json(
        f,
        &STEAM_LIMIT,
        Req::get(format!("https://store.steampowered.com/search/results/?{params}")),
    )
    .await
    .map_err(|e| e.to_string())?;
    let rows = parse_steam_search(r["results_html"].as_str().unwrap_or(""));
    let mut items: Vec<GameListing> = rows
        .into_iter()
        .map(|x| {
            let date = steam_date(&x.released);
            let mut l = listing("steam", x.app_id.clone(), x.name);
            l.date_text = if date.is_some() {
                None
            } else if x.released.is_empty() {
                Some("Coming soon".into())
            } else {
                Some(x.released)
            };
            l.release_date = date;
            l.cover_url = Some(steam_cover(&x.app_id));
            l.image_url = Some(steam_header(&x.app_id));
            l.platforms = vec!["PC".into()];
            l.url = Some(format!("https://store.steampowered.com/app/{}/", x.app_id));
            l
        })
        .collect();
    match filter {
        SteamFilter::ComingSoon => {
            items.sort_by(|a, b| {
                a.release_date
                    .as_deref()
                    .unwrap_or("9999")
                    .cmp(b.release_date.as_deref().unwrap_or("9999"))
            });
            Ok(items)
        }
        // "Popular new" also lists evergreen hits (Dota 2, CS2); keep the ones released lately, in popularity order.
        SteamFilter::PopularNew => {
            let (since, today) = (day_from_now(-120), day_from_now(0));
            Ok(items
                .into_iter()
                .filter(|i| i.release_date.as_ref().is_some_and(|d| *d >= since && *d <= today))
                .collect())
        }
    }
}

/// Links listings to library games with the same title (the last game with a title wins, as TS's Map).
pub fn mark_library(items: &mut [GameListing], library: &[lootden_shared::GameSummary]) {
    let mut by_title: HashMap<String, &str> = HashMap::new();
    for g in library {
        by_title.insert(title_key(&g.title), &g.id);
    }
    for i in items {
        i.library_id = by_title.get(&title_key(&i.name)).map(|s| s.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEAM_HTML: &str = concat!(
        r#"<a href="https://store.steampowered.com/app/2644100/Allogloom/?snr=1" data-ds-appid="2644100" class="search_result_row">"#,
        r#"<span class="title">Allogloom</span><div class="search_released responsive_secondrow">Oct 13, 2026</div></a>"#,
        r#"<a href="https://store.steampowered.com/app/555/Portal_2/" data-ds-appid="555"><span class="title">Portal 2</span>"#,
        "<div class=\"search_released responsive_secondrow\">\n  Q1 2027 </div></a>"
    );

    #[test]
    fn parses_steam_search_rows_and_dates() {
        assert_eq!(
            parse_steam_search(STEAM_HTML),
            [
                SteamRow {
                    app_id: "2644100".into(),
                    name: "Allogloom".into(),
                    released: "Oct 13, 2026".into()
                },
                SteamRow {
                    app_id: "555".into(),
                    name: "Portal 2".into(),
                    released: "Q1 2027".into()
                },
            ]
        );
        assert_eq!(steam_date("Oct 13, 2026").as_deref(), Some("2026-10-13"));
        assert_eq!(steam_date("3 Feb, 2027").as_deref(), Some("2027-02-03"));
        assert_eq!(steam_date("Q1 2027"), None);
        assert_eq!(title_key("The Witcher® 3: Wild Hunt"), title_key("witcher 3 wild hunt"));
    }
}
