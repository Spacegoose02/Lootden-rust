//! A client for the LootDen server API. Works natively and in the browser (wasm),
//! where reqwest uses `fetch`.

use lootden_shared::{ApiError, GameDetail, GameSummary, Health};
use serde::de::DeserializeOwned;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not reach the server: {0}")]
    Http(#[from] reqwest::Error),
    #[error("the server said {status}: {message}")]
    Api { status: u16, message: String },
}

pub type Result<T> = std::result::Result<T, Error>;

/// Talks to one LootDen server.
#[derive(Debug, Clone)]
pub struct Client {
    base: String,
    http: reqwest::Client,
}

impl Client {
    /// `base` is the server's address, e.g. `http://lootden.lan:8080`.
    pub fn new(base: impl Into<String>) -> Self {
        Self {
            base: base.into().trim_end_matches('/').to_string(),
            http: reqwest::Client::new(),
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// An absolute URL for a server path, or the URL itself when it already is one
    /// (cover art is often hosted elsewhere).
    pub fn url(&self, path: &str) -> String {
        if path.starts_with("http://") || path.starts_with("https://") {
            path.to_string()
        } else {
            format!("{}/{}", self.base, path.trim_start_matches('/'))
        }
    }

    pub async fn health(&self) -> Result<Health> {
        self.get("/api/health").await
    }

    pub async fn games(&self) -> Result<Vec<GameSummary>> {
        self.get("/api/games").await
    }

    pub async fn game(&self, id: &str) -> Result<GameDetail> {
        self.get(&format!("/api/games/{}", encode(id))).await
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let res = self.http.get(self.url(path)).send().await?;
        let status = res.status();
        if status.is_success() {
            return Ok(res.json().await?);
        }
        let message = match res.json::<ApiError>().await {
            Ok(e) => e.error,
            Err(_) => status.canonical_reason().unwrap_or("error").to_string(),
        };
        Err(Error::Api {
            status: status.as_u16(),
            message,
        })
    }
}

/// Percent-encodes a path segment.
fn encode(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for b in segment.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_join_the_base_and_keep_absolute_ones() {
        let c = Client::new("http://nas:8080/");
        assert_eq!(c.url("/api/games"), "http://nas:8080/api/games");
        assert_eq!(c.url("https://cdn/x.jpg"), "https://cdn/x.jpg");
    }

    #[test]
    fn ids_are_encoded() {
        assert_eq!(encode("a b/c"), "a%20b%2Fc");
    }
}
