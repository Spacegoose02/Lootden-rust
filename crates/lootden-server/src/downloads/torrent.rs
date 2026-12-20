//! Magnets and .torrent files: port of connectors/torrent.ts and the release rules in rules.ts.

use std::time::Duration;

use serde::Serialize;
use sha1::{Digest, Sha1};

use super::settings::ReleaseRules;
use crate::metadata::http::{Fetch, Req};

/// What a torrent client is handed: a magnet link, or the .torrent file LootDen fetched itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TorrentPayload {
    Magnet { magnet: String, hash: Option<String> },
    File { file: Vec<u8>, hash: String, name: String },
}

impl TorrentPayload {
    pub fn hash(&self) -> Option<&str> {
        match self {
            Self::Magnet { hash, .. } => hash.as_deref(),
            Self::File { hash, .. } => Some(hash),
        }
    }
}

/// The 40-character hex info hash from a magnet link (hex or base32 btih), or None.
pub fn magnet_hash(magnet: &str) -> Option<String> {
    let lower = magnet.to_lowercase();
    let at = lower.find("xt=urn:btih:")? + 12;
    let btih: String = lower[at..].chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    if btih.len() == 40 && btih.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(btih);
    }
    if btih.len() != 32
        || !btih
            .bytes()
            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
    {
        return None;
    }
    const ABC: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let bits: String = btih
        .bytes()
        .map(|c| format!("{:05b}", ABC.iter().position(|a| *a == c).unwrap_or(0)))
        .collect();
    Some(
        bits.as_bytes()
            .chunks(4)
            .map(|c| {
                format!(
                    "{:x}",
                    u8::from_str_radix(std::str::from_utf8(c).unwrap_or("0"), 2).unwrap_or(0)
                )
            })
            .collect(),
    )
}

/// The info hash of a .torrent file: SHA-1 of its bencoded "info" dictionary.
pub fn torrent_info_hash(buf: &[u8]) -> Result<String, String> {
    let bad = || "Not a torrent file".to_string();
    fn skip(buf: &[u8], i: &mut usize, depth: u32) -> Result<(), String> {
        let bad = || "Not a torrent file".to_string();
        if depth > 64 {
            return Err(bad());
        }
        let c = *buf.get(*i).ok_or_else(bad)?;
        match c {
            b'i' => {
                let e = buf[*i..].iter().position(|b| *b == b'e').ok_or_else(bad)?;
                *i += e + 1;
            }
            b'l' | b'd' => {
                *i += 1;
                while *buf.get(*i).ok_or_else(bad)? != b'e' {
                    skip(buf, i, depth + 1)?;
                }
                *i += 1;
            }
            b'0'..=b'9' => {
                let colon = buf[*i..].iter().position(|b| *b == b':').ok_or_else(bad)? + *i;
                let len: usize = std::str::from_utf8(&buf[*i..colon])
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(bad)?;
                *i = colon + 1 + len;
            }
            _ => return Err(bad()),
        }
        Ok(())
    }
    if buf.first() != Some(&b'd') {
        return Err(bad());
    }
    let mut i = 1;
    while i < buf.len() && buf[i] != b'e' {
        let colon = buf[i..].iter().position(|b| *b == b':').ok_or_else(bad)? + i;
        let len: usize = std::str::from_utf8(&buf[i..colon])
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or_else(bad)?;
        let key = buf.get(colon + 1..colon + 1 + len).ok_or_else(bad)?;
        i = colon + 1 + len;
        let start = i;
        skip(buf, &mut i, 0)?;
        if key == b"info" {
            let part = buf.get(start..i).ok_or_else(bad)?;
            return Ok(Sha1::digest(part).iter().map(|b| format!("{b:02x}")).collect());
        }
    }
    Err("The torrent file has no info section".into())
}

fn host(url: &str) -> String {
    url.split_once("://")
        .map(|(_, r)| r.split(['/', '?']).next().unwrap_or(""))
        .unwrap_or(url)
        .to_string()
}

/// Resolves `location` against `base` (absolute, root-relative or relative).
fn join_url(base: &str, location: &str) -> String {
    if location.contains("://") {
        return location.into();
    }
    let (scheme, rest) = base.split_once("://").unwrap_or(("http", base));
    let host_end = rest.find('/').unwrap_or(rest.len());
    let origin = format!("{scheme}://{}", &rest[..host_end]);
    if let Some(p) = location.strip_prefix("//") {
        return format!("{scheme}://{p}");
    }
    if location.starts_with('/') {
        return format!("{origin}{location}");
    }
    let path = rest[host_end..].split('?').next().unwrap_or("/");
    let dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    format!("{origin}{dir}/{location}")
}

/// Turns a search result's link into something every torrent client accepts. Prowlarr hands
/// out its own download links, which often redirect to a magnet or need Prowlarr to be
/// reachable from the torrent client; qBittorrent fails those silently, so LootDen follows them.
pub async fn resolve_torrent(url: &str, f: &dyn Fetch) -> Result<TorrentPayload, String> {
    if url.starts_with("magnet:") {
        return Ok(TorrentPayload::Magnet {
            magnet: url.into(),
            hash: magnet_hash(url),
        });
    }
    let mut current = url.to_string();
    for _ in 0..6 {
        let req = Req::get(&current)
            .no_redirects()
            .timeout(Duration::from_secs(30))
            .header("User-Agent", "LootDen");
        let res = f.fetch(req).await.map_err(|e| {
            format!(
                "Couldn't fetch the torrent from {}: {e}. Check that Prowlarr's address under Settings is reachable from LootDen.",
                host(&current)
            )
        })?;
        if (300..400).contains(&res.status)
            && let Some(loc) = res.header("location")
        {
            if loc.starts_with("magnet:") {
                return Ok(TorrentPayload::Magnet {
                    magnet: loc.into(),
                    hash: magnet_hash(loc),
                });
            }
            current = join_url(&current, loc);
            continue;
        }
        if !res.ok() {
            return Err(format!("The indexer answered {} for the torrent link", res.status));
        }
        let head: String = res.body.iter().take(200).map(|b| *b as char).collect();
        if head.starts_with("magnet:") {
            return Ok(TorrentPayload::Magnet {
                magnet: head.trim().into(),
                hash: magnet_hash(&head),
            });
        }
        if res.body.first() != Some(&b'd') {
            let lower = head.to_lowercase();
            return Err(if lower.contains("<html") || lower.contains("<!doctype") {
                "The indexer sent a web page instead of a torrent (it may need a login or FlareSolverr in Prowlarr)"
                    .into()
            } else {
                "The indexer's link didn't return a torrent file".into()
            });
        }
        let name = res
            .header("content-disposition")
            .and_then(|d| {
                d.split_once("filename=").map(|(_, n)| {
                    n.trim_start_matches('"')
                        .split(['"', ';'])
                        .next()
                        .unwrap_or("")
                        .to_string()
                })
            })
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "download.torrent".into());
        let hash = torrent_info_hash(&res.body)?;
        return Ok(TorrentPayload::File {
            file: res.body,
            hash,
            name,
        });
    }
    Err("The torrent link redirected too many times".into())
}

/// Waits for a client to list a torrent; some clients answer "Ok." and then drop bad torrents.
pub async fn wait_for<F, Fut>(mut has: F, tries: u32, delay: Duration) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<bool, String>>,
{
    for _ in 0..tries {
        if has().await.unwrap_or(false) {
            return true;
        }
        tokio::time::sleep(delay).await;
    }
    false
}

// ---- Release rules ------------------------------------------------------------------------

/// A Prowlarr search result.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub guid: String,
    pub title: String,
    #[serde(serialize_with = "super::clients::whole")]
    pub size_bytes: f64,
    pub indexer: String,
    pub protocol: String,
    /// What to hand to the download client: magnet link or .torrent/.nzb URL.
    pub download_url: String,
    pub info_url: Option<String>,
    #[serde(serialize_with = "super::clients::whole_opt")]
    pub seeders: Option<f64>,
    #[serde(serialize_with = "super::clients::whole_opt")]
    pub leechers: Option<f64>,
    pub published_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Judged {
    pub allowed: bool,
    pub reason: Option<String>,
    #[serde(serialize_with = "super::clients::whole")]
    pub score: f64,
}

fn words(s: &str) -> String {
    let lower = s.to_lowercase();
    let mut out = String::from(" ");
    let mut gap = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if gap && out.len() > 1 {
                out.push(' ');
            }
            gap = false;
            out.push(c);
        } else {
            gap = true;
        }
    }
    out.push(' ');
    out
}

fn has(title: &str, word: &str) -> bool {
    words(title).contains(&words(word))
}

/// Applies the release rules to one search result (TS `judgeRelease`, without the wanted-list title check).
pub fn judge_release(r: &SearchResult, rules: &ReleaseRules) -> Judged {
    let no = |reason: String| Judged {
        allowed: false,
        reason: Some(reason),
        score: 0.0,
    };
    if rules
        .blocked_indexers
        .iter()
        .any(|i| i.eq_ignore_ascii_case(&r.indexer))
    {
        return no(format!("{} is blocked", r.indexer));
    }
    if let Some(m) = rules.must_contain.iter().find(|w| !has(&r.title, w)) {
        return no(format!("Doesn't mention \"{m}\""));
    }
    if let Some(b) = rules.must_not_contain.iter().find(|w| has(&r.title, w)) {
        return no(format!("Mentions \"{b}\""));
    }
    let mb = r.size_bytes / 1024.0 / 1024.0;
    let fmt = |n: f64| {
        if n.fract() == 0.0 {
            format!("{}", n as i64)
        } else {
            n.to_string()
        }
    };
    if rules.min_size_mb > 0.0 && mb < rules.min_size_mb {
        return no(format!("Smaller than {} MB", fmt(rules.min_size_mb)));
    }
    if rules.max_size_mb > 0.0 && mb > rules.max_size_mb {
        return no(format!("Bigger than {} MB", fmt(rules.max_size_mb)));
    }
    if r.protocol == "torrent"
        && let Some(s) = r.seeders
        && s < rules.min_seeders
    {
        return no(format!("Fewer than {} seeders", fmt(rules.min_seeders)));
    }
    let n = rules.preferred.len();
    let mut score = 0.0;
    // Earlier preferred words count for more.
    for (i, w) in rules.preferred.iter().enumerate() {
        if has(&r.title, w) {
            score += ((n - i) * 1000) as f64;
        }
    }
    if rules.prefer_protocol != "any" && r.protocol == rules.prefer_protocol {
        score += 500.0;
    }
    score += r
        .seeders
        .unwrap_or(if r.protocol == "usenet" { 50.0 } else { 0.0 })
        .min(200.0);
    Judged {
        allowed: true,
        reason: None,
        score,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes() {
        assert_eq!(
            magnet_hash(&format!("magnet:?xt=urn:btih:{}&dn=x", "B".repeat(40))),
            Some("b".repeat(40))
        );
        // Base32 of 20 zero bytes is 32 'a's.
        assert_eq!(
            magnet_hash(&format!("magnet:?xt=urn:btih:{}", "a".repeat(32))),
            Some("0".repeat(40))
        );
        assert_eq!(magnet_hash("magnet:?dn=x"), None);
        let t = b"d8:announce3:url4:infod6:lengthi10e4:name4:Cool12:piece lengthi16384e6:pieces0:ee";
        let info = b"d6:lengthi10e4:name4:Cool12:piece lengthi16384e6:pieces0:e";
        let want: String = Sha1::digest(info).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(torrent_info_hash(t).unwrap(), want);
        assert!(torrent_info_hash(b"<html>").is_err());
        assert_eq!(join_url("http://p:9696/2/download?x=1", "/a/b"), "http://p:9696/a/b");
        assert_eq!(
            join_url("http://p:9696/2/download", "c.torrent"),
            "http://p:9696/2/c.torrent"
        );
    }

    #[test]
    fn judges_releases() {
        let rules: ReleaseRules = serde_json::from_value(super::super::settings::defaults()["rules"].clone()).unwrap();
        let r = |title: &str, seeders: Option<f64>| SearchResult {
            guid: "g".into(),
            title: title.into(),
            size_bytes: 100.0,
            indexer: "X".into(),
            protocol: "torrent".into(),
            download_url: "magnet:".into(),
            info_url: None,
            seeders,
            leechers: None,
            published_at: None,
        };
        assert!(!judge_release(&r("Cool Game OST", Some(5.0)), &rules).allowed);
        assert!(!judge_release(&r("Cool Game", Some(0.0)), &rules).allowed);
        assert_eq!(judge_release(&r("Cool Game", Some(99.0)), &rules).score, 99.0);
        assert!(has("Cool.Game-GOG", "gog"));
        assert!(!has("Cooler Game", "cool"));
    }
}
