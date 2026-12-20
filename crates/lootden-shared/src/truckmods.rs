//! Mods for SCS Software's truck games (American Truck Simulator, Euro Truck Simulator 2), and
//! the household's mod list and load orders for them. Port of the parts of the TS
//! `shared/src/truckmods.ts` and `truckmodlist.ts` the server uses; the page checks and
//! profile.sii handling live with the desktop app.

use std::sync::LazyLock;

use fancy_regex::Regex;
use serde::{Deserialize, Serialize};

use crate::stardewmods::{cut, squash_spaces};

fn re(src: &str) -> Regex {
    Regex::new(src).expect("valid regex")
}

fn is(r: &Regex, s: &str) -> bool {
    r.is_match(s).unwrap_or(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TruckGame {
    Ats,
    Ets2,
}

impl TruckGame {
    /// `isTruckGame`: "ats" or "ets2", nothing else.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ats" => Some(Self::Ats),
            "ets2" => Some(Self::Ets2),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Ats => "ats",
            Self::Ets2 => "ets2",
        }
    }

    pub fn steam_app_id(self) -> &'static str {
        match self {
            Self::Ats => "270880",
            Self::Ets2 => "227300",
        }
    }
}

/// The kind of truck mod file a name is, or None when it isn't one.
pub fn truck_mod_type(file_name: &str) -> Option<&'static str> {
    let lower = file_name.to_lowercase();
    ["scs", "zip", "7z", "rar"]
        .into_iter()
        .find(|ext| lower.ends_with(&format!(".{ext}")))
}

/// A file name safe to keep on the server and in the game's mod folder: no folders, no odd characters.
pub fn truck_mod_file_name(input: &str) -> Result<String, String> {
    static ODD: LazyLock<Regex> = LazyLock::new(|| re(r#"[\x00-\x1f<>:"|?*]+"#));
    let base = input.rsplit(['\\', '/']).next().unwrap_or("");
    let clean = squash_spaces(&ODD.replace_all(base, ""));
    let clean = clean.trim_start_matches('.').to_string();
    if clean.is_empty() || truck_mod_type(&clean).is_none() {
        return Err("Truck mods are .scs files, or .zip, .7z or .rar archives of them".into());
    }
    let len = clean.chars().count();
    if len <= 150 {
        return Ok(clean);
    }
    let dot = clean.rfind('.').unwrap_or(clean.len());
    let ext = &clean[dot..];
    Ok(format!("{}{ext}", cut(&clean, 150 - ext.chars().count())))
}

/// A readable title for a mod from its file name: "my_cool-mod_v1.2.scs" is "my cool-mod v1.2".
pub fn truck_mod_title(file_name: &str) -> String {
    static EXT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.(scs|zip|7z|rar)$"));
    let stem = EXT.replace(file_name, "");
    let t = cut(&squash_spaces(&stem.replace('_', " ")), 200);
    if t.is_empty() { "Mod".into() } else { t }
}

/// A mod kept on the server for a truck game.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TruckMod {
    pub id: i64,
    pub game: TruckGame,
    pub title: String,
    /// The file as it was downloaded: a .scs, or an archive the app unpacks.
    pub file_name: String,
    pub size_bytes: i64,
    pub source_url: Option<String>,
    pub mod_version: Option<String>,
    pub compatible_versions: Vec<String>,
    pub added_by: Option<String>,
    pub added_at: String,
    pub updated_at: String,
    /// The person asking added it (or is an admin), so they may delete it.
    pub can_delete: bool,
}

// ---- The mod list ------------------------------------------------------------------------

/// What a check of a mod's page found; `status` is one of [`MOD_LINK_STATUSES`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModLinkCheck {
    pub status: String,
    pub checked_at: String,
    pub final_url: Option<String>,
    pub page_title: Option<String>,
    pub latest_version: Option<String>,
    pub latest_game_version: Option<String>,
    pub last_updated: Option<String>,
    pub note: Option<String>,
}

pub const MOD_LINK_STATUSES: [&str; 7] = ["unchecked", "live", "renamed", "moved", "login", "dead", "blocked"];

/// A mod on the household's list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackedTruckMod {
    pub id: i64,
    pub game: TruckGame,
    pub name: String,
    pub source_url: Option<String>,
    pub workshop_id: Option<String>,
    pub category: Option<String>,
    pub game_version: Option<String>,
    pub mod_version: Option<String>,
    pub notes: Option<String>,
    pub files: Vec<String>,
    pub extra: Vec<String>,
    pub retired: bool,
    pub check: Option<ModLinkCheck>,
    pub updated_at: String,
}

/// A mod in a load order: "Coast_to_Coast" (the file Coast_to_Coast.scs) or a Workshop package.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveTruckMod {
    pub package: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TruckLoadOrder {
    pub id: i64,
    pub game: TruckGame,
    pub name: String,
    pub mods: Vec<ActiveTruckMod>,
    pub updated_by: Option<String>,
    pub updated_at: String,
}

/// A web address without tracking bits (fbclid, utm_*, ...), or None when it isn't one.
pub fn clean_mod_url(input: &str) -> Option<String> {
    static SCHEME: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^[a-z][a-z0-9+.-]*:"));
    static TRACKING: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?i)^(fbclid|gclid|dclid|msclkid|igshid|mc_eid|mc_cid|_hsenc|_hsmi|utm_[a-z]+)$"));
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    let full = if is(&SCHEME, s) {
        s.to_string()
    } else {
        format!("https://{s}")
    };
    let mut u = url::Url::parse(&full).ok()?;
    if !matches!(u.scheme(), "https" | "http") || !u.host_str().unwrap_or("").contains('.') {
        return None;
    }
    let pairs: Vec<(String, String)> = u.query_pairs().into_owned().collect();
    if pairs.iter().any(|(k, _)| is(&TRACKING, k)) {
        // Taking a key out re-writes the whole query, as URLSearchParams does.
        let kept: Vec<_> = pairs.into_iter().filter(|(k, _)| !is(&TRACKING, k)).collect();
        if kept.is_empty() {
            u.set_query(None);
        } else {
            u.query_pairs_mut().clear().extend_pairs(kept);
        }
    }
    Some(cut(u.as_str(), 500))
}

/// The Steam Workshop item a link is ("…/sharedfiles/filedetails/?id=123"), or None.
pub fn workshop_id_from_url(input: &str) -> Option<String> {
    static WORKSHOP: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?i)steamcommunity\.com/(sharedfiles|workshop)/filedetails"));
    static ID: LazyLock<Regex> = LazyLock::new(|| re(r"[?&]id=(\d{4,20})"));
    if !is(&WORKSHOP, input) {
        return None;
    }
    Some(ID.captures(input).ok()??[1].to_string())
}

pub fn workshop_url(id: &str) -> String {
    format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}")
}

/// A name boiled down for matching: lower case, letters and digits, common noise words gone.
pub fn mod_key(name: &str) -> String {
    static STEPS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
        vec![
            (re(r"(?i)\.(scs|zip)$"), ""),
            (re(r"[_\-]+"), " "),
            (re(r"\[[^\]]*\]|\([^)]*\)"), " "),
            (re(r"\bv?\d+(\.\d+)+[a-z]?\b"), " "),
            (re(r"[^a-z0-9]+"), " "),
            (re(r"\b(the|for|mod|map|ats|ets2|by|and|a)\b"), " "),
        ]
    });
    let mut s = name.to_lowercase();
    for (r, with) in STEPS.iter() {
        s = r.replace_all(&s, *with).into_owned();
    }
    squash_spaces(&s)
}

/// A mod file's name boiled down so versions of one mod share it ("Coast_to_Coast_v2.22.58.0.scs").
pub fn mod_file_key(file: &str) -> String {
    static STEPS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
        vec![
            (re(r"(?i)\.(scs|zip)$"), ""),
            (re(r"\s*\(\d+\)\s*$"), " "),
            (re(r"\[[^\]]*\]"), " "),
            (re(r"\bv?\d+(?:\.\d+)+[a-z]?\b"), " "),
            (re(r"[_\-.()]+"), " "),
            (re(r"[^a-z0-9 ]+"), " "),
        ]
    });
    let mut s = file.to_lowercase();
    for (r, with) in STEPS.iter() {
        s = r.replace_all(&s, *with).into_owned();
    }
    let is_num = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit());
    let words: Vec<&str> = s
        .split_whitespace()
        .filter(|w| !(w.len() > 1 && w.starts_with('v') && is_num(&w[1..])))
        .collect();
    // A run of two or more bare numbers is a version written with spaces or underscores ("2 9 7 1 158").
    let mut out = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let mut j = i;
        while j < words.len() && is_num(words[j]) {
            j += 1;
        }
        if j - i >= 2 {
            i = j;
        } else {
            out.push(words[i]);
            i += 1;
        }
    }
    out.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_mod_file_names_and_titles() {
        assert_eq!(truck_mod_file_name("C:\\Downloads\\my_mod.SCS").unwrap(), "my_mod.SCS");
        assert_eq!(truck_mod_file_name("..hidden.zip").unwrap(), "hidden.zip");
        assert!(truck_mod_file_name("setup.exe").is_err());
        assert_eq!(
            truck_mod_file_name(&format!("{}.scs", "a".repeat(200)))
                .unwrap()
                .chars()
                .count(),
            150
        );
        assert_eq!(truck_mod_title("my_cool-mod_v1.2.scs"), "my cool-mod v1.2");
        assert_eq!(truck_mod_title(".scs"), "Mod");
    }

    #[test]
    fn cleans_links_and_finds_workshop_items() {
        assert_eq!(
            clean_mod_url("www.example.com/mod?fbclid=abc&x=1").as_deref(),
            Some("https://www.example.com/mod?x=1")
        );
        assert_eq!(
            clean_mod_url("https://example.com/a?utm_source=x").as_deref(),
            Some("https://example.com/a")
        );
        assert_eq!(clean_mod_url("not a link"), None);
        assert_eq!(clean_mod_url("localhost/x"), None);
        assert_eq!(clean_mod_url("ftp://example.com/x"), None);
        assert_eq!(
            workshop_id_from_url("https://steamcommunity.com/sharedfiles/filedetails/?id=3370862855").as_deref(),
            Some("3370862855")
        );
        assert_eq!(workshop_id_from_url("https://example.com/?id=3370862855"), None);
    }

    #[test]
    fn boils_names_down_for_matching() {
        assert_eq!(
            mod_key(&mod_file_key("Coast_to_Coast_v2.22.58.0.scs")),
            "coast to coast"
        );
        assert_eq!(mod_key(&mod_file_key("Reforma 2 9 7 158")), "reforma");
        assert_eq!(mod_key(&mod_file_key("Reforma Mod")), "reforma");
        assert_eq!(mod_file_key("Big Mod (2).scs"), "big mod");
    }
}
