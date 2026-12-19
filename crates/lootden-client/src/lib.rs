//! A client for the LootDen server API. Works natively and in the browser (wasm),
//! where reqwest uses `fetch`.

use lootden_shared::{ApiError, GameDetail, GameSummary, Health, User};
use serde::Deserialize;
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
    /// A personal API token (`gmt_...`) or the service token, sent as `Authorization: Bearer`.
    /// Without one, the browser's session cookie signs requests in (web UI on the same origin).
    token: Option<String>,
}

/// `POST /api/auth/login` with `client: true`: a personal API token for this device.
#[derive(Debug, Clone, Deserialize)]
pub struct Login {
    pub token: String,
    pub user: User,
}

impl Client {
    /// `base` is the server's address, e.g. `http://lootden.lan:8080`.
    pub fn new(base: impl Into<String>) -> Self {
        Self {
            base: base.into().trim_end_matches('/').to_string(),
            http: reqwest::Client::new(),
            token: None,
        }
    }

    /// Signs requests in with this token.
    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into()).filter(|t: &String| !t.is_empty());
        self
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// An absolute URL for a server path, or the URL itself when it already is one
    /// (cover art is often hosted elsewhere). For things fetched without this client (images),
    /// server paths carry the token as `?token=`, which the server accepts like the header.
    pub fn url(&self, path: &str) -> String {
        if path.starts_with("http://") || path.starts_with("https://") {
            return path.to_string();
        }
        let url = self.join(path);
        match &self.token {
            Some(t) => format!("{url}{}token={}", if url.contains('?') { '&' } else { '?' }, encode(t)),
            None => url,
        }
    }

    fn join(&self, path: &str) -> String {
        format!("{}/{}", self.base, path.trim_start_matches('/'))
    }

    /// Signs in with a password and gets a personal API token for `device`. `code` is the
    /// authenticator app's code for accounts with two-step sign-in.
    pub async fn login(&self, username: &str, password: &str, device: &str, code: Option<&str>) -> Result<Login> {
        let mut body =
            serde_json::json!({ "username": username, "password": password, "client": true, "device": device });
        if let Some(c) = code {
            body["code"] = c.into();
        }
        let res = self.http.post(self.join("/api/auth/login")).json(&body).send().await?;
        Self::answer(res).await
    }

    /// Who the token belongs to.
    pub async fn me(&self) -> Result<serde_json::Value> {
        self.get("/api/me").await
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
        let mut req = self.http.get(self.join(path));
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        Self::answer(req.send().await?).await
    }

    async fn answer<T: DeserializeOwned>(res: reqwest::Response) -> Result<T> {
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
    fn image_urls_carry_the_token() {
        let c = Client::new("http://nas:8080").with_token("gmt_a-b");
        assert_eq!(
            c.url("/api/games/x/cover?v=1"),
            "http://nas:8080/api/games/x/cover?v=1&token=gmt_a-b"
        );
        assert_eq!(
            c.url("/api/games/x/cover"),
            "http://nas:8080/api/games/x/cover?token=gmt_a-b"
        );
        assert_eq!(c.url("https://cdn/x.jpg"), "https://cdn/x.jpg");
    }

    #[test]
    fn ids_are_encoded() {
        assert_eq!(encode("a b/c"), "a%20b%2Fc");
    }
}
