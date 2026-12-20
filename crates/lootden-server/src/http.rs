//! HTTP plumbing shared by the routes: errors as the TS server sends them, the sign-in
//! middleware (app.ts's onRequest hook), extractors for "who is asking", cookies and the
//! security headers.

use std::net::SocketAddr;

use axum::{
    Json,
    extract::{ConnectInfo, FromRequest, FromRequestParts, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header, request::Parts},
    middleware::Next,
    response::{IntoResponse, Response},
};
use lootden_shared::ApiError;
use serde_json::Value;

use crate::AppState;
use crate::auth::{self, Principal, SESSION_COOKIE, SESSION_MAX_AGE};
use crate::users::UserRecord;

/// An error as the TS server sends it: a status and `{ "error": "..." }`.
#[derive(Debug)]
pub enum AppError {
    BadRequest(String),
    NotFound(String),
    /// Any other status with its message (401, 403, 409, 429...).
    Status(StatusCode, String),
    Internal(anyhow::Error),
}

impl AppError {
    pub fn status(code: u16, msg: impl Into<String>) -> Self {
        let code = StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        match code {
            StatusCode::BAD_REQUEST => Self::BadRequest(msg.into()),
            StatusCode::NOT_FOUND => Self::NotFound(msg.into()),
            _ => Self::Status(code, msg.into()),
        }
    }

    /// The text the caller would see.
    pub fn message(&self) -> String {
        match self {
            AppError::BadRequest(m) | AppError::NotFound(m) | AppError::Status(_, m) => m.clone(),
            AppError::Internal(e) => e.to_string(),
        }
    }

    pub fn sign_in_first() -> Self {
        Self::status(401, "Sign in first")
    }
}

impl From<rusqlite::Error> for AppError {
    fn from(e: rusqlite::Error) -> Self {
        AppError::Internal(e.into())
    }
}

impl From<anyhow::Error> for AppError {
    fn from(e: anyhow::Error) -> Self {
        AppError::Internal(e)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, error) = match self {
            AppError::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg),
            AppError::NotFound(msg) => (StatusCode::NOT_FOUND, msg),
            AppError::Status(code, msg) => (code, msg),
            AppError::Internal(err) => {
                tracing::error!("{err:#}");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error".to_string())
            }
        };
        (status, Json(ApiError { error })).into_response()
    }
}

// ---- Who is asking ----------------------------------------------------------------------

impl<S: Send + Sync> FromRequestParts<S> for Principal {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, AppError> {
        parts
            .extensions
            .get::<Principal>()
            .cloned()
            .ok_or_else(AppError::sign_in_first)
    }
}

/// The principal, or None on the routes anyone may call.
pub struct MaybePrincipal(pub Option<Principal>);

impl<S: Send + Sync> FromRequestParts<S> for MaybePrincipal {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, AppError> {
        Ok(Self(parts.extensions.get::<Principal>().cloned()))
    }
}

/// An admin (a person or the service token): 403 "Admins only" otherwise.
pub struct Admin(pub Principal);

impl<S: Send + Sync> FromRequestParts<S> for Admin {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, AppError> {
        let p = Principal::from_request_parts(parts, state).await?;
        if !p.is_admin() {
            return Err(AppError::status(403, "Admins only"));
        }
        Ok(Self(p))
    }
}

/// A signed-in person (not the service token), for routes about "my" account.
pub struct Person(pub UserRecord);

impl<S: Send + Sync> FromRequestParts<S> for Person {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, AppError> {
        let p = Principal::from_request_parts(parts, state).await?;
        p.user
            .map(Self)
            .ok_or_else(|| AppError::status(400, "The service token has no profile; use a personal account"))
    }
}

/// Where the request came from: the client address (Fastify's `req.ip`, through trusted
/// proxies), the socket's address, and the request headers.
#[derive(Debug, Clone, Default)]
pub struct Client {
    pub ip: String,
    pub socket_ip: String,
    pub headers: HeaderMap,
    /// The host name the browser is on (Fastify's `req.hostname`: `X-Forwarded-Host` from a
    /// trusted proxy, else `Host`), without port or IPv6 brackets: what passkeys are tied to.
    pub hostname: String,
}

impl Client {
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers.get(name).and_then(|v| v.to_str().ok()).map(String::from)
    }

    pub fn cookie(&self, name: &str) -> Option<String> {
        cookie(&self.headers, name)
    }

    pub fn user_agent(&self) -> Option<String> {
        self.header("user-agent")
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Client {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, AppError> {
        Ok(parts.extensions.get::<Client>().cloned().unwrap_or_default())
    }
}

/// A JSON body that may be missing (`req.body ?? {}`): empty means `{}`.
pub struct Body(pub Value);

impl<S: Send + Sync> FromRequest<S> for Body {
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, AppError> {
        let bytes = axum::body::Bytes::from_request(req, state)
            .await
            .map_err(|e| AppError::BadRequest(e.body_text()))?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(Self(Value::Object(Default::default())));
        }
        serde_json::from_slice(&bytes)
            .map(Self)
            .map_err(|_| AppError::BadRequest("Body is not valid JSON".into()))
    }
}

impl Body {
    /// A field as text, the way `String(x ?? "")` reads it.
    pub fn text(&self, name: &str) -> String {
        match self.0.get(name) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
        }
    }

    /// A text field that is present and a string.
    pub fn str(&self, name: &str) -> Option<&str> {
        self.0.get(name).and_then(Value::as_str)
    }

    /// JavaScript truthiness of a field.
    pub fn truthy(&self, name: &str) -> bool {
        match self.0.get(name) {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
            Some(Value::String(s)) => !s.is_empty(),
            Some(_) => true,
        }
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name)
    }
}

// ---- Cookies ---------------------------------------------------------------------------------

pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.trim_matches('"').to_string())
        .filter(|v| !v.is_empty())
}

/// The session cookie, as the TS server sets it (httpOnly, sameSite lax, secure behind https).
pub fn session_cookie(token: &str, secure: bool) -> HeaderValue {
    let secure = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}={token}; Max-Age={SESSION_MAX_AGE}; Path=/; HttpOnly; SameSite=Lax{secure}"
    ))
    .expect("session cookie is ASCII")
}

pub fn clear_session_cookie() -> HeaderValue {
    HeaderValue::from_static("gm_session=; Max-Age=0; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT")
}

// ---- The sign-in middleware ------------------------------------------------------------------

/// Routes reachable without signing in (app.ts `PUBLIC`).
fn is_public(path: &str) -> bool {
    path == "/api/health"
        || path.starts_with("/api/auth/")
        || path.starts_with("/api/avatars/")
        || path == "/api/addons/steam/signin/callback"
        || path
            .strip_prefix("/api/game-nights/feed/")
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(|(id, file)| !id.is_empty() && file == "game-nights.ics")
}

/// The request's path with %-escapes undone, so "/%61pi/games" can't skip sign-in.
pub fn decoded_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_string())
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

/// A query parameter, %-decoded (`+` is a space).
pub fn query_param(query: Option<&str>, name: &str) -> Option<String> {
    query?.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (decoded_path(&k.replace('+', " ")) == name).then(|| decoded_path(&v.replace('+', " ")))
    })
}

/// JavaScript's `encodeURIComponent`.
pub fn uri_component(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Headers every response gets: no MIME sniffing, no framing by other sites, no full URLs in referrers.
const SECURITY_HEADERS: [(&str, &str); 3] = [
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "SAMEORIGIN"),
    ("referrer-policy", "strict-origin-when-cross-origin"),
];

/// The web UI's Content-Security-Policy, sent with its HTML page (app.ts `WEB_UI_CSP`).
pub const WEB_UI_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: http: https:; media-src 'self' data: blob: http: https:; font-src 'self' data:; connect-src 'self'; frame-src 'self' https://www.youtube-nocookie.com; worker-src 'self'; manifest-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'self'";

/// The CSP for the Dioxus web UI: the TS policy, plus `'wasm-unsafe-eval'` (compiling the app's
/// WebAssembly; it does not allow JavaScript eval) and the hashes of the inline scripts in the
/// built `index.html` (dx adds one), so no other inline script runs.
pub fn web_ui_csp(web_dir: Option<&std::path::Path>) -> String {
    use base64::Engine;
    use sha2::Digest;
    let html = web_dir
        .and_then(|d| std::fs::read_to_string(d.join("index.html")).ok())
        .unwrap_or_default();
    let mut extra = String::from(" 'wasm-unsafe-eval'");
    let mut rest = html.as_str();
    while let Some(at) = rest.find("<script") {
        rest = &rest[at..];
        let Some(open_end) = rest.find('>') else { break };
        let tag = &rest[..open_end];
        let body = &rest[open_end + 1..];
        let Some(close) = body.find("</script>") else { break };
        if !tag.contains("src=") {
            let hash = sha2::Sha256::digest(&body.as_bytes()[..close]);
            extra.push_str(&format!(
                " 'sha256-{}'",
                base64::engine::general_purpose::STANDARD.encode(hash)
            ));
        }
        rest = &body[close..];
    }
    WEB_UI_CSP.replacen("script-src 'self'", &format!("script-src 'self'{extra}"), 1)
}

fn finish(mut res: Response, path: &str, csp: &str) -> Response {
    let h = res.headers_mut();
    for (k, v) in SECURITY_HEADERS {
        h.insert(k, HeaderValue::from_static(v));
    }
    let html = h
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("text/html"));
    if html
        && !path.starts_with("/api/")
        // TabStationToo's own page runs WebAssembly threads under its own rules.
        && !path.starts_with(crate::emulation::play::PS2_WEB_PREFIX)
        && let Ok(v) = HeaderValue::from_str(csp)
    {
        h.insert("content-security-policy", v);
    }
    // The web build names what it puts under assets/ by content hash, so a copy never goes stale
    // (app.ts sets the same for Vite's assets/).
    if path.starts_with("/assets/") && res.status().is_success() {
        res.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
    res
}

/// Works out who the request is from, refuses `/api/` routes that need sign-in without it,
/// and adds the security headers to every answer.
pub async fn authenticate(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let path = decoded_path(req.uri().path());
    let csp = state.web_csp.read().unwrap_or_else(|e| e.into_inner()).clone();
    match identify(&state, &mut req, &path).await {
        Ok(()) => finish(next.run(req).await, &path, &csp),
        Err(e) => finish(e.into_response(), &path, &csp),
    }
}

async fn identify(state: &AppState, req: &mut Request, path: &str) -> Result<(), AppError> {
    let socket = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
    let headers = req.headers().clone();
    let forwarded = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok());
    let trusted = &state.config.header_auth.trusted_proxies;
    let socket_ip = socket.map(|s| s.to_string()).unwrap_or_else(|| "127.0.0.1".into());
    let forwarded_host = (!trusted.is_empty() && auth::ip_allowed(&socket_ip, trusted))
        .then(|| headers.get("x-forwarded-host").and_then(|v| v.to_str().ok()))
        .flatten()
        .map(|h| h.split(',').next().unwrap_or("").trim().to_string());
    let host = forwarded_host
        .or_else(|| {
            headers
                .get(header::HOST)
                .and_then(|v| v.to_str().ok())
                .map(String::from)
        })
        .unwrap_or_default();
    let client = Client {
        ip: auth::client_ip(socket, forwarded, trusted),
        hostname: hostname_of(&host),
        socket_ip,
        headers: headers.clone(),
    };
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(String::from)
        .or_else(|| query_param(req.uri().query(), "token"))
        .filter(|t| !t.is_empty());

    let principal = if let Some(token) = bearer {
        let service = state.config.api_token.clone();
        let p = state
            .with_db(move |c, _| Ok(auth::from_bearer(c, &service, &token)?))
            .await?;
        Some(p.ok_or_else(|| AppError::status(401, "Invalid token"))?)
    } else {
        let session = cookie(&headers, SESSION_COOKIE);
        let from_session = match session {
            Some(token) => state.with_db(move |c, _| Ok(auth::from_session(c, &token)?)).await?,
            None => None,
        };
        match from_session {
            Some(p) => Some(p),
            None => {
                let cfg = state.config.header_auth.clone();
                let ident = auth::header_identity(&cfg, &client.socket_ip, |n| client.header(n));
                match ident {
                    Some(id) => Some(
                        state
                            .with_db(move |c, _| auth::from_headers(c, &cfg, &id).map_err(AppError::BadRequest))
                            .await?,
                    ),
                    None => None,
                }
            }
        }
    };
    if principal.is_none() && path.starts_with("/api/") && !is_public(path) {
        return Err(AppError::sign_in_first());
    }
    if let Some(p) = principal {
        req.extensions_mut().insert(p);
    }
    req.extensions_mut().insert(client);
    Ok(())
}

/// "localhost:5173" -> "localhost", "[::1]:8080" -> "::1" (the TS rpId).
pub fn hostname_of(host: &str) -> String {
    let h = host.trim();
    if let Some(v6) = h.strip_prefix('[') {
        return v6.split(']').next().unwrap_or("").to_string();
    }
    match h.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => name.to_string(),
        _ => h.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_names_drop_ports_and_brackets() {
        assert_eq!(hostname_of("localhost:5173"), "localhost");
        assert_eq!(hostname_of("[::1]:8080"), "::1");
        assert_eq!(hostname_of("games.example.com"), "games.example.com");
    }

    #[test]
    fn public_routes_are_the_ts_ones() {
        assert!(is_public("/api/health"));
        assert!(is_public("/api/auth/login"));
        assert!(is_public("/api/avatars/abc.svg"));
        assert!(is_public("/api/game-nights/feed/xyz/game-nights.ics"));
        assert!(!is_public("/api/game-nights/feed//game-nights.ics"));
        assert!(!is_public("/api/healthz"));
        assert!(!is_public("/api/games"));
    }

    #[test]
    fn decodes_paths_and_queries() {
        assert_eq!(decoded_path("/%61pi/games"), "/api/games");
        assert_eq!(decoded_path("/a%2"), "/a%2");
        assert_eq!(
            query_param(Some("x=1&token=gmt_a%2Bb"), "token").as_deref(),
            Some("gmt_a+b")
        );
        assert_eq!(query_param(Some("x=1"), "token"), None);
    }

    #[test]
    fn reads_the_session_cookie() {
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, HeaderValue::from_static("a=1; gm_session=gms_abc; b=2"));
        assert_eq!(cookie(&h, "gm_session").as_deref(), Some("gms_abc"));
        assert_eq!(cookie(&h, "nope"), None);
    }
}
