//! The release sources LootDen knows (port of sources/adapters/*): GOG's new releases,
//! itch.io's new games, any RSS or Atom feed, and a JSON feed you host yourself.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::client::SourceClient;
use crate::wishlist::{child, qname, text_of};

/// One downloadable file a source lists for a release: its links are mirrors of each other.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReleaseDownload {
    pub title: Option<String>,
    /// magnet: links, .torrent URLs or file-host / direct http(s) links.
    pub uris: Vec<String>,
    /// As the source wrote it ("12.3 GB").
    pub size: Option<String>,
}

/// One release as LootDen shows it, whatever source it came from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReleaseInfo {
    /// Stable within its source (an id, or the URL); used to alert only once.
    pub id: String,
    pub title: String,
    pub date: Option<String>,
    pub platform: Option<String>,
    pub url: Option<String>,
    pub image: Option<String>,
    pub summary: Option<String>,
    pub details: Option<Map<String, Value>>,
    pub downloads: Option<Vec<ReleaseDownload>>,
}

/// What the admin set for a source in Settings, Sources.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceConfig {
    pub enabled: bool,
    pub base_url: String,
    pub api_key: String,
    pub per_minute: i64,
    pub per_hour: i64,
    pub extra_hosts: Vec<String>,
    pub on_my_network: bool,
    pub display_name: String,
}

/// A release source: its id, name, Settings text, default address and limits.
pub struct Adapter {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub default_base_url: &'static str,
    pub needs_key: bool,
    pub nameable: bool,
    pub per_minute: i64,
    pub per_hour: i64,
    pub searchable: bool,
}

pub const ADAPTERS: [Adapter; 4] = [
    Adapter {
        id: "gog-new",
        name: "GOG new releases",
        description: "Games newly released on GOG, from its public catalogue.",
        default_base_url: "https://catalog.gog.com",
        needs_key: false,
        nameable: false,
        per_minute: 4,
        per_hour: 30,
        searchable: false,
    },
    Adapter {
        id: "itch-new",
        name: "itch.io new games",
        description: "Games just published on itch.io, from its public feed.",
        default_base_url: "https://itch.io/feed/new.xml",
        needs_key: false,
        nameable: false,
        per_minute: 2,
        per_hour: 12,
        searchable: false,
    },
    Adapter {
        id: "rss",
        name: "RSS or Atom feed",
        description: "Any RSS or Atom feed of game releases at an address you choose.",
        default_base_url: "",
        needs_key: false,
        nameable: true,
        per_minute: 6,
        per_hour: 60,
        searchable: false,
    },
    Adapter {
        id: "json-feed",
        name: "JSON feed (example)",
        description: "Any JSON Feed, or a list of {title, date, url} items, at an address you choose. Also the template for writing your own source.",
        default_base_url: "",
        needs_key: true,
        nameable: true,
        per_minute: 10,
        per_hour: 120,
        searchable: true,
    },
];

/// "2024.03.21", "Thu, 21 Mar 2024 10:00:00 GMT" or ISO -> "2024-03-21", or None.
pub fn iso_date(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| b.get(r.clone()).is_some_and(|x| x.iter().all(u8::is_ascii_digit));
    let sep = |i: usize| b.get(i).is_some_and(|c| matches!(c, b'.' | b'-' | b'/'));
    if digits(0..4) && sep(4) && digits(5..7) && sep(7) && digits(8..10) {
        return Some(format!("{}-{}-{}", &s[0..4], &s[5..7], &s[8..10]));
    }
    let ms = crate::family::parse_ms(s).or_else(|| {
        jiff::fmt::rfc2822::parse(s)
            .ok()
            .map(|z| z.timestamp().as_millisecond())
    })?;
    Some(crate::family::iso(ms).chars().take(10).collect())
}

fn trimmed(s: String) -> Option<String> {
    let t = s.trim().to_string();
    (!t.is_empty()).then_some(t)
}

/// Tags replaced by spaces and white space squeezed (no entities decoded, as the TS adapter).
fn tags_out(html: &str) -> String {
    static TAG: std::sync::LazyLock<fancy_regex::Regex> =
        std::sync::LazyLock::new(|| fancy_regex::Regex::new("<[^>]+>").expect("valid"));
    TAG.replace_all(html, " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Items from any RSS 2.0, RSS 1.0 or Atom feed, with dates.
pub fn parse_feed(xml: &str, prefix: &str) -> Result<Vec<ReleaseInfo>, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|_| "That address isn't an RSS or Atom feed".to_string())?;
    let root = doc.root_element();
    let name = qname(&root);
    let items: Vec<roxmltree::Node> = if name == "rss" {
        child(root, "channel")
            .map(|c| c.children().filter(|n| n.is_element() && qname(n) == "item").collect())
            .unwrap_or_default()
    } else if name == "rdf:RDF" {
        root.children()
            .filter(|n| n.is_element() && qname(n) == "item")
            .collect()
    } else {
        Vec::new()
    };
    if !items.is_empty() {
        return Ok(items
            .into_iter()
            .filter_map(|i| {
                let title = trimmed(text_of(child(i, "plainTitle"))).or_else(|| trimmed(text_of(child(i, "title"))))?;
                let url = trimmed(text_of(child(i, "link"))).or_else(|| trimmed(text_of(child(i, "guid"))));
                let description = text_of(child(i, "description"));
                let enclosure = child(i, "enclosure")
                    .filter(|e| e.attribute("type").is_some_and(|t| t.starts_with("image")))
                    .and_then(|e| e.attribute("url").map(String::from));
                let thumb = child(i, "media:thumbnail")
                    .or_else(|| child(i, "media:content"))
                    .and_then(|e| e.attribute("url").map(String::from));
                let image = trimmed(text_of(child(i, "imageurl")))
                    .or(enclosure.or(thumb))
                    .or_else(|| crate::wishlist::img_in_html(&description));
                let summary = cut(&tags_out(&description), 300);
                let date = iso_date(&text_of(child(i, "pubDate").or_else(|| child(i, "dc:date"))));
                let guid = trimmed(text_of(child(i, "guid")));
                Some(ReleaseInfo {
                    id: format!(
                        "{prefix}:{}",
                        guid.or_else(|| url.clone()).unwrap_or_else(|| title.clone())
                    ),
                    title,
                    date,
                    url,
                    image,
                    summary: (!summary.is_empty()).then_some(summary),
                    ..Default::default()
                })
            })
            .collect());
    }
    if name != "feed" {
        return Ok(Vec::new());
    }
    Ok(root
        .children()
        .filter(|n| n.is_element() && qname(n) == "entry")
        .filter_map(|e| {
            let title = trimmed(text_of(child(e, "title")))?;
            let links: Vec<roxmltree::Node> = e.children().filter(|l| l.is_element() && qname(l) == "link").collect();
            let url = links
                .iter()
                .find(|l| l.attribute("rel").is_none_or(|r| r == "alternate"))
                .or(links.first())
                .and_then(|l| l.attribute("href").map(String::from));
            let summary = cut(&text_of(child(e, "summary")), 300);
            Some(ReleaseInfo {
                id: format!(
                    "{prefix}:{}",
                    trimmed(text_of(child(e, "id")))
                        .or_else(|| url.clone())
                        .unwrap_or_else(|| title.clone())
                ),
                title,
                date: iso_date(&text_of(child(e, "published").or_else(|| child(e, "updated")))),
                url,
                summary: (!summary.is_empty()).then_some(summary),
                ..Default::default()
            })
        })
        .collect())
}

fn s(v: &Value, k: &str) -> Option<String> {
    match &v[k] {
        Value::String(x) => Some(x.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// A JSON Feed item (or the simpler `{title, date, url}` shape) as a release.
fn json_item(item: &Value, base: &str) -> Option<ReleaseInfo> {
    let title = s(item, "title")
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())?;
    let url = s(item, "url").or_else(|| s(item, "external_url"));
    let details = item["details"].as_object().map(|d| {
        d.iter()
            .filter_map(|(k, v)| match v {
                Value::String(x) => Some((k.clone(), Value::String(x.clone()))),
                Value::Number(n) => Some((k.clone(), Value::String(n.to_string()))),
                _ => None,
            })
            .collect::<Map<String, Value>>()
    });
    let downloads = item["downloads"].as_array().map(|a| {
        a.iter()
            .map(|d| ReleaseDownload {
                title: s(d, "title"),
                uris: d["uris"]
                    .as_array()
                    .map(|u| {
                        u.iter()
                            .map(|x| match x {
                                Value::String(t) => t.clone(),
                                other => other.to_string(),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                size: s(d, "fileSize").or_else(|| s(d, "size")),
            })
            .collect()
    });
    let summary = cut(
        &s(item, "summary")
            .or_else(|| s(item, "content_text"))
            .unwrap_or_default(),
        300,
    );
    Some(ReleaseInfo {
        id: format!(
            "json:{base}:{}",
            s(item, "id").or_else(|| url.clone()).unwrap_or_else(|| title.clone())
        ),
        date: iso_date(
            &s(item, "date")
                .or_else(|| s(item, "date_published"))
                .unwrap_or_default(),
        ),
        platform: s(item, "platform").map(|p| p.to_lowercase()),
        image: s(item, "image").or_else(|| s(item, "banner_image")),
        summary: (!summary.is_empty()).then_some(summary),
        title,
        url,
        details,
        downloads,
    })
}

/// Reads a JSON feed, following `next_url` for up to three pages.
async fn read_json(client: &SourceClient, c: &SourceConfig, first: &str) -> Result<Vec<ReleaseInfo>, String> {
    let headers: Vec<(&str, String)> = if c.api_key.is_empty() {
        vec![]
    } else {
        vec![("Authorization", format!("Bearer {}", c.api_key))]
    };
    let mut next = Some(first.to_string());
    let mut items: Vec<Value> = Vec::new();
    for _ in 0..3 {
        let Some(url) = next.take() else { break };
        let page = client.json(&url, &headers).await?;
        let list = match &page {
            Value::Array(a) => a.clone(),
            other => other["items"].as_array().cloned().unwrap_or_default(),
        };
        next = page["next_url"].as_str().map(String::from);
        if list.is_empty() {
            break;
        }
        items.extend(list);
        if next.is_none() {
            break;
        }
    }
    Ok(items.iter().filter_map(|i| json_item(i, &c.base_url)).collect())
}

/// The newest releases from a source, newest first.
pub async fn latest(id: &str, client: &SourceClient, c: &SourceConfig) -> Result<Vec<ReleaseInfo>, String> {
    match id {
        "rss" => parse_feed(&client.text(&c.base_url).await?, &format!("rss:{}", c.base_url)),
        "itch-new" => Ok(parse_feed(&client.text(&c.base_url).await?, "itch")?
            .into_iter()
            .map(|mut r| {
                let lower = r.title.to_lowercase();
                r.platform = ["[windows]", "[linux]", "[macos]"]
                    .iter()
                    .any(|p| lower.contains(p))
                    .then(|| "pc".into());
                r.title = strip_brackets(&r.title);
                let mut d = Map::new();
                d.insert("Store".into(), "itch.io".into());
                r.details = Some(d);
                r
            })
            .collect()),
        "gog-new" => {
            let url = format!(
                "{}/v1/catalog?limit=48&order=desc:releaseDate&productType=in:game&releaseStatuses=in:new-arrival",
                c.base_url.trim_end_matches('/')
            );
            let data = client.json(&url, &[]).await?;
            Ok(data["products"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| {
                    let title = s(p, "title")?;
                    let url = s(p, "storeLink")
                        .or_else(|| s(p, "slug").map(|sl| format!("https://www.gog.com/en/game/{sl}")));
                    let mut d = Map::new();
                    d.insert("Store".into(), "GOG".into());
                    if let Some(price) = p["price"]["final"].as_str() {
                        d.insert("Price".into(), price.into());
                    }
                    Some(ReleaseInfo {
                        id: format!("gog:{}", s(p, "id").unwrap_or_default()),
                        title,
                        date: iso_date(&s(p, "releaseDate").unwrap_or_default()),
                        platform: Some("pc".into()),
                        url,
                        image: s(p, "coverHorizontal"),
                        details: Some(d),
                        ..Default::default()
                    })
                })
                .collect())
        }
        "json-feed" => read_json(client, c, &c.base_url).await,
        _ => Err("No such source".into()),
    }
}

/// Releases matching a title, for sources that can search.
pub async fn search(
    id: &str,
    client: &SourceClient,
    c: &SourceConfig,
    query: &str,
) -> Result<Vec<ReleaseInfo>, String> {
    if id != "json-feed" {
        return Ok(Vec::new());
    }
    let mut url = url::Url::parse(&c.base_url).map_err(|e| e.to_string())?;
    url.query_pairs_mut().append_pair("q", query);
    read_json(client, c, url.as_str()).await
}

/// "Tiny Quest [Free] [Windows]" -> "Tiny Quest".
fn strip_brackets(t: &str) -> String {
    static TAG: std::sync::LazyLock<fancy_regex::Regex> =
        std::sync::LazyLock::new(|| fancy_regex::Regex::new(r"\s*\[[^\]]*\]").expect("valid"));
    TAG.replace_all(t, "").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_dates_and_feeds() {
        assert_eq!(iso_date("2024.03.21").as_deref(), Some("2024-03-21"));
        assert_eq!(iso_date("Thu, 21 Mar 2024 10:00:00 GMT").as_deref(), Some("2024-03-21"));
        assert_eq!(iso_date("2026-10-01T10:00:00Z").as_deref(), Some("2026-10-01"));
        assert_eq!(iso_date("soon"), None);
        let rss = "<rss><channel><item><title>Tiny Quest [Free] [Windows]</title><link>https://maker.itch.io/tiny</link><pubDate>Mon, 12 Oct 2026 09:00:00 GMT</pubDate></item></channel></rss>";
        let items = parse_feed(rss, "x").unwrap();
        assert_eq!(items[0].date.as_deref(), Some("2026-10-12"));
        assert_eq!(strip_brackets(&items[0].title), "Tiny Quest");
    }
}
