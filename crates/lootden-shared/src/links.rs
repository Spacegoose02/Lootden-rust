//! Where a link sent to LootDen's downloads goes: port of packages/shared/src/downloadlinks.ts.

/// The torrent client, SABnzbd, or the Download Manager (file hosts and direct files).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadLinkKind {
    Torrent,
    Usenet,
    Direct,
}

impl DownloadLinkKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Torrent => "torrent",
            Self::Usenet => "usenet",
            Self::Direct => "direct",
        }
    }
}

fn scheme_rest(u: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = u.split_once("://")?;
    Some((scheme, rest))
}

/// The path of an http(s) URL, without query or fragment.
fn url_path(u: &str) -> Option<&str> {
    let (scheme, rest) = scheme_rest(u)?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if host_end == 0 {
        return None;
    }
    let after = &rest[host_end..];
    Some(after.split(['?', '#']).next().unwrap_or(""))
}

/// Which downloader takes a link, or None for one LootDen can't download.
pub fn download_link_kind(url: &str) -> Option<DownloadLinkKind> {
    let u = url.trim();
    let lower = u.to_lowercase();
    if lower.starts_with("magnet:?") {
        return (lower.contains("?xt=urn:btih:")
            || lower.contains("&xt=urn:btih:")
            || lower.contains("?xt=urn:btmh:")
            || lower.contains("&xt=urn:btmh:"))
        .then_some(DownloadLinkKind::Torrent);
    }
    let path = url_path(u)?.to_lowercase();
    Some(if path.ends_with(".torrent") {
        DownloadLinkKind::Torrent
    } else if path.ends_with(".nzb") {
        DownloadLinkKind::Usenet
    } else {
        DownloadLinkKind::Direct
    })
}

fn decode(s: &str) -> String {
    let s = s.replace('+', " ");
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A name for a download from its link: a magnet's display name, else the file name in the address.
pub fn download_link_title(url: &str) -> String {
    let u = url.trim();
    let take = |s: &str| s.chars().take(200).collect::<String>();
    if u.to_lowercase().starts_with("magnet:?") {
        let q = &u[u.find('?').map(|i| i + 1).unwrap_or(u.len())..];
        if let Some(dn) = q
            .split('&')
            .find_map(|p| p.strip_prefix("dn="))
            .map(decode)
            .filter(|d| !d.trim().is_empty())
        {
            return take(dn.trim());
        }
        let lower = u.to_lowercase();
        let hash = ["xt=urn:btih:", "xt=urn:btmh:"].iter().find_map(|k| {
            lower.find(k).map(|i| {
                u[i + k.len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
            })
        });
        return match hash.filter(|h| !h.is_empty()) {
            Some(h) => format!("Magnet {}", h.chars().take(12).collect::<String>()),
            None => "Magnet link".into(),
        };
    }
    let Some((_, rest)) = scheme_rest(u) else {
        return "Download".into();
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let path = rest[host.len()..].split(['?', '#']).next().unwrap_or("");
    let last = path.split('/').rfind(|s| !s.is_empty()).map(decode).unwrap_or_default();
    let lower = last.to_lowercase();
    let name = if lower.ends_with(".torrent") {
        &last[..last.len() - 8]
    } else if lower.ends_with(".nzb") {
        &last[..last.len() - 4]
    } else {
        &last
    };
    take(if name.is_empty() { host } else { name })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_titles() {
        let m = "magnet:?xt=urn:btih:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb&dn=Cool+Game";
        assert_eq!(download_link_kind(m), Some(DownloadLinkKind::Torrent));
        assert_eq!(download_link_title(m), "Cool Game");
        assert_eq!(download_link_kind("magnet:?dn=no-hash"), None);
        assert_eq!(
            download_link_kind("https://indexer.example/get/123.nzb?apikey=x"),
            Some(DownloadLinkKind::Usenet)
        );
        assert_eq!(
            download_link_kind("https://x.example/a.torrent"),
            Some(DownloadLinkKind::Torrent)
        );
        assert_eq!(
            download_link_kind("https://pixeldrain.com/u/abc123"),
            Some(DownloadLinkKind::Direct)
        );
        assert_eq!(download_link_kind("ftp://example.com/game.zip"), None);
        assert_eq!(
            download_link_title("https://x.example/files/My%20Game.torrent"),
            "My Game"
        );
        assert_eq!(download_link_title("https://x.example/"), "x.example");
        assert_eq!(
            download_link_title("magnet:?xt=urn:btih:abcdef0123456789"),
            "Magnet abcdef012345"
        );
    }
}
