//! Who a request comes from: password hashes, browser sessions, API tokens, the service
//! token, forward-auth headers and pairing codes. Port of packages/server/src/auth/crypto.ts,
//! service.ts and pairing.ts; hashes, tokens and tables are the TS server's, so existing
//! accounts, sessions and tokens keep working.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use lootden_shared::Role;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::config::HeaderAuth;
use crate::scanner::{iso_time, now};
use crate::users::{self, NewUser, UserPatch, UserRecord};

pub const SESSION_COOKIE: &str = "gm_session";
const SESSION_DAYS: u64 = 30;
pub const SESSION_MAX_AGE: u64 = SESSION_DAYS * 86_400;

// ---- Crypto ---------------------------------------------------------------------------

/// scrypt N=16384, r=8, p=1, as the TS server hashes.
const SCRYPT_LOG_N: u8 = 14;

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("the OS has no random numbers");
    b
}

/// `scrypt$16384$8$1$<salt>$<hash>`, base64; the TS `hashPassword`. Slow: call off the database lock.
pub fn hash_password(password: &str) -> String {
    let salt = random_bytes::<16>();
    let mut out = [0u8; 32];
    let params = scrypt::Params::new(SCRYPT_LOG_N, 8, 1, 32).expect("valid scrypt params");
    scrypt::scrypt(password.as_bytes(), &salt, &params, &mut out).expect("scrypt output length");
    format!(
        "scrypt${}$8$1${}${}",
        1u32 << SCRYPT_LOG_N,
        STANDARD.encode(salt),
        STANDARD.encode(out)
    )
}

/// Checks a password against a stored hash (any N, r, p the TS server may have written).
pub fn verify_password(password: &str, stored: Option<&str>) -> bool {
    let Some(stored) = stored else { return false };
    let parts: Vec<&str> = stored.split('$').collect();
    let [algo, n, r, p, salt, hash] = parts[..] else {
        return false;
    };
    if algo != "scrypt" || salt.is_empty() || hash.is_empty() {
        return false;
    }
    let (Ok(n), Ok(r), Ok(p)) = (n.parse::<u64>(), r.parse::<u32>(), p.parse::<u32>()) else {
        return false;
    };
    // N must be a power of two; past 2^20 is not a hash we wrote, and would eat memory.
    if !n.is_power_of_two() || !(2..=1 << 20).contains(&n) {
        return false;
    }
    let (Ok(salt), Ok(expected)) = (decode_b64(salt), decode_b64(hash)) else {
        return false;
    };
    if expected.is_empty() || expected.len() > 64 {
        return false;
    }
    let Ok(params) = scrypt::Params::new(n.trailing_zeros() as u8, r, p, 32) else {
        return false;
    };
    let mut actual = vec![0u8; expected.len()];
    if scrypt::scrypt(password.as_bytes(), &salt, &params, &mut actual).is_err() {
        return false;
    }
    safe_equal(&expected, &actual)
}

/// Node's `Buffer.from(x, "base64")` takes padded or unpadded text.
fn decode_b64(s: &str) -> Result<Vec<u8>, base64::DecodeError> {
    base64::engine::general_purpose::STANDARD_NO_PAD.decode(s.trim_end_matches('='))
}

/// A well-formed hash nothing matches, checked when the account is unknown or has no password,
/// so timing doesn't tell which accounts exist.
pub fn dummy_hash() -> String {
    format!(
        "scrypt$16384$8$1$AAAAAAAAAAAAAAAAAAAAAA==${}",
        STANDARD.encode([0u8; 32])
    )
}

/// Opaque random secret for sessions and API tokens; only its hash is stored.
pub fn new_secret(prefix: &str) -> String {
    format!("{prefix}_{}", URL_SAFE_NO_PAD.encode(random_bytes::<32>()))
}

pub fn sha256_hex(value: &str) -> String {
    let d = Sha256::digest(value.as_bytes());
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// Constant-time comparison (for equal lengths).
pub fn safe_equal(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ---- Sessions (browsers) ----------------------------------------------------------------

/// Starts a browser session; answers the token for the cookie.
pub fn create_session(conn: &Connection, user_id: i64, user_agent: Option<&str>) -> rusqlite::Result<String> {
    let token = new_secret("gms");
    let expires = iso_time(SystemTime::now() + Duration::from_secs(SESSION_MAX_AGE));
    let agent: Option<String> = user_agent.map(|a| a.chars().take(200).collect());
    conn.execute(
        "INSERT INTO sessions (token_hash, user_id, created_at, expires_at, user_agent) VALUES (?, ?, ?, ?, ?)",
        params![sha256_hex(&token), user_id, now(), expires, agent],
    )?;
    Ok(token)
}

pub fn end_session(conn: &Connection, token: &str) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM sessions WHERE token_hash = ?", [sha256_hex(token)])?;
    Ok(())
}

/// Signs a person out everywhere (but the session in `keep`), after their password changes.
pub fn end_user_sessions(conn: &Connection, user_id: i64, keep: Option<&str>) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM sessions WHERE user_id = ? AND token_hash != ?",
        params![user_id, keep.map(sha256_hex).unwrap_or_default()],
    )?;
    Ok(())
}

fn user_from_session(conn: &Connection, token: &str) -> rusqlite::Result<Option<UserRecord>> {
    let row: Option<(i64, String)> = conn
        .query_row(
            "SELECT user_id, expires_at FROM sessions WHERE token_hash = ?",
            [sha256_hex(token)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((user_id, expires)) = row else { return Ok(None) };
    if expires < now() {
        end_session(conn, token)?;
        return Ok(None);
    }
    users::by_id(conn, user_id)
}

/// API tokens nobody has used for this long are removed (a lost PC's, or one replaced long ago).
pub const TOKEN_IDLE_DAYS: u64 = 180;

pub fn prune_sessions(conn: &Connection) -> rusqlite::Result<usize> {
    let gone = conn.execute("DELETE FROM sessions WHERE expires_at < ?", [now()])?;
    let idle = crate::scanner::iso_time(
        std::time::SystemTime::now() - std::time::Duration::from_secs(TOKEN_IDLE_DAYS * 86_400),
    );
    conn.execute(
        "DELETE FROM api_tokens WHERE COALESCE(last_used_at, created_at) < ?",
        [idle],
    )?;
    Ok(gone)
}

// ---- API tokens (clients, scripts) -------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct NewToken {
    pub id: i64,
    pub token: String,
}

pub fn create_api_token(conn: &Connection, user_id: i64, name: &str) -> rusqlite::Result<NewToken> {
    let token = new_secret("gmt");
    let name: String = name.trim().chars().take(100).collect();
    conn.execute(
        "INSERT INTO api_tokens (user_id, name, token_hash, created_at) VALUES (?, ?, ?, ?)",
        params![
            user_id,
            if name.is_empty() { "token" } else { &name },
            sha256_hex(&token),
            now()
        ],
    )?;
    Ok(NewToken {
        id: conn.last_insert_rowid(),
        token,
    })
}

/// A token for an app signing in on a device. Signing in again on the same device replaces that
/// device's earlier token, so a PC that signs in now and then doesn't pile up live tokens.
/// Without a device name nothing is replaced.
pub fn create_device_token(conn: &Connection, user_id: i64, device: Option<&str>) -> rusqlite::Result<NewToken> {
    let trimmed = device.unwrap_or("").trim();
    let name = lootden_shared::organize::slice_utf16(trimmed, 100);
    let made = create_api_token(conn, user_id, if name.is_empty() { "LootDen client" } else { &name })?;
    if !name.is_empty() {
        conn.execute(
            "DELETE FROM api_tokens WHERE user_id = ? AND name = ? AND id != ?",
            params![user_id, name, made.id],
        )?;
    }
    Ok(made)
}

pub fn revoke_api_token(conn: &Connection, user_id: i64, id: i64) -> rusqlite::Result<bool> {
    Ok(conn.execute(
        "DELETE FROM api_tokens WHERE id = ? AND user_id = ?",
        params![id, user_id],
    )? > 0)
}

fn user_from_api_token(conn: &Connection, token: &str) -> rusqlite::Result<Option<UserRecord>> {
    let row: Option<(i64, i64)> = conn
        .query_row(
            "SELECT id, user_id FROM api_tokens WHERE token_hash = ?",
            [sha256_hex(token)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((id, user_id)) = row else { return Ok(None) };
    conn.execute(
        "UPDATE api_tokens SET last_used_at = ? WHERE id = ?",
        params![now(), id],
    )?;
    users::by_id(conn, user_id)
}

// ---- Who's asking --------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    Session,
    Token,
    Service,
    Header,
}

/// The signed-in person (or the service token) behind a request.
#[derive(Debug, Clone)]
pub struct Principal {
    /// None for the `LOOTDEN_API_TOKEN` service token.
    pub user: Option<UserRecord>,
    pub role: Role,
    pub kid_mode: bool,
    pub via: Via,
}

impl Principal {
    pub fn from_user(user: UserRecord, via: Via) -> Self {
        Self {
            role: user.role,
            kid_mode: user.kid_mode,
            user: Some(user),
            via,
        }
    }

    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin
    }
}

/// Bearer token: the service token or a personal API token.
pub fn from_bearer(conn: &Connection, service_token: &str, token: &str) -> rusqlite::Result<Option<Principal>> {
    if !service_token.is_empty() && safe_equal(service_token.as_bytes(), token.as_bytes()) {
        return Ok(Some(Principal {
            user: None,
            role: Role::Admin,
            kid_mode: false,
            via: Via::Service,
        }));
    }
    Ok(user_from_api_token(conn, token)?.map(|u| Principal::from_user(u, Via::Token)))
}

pub fn from_session(conn: &Connection, token: &str) -> rusqlite::Result<Option<Principal>> {
    Ok(user_from_session(conn, token)?.map(|u| Principal::from_user(u, Via::Session)))
}

/// Matches an address against "10.0.0.5", "172.18.0.0/16" style entries (IPv4 CIDR, exact IPv6).
pub fn ip_allowed(ip: &str, allowed: &[String]) -> bool {
    let addr = ip.strip_prefix("::ffff:").unwrap_or(ip);
    let v4 = |s: &str| s.parse::<std::net::Ipv4Addr>().ok().map(u32::from);
    for entry in allowed {
        let (net, bits) = match entry.split_once('/') {
            Some((n, b)) => (n, Some(b)),
            None => (entry.as_str(), None),
        };
        let Some(bits) = bits.filter(|b| !b.is_empty()) else {
            if net == addr {
                return true;
            }
            continue;
        };
        let (Some(a), Some(n)) = (v4(addr), v4(net)) else {
            continue;
        };
        // JS `Number("x")` is NaN and its shifts treat it as 0; a bad prefix matches nothing useful.
        let bits: u32 = bits.parse().unwrap_or(0);
        let mask = if bits == 0 {
            0
        } else {
            u32::MAX.checked_shl(32 - bits.min(32)).unwrap_or(0)
        };
        if a & mask == n & mask {
            return true;
        }
    }
    false
}

/// The forward-auth identity a trusted proxy sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderIdentity {
    pub username: String,
    pub email: Option<String>,
    pub name: String,
    pub groups: Vec<String>,
}

/// The identity in the headers, if header login is on and the request came from a trusted proxy.
pub fn header_identity(
    cfg: &HeaderAuth,
    socket_ip: &str,
    header: impl Fn(&str) -> Option<String>,
) -> Option<HeaderIdentity> {
    if cfg.user_header.is_empty() || cfg.trusted_proxies.is_empty() || !ip_allowed(socket_ip, &cfg.trusted_proxies) {
        return None;
    }
    let first = |name: &str| header(name).map(|v| v.trim().to_string()).unwrap_or_default();
    let username = first(&cfg.user_header);
    if username.is_empty() {
        return None;
    }
    let email = Some(first(&cfg.email_header)).filter(|e| !e.is_empty());
    Some(HeaderIdentity {
        username,
        email,
        name: first(&cfg.name_header),
        groups: first(&cfg.groups_header)
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|g| !g.is_empty())
            .map(String::from)
            .collect(),
    })
}

/// Trusted-header login for forward-auth proxies such as TinyAuth.
///
/// The account linked to the TinyAuth username wins. Without a link, an account with the
/// same username or email is used and linked, unless it's already linked to someone else.
pub fn from_headers(conn: &Connection, cfg: &HeaderAuth, id: &HeaderIdentity) -> Result<Principal, String> {
    let db = |e: rusqlite::Error| e.to_string();
    let is_admin = !cfg.admin_group.is_empty() && id.groups.contains(&cfg.admin_group);
    let unlinked = |u: Option<UserRecord>| u.filter(|u| u.sso_username.is_none());
    let mut user = users::by_sso_username(conn, &id.username).map_err(db)?;
    if user.is_none() {
        let mut found = unlinked(users::by_username(conn, &id.username).map_err(db)?);
        if found.is_none()
            && let Some(email) = &id.email
        {
            found = unlinked(users::by_email(conn, email).map_err(db)?);
        }
        if let Some(m) = found {
            let patch = UserPatch {
                sso_username: Some(Some(id.username.clone())),
                ..Default::default()
            };
            user = users::update(conn, m.id, &patch).map_err(db)?;
        }
    }
    let user = match user {
        None => {
            let base: String = id
                .username
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@' | '-') {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            // The email may belong to an account linked to someone else; don't copy it onto a second one.
            let email = match &id.email {
                Some(e) if users::by_email(conn, e).map_err(db)?.is_none() => Some(e.clone()),
                _ => None,
            };
            let first = users::count(conn).map_err(db)? == 0;
            users::create(
                conn,
                &NewUser {
                    username: free_username(conn, &base).map_err(db)?,
                    display_name: Some(if id.name.is_empty() {
                        id.username.clone()
                    } else {
                        id.name.clone()
                    }),
                    email,
                    role: Some(if is_admin || first { Role::Admin } else { Role::User }),
                    sso_username: Some(id.username.clone()),
                    ..Default::default()
                },
            )?
        }
        Some(u) if is_admin && u.role != Role::Admin => {
            let patch = UserPatch {
                role: Some(Role::Admin),
                ..Default::default()
            };
            users::update(conn, u.id, &patch)
                .map_err(db)?
                .ok_or("The account is gone")?
        }
        Some(u) => u,
    };
    Ok(Principal::from_user(user, Via::Header))
}

/// "alex", or "alex-2" when a local account linked to someone else already has the name.
fn free_username(conn: &Connection, base: &str) -> rusqlite::Result<String> {
    let mut name: String = base.to_string();
    while name.chars().count() < 2 {
        name.push('_');
    }
    let name: String = name.chars().take(60).collect();
    if users::by_username(conn, &name)?.is_none() {
        return Ok(name);
    }
    for n in 2.. {
        let candidate = format!("{name}-{n}");
        if users::by_username(conn, &candidate)?.is_none() {
            return Ok(candidate);
        }
    }
    unreachable!()
}

/// The client's address as Fastify's `req.ip` works it out: the socket, or with trusted proxies
/// the right-most `X-Forwarded-For` hop that isn't one of them.
pub fn client_ip(socket: Option<IpAddr>, forwarded: Option<&str>, trusted: &[String]) -> String {
    let Some(socket) = socket else {
        return "127.0.0.1".into();
    };
    let mut ip = socket.to_string();
    if trusted.is_empty() || !ip_allowed(&ip, trusted) {
        return ip;
    }
    if let Some(f) = forwarded {
        for hop in f.split(',').map(str::trim).rev().filter(|h| !h.is_empty()) {
            ip = hop.to_string();
            if !ip_allowed(hop, trusted) {
                break;
            }
        }
    }
    ip
}

// ---- Login limits, tickets and pairing codes (memory only) --------------------------------

const FAIL_WINDOW: Duration = Duration::from_secs(15 * 60);
pub const MAX_FAILS: u32 = 10;

/// Failed attempts per key (address + username, or address + what was tried), as the TS server
/// counts them: 10 in 15 minutes, then 429.
#[derive(Default)]
pub struct FailureLimiter {
    entries: Mutex<HashMap<String, (u32, Instant)>>,
}

impl FailureLimiter {
    /// Counts an attempt before it is checked, so a burst of parallel guesses can't all slip past.
    /// False when the key is locked out.
    pub fn attempt(&self, key: &str) -> bool {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let at = Instant::now();
        if map.len() > 10_000 {
            map.retain(|_, (_, since)| at.duration_since(*since) < FAIL_WINDOW);
        }
        let entry = map.entry(key.to_string()).or_insert((0, at));
        if at.duration_since(entry.1) >= FAIL_WINDOW {
            *entry = (0, at);
        }
        if entry.0 >= MAX_FAILS {
            return false;
        }
        entry.0 += 1;
        true
    }

    /// Whether the key is locked out, without counting.
    pub fn locked(&self, key: &str) -> bool {
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.get(key)
            .is_some_and(|(n, since)| since.elapsed() < FAIL_WINDOW && *n >= MAX_FAILS)
    }

    /// Counts a failure without the check (pairing counts only wrong codes).
    pub fn fail(&self, key: &str) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let at = Instant::now();
        let entry = map.entry(key.to_string()).or_insert((0, at));
        if at.duration_since(entry.1) >= FAIL_WINDOW {
            *entry = (0, at);
        }
        entry.0 += 1;
    }

    pub fn clear(&self, key: &str) {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
    }
}

/// No 0/O, 1/I/L: codes are read off one screen and typed (or picked with a controller) on another.
const PAIR_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
const PAIR_LIFETIME: Duration = Duration::from_secs(10 * 60);

/// Short codes that sign a new device in as someone already signed in elsewhere. A code works
/// once and for ten minutes; only its hash is kept, in memory (a restart drops the open ones).
#[derive(Default)]
pub struct PairingCodes {
    codes: Mutex<HashMap<String, (i64, Instant)>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingCode {
    pub code: String,
    pub expires_at: String,
}

impl PairingCodes {
    pub fn issue(&self, user_id: i64) -> PairingCode {
        let mut map = self.codes.lock().unwrap_or_else(|e| e.into_inner());
        let at = Instant::now();
        map.retain(|_, (_, until)| *until > at);
        // One open code per person: asking again replaces it.
        map.retain(|_, (u, _)| *u != user_id);
        let code: String = random_bytes::<8>()
            .iter()
            .map(|b| PAIR_ALPHABET[usize::from(*b) % PAIR_ALPHABET.len()] as char)
            .collect();
        map.insert(sha256_hex(&code), (user_id, at + PAIR_LIFETIME));
        PairingCode {
            code: format!("{}-{}", &code[..4], &code[4..]),
            expires_at: iso_time(SystemTime::now() + PAIR_LIFETIME),
        }
    }

    /// The person the code belongs to, once; None for a wrong, used or expired code.
    pub fn redeem(&self, code: &str) -> Option<i64> {
        let clean: String = code
            .to_uppercase()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        if clean.len() != 8 {
            return None;
        }
        let mut map = self.codes.lock().unwrap_or_else(|e| e.into_inner());
        let (user, until) = map.remove(&sha256_hex(&clean))?;
        (until > Instant::now()).then_some(user)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_a_hash_the_ts_server_wrote() {
        // Made with Node's crypto.scryptSync, as crypto.ts hashPassword does (fixed salt).
        let ts = "scrypt$16384$8$1$MDEyMzQ1Njc4OWFiY2RlZg==$0LupyHkzAIgDr9UDsriAAf87vMbCbcaUfDvFOAHk0D0=";
        assert!(verify_password("correct horse", Some(ts)));
        assert!(!verify_password("correct horsE", Some(ts)));
        // Other parameters and non-ASCII passwords (UTF-8, as Node passes strings).
        let other = "scrypt$1024$8$1$MDEyMzQ1Njc4OWFiY2RlZg==$YvUgAXFpmzVXONT09h2Ur/0chpC0umdvyARbkR7DGzY=";
        assert!(verify_password("pässword", Some(other)));
        let h = hash_password("correct horse");
        assert!(h.starts_with("scrypt$16384$8$1$"));
        assert_eq!(h.split('$').count(), 6);
        assert!(verify_password("correct horse", Some(&h)));
        assert!(!verify_password("wrong", Some(&h)));
        assert!(!verify_password("x", Some(&dummy_hash())));
        assert!(!verify_password("x", None));
        assert!(!verify_password("x", Some("bcrypt$1$2")));
    }

    #[test]
    fn secrets_and_hashes() {
        let s = new_secret("gmt");
        assert!(s.starts_with("gmt_"));
        assert_eq!(s.len(), 4 + 43);
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn matches_proxy_addresses() {
        let allowed = vec!["10.0.0.5".to_string(), "172.18.0.0/16".to_string()];
        assert!(ip_allowed("10.0.0.5", &allowed));
        assert!(ip_allowed("::ffff:172.18.4.2", &allowed));
        assert!(!ip_allowed("172.19.0.1", &allowed));
        assert!(!ip_allowed("10.0.0.6", &allowed));
        assert!(ip_allowed("1.2.3.4", &["0.0.0.0/0".to_string()]));
    }

    #[test]
    fn client_ip_skips_trusted_hops() {
        let trusted = vec!["10.0.0.0/8".to_string()];
        let sock = Some("10.0.0.2".parse().unwrap());
        assert_eq!(client_ip(sock, Some("203.0.113.9, 10.0.0.7"), &trusted), "203.0.113.9");
        assert_eq!(
            client_ip(Some("8.8.8.8".parse().unwrap()), Some("1.1.1.1"), &trusted),
            "8.8.8.8"
        );
    }

    #[test]
    fn pairing_codes_work_once() {
        let p = PairingCodes::default();
        let c = p.issue(7);
        assert_eq!(c.code.len(), 9);
        assert_eq!(p.redeem(&c.code.to_lowercase()), Some(7));
        assert_eq!(p.redeem(&c.code), None);
        let first = p.issue(7);
        let second = p.issue(7);
        assert_eq!(p.redeem(&first.code), None, "asking again replaces the code");
        assert_eq!(p.redeem(&second.code), Some(7));
    }

    #[test]
    fn limiter_locks_after_ten() {
        let l = FailureLimiter::default();
        for _ in 0..MAX_FAILS {
            assert!(l.attempt("k"));
        }
        assert!(!l.attempt("k"));
        assert!(l.locked("k"));
        l.clear("k");
        assert!(l.attempt("k"));
    }
}
