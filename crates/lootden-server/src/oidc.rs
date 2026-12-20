//! OpenID Connect single sign-on: port of packages/server/src/auth/oidc.ts and the OIDC routes
//! of routes/auth.ts. Authorization-code login with PKCE against any provider (TinyAuth,
//! Authelia, Authentik, Keycloak, Pocket ID, Google...). The TS server uses openid-client; here
//! discovery, the code exchange and the ID token check (RS256, ES256 or EdDSA against the
//! provider's JWKS; issuer, audience and expiry) are done by hand with reqwest.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::{
    Router,
    extract::{Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use lootden_shared::Role;
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::AppState;
use crate::auth::{self, random_bytes};
use crate::config::Oidc;
use crate::http::{AppError, Client, MaybePrincipal, session_cookie, uri_component};
use crate::users::{self, NewUser, UserPatch, UserRecord};

/// What the desktop app sends to prove a handoff code is for the login it started.
pub fn is_app_nonce(s: &str) -> bool {
    (22..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Only paths on this server; "//host" would leave it.
fn safe_return(r: &str) -> String {
    if r.starts_with('/') && !r.starts_with("//") {
        r.to_string()
    } else {
        "/".into()
    }
}

#[derive(Debug, Clone)]
struct Discovered {
    /// The settings it was discovered for; other settings mean discovering again.
    key: (String, String),
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    userinfo_endpoint: Option<String>,
}

struct Pending {
    verifier: String,
    return_to: String,
    app_nonce: Option<String>,
    link_user: Option<i64>,
    until: Instant,
}

struct Handoff {
    user_id: i64,
    app_nonce: String,
    return_to: String,
    until: Instant,
}

/// Discovery cache, logins in progress and desktop handoff codes (memory only, as in TS).
pub struct OidcService {
    http: reqwest::Client,
    discovered: Mutex<Option<Discovered>>,
    pending: Mutex<HashMap<String, Pending>>,
    handoffs: Mutex<HashMap<String, Handoff>>,
}

impl Default for OidcService {
    fn default() -> Self {
        Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_default(),
            discovered: Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
            handoffs: Mutex::new(HashMap::new()),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn random_b64(n: usize) -> String {
    let bytes: Vec<u8> = (0..n.div_ceil(32)).flat_map(|_| random_bytes::<32>()).take(n).collect();
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Whether sign-on is usable with these settings: issuer, client ID and a public address.
pub fn enabled(oidc: &Oidc, public_url: &str) -> bool {
    !oidc.issuer.is_empty() && !oidc.client_id.is_empty() && !public_url.is_empty()
}

impl OidcService {
    /// Forgets the discovered provider and logins in progress, after the settings change.
    pub fn reset(&self) {
        *lock(&self.discovered) = None;
        lock(&self.pending).clear();
        lock(&self.handoffs).clear();
    }

    async fn discover(&self, oidc: &Oidc) -> Result<Discovered, String> {
        let key = (oidc.issuer.clone(), oidc.client_id.clone());
        if let Some(d) = lock(&self.discovered).clone().filter(|d| d.key == key) {
            return Ok(d);
        }
        let url = format!("{}/.well-known/openid-configuration", oidc.issuer.trim_end_matches('/'));
        let doc: Value = self
            .http
            .get(&url)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| format!("Couldn't reach the identity provider: {e}"))?
            .json()
            .await
            .map_err(|e| format!("The identity provider's discovery document is broken: {e}"))?;
        let s = |k: &str| doc.get(k).and_then(Value::as_str).map(String::from);
        let issuer = s("issuer").ok_or("The discovery document has no issuer")?;
        // openid-client checks the issuer matches the address it was discovered from.
        if issuer.trim_end_matches('/') != oidc.issuer.trim_end_matches('/') {
            return Err(format!("The provider says its issuer is {issuer}, not {}", oidc.issuer));
        }
        let d = Discovered {
            key,
            issuer,
            authorization_endpoint: s("authorization_endpoint").ok_or("The provider has no authorization endpoint")?,
            token_endpoint: s("token_endpoint").ok_or("The provider has no token endpoint")?,
            jwks_uri: s("jwks_uri").ok_or("The provider publishes no signing keys (jwks_uri)")?,
            userinfo_endpoint: s("userinfo_endpoint"),
        };
        *lock(&self.discovered) = Some(d.clone());
        Ok(d)
    }

    /// Fetches the provider's discovery document, for the Settings Test button.
    pub async fn test(&self, oidc: &Oidc) -> Result<String, String> {
        self.reset();
        Ok(format!("Found {}", self.discover(oidc).await?.issuer))
    }

    /// The provider's sign-in address for a new login.
    pub async fn start(
        &self,
        oidc: &Oidc,
        public_url: &str,
        return_to: &str,
        app_nonce: Option<String>,
        link_user: Option<i64>,
    ) -> Result<String, String> {
        let d = self.discover(oidc).await?;
        let verifier = random_b64(32);
        let state = random_b64(32);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        {
            let mut pending = lock(&self.pending);
            let now = Instant::now();
            pending.retain(|_, p| p.until >= now);
            pending.insert(
                state.clone(),
                Pending {
                    verifier,
                    return_to: safe_return(return_to),
                    app_nonce,
                    link_user,
                    until: now + Duration::from_secs(600),
                },
            );
        }
        let params = [
            ("client_id", oidc.client_id.as_str()),
            ("scope", oidc.scopes.as_str()),
            ("response_type", "code"),
            ("redirect_uri", &redirect_uri(public_url)),
            ("state", &state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ];
        let query: Vec<String> = params
            .iter()
            .map(|(k, v)| format!("{k}={}", uri_component(v)))
            .collect();
        let sep = if d.authorization_endpoint.contains('?') {
            '&'
        } else {
            '?'
        };
        Ok(format!("{}{sep}{}", d.authorization_endpoint, query.join("&")))
    }

    /// Where a pending account link returns to, so a failed link goes back there.
    pub fn is_linking(&self, state: &str) -> Option<String> {
        lock(&self.pending)
            .get(state)
            .filter(|p| p.link_user.is_some())
            .map(|p| p.return_to.clone())
    }

    /// Trades the code for tokens and answers the provider's claims and the pending login.
    async fn finish(
        &self,
        oidc: &Oidc,
        public_url: &str,
        q: &HashMap<String, String>,
    ) -> Result<(Value, Pending), String> {
        let d = self.discover(oidc).await?;
        let state = q.get("state").cloned().unwrap_or_default();
        let pending = lock(&self.pending).remove(&state);
        let Some(pending) = pending.filter(|p| p.until >= Instant::now()) else {
            return Err("Login expired or was started elsewhere; try again".into());
        };
        if let Some(e) = q.get("error") {
            let why = q.get("error_description").map(|d| format!(": {d}")).unwrap_or_default();
            return Err(format!("The identity provider said {e}{why}"));
        }
        let code = q.get("code").ok_or("The identity provider sent no code")?;
        let redirect = redirect_uri(public_url);
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect.as_str()),
            ("code_verifier", pending.verifier.as_str()),
            ("client_id", oidc.client_id.as_str()),
        ];
        // client_secret_post, openid-client's default when there is a secret.
        if !oidc.client_secret.is_empty() {
            form.push(("client_secret", oidc.client_secret.as_str()));
        }
        let res = self
            .http
            .post(&d.token_endpoint)
            .form(&form)
            .send()
            .await
            .map_err(|e| format!("Couldn't reach the identity provider: {e}"))?;
        let status = res.status();
        let tokens: Value = res
            .json()
            .await
            .map_err(|e| format!("The token answer is broken: {e}"))?;
        if !status.is_success() {
            let e = tokens.get("error").and_then(Value::as_str).unwrap_or("error");
            return Err(format!("The identity provider refused the login ({e})"));
        }
        let id_token = tokens
            .get("id_token")
            .and_then(Value::as_str)
            .ok_or("The provider sent no ID token")?;
        let jwks: Value = self
            .http
            .get(&d.jwks_uri)
            .send()
            .await
            .map_err(|e| format!("Couldn't fetch the provider's keys: {e}"))?
            .json()
            .await
            .map_err(|e| format!("The provider's keys are broken: {e}"))?;
        let mut claims = verify_id_token(id_token, &jwks, &d.issuer, &oidc.client_id, now_secs())?;
        if let (Some(at), Some(url), Some(sub)) = (
            tokens.get("access_token").and_then(Value::as_str),
            &d.userinfo_endpoint,
            claims.get("sub").and_then(Value::as_str).map(String::from),
        ) {
            // Some providers have no userinfo endpoint; the ID token claims are enough.
            let info = async {
                let r = self.http.get(url).bearer_auth(at).send().await.ok()?;
                r.status().is_success().then_some(())?;
                r.json::<Value>().await.ok()
            }
            .await;
            if let Some(Value::Object(extra)) = info.filter(|i| i.get("sub").and_then(Value::as_str) == Some(&sub))
                && let Value::Object(c) = &mut claims
            {
                c.extend(extra);
            }
        }
        Ok((claims, pending))
    }

    /// The desktop app signs in through the system browser (Google and others refuse embedded
    /// browsers). The browser gets a one-time code to pass back to the app.
    pub fn issue_handoff(&self, user_id: i64, app_nonce: &str, return_to: &str) -> String {
        let mut h = lock(&self.handoffs);
        let now = Instant::now();
        h.retain(|_, v| v.until >= now);
        let code = random_b64(32);
        h.insert(
            code.clone(),
            Handoff {
                user_id,
                app_nonce: app_nonce.into(),
                return_to: return_to.into(),
                until: now + Duration::from_secs(120),
            },
        );
        code
    }

    /// Redeems a handoff code once; only the app that started the login knows its nonce.
    pub fn redeem_handoff(&self, code: &str, app_nonce: &str) -> Option<(i64, String)> {
        let h = lock(&self.handoffs).remove(code)?;
        (h.until >= Instant::now() && h.app_nonce == app_nonce).then_some((h.user_id, h.return_to))
    }
}

fn redirect_uri(public_url: &str) -> String {
    format!("{public_url}/api/auth/oidc/callback")
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---- ID token ------------------------------------------------------------------------------

fn b64(s: &str) -> Result<Vec<u8>, String> {
    URL_SAFE_NO_PAD
        .decode(s.trim_end_matches('='))
        .map_err(|_| "The ID token is malformed".to_string())
}

/// A JWK as SPKI DER, for `webauthn::verify_signature`.
fn jwk_to_spki(jwk: &Value) -> Option<Vec<u8>> {
    use p256::pkcs8::EncodePublicKey;
    let f = |k: &str| jwk.get(k).and_then(Value::as_str).and_then(|v| b64(v).ok());
    match jwk.get("kty").and_then(Value::as_str)? {
        "RSA" => {
            let key = rsa::RsaPublicKey::new(
                rsa::BigUint::from_bytes_be(&f("n")?),
                rsa::BigUint::from_bytes_be(&f("e")?),
            )
            .ok()?;
            Some(key.to_public_key_der().ok()?.into_vec())
        }
        "EC" if jwk.get("crv").and_then(Value::as_str) == Some("P-256") => {
            let (x, y) = (f("x")?, f("y")?);
            if x.len() != 32 || y.len() != 32 {
                return None;
            }
            let point = p256::EncodedPoint::from_affine_coordinates(x[..].into(), y[..].into(), false);
            let key = p256::PublicKey::from_sec1_bytes(point.as_bytes()).ok()?;
            Some(key.to_public_key_der().ok()?.into_vec())
        }
        "OKP" if jwk.get("crv").and_then(Value::as_str) == Some("Ed25519") => {
            let x: [u8; 32] = f("x")?.try_into().ok()?;
            let key = ed25519_dalek::VerifyingKey::from_bytes(&x).ok()?;
            Some(key.to_public_key_der().ok()?.into_vec())
        }
        _ => None,
    }
}

/// Checks an ID token's signature against the provider's keys, and its issuer, audience and
/// expiry (a minute of clock skew); answers its claims.
pub fn verify_id_token(token: &str, jwks: &Value, issuer: &str, client_id: &str, now: i64) -> Result<Value, String> {
    let bad = || "The ID token is malformed".to_string();
    let mut parts = token.split('.');
    let (Some(h), Some(p), Some(s), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(bad());
    };
    let header: Value = serde_json::from_slice(&b64(h)?).map_err(|_| bad())?;
    let claims: Value = serde_json::from_slice(&b64(p)?).map_err(|_| bad())?;
    let sig = b64(s)?;
    let alg = header.get("alg").and_then(Value::as_str).unwrap_or("");
    let (kty, wasm_alg) = match alg {
        "RS256" => ("RSA", -257),
        "ES256" => ("EC", -7),
        "EdDSA" => ("OKP", -8),
        other => {
            return Err(format!(
                "The ID token is signed with {other}, which LootDen doesn't support"
            ));
        }
    };
    let kid = header.get("kid").and_then(Value::as_str);
    let keys = jwks
        .get("keys")
        .and_then(Value::as_array)
        .ok_or("The provider's keys are broken")?;
    let signed = format!("{h}.{p}");
    // ES256 JWTs carry r||s; the verifier takes DER.
    let sig = if alg == "ES256" {
        p256::ecdsa::Signature::from_slice(&sig)
            .map_err(|_| bad())?
            .to_der()
            .as_bytes()
            .to_vec()
    } else {
        sig
    };
    let ok = keys
        .iter()
        .filter(|k| k.get("kty").and_then(Value::as_str) == Some(kty))
        .filter(|k| kid.is_none() || k.get("kid").and_then(Value::as_str) == kid)
        .filter_map(jwk_to_spki)
        .any(|spki| crate::webauthn::verify_signature(&spki, wasm_alg, signed.as_bytes(), &sig));
    if !ok {
        return Err("The ID token's signature didn't check out".into());
    }
    if claims.get("iss").and_then(Value::as_str) != Some(issuer) {
        return Err("The ID token is from another issuer".into());
    }
    let aud_ok = match claims.get("aud") {
        Some(Value::String(a)) => a == client_id,
        Some(Value::Array(a)) => a.iter().any(|x| x.as_str() == Some(client_id)),
        _ => false,
    };
    if !aud_ok {
        return Err("The ID token is for another client".into());
    }
    let exp = claims
        .get("exp")
        .and_then(Value::as_i64)
        .ok_or("The ID token has no expiry")?;
    if exp + 60 < now {
        return Err("The ID token has expired".into());
    }
    Ok(claims)
}

// ---- Accounts --------------------------------------------------------------------------------

/// The provider's username for the account (TinyAuth sends preferred_username).
fn preferred_name(claims: &Value) -> Option<String> {
    claims
        .get("preferred_username")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// `String(x)` of a claim.
fn claim_text(claims: &Value, k: &str) -> Option<String> {
    match claims.get(k)? {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        v => Some(v.to_string()),
    }
}

fn by_oidc_subject(conn: &Connection, sub: &str) -> rusqlite::Result<Option<UserRecord>> {
    let id: Option<i64> = conn
        .query_row("SELECT id FROM users WHERE oidc_subject = ?", [sub], |r| r.get(0))
        .optional()?;
    match id {
        Some(id) => users::by_id(conn, id),
        None => Ok(None),
    }
}

fn set(conn: &Connection, id: i64, p: UserPatch) -> Result<UserRecord, String> {
    users::update(conn, id, &p)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "That account no longer exists".into())
}

/// Links the provider account that just signed in to an existing local account.
fn link(conn: &Connection, oidc: &Oidc, user_id: i64, claims: &Value) -> Result<UserRecord, String> {
    let db = |e: rusqlite::Error| e.to_string();
    let sub = claim_text(claims, "sub").unwrap_or_default();
    if sub.is_empty() {
        return Err("The identity provider returned no subject".into());
    }
    let user = users::by_id(conn, user_id)
        .map_err(db)?
        .ok_or("That account no longer exists")?;
    if let Some(holder) = by_oidc_subject(conn, &sub).map_err(db)?.filter(|h| h.id != user.id) {
        let what = if oidc.name.is_empty() {
            "single sign-on"
        } else {
            &oidc.name
        };
        return Err(format!("That {what} account is already linked to {}", holder.username));
    }
    let name = preferred_name(claims);
    if let Some(n) = &name
        && let Some(holder) = users::by_sso_username(conn, n).map_err(db)?.filter(|h| h.id != user.id)
    {
        return Err(format!("The username {n} is already linked to {}", holder.username));
    }
    set(
        conn,
        user.id,
        UserPatch {
            oidc_subject: Some(Some(sub)),
            sso_username: Some(name.or(user.sso_username.clone())),
            ..Default::default()
        },
    )
}

/// The local account for a provider sign-in: linked by subject, by an admin's TinyAuth link, or
/// by a verified email; else made (when allowed). Never by username.
fn provision(conn: &Connection, oidc: &Oidc, claims: &Value) -> Result<UserRecord, String> {
    let db = |e: rusqlite::Error| e.to_string();
    let sub = claim_text(claims, "sub").unwrap_or_default();
    if sub.is_empty() {
        return Err("The identity provider returned no subject".into());
    }
    let email = claims.get("email").and_then(Value::as_str).map(String::from);
    let preferred = claim_text(claims, "preferred_username")
        .or_else(|| claim_text(claims, "nickname"))
        .or_else(|| email.as_ref().map(|e| e.split('@').next().unwrap_or("").to_string()))
        .unwrap_or_else(|| sub.clone());
    let groups: Vec<String> = claims
        .get("groups")
        .and_then(Value::as_array)
        .map(|g| {
            g.iter()
                .map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let is_admin = !oidc.admin_group.is_empty() && groups.contains(&oidc.admin_group);

    let mut user = by_oidc_subject(conn, &sub).map_err(db)?;
    let name = preferred_name(claims);
    if user.is_none()
        && let Some(n) = &name
        && let Some(linked) = users::by_sso_username(conn, n)
            .map_err(db)?
            .filter(|u| u.oidc_subject.is_none())
    {
        // An account an admin (or its owner) linked to this username, not yet used with this provider.
        user = Some(set(
            conn,
            linked.id,
            UserPatch {
                oidc_subject: Some(Some(sub.clone())),
                ..Default::default()
            },
        )?);
    }
    if user.is_none() {
        // Link to a local account with the same email, unless the provider says it's unverified.
        let verified = !matches!(claims.get("email_verified"), Some(Value::Bool(false)))
            && claim_text(claims, "email_verified").as_deref() != Some("false");
        if let Some(e) = email.as_ref().filter(|_| verified)
            && let Some(existing) = users::by_email(conn, e).map_err(db)?
        {
            user = Some(set(
                conn,
                existing.id,
                UserPatch {
                    oidc_subject: Some(Some(sub.clone())),
                    ..Default::default()
                },
            )?);
        }
    }
    match user {
        Some(u) if is_admin && u.role != Role::Admin => set(
            conn,
            u.id,
            UserPatch {
                role: Some(Role::Admin),
                ..Default::default()
            },
        ),
        Some(u) => Ok(u),
        None => {
            if !oidc.auto_create {
                return Err("No account for this login; ask an admin to create one".into());
            }
            let username: String = preferred
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@' | '-') {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            if users::by_username(conn, &username).map_err(db)?.is_some() {
                return Err(format!(
                    "There's already an account named {username}; an admin can link it by giving it the email you sign in with"
                ));
            }
            let sso = match &name {
                Some(n) if users::by_sso_username(conn, n).map_err(db)?.is_none() => Some(n.clone()),
                _ => None,
            };
            let first = users::count(conn).map_err(db)? == 0;
            users::create(
                conn,
                &NewUser {
                    username,
                    display_name: Some(claim_text(claims, "name").unwrap_or(preferred)),
                    email,
                    role: Some(if is_admin || first { Role::Admin } else { Role::User }),
                    oidc_subject: Some(sub),
                    sso_username: sso,
                    ..Default::default()
                },
            )
        }
    }
}

// ---- Routes ------------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/oidc/login", get(login))
        .route("/api/auth/oidc/link", get(link_route))
        .route("/api/auth/oidc/callback", get(callback))
        .route("/api/auth/oidc/app", get(app_handoff))
}

/// A 302, as Fastify's `reply.redirect`.
fn found(to: &str) -> Response {
    let mut r = StatusCode::FOUND.into_response();
    if let Ok(v) = HeaderValue::from_str(to) {
        r.headers_mut().insert(header::LOCATION, v);
    }
    r
}

fn with_param(path: &str, key: &str, value: &str) -> String {
    let sep = if path.contains('?') { '&' } else { '?' };
    format!("{path}{sep}{key}={}", uri_component(value))
}

fn login_error(msg: &str) -> Response {
    found(&format!("/login?error={}", uri_component(msg)))
}

fn not_configured() -> AppError {
    AppError::NotFound("Single sign-on is not configured".into())
}

async fn login(State(state): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Result<Response, AppError> {
    let live = state.settings.get();
    if !enabled(&live.oidc, &live.public_url) {
        return Err(not_configured());
    }
    let nonce = q.get("app").filter(|a| is_app_nonce(a)).cloned();
    let return_to = q.get("returnTo").map(String::as_str).unwrap_or("/");
    let url = state
        .oidc
        .start(&live.oidc, &live.public_url, return_to, nonce, None)
        .await
        .map_err(|e| AppError::status(502, e))?;
    Ok(found(&url))
}

/// A signed-in person links their account: they sign in at the provider and come back.
async fn link_route(
    State(state): State<AppState>,
    MaybePrincipal(p): MaybePrincipal,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let live = state.settings.get();
    if !enabled(&live.oidc, &live.public_url) {
        return Err(not_configured());
    }
    let p = p.ok_or_else(AppError::sign_in_first)?;
    let me = p
        .user
        .ok_or_else(|| AppError::status(400, "The service token has no profile; use a personal account"))?;
    let return_to = q.get("returnTo").map(String::as_str).unwrap_or("/profile");
    let url = state
        .oidc
        .start(&live.oidc, &live.public_url, return_to, None, Some(me.id))
        .await
        .map_err(|e| AppError::status(502, e))?;
    Ok(found(&url))
}

async fn callback(
    State(state): State<AppState>,
    client: Client,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let live = state.settings.get();
    if !enabled(&live.oidc, &live.public_url) {
        return Err(not_configured());
    }
    let linking = state.oidc.is_linking(q.get("state").map(String::as_str).unwrap_or(""));
    let result = async {
        let (claims, pending) = state.oidc.finish(&live.oidc, &live.public_url, &q).await?;
        let oidc = live.oidc.clone();
        let user = state
            .with_db(move |c, _| {
                Ok(match pending.link_user {
                    Some(id) => link(c, &oidc, id, &claims),
                    None => provision(c, &oidc, &claims),
                })
            })
            .await
            .map_err(|e| format!("{e:?}"))??;
        Ok::<_, String>((user, pending.return_to, pending.app_nonce, pending.link_user.is_some()))
    }
    .await;
    match result {
        Ok((_, return_to, _, true)) => Ok(found(&with_param(&return_to, "linked", "1"))),
        Ok((user, return_to, Some(nonce), false)) => {
            let code = state.oidc.issue_handoff(user.id, &nonce, &return_to);
            Ok((
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                handoff_page(&format!("lootden://auth?code={code}")),
            )
                .into_response())
        }
        Ok((user, return_to, None, false)) => {
            let agent = client.user_agent();
            let token = state
                .with_db(move |c, _| Ok(auth::create_session(c, user.id, agent.as_deref())?))
                .await?;
            let mut r = found(&return_to);
            r.headers_mut()
                .insert(header::SET_COOKIE, session_cookie(&token, live.secure_cookies()));
            Ok(r)
        }
        Err(msg) => {
            tracing::warn!("OIDC login failed: {msg}");
            Ok(match linking {
                Some(back) => found(&with_param(&back, "linkError", &msg)),
                None => login_error(&msg),
            })
        }
    }
}

/// The desktop app loads this with the code from the browser, and gets its session here.
async fn app_handoff(
    State(state): State<AppState>,
    client: Client,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let nonce = q.get("app").filter(|a| is_app_nonce(a));
    let done = nonce.and_then(|n| {
        state
            .oidc
            .redeem_handoff(q.get("code").map(String::as_str).unwrap_or(""), n)
    });
    let user = match done {
        Some((id, _)) => state.with_db(move |c, _| Ok(users::by_id(c, id)?)).await?,
        None => None,
    };
    let (Some(user), Some((_, return_to))) = (user, done) else {
        return Ok(login_error("Sign-in expired or was started elsewhere; try again"));
    };
    let agent = client.user_agent();
    let token = state
        .with_db(move |c, _| Ok(auth::create_session(c, user.id, agent.as_deref())?))
        .await?;
    let mut r = found(&return_to);
    r.headers_mut().insert(
        header::SET_COOKIE,
        session_cookie(&token, state.settings.get().secure_cookies()),
    );
    Ok(r)
}

/// Shown in the system browser after a desktop sign-in: hands the code to the app.
fn handoff_page(link: &str) -> String {
    let js = serde_json::to_string(link).unwrap_or_default();
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>Signed in to LootDen</title>
<style>body{{font-family:system-ui,sans-serif;background:#0d0820;color:#f3eeff;display:grid;place-items:center;min-height:100vh;margin:0;text-align:center}}a{{color:#c9a7ff}}</style></head>
<body><main><h1>Signed in</h1><p>You can close this tab and go back to LootDen.</p><p><a href="{link}">Open LootDen</a></p></main>
<script>location.href={js}</script></body></html>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_a_node_signed_rs256_id_token() {
        let v: Value = serde_json::from_str(include_str!("../tests/fixtures/oidc-rs256.json")).unwrap();
        let token = v["id_token"].as_str().unwrap();
        let claims = verify_id_token(token, &v["jwks"], "https://idp.example", "gm", 1_800_000_000).unwrap();
        assert_eq!(claims["sub"], "user-42");
        assert!(verify_id_token(token, &v["jwks"], "https://other", "gm", 1_800_000_000).is_err());
        assert!(verify_id_token(token, &v["jwks"], "https://idp.example", "other", 1_800_000_000).is_err());
        assert!(
            verify_id_token(token, &v["jwks"], "https://idp.example", "gm", 4_102_444_800 + 61).is_err(),
            "expired"
        );
        let tampered = token.replacen('.', ".e", 1);
        assert!(verify_id_token(&tampered, &v["jwks"], "https://idp.example", "gm", 1_800_000_000).is_err());
    }

    #[test]
    fn needs_an_issuer_a_client_and_a_public_address() {
        let o = Oidc {
            issuer: "https://idp".into(),
            client_id: "gm".into(),
            ..Default::default()
        };
        assert!(enabled(&o, "https://games.example.com"));
        assert!(!enabled(&o, ""), "redirects need the public address");
        assert!(!enabled(
            &Oidc {
                client_id: String::new(),
                ..o
            },
            "https://games.example.com"
        ));
    }

    #[test]
    fn app_nonces_and_return_paths() {
        assert!(is_app_nonce(&"n".repeat(43)));
        assert!(!is_app_nonce("short"));
        assert!(!is_app_nonce(&format!("{}!", "n".repeat(30))));
        assert_eq!(safe_return("/library"), "/library");
        assert_eq!(safe_return("//evil.example"), "/");
        assert_eq!(safe_return("https://evil.example"), "/");
    }
}
