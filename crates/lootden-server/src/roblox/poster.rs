//! Portrait posters for Roblox games: Roblox only has square icons and wide screenshots, and
//! neither fits a 2:3 cover on its own. Port of the TS `roblox/poster.ts`.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use lootden_shared::roblox::RobloxGame;
use sha2::{Digest, Sha256};

use crate::metadata::http::{Fetch, Req};

const W: f64 = 600.0;
const H: f64 = 900.0;
const ICON: f64 = 340.0;

/// Bumped when the poster's look changes, so browsers fetch the new one.
const POSTER_STYLE: &str = "2";

const ACCEPT: &str = "image/avif,image/webp,image/png,image/jpeg,image/*;q=0.8,*/*;q=0.5";
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36 LootDen";

fn esc(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '&' | '<' | '>' | '"' | '\'' => format!("&#{};", c as u32),
            c => c.to_string(),
        })
        .collect()
}

/// Splits a title into at most `max_lines` lines that fit the poster at the given size.
pub fn title_lines(title: &str, per_line: usize, max_lines: usize) -> Vec<String> {
    let len = |s: &str| s.encode_utf16().count();
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for w in title.split_whitespace() {
        let next = if cur.is_empty() {
            w.to_string()
        } else {
            format!("{cur} {w}")
        };
        if len(&next) <= per_line || cur.is_empty() {
            cur = next;
        } else {
            lines.push(std::mem::replace(&mut cur, w.to_string()));
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        let last = lines[max_lines - 1].clone();
        // The last word goes, with the spaces before it (`/\s*\S*$/`).
        let without = last.trim_end_matches(|c: char| !c.is_whitespace()).trim_end();
        lines[max_lines - 1] = format!("{without}…");
    }
    lines
}

/// Only Roblox's own image servers: the addresses come from Roblox's API, but the server fetches them.
fn is_roblox_image(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host_str()
                .is_some_and(|h| h == "rbxcdn.com" || h.ends_with(".rbxcdn.com"))
    })
}

/// A hue from the game's id, for the background when Roblox has no screenshot.
fn hue_of(id: &str) -> u64 {
    id.encode_utf16().fold(7u64, |h, c| (h * 31 + c as u64) % (1 << 32)) % 360
}

/// The poster as an SVG with its pictures inside: the screenshot fills the frame behind,
/// darkened toward the bottom, with the square icon large in the middle and the name underneath.
pub fn poster_svg(universe_id: &str, name: &str, icon: Option<&str>, shot: Option<&str>) -> String {
    let hue = hue_of(universe_id);
    let n = name.encode_utf16().count();
    let font_size: f64 = if n > 34 {
        46.0
    } else if n > 18 {
        54.0
    } else {
        64.0
    };
    let lines = title_lines(name, ((W - 80.0) / (font_size * 0.56)).floor() as usize, 3);
    let icon_x = (W - ICON) / 2.0;
    let icon_y = 170.0;
    // Without an icon the name sits in the middle instead.
    let text_y = if icon.is_some() {
        icon_y + ICON + 60.0 + font_size * 0.8
    } else {
        H / 2.0 - ((lines.len() as f64 - 1.0) * font_size * 1.12) / 2.0 + font_size * 0.35
    };
    let shot_tag = shot.map_or(String::new(), |s| {
        format!(
            "<image href=\"{s}\" xlink:href=\"{s}\" x=\"-40\" y=\"-40\" width=\"{}\" height=\"{}\" preserveAspectRatio=\"xMidYMid slice\" filter=\"url(#blur)\"/>",
            W + 80.0,
            H + 80.0
        )
    });
    let icon_tag = icon.map_or(String::new(), |i| {
        format!(
            "<rect x=\"{icon_x}\" y=\"{icon_y}\" width=\"{ICON}\" height=\"{ICON}\" rx=\"56\" fill=\"#000\" filter=\"url(#lift)\"/>\n\
<image href=\"{i}\" xlink:href=\"{i}\" x=\"{icon_x}\" y=\"{icon_y}\" width=\"{ICON}\" height=\"{ICON}\" preserveAspectRatio=\"xMidYMid slice\" clip-path=\"url(#round)\"/>\n\
<rect x=\"{icon_x}\" y=\"{icon_y}\" width=\"{ICON}\" height=\"{ICON}\" rx=\"56\" fill=\"none\" stroke=\"#fff\" stroke-opacity=\"0.85\" stroke-width=\"6\"/>"
        )
    });
    let text = lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            format!(
                "  <text x=\"{}\" y=\"{}\" font-size=\"{font_size}\" font-weight=\"800\">{}</text>",
                W / 2.0,
                text_y + i as f64 * font_size * 1.12,
                esc(l)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{W}\" height=\"{H}\" viewBox=\"0 0 {W} {H}\">\n\
<defs>\n\
  <linearGradient id=\"bg\" x1=\"0\" y1=\"0\" x2=\"0.4\" y2=\"1\"><stop offset=\"0\" stop-color=\"hsl({hue} 60% 38%)\"/><stop offset=\"1\" stop-color=\"hsl({} 65% 14%)\"/></linearGradient>\n\
  <linearGradient id=\"shade\" x1=\"0\" y1=\"0\" x2=\"0\" y2=\"1\"><stop offset=\"0\" stop-color=\"#000\" stop-opacity=\"0.15\"/><stop offset=\"0.45\" stop-color=\"#000\" stop-opacity=\"0.35\"/><stop offset=\"1\" stop-color=\"#000\" stop-opacity=\"0.85\"/></linearGradient>\n\
  <filter id=\"blur\" x=\"-10%\" y=\"-10%\" width=\"120%\" height=\"120%\"><feGaussianBlur stdDeviation=\"10\"/></filter>\n\
  <filter id=\"lift\" x=\"-20%\" y=\"-20%\" width=\"140%\" height=\"140%\"><feDropShadow dx=\"0\" dy=\"14\" stdDeviation=\"18\" flood-color=\"#000\" flood-opacity=\"0.55\"/></filter>\n\
  <clipPath id=\"round\"><rect x=\"{icon_x}\" y=\"{icon_y}\" width=\"{ICON}\" height=\"{ICON}\" rx=\"56\"/></clipPath>\n\
</defs>\n\
<rect width=\"{W}\" height=\"{H}\" fill=\"url(#bg)\"/>\n\
{shot_tag}\n\
<rect width=\"{W}\" height=\"{H}\" fill=\"url(#shade)\"/>\n\
{icon_tag}\n\
<g font-family=\"'Segoe UI', 'Inter', system-ui, -apple-system, Roboto, Arial, sans-serif\" text-anchor=\"middle\" fill=\"#fff\">\n\
{text}\n\
  <text x=\"{}\" y=\"{}\" font-size=\"26\" font-weight=\"700\" letter-spacing=\"6\" fill-opacity=\"0.75\">ROBLOX</text>\n\
</g>\n\
</svg>",
        (hue + 40) % 360,
        W / 2.0,
        H - 42.0
    )
}

/// An image's type from its first bytes: PNG, JPEG, WebP or GIF. None for anything else.
pub fn image_type(b: &[u8]) -> Option<&'static str> {
    if b.len() >= 8 && b[0] == 0x89 && &b[1..4] == b"PNG" {
        Some("image/png")
    } else if b.len() >= 3 && b[..3] == [0xff, 0xd8, 0xff] {
        Some("image/jpeg")
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else if b.len() >= 6 && &b[..4] == b"GIF8" {
        Some("image/gif")
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct Poster {
    pub svg: String,
    /// Whether Roblox's pictures made it in (without them it's only the name).
    pub pictures: bool,
}

/// Changes when the game's name or pictures do, so browsers drop an old poster.
pub fn version(g: &RobloxGame) -> String {
    let null = |v: &Option<String>| v.clone().unwrap_or_else(|| "null".into());
    let text = format!(
        "{POSTER_STYLE}\n{}\n{}\n{}\n{}",
        g.name,
        null(&g.icon_url),
        null(&g.thumbnail_url),
        g.custom_cover.as_deref().unwrap_or("")
    );
    Sha256::digest(text.as_bytes())
        .iter()
        .take(5)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Made posters, each game's pictures fetched from Roblox once.
#[derive(Default)]
pub struct Posters(Mutex<HashMap<String, Poster>>);

impl Posters {
    pub async fn poster(&self, f: &dyn Fetch, g: &RobloxGame) -> Poster {
        let key = format!("{}:{}", g.universe_id, version(g));
        if let Some(p) = self.0.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return p.clone();
        }
        let (icon, shot) = tokio::join!(inline(f, g.icon_url.as_deref()), inline(f, g.thumbnail_url.as_deref()));
        let p = Poster {
            svg: poster_svg(&g.universe_id, &g.name, icon.as_deref(), shot.as_deref()),
            pictures: icon.is_some() || shot.is_some(),
        };
        // A poster made without its pictures (Roblox's image servers unreachable) is tried again next time.
        if p.pictures || (g.icon_url.is_none() && g.thumbnail_url.is_none()) {
            let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if map.len() > 500 {
                map.clear();
            }
            map.insert(key, p.clone());
        }
        p
    }
}

/// A picture as a data: address, so the SVG shows it inside an img (which never loads outside files).
async fn inline(f: &dyn Fetch, url: Option<&str>) -> Option<String> {
    let url = url.filter(|u| is_roblox_image(u))?;
    // Roblox's image servers answer some clients without a browser's headers with an error page.
    let req = Req::get(url)
        .header("accept", ACCEPT)
        .header("user-agent", UA)
        .timeout(Duration::from_secs(15));
    let res = match f.fetch(req).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("Roblox picture not fetched: {url}: {e}");
            return None;
        }
    };
    if !res.ok() {
        tracing::warn!("Roblox picture not fetched: {url}: {}", res.status);
        return None;
    }
    // The bytes say what the picture is: the servers' Content-Type isn't always an image one.
    let Some(kind) = image_type(&res.body).filter(|_| res.body.len() <= 4 * 1024 * 1024) else {
        tracing::warn!("Roblox picture isn't a usable image: {url}");
        return None;
    };
    Some(format!("data:{kind};base64,{}", STANDARD.encode(&res.body)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_and_escapes_names() {
        assert_eq!(title_lines("Adopt Me!", 16, 3), ["Adopt Me!"]);
        assert_eq!(
            title_lines("Work at a Pizza Place", 12, 3),
            ["Work at a", "Pizza Place"]
        );
        let three = title_lines("one two three four five six seven", 5, 3);
        assert_eq!(three.len(), 3);
        assert!(three[2].ends_with('…'));
        let svg = poster_svg("1", "<script>\"x\"</script> & co", None, None);
        assert!(!svg.contains("<script>"));
        assert!(svg.contains("&#60;script&#62;"));
        assert_eq!(image_type(b"RIFF0000WEBPVP8 "), Some("image/webp"));
        assert_eq!(image_type(b"GIF89a.."), Some("image/gif"));
        assert_eq!(image_type(b"<html>"), None);
    }
}
