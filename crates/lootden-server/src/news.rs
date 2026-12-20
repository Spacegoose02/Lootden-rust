//! A game's latest announcements and patch notes from Steam's public news feed. Port of the TS
//! `news/updates.ts` (the `/api/news` routes are not ported yet; update checks use this).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use fancy_regex::{Captures, Regex};
use serde::Serialize;
use serde_json::Value;

use crate::metadata::http::{Fetch, Req};

const TTL: Duration = Duration::from_secs(3 * 3600);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameUpdate {
    pub title: String,
    pub date: String,
    pub url: String,
    /// Plain text with line breaks; Steam's markup is stripped.
    pub body: String,
    /// Tagged as patch notes by the developer.
    pub patch_notes: bool,
}

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

/// Steam's announcement markup ([b], [list][*], [url=...]) as readable plain text.
pub fn steam_markup_to_text(s: &str) -> String {
    static STEPS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
        vec![
            (re(r"\{STEAM_CLAN_IMAGE\}\S*"), ""),
            (re(r"(?i)\[img[^\]]*\][\s\S]*?\[/img\]"), ""),
            (re(r"(?i)\[previewyoutube[^\]]*\][\s\S]*?\[/previewyoutube\]"), ""),
            (re(r"(?i)\[url=([^\]]+)\]([\s\S]*?)\[/url\]"), "$2"),
            (re(r"\s*\[\*\]\s*"), "\n• "),
        ]
    });
    static TAGS: LazyLock<Regex> = LazyLock::new(|| {
        re(r"(?i)\[/?(h\d|b|i|u|strike|list|olist|p|quote|code|table|tr|td|th|spoiler|noparse|hr|url)[^\]]*\]")
    });
    static BLOCK_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^\[/?(h\d|p|list|olist|tr|hr)"));
    static HTML: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
        vec![
            (re(r"(?i)<br\s*/?>"), "\n"),
            (re(r"(?i)</(p|li|h\d)>"), "\n"),
            (re(r"(?i)<li[^>]*>"), "• "),
            (re(r"<[^>]+>"), ""),
        ]
    });
    static SPACES: LazyLock<Regex> = LazyLock::new(|| re(r"[ \t]+\n"));
    static GAPS: LazyLock<Regex> = LazyLock::new(|| re(r"\n{3,}"));

    let mut t = s.to_string();
    for (r, with) in STEPS.iter() {
        t = r.replace_all(&t, *with).into_owned();
    }
    t = TAGS
        .replace_all(&t, |c: &Captures| {
            if BLOCK_TAG.is_match(&c[0]).unwrap_or(false) {
                "\n"
            } else {
                ""
            }
        })
        .into_owned();
    for (r, with) in HTML.iter() {
        t = r.replace_all(&t, *with).into_owned();
    }
    t = t
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    t = SPACES.replace_all(&t, "\n").into_owned();
    t = GAPS.replace_all(&t, "\n\n").into_owned();
    t.trim().to_string()
}

/// Patch notes by tag, or a title that reads like them.
fn looks_like_patch_notes(title: &str, tags: &[String]) -> bool {
    static TITLE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\b(patch|hotfix|update|changelog|v?\d+\.\d+)"));
    tags.iter().any(|t| t == "patchnotes") || TITLE.is_match(title).unwrap_or(false)
}

/// Latest announcements and patch notes, cached for three hours per game.
#[derive(Default)]
pub struct GameUpdates {
    cache: Mutex<HashMap<String, (Instant, Vec<GameUpdate>)>>,
}

impl GameUpdates {
    pub async fn for_steam_app(&self, fetch: &dyn Fetch, app_id: &str) -> Result<Vec<GameUpdate>, String> {
        if let Some((at, items)) = self.cache.lock().expect("news cache").get(app_id)
            && at.elapsed() < TTL
        {
            return Ok(items.clone());
        }
        let url = format!(
            "https://api.steampowered.com/ISteamNews/GetNewsForApp/v2/?appid={}&count=15&maxlength=0&format=json",
            urlencoding(app_id)
        );
        let res = fetch.fetch(Req::get(url).header("User-Agent", "LootDen")).await?;
        if !res.ok() {
            return Err(format!("Steam news answered {}", res.status));
        }
        let data: Value = serde_json::from_slice(&res.body).unwrap_or(Value::Null);
        let empty = Vec::new();
        let items: Vec<GameUpdate> = data["appnews"]["newsitems"]
            .as_array()
            .unwrap_or(&empty)
            .iter()
            // Developer posts only (feed_type 1 or the community announcements feed), not press
            // articles about the game.
            .filter(|n| n["feed_type"].as_i64() == Some(1) || n["feedname"] == "steam_community_announcements")
            .take(8)
            .map(|n| {
                let title = n["title"].as_str().unwrap_or_default().to_string();
                let tags: Vec<String> = n["tags"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                let body: String = steam_markup_to_text(n["contents"].as_str().unwrap_or_default())
                    .chars()
                    .take(6000)
                    .collect();
                GameUpdate {
                    patch_notes: looks_like_patch_notes(&title, &tags),
                    date: crate::family::iso(n["date"].as_i64().unwrap_or(0) * 1000),
                    url: n["url"].as_str().unwrap_or_default().to_string(),
                    title,
                    body,
                }
            })
            .collect();
        self.cache
            .lock()
            .expect("news cache")
            .insert(app_id.to_string(), (Instant::now(), items.clone()));
        Ok(items)
    }
}

fn urlencoding(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_steam_markup() {
        let s = "[h2]Fixes[/h2][list][*]Faster [b]loading[/b][*]See [url=https://x.y]the notes[/url][/list]{STEAM_CLAN_IMAGE}/a.png &amp; more<br>end";
        assert_eq!(
            steam_markup_to_text(s),
            "Fixes\n\n• Faster loading\n• See the notes\n & more\nend"
        );
    }

    #[test]
    fn spots_patch_notes() {
        assert!(looks_like_patch_notes("Hotfix #2", &[]));
        assert!(looks_like_patch_notes("Big news", &["patchnotes".into()]));
        assert!(!looks_like_patch_notes("Halloween event!", &[]));
    }
}
