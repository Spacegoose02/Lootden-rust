//! Gaming news from RSS and Atom feeds the admin adds (the TS `news/service.ts` and
//! `routes/news.ts`; a game's own Steam news, `news/updates.ts`, is in `news.rs`). Feeds are fetched when someone opens the news page and kept for 30 minutes.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{delete, get},
};
use fancy_regex::Regex;
use lootden_shared::family::js_string;
use lootden_shared::organize::slice_utf16;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::Principal;
use crate::family::{iso, parse_ms};
use crate::http::{Admin, AppError, Body};
use crate::metadata::http::Req;
use crate::wishlist::{child, img_in_html, qname, text_of};
use crate::{AppState, settings_row};

const CACHE: Duration = Duration::from_secs(30 * 60);
const SETTINGS_KEY: &str = "news_feeds";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewsFeed {
    pub id: String,
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewsItem {
    pub feed_id: String,
    pub feed_title: String,
    pub title: String,
    pub link: String,
    pub published_at: Option<String>,
    pub summary: String,
    pub image: Option<String>,
}

/// A feed's last download: when, its items, and what went wrong.
type Fetched = (Instant, Vec<NewsItem>, Option<String>);

#[derive(Default)]
pub struct News {
    cache: Mutex<HashMap<String, Fetched>>,
}

/// Tags out, the common entities decoded, white space squeezed.
fn strip_html(s: &str) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new("<[^>]+>").expect("valid"));
    static SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("valid"));
    let s = TAG.replace_all(s, " ");
    let s = s
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&quot;", "\"");
    SPACE.replace_all(&s, " ").trim().to_string()
}

/// `Date.parse` for feed dates: RFC 822 (RSS) or ISO (Atom), as an ISO time.
fn feed_date(s: &str) -> Option<String> {
    if s.is_empty() {
        return None;
    }
    let ms = parse_ms(s).or_else(|| {
        jiff::fmt::rfc2822::parse(s)
            .ok()
            .map(|z| z.timestamp().as_millisecond())
    })?;
    Some(iso(ms))
}

/// Parses RSS 2.0 and Atom into a common shape: the feed's title (or the one given) and items.
pub fn parse_feed(xml: &str, feed: &NewsFeed) -> Result<(String, Vec<NewsItem>), String> {
    let bad = || "Not an RSS or Atom feed".to_string();
    let doc = roxmltree::Document::parse(xml).map_err(|_| bad())?;
    let root = doc.root_element();
    let name = qname(&root);
    let title_or = |found: String| {
        if feed.title.is_empty() {
            found
        } else {
            feed.title.clone()
        }
    };
    let item =
        |title: &str, raw_title: String, link: String, date: String, html: String, image: Option<String>| NewsItem {
            feed_id: feed.id.clone(),
            feed_title: title.to_string(),
            title: strip_html(&raw_title),
            link,
            published_at: feed_date(&date),
            summary: slice_utf16(&strip_html(&html), 300),
            image,
        };
    if name == "rss"
        && let Some(ch) = child(root, "channel")
    {
        let title = title_or(text_of(child(ch, "title")));
        let items = ch
            .children()
            .filter(|i| i.is_element() && qname(i) == "item")
            .map(|i| {
                let encoded = text_of(child(i, "content:encoded"));
                let html = if encoded.is_empty() {
                    text_of(child(i, "description"))
                } else {
                    encoded
                };
                let media = child(i, "media:content")
                    .or_else(|| child(i, "media:thumbnail"))
                    .or_else(|| child(i, "enclosure"));
                let image = media
                    .and_then(|m| m.attribute("url").map(String::from))
                    .or_else(|| img_in_html(&html));
                item(
                    &title,
                    text_of(child(i, "title")),
                    text_of(child(i, "link")),
                    text_of(child(i, "pubDate")),
                    html,
                    image,
                )
            })
            .collect();
        return Ok((title, items));
    }
    if name == "feed" {
        let title = title_or(text_of(child(root, "title")));
        let items = root
            .children()
            .filter(|e| e.is_element() && qname(e) == "entry")
            .map(|e| {
                let link = e
                    .children()
                    .filter(|l| l.is_element() && qname(l) == "link")
                    .find(|l| l.attribute("rel").is_none_or(|r| r.is_empty() || r == "alternate"))
                    .and_then(|l| l.attribute("href"))
                    .unwrap_or_default()
                    .to_string();
                let content = text_of(child(e, "content"));
                let html = if content.is_empty() {
                    text_of(child(e, "summary"))
                } else {
                    content
                };
                let published = text_of(child(e, "published"));
                let date = if published.is_empty() {
                    text_of(child(e, "updated"))
                } else {
                    published
                };
                let image = img_in_html(&html);
                item(&title, text_of(child(e, "title")), link, date, html, image)
            })
            .collect();
        return Ok((title, items));
    }
    Err(bad())
}

pub fn feeds(c: &Connection) -> Vec<NewsFeed> {
    settings_row::load_list(c, SETTINGS_KEY)
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect()
}

fn save(c: &Connection, feeds: &[NewsFeed]) -> rusqlite::Result<()> {
    settings_row::save(c, SETTINGS_KEY, &json!(feeds))
}

impl AppState {
    async fn news_download(&self, url: &str) -> Result<String, String> {
        let req = Req::get(url)
            .header("User-Agent", "LootDen/0.3 (+news)")
            .timeout(Duration::from_secs(15));
        let res = self.metadata.fetch.fetch(req).await?;
        if !res.ok() {
            return Err(format!("Feed answered {}", res.status));
        }
        Ok(String::from_utf8_lossy(&res.body).to_string())
    }

    /// Adds a feed after checking that it downloads and parses, so a typo is caught now and not
    /// when someone opens the news page.
    pub async fn news_add(&self, url: &str, title: &str) -> Result<NewsFeed, String> {
        let parsed = url::Url::parse(url).map_err(|_| "Invalid URL".to_string())?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err("Unknown feed address; use http or https".into());
        }
        let mut id = [0u8; 4];
        getrandom::fill(&mut id).expect("the OS has no random numbers");
        let mut feed = NewsFeed {
            id: id.iter().map(|b| format!("{b:02x}")).collect(),
            url: parsed.to_string(),
            title: title.to_string(),
        };
        let (found, _) = parse_feed(&self.news_download(&feed.url).await?, &feed)?;
        if feed.title.is_empty() {
            feed.title = if found.is_empty() {
                parsed.host_str().unwrap_or_default().to_string()
                    + &parsed.port().map(|p| format!(":{p}")).unwrap_or_default()
            } else {
                found
            };
        }
        let saved = feed.clone();
        self.with_db(move |c, _| {
            let mut all = feeds(c);
            all.push(saved);
            Ok(save(c, &all)?)
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
        Ok(feed)
    }

    /// The newest items of all feeds (fetching the ones not seen for 30 minutes), and each
    /// feed's error.
    pub async fn news_items(&self, limit: usize) -> Result<Value, AppError> {
        let all = self.with_db(|c, _| Ok(feeds(c))).await?;
        let stale: Vec<NewsFeed> = {
            let cache = self.news_feeds.cache.lock().unwrap_or_else(|e| e.into_inner());
            all.iter()
                .filter(|f| cache.get(&f.id).is_none_or(|(at, _, _)| at.elapsed() >= CACHE))
                .cloned()
                .collect()
        };
        let fetched = futures_util::future::join_all(stale.iter().map(|f| async move {
            let got = match self.news_download(&f.url).await {
                Ok(xml) => parse_feed(&xml, f).map(|(_, items)| items),
                Err(e) => Err(e),
            };
            (f.id.clone(), got)
        }))
        .await;
        let mut cache = self.news_feeds.cache.lock().unwrap_or_else(|e| e.into_inner());
        for (id, got) in fetched {
            let entry = match got {
                Ok(items) => (Instant::now(), items, None),
                // Keep what was shown before when a feed fails.
                Err(e) => (
                    Instant::now(),
                    cache.get(&id).map(|c| c.1.clone()).unwrap_or_default(),
                    Some(e),
                ),
            };
            cache.insert(id, entry);
        }
        let mut items: Vec<NewsItem> = all
            .iter()
            .flat_map(|f| cache.get(&f.id).map(|c| c.1.clone()).unwrap_or_default())
            .collect();
        items.sort_by(|a, b| {
            b.published_at
                .as_deref()
                .unwrap_or_default()
                .cmp(a.published_at.as_deref().unwrap_or_default())
        });
        items.truncate(limit);
        let errors: Vec<Value> = all
            .iter()
            .filter_map(|f| {
                cache
                    .get(&f.id)
                    .and_then(|c| c.2.clone())
                    .map(|e| json!({ "feedId": f.id, "error": e }))
            })
            .collect();
        Ok(json!({ "items": items, "errors": errors }))
    }
}

async fn items(State(state): State<AppState>, _: Principal) -> Result<Json<Value>, AppError> {
    state.news_items(60).await.map(Json)
}

async fn list_feeds(State(state): State<AppState>, _: Principal) -> Result<Json<Vec<NewsFeed>>, AppError> {
    state.with_db(|c, _| Ok(feeds(c))).await.map(Json)
}

async fn add(State(state): State<AppState>, _: Admin, Body(b): Body) -> Result<Json<NewsFeed>, AppError> {
    let url = js_string(b.get("url"));
    let title = js_string(b.get("title"));
    state
        .news_add(&url, &title)
        .await
        .map(Json)
        .map_err(|e| AppError::BadRequest(format!("Could not add feed: {e}")))
}

async fn remove(State(state): State<AppState>, _: Admin, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    let gone = id.clone();
    state
        .with_db(move |c, _| {
            let rest: Vec<NewsFeed> = feeds(c).into_iter().filter(|f| f.id != gone).collect();
            Ok(save(c, &rest)?)
        })
        .await?;
    state
        .news_feeds
        .cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
    Ok(Json(json!({ "ok": true })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/news", get(items))
        .route("/api/news/feeds", get(list_feeds).post(add))
        .route("/api/news/feeds/{id}", delete(remove))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RSS: &str = r#"<?xml version="1.0"?><rss version="2.0" xmlns:media="http://search.yahoo.com/mrss/"><channel><title>Game News</title>
<item><title>Patch &amp; notes</title><link>https://news.example/a</link><pubDate>Mon, 12 Oct 2026 10:00:00 GMT</pubDate>
<description><![CDATA[<p>Big <b>update</b></p><img src="https://img.example/a.jpg">]]></description></item>
<item><title>Older</title><link>https://news.example/b</link><pubDate>Sun, 11 Oct 2026 10:00:00 GMT</pubDate><media:content url="https://img.example/b.jpg"/></item>
</channel></rss>"#;

    const ATOM: &str = r#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom"><title>Atom Games</title>
<entry><title>Newest</title><link rel="alternate" href="https://atom.example/1"/><updated>2026-10-12T12:00:00Z</updated><summary>Hello</summary></entry></feed>"#;

    fn feed(id: &str) -> NewsFeed {
        NewsFeed {
            id: id.into(),
            url: String::new(),
            title: String::new(),
        }
    }

    #[test]
    fn parses_rss_and_atom() {
        let (title, items) = parse_feed(RSS, &feed("r")).unwrap();
        assert_eq!(title, "Game News");
        assert_eq!(items[0].title, "Patch & notes");
        assert_eq!(items[0].summary, "Big update");
        assert_eq!(items[0].image.as_deref(), Some("https://img.example/a.jpg"));
        assert_eq!(items[0].published_at.as_deref(), Some("2026-10-12T10:00:00.000Z"));
        assert_eq!(items[1].image.as_deref(), Some("https://img.example/b.jpg"));
        let (_, atom) = parse_feed(ATOM, &feed("a")).unwrap();
        assert_eq!(atom[0].link, "https://atom.example/1");
        assert_eq!(atom[0].published_at.as_deref(), Some("2026-10-12T12:00:00.000Z"));
        assert!(parse_feed("<html>nope</html>", &feed("x")).is_err());
    }
}
