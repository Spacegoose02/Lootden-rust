//! A client for the LootDen server API. Works natively and in the browser (wasm),
//! where reqwest uses `fetch`.

use std::sync::{Arc, RwLock};

use lootden_shared::{ApiError, AuthProviders, GameDetail, GameSummary, Health, Role, User};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// The desktop client's engine: download, unpack, install, verify, play. Native only.
#[cfg(not(target_arch = "wasm32"))]
pub mod engine;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not reach the server: {0}")]
    Http(#[from] reqwest::Error),
    #[error("the server said {status}: {message}")]
    Api { status: u16, message: String },
    #[error("could not write the file: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// The server's own words for an API error (what the web UI shows), else the whole error.
    pub fn message(&self) -> String {
        match self {
            Error::Api { message, .. } => message.clone(),
            e => e.to_string(),
        }
    }

    /// The HTTP status of an API error.
    pub fn status(&self) -> Option<u16> {
        match self {
            Error::Api { status, .. } => Some(*status),
            _ => None,
        }
    }
}

/// Talks to one LootDen server.
#[derive(Debug, Clone)]
pub struct Client {
    base: String,
    http: reqwest::Client,
    /// A personal API token (`gmt_...`) or the service token, sent as `Authorization: Bearer`.
    /// Without one, the browser's session cookie signs requests in (web UI on the same origin).
    /// Shared by clones, so signing in or out updates every copy.
    token: Arc<RwLock<Option<String>>>,
}

/// `GET /api/me`: who is signed in. `user` is None for the service token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Me {
    pub user: Option<User>,
    pub role: Role,
    pub via: String,
}

/// The second step `POST /api/auth/login` asks for.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MfaTicket {
    pub ticket: String,
    pub totp: bool,
    pub passkey: bool,
}

/// What a browser-style password sign-in answers: signed in (a session cookie was set), or a
/// second step to do.
#[derive(Debug, Clone, PartialEq)]
pub enum SignIn {
    Done(User),
    Mfa(MfaTicket),
}

#[derive(Deserialize)]
struct SignInAnswer {
    user: Option<User>,
    mfa: Option<MfaTicket>,
}

#[derive(Deserialize)]
struct UserAnswer {
    user: User,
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
            token: Arc::new(RwLock::new(None)),
        }
    }

    /// Signs requests in with this token.
    pub fn with_token(self, token: impl Into<String>) -> Self {
        self.set_token(Some(token.into()));
        self
    }

    /// Changes (or with None, forgets) the token for this client and its clones.
    pub fn set_token(&self, token: Option<String>) {
        *self.token.write().unwrap_or_else(|e| e.into_inner()) = token.filter(|t| !t.is_empty());
    }

    pub fn token(&self) -> Option<String> {
        self.token.read().unwrap_or_else(|e| e.into_inner()).clone()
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
        match &self.token() {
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
        self.post("/api/auth/login", &body).await
    }

    /// How people can sign in, and whether the first admin still has to be made.
    pub async fn providers(&self) -> Result<AuthProviders> {
        self.get("/api/auth/providers").await
    }

    /// First run: makes the admin account (and a browser session).
    pub async fn setup(&self, username: &str, password: &str) -> Result<User> {
        self.post(
            "/api/auth/setup",
            &serde_json::json!({ "username": username, "password": password }),
        )
        .await
    }

    /// Password sign-in for a browser: the server sets a session cookie, or asks for a code.
    pub async fn sign_in(&self, username: &str, password: &str) -> Result<SignIn> {
        let a: SignInAnswer = self
            .post(
                "/api/auth/login",
                &serde_json::json!({ "username": username, "password": password }),
            )
            .await?;
        match (a.mfa, a.user) {
            (Some(m), _) => Ok(SignIn::Mfa(m)),
            (None, Some(u)) => Ok(SignIn::Done(u)),
            (None, None) => Err(Error::Api {
                status: 500,
                message: "The server answered neither a user nor a second step".into(),
            }),
        }
    }

    /// The second step of a browser sign-in: an authenticator or recovery code.
    pub async fn sign_in_code(&self, ticket: &str, code: &str) -> Result<User> {
        let a: UserAnswer = self
            .post(
                "/api/auth/login/mfa",
                &serde_json::json!({ "ticket": ticket, "code": code }),
            )
            .await?;
        Ok(a.user)
    }

    /// Trades a pairing code from a signed-in device for a session (browsers) or, with
    /// `device`, a personal API token.
    pub async fn redeem_pairing_code(&self, code: &str, device: Option<&str>) -> Result<(User, Option<String>)> {
        let body = match device {
            Some(d) => serde_json::json!({ "code": code, "client": true, "device": d }),
            None => serde_json::json!({ "code": code }),
        };
        #[derive(Deserialize)]
        struct A {
            user: User,
            token: Option<String>,
        }
        let a: A = self.post("/api/auth/pair/redeem", &body).await?;
        Ok((a.user, a.token))
    }

    /// Options for a passkey sign-in (`ticket` after a password, or none on its own).
    pub async fn passkey_options(&self, ticket: Option<&str>) -> Result<serde_json::Value> {
        self.post("/api/auth/passkey/options", &serde_json::json!({ "ticket": ticket }))
            .await
    }

    /// Signs in (a browser session) with a passkey answer from `navigator.credentials.get()`.
    pub async fn sign_in_passkey(&self, credential: serde_json::Value, ticket: Option<&str>) -> Result<User> {
        let a: UserAnswer = self
            .post(
                "/api/auth/passkey",
                &serde_json::json!({ "credential": credential, "ticket": ticket }),
            )
            .await?;
        Ok(a.user)
    }

    /// Ends the browser session (the token, if any, stays valid until revoked).
    pub async fn logout(&self) -> Result<()> {
        let _: serde_json::Value = self.post("/api/auth/logout", &serde_json::json!({})).await?;
        Ok(())
    }

    async fn post<T: DeserializeOwned>(&self, path: &str, body: &serde_json::Value) -> Result<T> {
        let mut req = self.http.post(self.join(path)).json(body);
        if let Some(t) = self.token() {
            req = req.bearer_auth(t);
        }
        Self::answer(req.send().await?).await
    }

    /// Downloads one of a game's files (`GET /api/games/{id}/files/{index}`) to `dest`,
    /// resuming: when `dest` already holds the start of the file, only the rest is asked for
    /// (a `Range` request) and appended. `progress` gets (bytes on disk, total size) as it goes.
    /// Answers the file's size.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn download_file(
        &self,
        game_id: &str,
        index: usize,
        dest: &std::path::Path,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<u64> {
        use tokio::io::AsyncWriteExt;
        let have = tokio::fs::metadata(dest).await.map(|m| m.len()).unwrap_or(0);
        let mut req = self
            .http
            .get(self.join(&format!("/api/games/{}/files/{index}", encode(game_id))));
        if let Some(t) = self.token() {
            req = req.bearer_auth(t);
        }
        if have > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
        }
        let mut res = req.send().await?;
        let status = res.status();
        // 416 for a resume: the file was already complete (or changed size on the server).
        if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            let total = res
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("bytes */"))
                .and_then(|n| n.parse::<u64>().ok());
            if total == Some(have) {
                progress(have, total);
                return Ok(have);
            }
            // Bigger than the server's copy: start over.
            tokio::fs::remove_file(dest).await?;
            return Box::pin(self.download_file(game_id, index, dest, progress)).await;
        }
        if !status.is_success() {
            return Err(Self::answer::<serde_json::Value>(res)
                .await
                .err()
                .unwrap_or(Error::Api {
                    status: status.as_u16(),
                    message: "unexpected answer".into(),
                }));
        }
        let partial = status == reqwest::StatusCode::PARTIAL_CONTENT;
        let (mut written, total) = if partial {
            let total = res
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.rsplit('/').next())
                .and_then(|n| n.parse::<u64>().ok());
            (have, total)
        } else {
            // The whole file came (the server ignored the range): write it from the start.
            (0, res.content_length())
        };
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(partial)
            .truncate(!partial)
            .open(dest)
            .await?;
        progress(written, total);
        while let Some(chunk) = res.chunk().await? {
            file.write_all(&chunk).await?;
            written += chunk.len() as u64;
            progress(written, total);
        }
        file.flush().await?;
        Ok(written)
    }

    /// Who is signed in (401 when nobody).
    pub async fn me(&self) -> Result<Me> {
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

    /// The download URL of one of a game's files (no token: send it as a header).
    pub fn file_url(&self, game_id: &str, index: usize) -> String {
        self.join(&format!("/api/games/{}/files/{index}", encode(game_id)))
    }

    /// A GET for a full URL, signed in with the token.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn get_url(&self, url: &str) -> reqwest::RequestBuilder {
        let req = self.http.get(url);
        match self.token() {
            Some(t) => req.bearer_auth(t),
            None => req,
        }
    }

    /// Install, uninstall and play-time reports (`POST /api/me/activity`); the service token
    /// has no profile, so the server ignores those. Never fails: false means the server could
    /// not be reached, so the caller can keep the report for later.
    pub async fn report_activity(&self, activity: &Activity) -> bool {
        let mut req = self.http.post(self.join("/api/me/activity")).json(activity);
        if let Some(t) = self.token() {
            req = req.bearer_auth(t);
        }
        req.send().await.is_ok()
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let mut req = self.http.get(self.join(path));
        if let Some(t) = self.token() {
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

/// What a PC tells the server about a game: installed, uninstalled or played.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    pub game_id: String,
    pub device: String,
    /// "installed", "uninstalled" or "played".
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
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
