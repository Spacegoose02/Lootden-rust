//! Cover and background images: `GET /api/games/{id}/cover` and `/background`.
//!
//! Uploaded art and art already downloaded (the cache in `<data>/covers` and
//! `<data>/backgrounds`, shared with the TS server) is served from disk; anything else is
//! downloaded into that cache on first request (`AppState::download_image`).

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

pub fn steam_cover(app_id: &str) -> String {
    format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{app_id}/library_600x900.jpg")
}

pub fn steam_header(app_id: &str) -> String {
    format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{app_id}/header.jpg")
}

/// Where an image comes from.
#[derive(Debug, PartialEq, Eq)]
pub enum Image {
    /// A file on disk, with its content type.
    File(PathBuf, String),
    /// Not on disk yet: download the first of these that answers into this file.
    Fetch(Vec<String>, PathBuf),
}

/// Unpadded base64url, as Node's `Buffer.toString("base64url")`.
fn base64url(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        let chars = chunk.len() + 1;
        for i in 0..chars {
            out.push(ABC[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// The last 16 characters of the URL's base64url: the TS cache file names use it.
pub fn url_tail(url: &str) -> String {
    let encoded = base64url(url.as_bytes());
    encoded[encoded.len().saturating_sub(16)..].to_string()
}

pub fn content_type(file: &Path) -> String {
    let mut type_file = file.as_os_str().to_owned();
    type_file.push(".type");
    std::fs::read_to_string(type_file)
        .map(|t| t.trim().to_string())
        .unwrap_or_else(|_| "image/jpeg".into())
}

/// The cover or background of a game, from an upload, the TS server's cache, or its source URL.
pub fn find(conn: &Connection, data_dir: &Path, game_id: &str, kind: &str) -> rusqlite::Result<Option<Image>> {
    let column = if kind == "cover" {
        "cover_override"
    } else {
        "background_override"
    };
    let chosen: Option<String> = conn
        .query_row(
            &format!("SELECT {column} FROM games WHERE id = ?1"),
            params![game_id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    if chosen.as_deref().is_some_and(|c| c.starts_with("upload:")) {
        let file = data_dir.join("artwork").join(format!("{game_id}-{kind}.img"));
        return Ok(file.is_file().then(|| {
            let t = content_type(&file);
            Image::File(file, t)
        }));
    }
    let mut urls: Vec<String> = Vec::new();
    if let Some(c) = chosen {
        urls.push(c);
    } else if let Some((cover, shots, app)) = conn
        .query_row(
            "SELECT cover_url, screenshots, steam_app_id FROM metadata WHERE game_id = ?1",
            params![game_id],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?
    {
        let shots: Vec<String> = shots.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        if kind == "cover" {
            urls.extend(cover);
            if let Some(app) = &app {
                urls.push(steam_cover(app));
                urls.push(steam_header(app));
            }
            urls.extend(shots.into_iter().next());
        } else {
            urls.extend(shots.into_iter().next());
            if let Some(app) = &app {
                urls.push(steam_header(app));
            }
        }
    }
    let Some(first) = urls.first() else {
        return Ok(None);
    };
    let tail = url_tail(first);
    let cached = data_dir
        .join(if kind == "cover" { "covers" } else { "backgrounds" })
        .join(format!("{game_id}-{tail}.img"));
    if cached.is_file() {
        let t = content_type(&cached);
        return Ok(Some(Image::File(cached, t)));
    }
    Ok(Some(Image::Fetch(urls, cached)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_like_node() {
        assert_eq!(base64url(b"hello"), "aGVsbG8");
        assert_eq!(base64url(b"https://x/y?a=b"), "aHR0cHM6Ly94L3k_YT1i");
        assert_eq!(base64url(b""), "");
    }
}
