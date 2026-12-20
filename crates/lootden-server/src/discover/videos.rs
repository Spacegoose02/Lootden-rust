//! YouTube channel rows on the news and home pages, from the channels' public feeds (no API key).
//! Port of the TS `news/videos.ts`.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use fancy_regex::Regex;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::family::{iso, now_ms, parse_ms};
use crate::metadata::http::{Fetch, Req};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoChannel {
    pub id: String,
    pub name: String,
}

/// A row of videos, like a Glance "videos" widget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoGroup {
    pub id: String,
    pub title: String,
    /// How often to re-check the channels, in minutes.
    pub interval_minutes: i64,
    pub channels: Vec<VideoChannel>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Video {
    pub id: String,
    pub title: String,
    pub url: String,
    pub thumbnail: String,
    pub channel: String,
    pub published_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VideoRow {
    pub id: String,
    pub title: String,
    pub videos: Vec<Video>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VideoRows {
    pub groups: Vec<VideoRow>,
    pub errors: Vec<String>,
}

/// A group as the settings page sends it: channels as ids, @handles, links or stored channels.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub title: Value,
    #[serde(default)]
    pub interval_minutes: Value,
    #[serde(default)]
    pub channels: Vec<ChannelRef>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ChannelRef {
    Text(String),
    Channel { id: String },
}

const SETTINGS_KEY: &str = "video_groups";

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

static CHANNEL_ID: LazyLock<Regex> = LazyLock::new(|| re(r"^UC[\w-]{22}$"));

fn channel(id: &str, name: &str) -> VideoChannel {
    VideoChannel {
        id: id.into(),
        name: name.into(),
    }
}

/// Used until an admin edits the groups: official trailer channels, plus reviews and walkthroughs.
pub fn default_groups() -> Vec<VideoGroup> {
    vec![
        VideoGroup {
            id: "trailers".into(),
            title: "Game Trailers".into(),
            interval_minutes: 60,
            channels: vec![
                channel("UCKy1dAqELo0zrOtPkf0eTMw", "IGN"),
                channel("UCjBp_7RuDBUYbd1LegWEJ8g", "Xbox"),
                channel("UC-2Y8dQb0S6DtpxNgAKoJKA", "PlayStation"),
            ],
        },
        VideoGroup {
            id: "reviews".into(),
            title: "Reviews and Guides".into(),
            interval_minutes: 120,
            channels: vec![
                channel("UCbu2SsF-Or3Rsn3NxqODImw", "GameSpot"),
                channel("UCZ7AeeVbyslLM_8-nVy2B8Q", "Skill Up"),
                channel("UCWBA1-H9A5IldSb3tNwQmtQ", "PowerPyx"),
            ],
        },
    ]
}

/// "prefix:local" for namespaced elements, as written in the document.
fn qname(n: &roxmltree::Node) -> String {
    let local = n.tag_name().name();
    match n.tag_name().namespace().and_then(|ns| n.lookup_prefix(ns)) {
        Some(p) if !p.is_empty() => format!("{p}:{local}"),
        _ => local.to_string(),
    }
}

fn child<'a, 'i>(n: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    n.children().find(|c| c.is_element() && qname(c) == name)
}

fn text(n: Option<roxmltree::Node>) -> String {
    n.map(|n| {
        n.descendants()
            .filter_map(|d| if d.is_text() { d.text() } else { None })
            .collect::<String>()
    })
    .unwrap_or_default()
    .trim()
    .to_string()
}

/// Parses a YouTube channel's Atom feed: the channel's name and its videos, minus Shorts.
pub fn parse_youtube_feed(xml: &str) -> Result<(String, Vec<Video>), String> {
    let doc = roxmltree::Document::parse(xml).map_err(|_| "Not a YouTube feed".to_string())?;
    let feed = doc.root_element();
    if qname(&feed) != "feed" {
        return Err("Not a YouTube feed".into());
    }
    let mut channel = text(child(feed, "title"));
    if channel.is_empty() {
        channel = text(child(feed, "author").and_then(|a| child(a, "name")));
    }
    // Shorts clutter a trailer row; their titles nearly always carry the tag.
    static SHORTS: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)#shorts\b"));
    let videos = feed
        .children()
        .filter(|e| e.is_element() && qname(e) == "entry")
        .filter_map(|e| {
            let id = text(child(e, "yt:videoId"));
            if id.is_empty() {
                return None;
            }
            let thumb = child(e, "media:group")
                .and_then(|g| child(g, "media:thumbnail"))
                .and_then(|t| t.attribute("url").map(String::from));
            let published = text(child(e, "published"));
            let author = text(child(e, "author").and_then(|a| child(a, "name")));
            Some(Video {
                title: text(child(e, "title")),
                url: format!("https://www.youtube.com/watch?v={id}"),
                thumbnail: thumb.unwrap_or_else(|| format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")),
                channel: if author.is_empty() { channel.clone() } else { author },
                published_at: parse_ms(&published).map(iso),
                id,
            })
        })
        .filter(|v| !SHORTS.is_match(&v.title).unwrap_or(false))
        .collect();
    Ok((channel, videos))
}

fn feed_url(id: &str) -> String {
    format!("https://www.youtube.com/feeds/videos.xml?channel_id={id}")
}

/// The saved groups, or the defaults until an admin edits them.
pub fn groups(conn: &Connection) -> rusqlite::Result<Vec<VideoGroup>> {
    let row: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE key = ?", [SETTINGS_KEY], |r| r.get(0))
        .optional()?;
    let Some(row) = row else { return Ok(default_groups()) };
    let mut saved: Vec<VideoGroup> = serde_json::from_str(&row).unwrap_or_default();
    // Rows saved before "Reviews and Guides" existed get it once; deleting it afterwards sticks.
    let offered = conn
        .query_row("SELECT 1 FROM settings WHERE key = 'video_reviews_offered'", [], |_| {
            Ok(())
        })
        .optional()?
        .is_some();
    if !offered {
        conn.execute(
            "INSERT INTO settings (key, value) VALUES ('video_reviews_offered', '1') ON CONFLICT(key) DO NOTHING",
            [],
        )?;
        if !saved.iter().any(|g| g.id == "reviews") {
            saved.extend(default_groups().into_iter().filter(|g| g.id == "reviews"));
            conn.execute(
                "UPDATE settings SET value = ? WHERE key = ?",
                (serde_json::to_string(&saved).unwrap_or_default(), SETTINGS_KEY),
            )?;
        }
    }
    Ok(saved)
}

pub fn store(conn: &Connection, groups: &[VideoGroup]) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        (SETTINGS_KEY, serde_json::to_string(groups).unwrap_or_default()),
    )?;
    Ok(())
}

/// JavaScript's `Number(v) || 60`, rounded and clamped to 15 minutes .. a day.
fn interval(v: &Value) -> i64 {
    let n = match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) if s.trim().is_empty() => 0.0,
        Value::String(s) => s.trim().parse().unwrap_or(0.0),
        Value::Bool(true) => 1.0,
        _ => 0.0,
    };
    let n = if n == 0.0 || n.is_nan() { 60.0 } else { n.round() };
    (n as i64).clamp(15, 24 * 60)
}

/// A channel's videos, when they were fetched, and the error if the last try failed.
type Cached = (i64, Vec<Video>, Option<String>);

#[derive(Default)]
pub struct Videos {
    cache: Mutex<HashMap<String, Cached>>,
}

impl Videos {
    async fn text(&self, fetch: &dyn Fetch, url: &str) -> Result<String, String> {
        let res = fetch
            .fetch(
                Req::get(url)
                    .timeout(Duration::from_secs(15))
                    .header("User-Agent", "Mozilla/5.0 (compatible; LootDen/0.3)")
                    .header("Accept-Language", "en")
                    // The consent cookie skips the EU cookie wall on channel pages.
                    .header("Cookie", "CONSENT=YES+1"),
            )
            .await?;
        if !res.ok() {
            return Err(format!("YouTube answered {} for {url}", res.status));
        }
        Ok(String::from_utf8_lossy(&res.body).into_owned())
    }

    /// Finds a channel's id and name from an id, @handle or youtube.com URL.
    pub async fn resolve(&self, fetch: &dyn Fetch, r: &str) -> Result<VideoChannel, String> {
        static ID: LazyLock<Regex> = LazyLock::new(|| re(r"(UC[\w-]{22})"));
        static HANDLE: LazyLock<Regex> = LazyLock::new(|| re(r"@([\w.-]+)"));
        static YT: LazyLock<Regex> = LazyLock::new(|| re(r"^https?://(www\.|m\.)?youtube\.com/"));
        static CANONICAL: LazyLock<Regex> =
            LazyLock::new(|| re(r#"<link rel="canonical" href="https://www\.youtube\.com/channel/(UC[\w-]{22})""#));
        static EXTERNAL: LazyLock<Regex> = LazyLock::new(|| re(r#""(?:externalId|channelId)":"(UC[\w-]{22})""#));
        let first = |re: &Regex, s: &str| re.captures(s).ok().flatten().map(|c| c[1].to_string());
        let id = match first(&ID, r) {
            Some(id) => id,
            None => {
                let url = match first(&HANDLE, r) {
                    Some(h) => format!("https://www.youtube.com/@{h}"),
                    None if YT.is_match(r).unwrap_or(false) => r.to_string(),
                    None => return Err(format!("\"{r}\" isn't a YouTube channel id, @handle or channel link")),
                };
                let html = self.text(fetch, &url).await?;
                first(&CANONICAL, &html)
                    .or_else(|| first(&EXTERNAL, &html))
                    .ok_or_else(|| format!("Couldn't find the channel id on {url}; paste the UC... id instead"))?
            }
        };
        if !CHANNEL_ID.is_match(&id).unwrap_or(false) {
            return Err(format!("\"{id}\" isn't a channel id"));
        }
        let (name, _) = parse_youtube_feed(&self.text(fetch, &feed_url(&id)).await?)?;
        Ok(VideoChannel {
            name: if name.is_empty() { id.clone() } else { name },
            id,
        })
    }

    /// Checks the groups an admin sent; each new channel is looked up so its id and name are
    /// stored. The caller saves the result.
    pub async fn prepare(
        &self,
        fetch: &dyn Fetch,
        current: Vec<VideoGroup>,
        input: Vec<GroupInput>,
    ) -> Result<Vec<VideoGroup>, String> {
        static GROUP_ID: LazyLock<Regex> = LazyLock::new(|| re(r"^[\w-]{1,40}$"));
        let mut known: HashMap<String, VideoChannel> = current
            .into_iter()
            .flat_map(|g| g.channels)
            .map(|c| (c.id.clone(), c))
            .collect();
        let mut out = Vec::new();
        for g in input {
            let title = match &g.title {
                Value::String(s) => s.trim().to_string(),
                Value::Null => String::new(),
                v => v.to_string(),
            };
            if title.is_empty() {
                return Err("Every video row needs a title".into());
            }
            let mut channels: Vec<VideoChannel> = Vec::new();
            for c in &g.channels {
                let r = match c {
                    ChannelRef::Text(s) => s.trim().to_string(),
                    ChannelRef::Channel { id } => id.clone(),
                };
                if r.is_empty() {
                    continue;
                }
                let ch = match known.get(&r) {
                    Some(c) => c.clone(),
                    None => self.resolve(fetch, &r).await?,
                };
                known.insert(ch.id.clone(), ch.clone());
                if !channels.iter().any(|x| x.id == ch.id) {
                    channels.push(ch);
                }
            }
            let id =
                g.id.filter(|id| GROUP_ID.is_match(id).unwrap_or(false))
                    .unwrap_or_else(|| {
                        crate::auth::random_bytes::<4>()
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect()
                    });
            out.push(VideoGroup {
                id,
                title,
                interval_minutes: interval(&g.interval_minutes),
                channels,
            });
        }
        Ok(out)
    }

    async fn channel_videos(
        &self,
        fetch: &dyn Fetch,
        c: &VideoChannel,
        max_age_ms: i64,
    ) -> (Vec<Video>, Option<String>) {
        let hit = self.cache.lock().unwrap_or_else(|e| e.into_inner()).get(&c.id).cloned();
        if let Some((at, videos, error)) = &hit
            && now_ms() - at < max_age_ms
        {
            return (videos.clone(), error.clone());
        }
        let fresh = match self
            .text(fetch, &feed_url(&c.id))
            .await
            .and_then(|x| parse_youtube_feed(&x))
        {
            Ok((_, videos)) => (videos, None),
            Err(e) => (hit.map(|h| h.1).unwrap_or_default(), Some(format!("{}: {e}", c.name))),
        };
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(c.id.clone(), (now_ms(), fresh.0.clone(), fresh.1.clone()));
        fresh
    }

    /// Each group's newest videos across its channels.
    pub async fn rows(&self, fetch: &dyn Fetch, groups: Vec<VideoGroup>, limit: usize) -> VideoRows {
        let mut errors = Vec::new();
        let rows = futures_util::future::join_all(groups.into_iter().map(|g| async move {
            let results = futures_util::future::join_all(
                g.channels
                    .iter()
                    .map(|c| self.channel_videos(fetch, c, g.interval_minutes * 60_000)),
            )
            .await;
            (g, results)
        }))
        .await;
        let groups = rows
            .into_iter()
            .map(|(g, results)| {
                let mut videos = Vec::new();
                for (v, e) in results {
                    errors.extend(e);
                    videos.extend(v);
                }
                videos.sort_by(|a, b| b.published_at.cmp(&a.published_at));
                videos.truncate(limit);
                VideoRow {
                    id: g.id,
                    title: g.title,
                    videos,
                }
            })
            .collect();
        VideoRows { groups, errors }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub const FEED: &str = r#"<?xml version="1.0"?><feed xmlns:yt="http://www.youtube.com/xml/schemas/2015" xmlns:media="http://search.yahoo.com/mrss/" xmlns="http://www.w3.org/2005/Atom">
<title>IGN</title><author><name>IGN</name></author>
<entry><yt:videoId>abc123</yt:videoId><title>Big Game - Official Trailer</title><author><name>IGN</name></author><published>2026-10-12T15:00:00+00:00</published>
<media:group><media:thumbnail url="https://i1.ytimg.com/vi/abc123/hqdefault.jpg" width="480" height="360"/></media:group></entry>
<entry><yt:videoId>short1</yt:videoId><title>Wow #shorts</title><published>2026-10-12T16:00:00+00:00</published></entry>
</feed>"#;

    #[test]
    fn parses_channel_feeds_and_skips_shorts() {
        let (channel, videos) = parse_youtube_feed(FEED).unwrap();
        assert_eq!(channel, "IGN");
        assert_eq!(videos.len(), 1);
        assert_eq!(videos[0].url, "https://www.youtube.com/watch?v=abc123");
        assert_eq!(videos[0].thumbnail, "https://i1.ytimg.com/vi/abc123/hqdefault.jpg");
        assert_eq!(videos[0].published_at.as_deref(), Some("2026-10-12T15:00:00.000Z"));
        assert!(parse_youtube_feed("<rss/>").is_err());
    }

    #[test]
    fn intervals_read_like_javascript_numbers() {
        assert_eq!(interval(&Value::Null), 60);
        assert_eq!(interval(&serde_json::json!(5)), 15);
        assert_eq!(interval(&serde_json::json!("90.4")), 90);
        assert_eq!(interval(&serde_json::json!(99999)), 1440);
    }
}
