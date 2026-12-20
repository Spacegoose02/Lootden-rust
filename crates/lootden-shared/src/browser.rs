//! What a person may open in the desktop app's built-in web browser (port of
//! packages/shared/src/browser.ts). An admin sets it per person; kid profiles start in
//! kid-safe mode. The server keeps it, the app applies it.

use std::sync::LazyLock;

use fancy_regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserPolicy {
    /// "kids": only kid-safe sites (KID_SITES plus `allowed`) and kid-safe search; "open":
    /// everything but `blocked`.
    pub mode: String,
    /// Extra sites a kid-safe browser may open.
    pub allowed: Vec<String>,
    /// Sites never opened, in either mode.
    pub blocked: Vec<String>,
}

/// Sites made for children, open in kid-safe mode without an admin adding them.
pub const KID_SITES: [&str; 13] = [
    "kiddle.co",
    "pbskids.org",
    "kids.nationalgeographic.com",
    "kids.britannica.com",
    "scratch.mit.edu",
    "code.org",
    "khanacademy.org",
    "starfall.com",
    "abcya.com",
    "funbrain.com",
    "lego.com",
    "nasa.gov",
    "duolingo.com",
];

/// Most sites one list holds, so a mistake can't grow the settings without end.
pub const MAX_SITES: usize = 200;

static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9+.-]*://").expect("valid"));
static HOST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([a-z0-9]([a-z0-9-]*[a-z0-9])?\.)+[a-z][a-z0-9-]*[a-z0-9]$|^localhost$|^\d{1,3}(\.\d{1,3}){3}$")
        .expect("valid")
});

/// `String(input ?? "")`.
fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// A site as typed by an admin ("https://www.YouTube.com/watch?v=1", "*.roblox.com",
/// "twitch.tv") reduced to its host without www. None when it isn't a site name.
pub fn clean_site(input: &Value) -> Option<String> {
    let t = text(input).trim().to_lowercase();
    if t.is_empty() {
        return None;
    }
    let t = SCHEME.replace(&t, "").into_owned();
    let t = t.strip_prefix("*.").unwrap_or(&t).to_string();
    let head = t.split(['/', '?', '#']).next().unwrap_or_default();
    let mut host = head.rsplit('@').next().unwrap_or_default().to_string();
    // ":8080" at the end goes.
    if let Some((h, port)) = host.rsplit_once(':')
        && !port.is_empty()
        && port.chars().all(|c| c.is_ascii_digit())
    {
        host = h.to_string();
    }
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let host = host.strip_suffix('.').unwrap_or(host).to_string();
    if host.len() > 253 || !HOST.is_match(&host).unwrap_or(false) {
        return None;
    }
    Some(host)
}

/// A list of sites, cleaned, without duplicates, capped.
pub fn clean_sites(list: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in list.as_array().into_iter().flatten() {
        if let Some(site) = clean_site(item)
            && !out.contains(&site)
        {
            out.push(site);
        }
        if out.len() >= MAX_SITES {
            break;
        }
    }
    out
}

/// A policy from storage or a request, with anything unknown dropped.
pub fn clean_policy(input: &Value, kid_profile: bool) -> BrowserPolicy {
    let mode = match input.get("mode").and_then(Value::as_str) {
        Some(m @ ("kids" | "open")) => m.to_string(),
        _ if kid_profile => "kids".into(),
        _ => "open".into(),
    };
    BrowserPolicy {
        mode,
        allowed: clean_sites(input.get("allowed").unwrap_or(&Value::Null)),
        blocked: clean_sites(input.get("blocked").unwrap_or(&Value::Null)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reduces_what_admins_type_to_a_host() {
        assert_eq!(
            clean_site(&json!("https://www.Twitch.tv/somebody")).as_deref(),
            Some("twitch.tv")
        );
        assert_eq!(clean_site(&json!("*.roblox.com")).as_deref(), Some("roblox.com"));
        assert_eq!(
            clean_site(&json!("user@example.com:8080/x")).as_deref(),
            Some("example.com")
        );
        assert_eq!(clean_site(&json!("localhost")).as_deref(), Some("localhost"));
        assert_eq!(clean_site(&json!("not a site")), None);
        assert_eq!(clean_sites(&json!(["twitch.tv", "TWITCH.tv", "x"])), ["twitch.tv"]);
        assert_eq!(clean_policy(&json!({}), true).mode, "kids");
        assert_eq!(clean_policy(&json!({ "mode": "weird" }), false).mode, "open");
    }
}
