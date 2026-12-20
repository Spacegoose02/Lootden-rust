//! Roblox experiences an admin picks for the library. Each one is shown only to the profiles the
//! admin chose, under the "Roblox" store, and Play opens the Roblox app straight into it.
//! Port of the TS `shared/src/roblox.ts`.

use std::sync::LazyLock;

use fancy_regex::Regex;
use serde::{Deserialize, Serialize};

/// The add-on id Roblox games carry as store games (badges, the Library's store filter).
pub const ROBLOX_ADDON: &str = "roblox";

/// A Roblox experience on the server, as an admin manages it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RobloxGame {
    /// Roblox's universe id: the experience itself.
    pub universe_id: String,
    /// The place Play starts in (the experience's start place).
    pub place_id: String,
    pub name: String,
    pub description: Option<String>,
    pub creator: Option<String>,
    /// Square icon (Roblox's 512x512).
    pub icon_url: Option<String>,
    /// Wide screenshot, used as the page background.
    pub thumbnail_url: Option<String>,
    /// Roblox's own age recommendation ("Ages 9+"), when it gives one.
    pub age_rating: Option<String>,
    pub genre: Option<String>,
    pub max_players: Option<i64>,
    /// When an admin uploaded their own cover; None for the poster LootDen makes.
    pub custom_cover: Option<String>,
    /// Shown to every profile.
    pub everyone: bool,
    /// The profiles it's shown to (when not everyone).
    pub user_ids: Vec<i64>,
    pub added_at: String,
    pub refreshed_at: String,
}

fn re(src: &str) -> Regex {
    Regex::new(src).expect("valid regex")
}

/// The place id in what an admin pastes: a game page address, a share or start link with
/// ?placeId=, a roblox:// link, or the number alone. None when there isn't one.
pub fn parse_roblox_place(input: &str) -> Option<String> {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| re(r"^\d{1,20}$"));
    static QUERY: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)[?&]placeId=(\d{1,20})\b"));
    static PAGE: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?i)roblox\.com/(?:[a-z]{2}(?:-[a-z]{2})?/)?games/(\d{1,20})\b"));
    static LEGACY: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^roblox://placeId=(\d{1,20})\b"));
    let s = input.trim();
    if NUMBER.is_match(s).unwrap_or(false) {
        return Some(s.to_string());
    }
    for r in [&*QUERY, &*PAGE, &*LEGACY] {
        if let Ok(Some(c)) = r.captures(s) {
            return Some(c[1].to_string());
        }
    }
    None
}

fn component(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The link that opens the Roblox app in a place (Roblox's documented deep link).
pub fn roblox_launch_url(place_id: &str) -> String {
    format!("roblox://experiences/start?placeId={}", component(place_id))
}

/// The experience's page on roblox.com.
pub fn roblox_page_url(place_id: &str) -> String {
    format!("https://www.roblox.com/games/{}", component(place_id))
}

/// The id play time is recorded under for a Roblox place.
pub fn roblox_play_id(place_id: &str) -> String {
    format!("roblox:{place_id}")
}

/// The place a Roblox launch link opens, or None for any other link.
pub fn roblox_place_of(url: &str) -> Option<String> {
    if url.len() >= 7 && url[..7].eq_ignore_ascii_case("roblox:") {
        parse_roblox_place(url)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addons::is_store_launch_url;

    #[test]
    fn reads_place_ids_from_links() {
        let p = |s: &str| parse_roblox_place(s);
        assert_eq!(p("920587237").as_deref(), Some("920587237"));
        assert_eq!(
            p("https://www.roblox.com/games/920587237/Adopt-Me").as_deref(),
            Some("920587237")
        );
        assert_eq!(
            p("https://www.roblox.com/de/games/920587237").as_deref(),
            Some("920587237")
        );
        assert_eq!(
            p("https://www.roblox.com/games/start?placeId=920587237&launchData=x").as_deref(),
            Some("920587237")
        );
        assert_eq!(p("roblox://placeId=920587237").as_deref(), Some("920587237"));
        assert_eq!(p("https://example.com/games/920587237"), None);
        assert_eq!(p("Adopt Me"), None);
        assert_eq!(
            roblox_place_of("roblox://experiences/start?placeId=920587237").as_deref(),
            Some("920587237")
        );
        assert_eq!(roblox_place_of("steam://rungameid/620"), None);
        assert!(is_store_launch_url("roblox://experiences/start?placeId=1"));
    }
}
