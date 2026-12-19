//! Two-step sign-in: authenticator app codes (TOTP) and recovery codes, plus the secret vault
//! that keeps TOTP secrets encrypted in the database, and passkeys. Port of
//! packages/server/src/auth/totp.ts, vault.ts and mfa.ts (WebAuthn checks in `webauthn.rs`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::auth::{new_secret, random_bytes, safe_equal, sha256_hex};
use crate::http::uri_component;

// ---- Vault -----------------------------------------------------------------------------

const PREFIX: &str = "enc:v1:";

/// Encrypts secrets kept in the database with AES-256-GCM. The key is sha256 of
/// `LOOTDEN_SECRET_KEY`, or of a random one kept in `<data>/secret.key` (shared with the TS
/// server, so either can read what the other wrote).
pub struct Vault {
    cipher: Aes256Gcm,
}

impl Vault {
    /// Any passphrase; it's hashed down to the 32-byte key.
    pub fn from_secret(secret: &str) -> Self {
        let key = Sha256::digest(secret.as_bytes());
        Self {
            cipher: Aes256Gcm::new_from_slice(&key).expect("32-byte key"),
        }
    }

    pub fn open(data_dir: &Path, secret: &str) -> Result<Self> {
        if !secret.is_empty() {
            return Ok(Self::from_secret(secret));
        }
        let file = data_dir.join("secret.key");
        if file.exists() {
            let text = std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
            return Ok(Self::from_secret(text.trim()));
        }
        std::fs::create_dir_all(data_dir).with_context(|| format!("creating {}", data_dir.display()))?;
        let fresh = STANDARD.encode(random_bytes::<32>());
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        use std::io::Write;
        opts.open(&file)
            .and_then(|mut f| f.write_all(fresh.as_bytes()))
            .with_context(|| format!("writing {}", file.display()))?;
        Ok(Self::from_secret(&fresh))
    }

    pub fn is_encrypted(value: &str) -> bool {
        value.starts_with(PREFIX)
    }

    pub fn encrypt(&self, plain: &str) -> String {
        let iv = random_bytes::<12>();
        let sealed = self
            .cipher
            .encrypt(Nonce::from_slice(&iv), plain.as_bytes())
            .expect("AES-GCM encryption");
        // aes-gcm appends the 16-byte tag; Node keeps it apart.
        let (data, tag) = sealed.split_at(sealed.len() - 16);
        format!(
            "{PREFIX}{}.{}.{}",
            URL_SAFE_NO_PAD.encode(iv),
            URL_SAFE_NO_PAD.encode(tag),
            URL_SAFE_NO_PAD.encode(data)
        )
    }

    /// Values saved before encryption came in are returned as they are.
    pub fn decrypt(&self, value: &str) -> Result<String> {
        let Some(rest) = value.strip_prefix(PREFIX) else {
            return Ok(value.to_string());
        };
        let mut parts = rest.split('.');
        let (Some(iv), Some(tag), Some(data)) = (parts.next(), parts.next(), parts.next()) else {
            bail!("Damaged secret");
        };
        let b64 = |s: &str| {
            URL_SAFE_NO_PAD
                .decode(s.trim_end_matches('='))
                .context("Damaged secret")
        };
        let (iv, tag, mut data) = (b64(iv)?, b64(tag)?, b64(data)?);
        if iv.len() != 12 {
            bail!("Damaged secret");
        }
        data.extend_from_slice(&tag);
        let plain = self
            .cipher
            .decrypt(Nonce::from_slice(&iv), Payload { msg: &data, aad: b"" })
            .map_err(|_| anyhow::anyhow!("Unsupported state or unable to authenticate data"))?;
        Ok(String::from_utf8(plain)?)
    }
}

// ---- TOTP (RFC 6238) ---------------------------------------------------------------------

const B32: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

pub fn base32_encode(buf: &[u8]) -> String {
    let (mut bits, mut value, mut out) = (0u32, 0u32, String::new());
    for &b in buf {
        value = (value << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            out.push(B32[((value >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        out.push(B32[((value << (5 - bits)) & 31) as usize] as char);
    }
    out
}

pub fn base32_decode(text: &str) -> Option<Vec<u8>> {
    let (mut bits, mut value, mut out) = (0u32, 0u32, Vec::new());
    for ch in text
        .to_uppercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '=' && *c != '-')
    {
        let i = B32.iter().position(|&x| x as char == ch)? as u32;
        value = (value << 5) | i;
        bits += 5;
        if bits >= 8 {
            out.push(((value >> (bits - 8)) & 255) as u8);
            bits -= 8;
        }
    }
    Some(out)
}

/// A new 160-bit authenticator secret, base32 as authenticator apps expect.
pub fn new_totp_secret() -> String {
    base32_encode(&random_bytes::<20>())
}

/// The 6-digit code for the 30-second step holding `at_ms` (SHA-1, as authenticator apps use).
pub fn totp(secret: &str, at_ms: u64) -> String {
    let key = base32_decode(secret).unwrap_or_default();
    let counter = (at_ms / 1000 / 30).to_be_bytes();
    let mut mac = <Hmac<Sha1> as Mac>::new_from_slice(&key).expect("any key length");
    mac.update(&counter);
    let h = mac.finalize().into_bytes();
    let off = (h[h.len() - 1] & 15) as usize;
    let n = u32::from_be_bytes([h[off], h[off + 1], h[off + 2], h[off + 3]]) & 0x7fff_ffff;
    format!("{:06}", n % 1_000_000)
}

/// Checks a code against the step before, now and after (clock drift). Answers the step it
/// matched, so a code can't be used twice, or None.
pub fn verify_totp(secret: &str, code: &str, at_ms: u64, last_step: i64) -> Option<i64> {
    let clean: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    if clean.len() != 6 || !clean.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let now = (at_ms / 30_000) as i64;
    for d in [0, -1, 1] {
        let step = now + d;
        if step <= last_step || step < 0 {
            continue;
        }
        if safe_equal(totp(secret, step as u64 * 30_000).as_bytes(), clean.as_bytes()) {
            return Some(step);
        }
    }
    None
}

pub fn otpauth_uri(secret: &str, account: &str) -> String {
    let issuer = "LootDen";
    format!(
        "otpauth://totp/{}:{}?secret={secret}&issuer={}&algorithm=SHA1&digits=6&period=30",
        uri_component(issuer),
        uri_component(account),
        uri_component(issuer)
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---- Per-person state --------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyInfo {
    pub id: String,
    pub name: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MfaStatus {
    pub totp: bool,
    pub passkeys: Vec<PasskeyInfo>,
    pub recovery_left: usize,
}

/// What the second step may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Required {
    pub totp: bool,
    pub passkey: bool,
}

struct Row {
    totp_secret: Option<String>,
    totp_pending: Option<String>,
    totp_step: i64,
    recovery: Vec<String>,
}

fn row(conn: &Connection, user_id: i64) -> rusqlite::Result<Option<Row>> {
    conn.query_row(
        "SELECT totp_secret, totp_pending, totp_step, recovery FROM user_mfa WHERE user_id = ?",
        [user_id],
        |r| {
            let recovery: String = r.get(3)?;
            Ok(Row {
                totp_secret: r.get(0)?,
                totp_pending: r.get(1)?,
                totp_step: r.get(2)?,
                recovery: serde_json::from_str(&recovery).unwrap_or_default(),
            })
        },
    )
    .optional()
}

pub fn status(conn: &Connection, user_id: i64) -> rusqlite::Result<MfaStatus> {
    let r = row(conn, user_id)?;
    let mut stmt =
        conn.prepare("SELECT id, name, created_at, last_used_at FROM passkeys WHERE user_id = ? ORDER BY created_at")?;
    let passkeys = stmt
        .query_map([user_id], |r| {
            Ok(PasskeyInfo {
                id: r.get(0)?,
                name: r.get(1)?,
                created_at: r.get(2)?,
                last_used_at: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(MfaStatus {
        totp: r.as_ref().is_some_and(|r| r.totp_secret.is_some()),
        passkeys,
        recovery_left: r.map(|r| r.recovery.len()).unwrap_or(0),
    })
}

/// Whether signing in with a password needs a second step.
pub fn required(conn: &Connection, user_id: i64) -> rusqlite::Result<Option<Required>> {
    let s = status(conn, user_id)?;
    Ok((s.totp || !s.passkeys.is_empty()).then_some(Required {
        totp: s.totp,
        passkey: !s.passkeys.is_empty(),
    }))
}

#[derive(Debug, Clone, Serialize)]
pub struct TotpStart {
    pub secret: String,
    pub uri: String,
}

/// Starts adding an authenticator app: a new secret to scan, confirmed by its first code.
pub fn begin_totp(conn: &Connection, vault: &Vault, user_id: i64, account: &str) -> rusqlite::Result<TotpStart> {
    let secret = new_totp_secret();
    conn.execute(
        "INSERT INTO user_mfa (user_id, totp_pending) VALUES (?, ?) ON CONFLICT(user_id) DO UPDATE SET totp_pending = excluded.totp_pending",
        params![user_id, vault.encrypt(&secret)],
    )?;
    Ok(TotpStart {
        uri: otpauth_uri(&secret, account),
        secret,
    })
}

/// Turns the app on once it shows the right code. Answers fresh recovery codes (or none when
/// the person still has some).
pub fn confirm_totp(conn: &Connection, vault: &Vault, user_id: i64, code: &str) -> Result<Vec<String>, String> {
    let r = row(conn, user_id).map_err(|e| e.to_string())?;
    let Some((pending, has_recovery)) = r.and_then(|r| r.totp_pending.map(|p| (p, !r.recovery.is_empty()))) else {
        return Err("Start setting up the authenticator app first".into());
    };
    let secret = vault.decrypt(&pending).map_err(|e| e.to_string())?;
    let Some(step) = verify_totp(&secret, code, now_ms(), -1) else {
        return Err("That code isn't right; check the phone's clock and try the newest code".into());
    };
    conn.execute(
        "UPDATE user_mfa SET totp_secret = ?, totp_pending = NULL, totp_step = ? WHERE user_id = ?",
        params![pending, step, user_id],
    )
    .map_err(|e| e.to_string())?;
    if has_recovery {
        Ok(Vec::new())
    } else {
        new_recovery_codes(conn, user_id).map_err(|e| e.to_string())
    }
}

pub fn disable_totp(conn: &Connection, user_id: i64) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE user_mfa SET totp_secret = NULL, totp_pending = NULL, totp_step = -1 WHERE user_id = ?",
        [user_id],
    )?;
    drop_recovery_if_unused(conn, user_id)
}

/// Ten one-time codes for when the phone is lost; only their hashes are kept.
pub fn new_recovery_codes(conn: &Connection, user_id: i64) -> rusqlite::Result<Vec<String>> {
    let codes: Vec<String> = (0..10)
        .map(|_| {
            let s: String = random_bytes::<5>().iter().map(|b| format!("{b:02x}")).collect();
            format!("{}-{}", &s[..5], &s[5..])
        })
        .collect();
    let hashes: Vec<String> = codes.iter().map(|c| sha256_hex(c)).collect();
    conn.execute(
        "INSERT INTO user_mfa (user_id, recovery) VALUES (?, ?) ON CONFLICT(user_id) DO UPDATE SET recovery = excluded.recovery",
        params![user_id, serde_json::to_string(&hashes).unwrap_or_else(|_| "[]".into())],
    )?;
    Ok(codes)
}

fn drop_recovery_if_unused(conn: &Connection, user_id: i64) -> rusqlite::Result<()> {
    let s = status(conn, user_id)?;
    if !s.totp && s.passkeys.is_empty() {
        conn.execute("UPDATE user_mfa SET recovery = '[]' WHERE user_id = ?", [user_id])?;
    }
    Ok(())
}

/// An authenticator code, or a recovery code (used up).
pub fn check_code(conn: &Connection, vault: &Vault, user_id: i64, code: &str) -> rusqlite::Result<bool> {
    let Some(r) = row(conn, user_id)? else { return Ok(false) };
    if let Some(secret) = r.totp_secret.as_deref().and_then(|s| vault.decrypt(s).ok())
        && let Some(step) = verify_totp(&secret, code, now_ms(), r.totp_step)
    {
        conn.execute(
            "UPDATE user_mfa SET totp_step = ? WHERE user_id = ?",
            params![step, user_id],
        )?;
        return Ok(true);
    }
    let h = sha256_hex(&code.trim().to_lowercase());
    let mut hashes = r.recovery;
    let Some(at) = hashes.iter().position(|x| safe_equal(x.as_bytes(), h.as_bytes())) else {
        return Ok(false);
    };
    hashes.remove(at);
    conn.execute(
        "UPDATE user_mfa SET recovery = ? WHERE user_id = ?",
        params![serde_json::to_string(&hashes).unwrap_or_else(|_| "[]".into()), user_id],
    )?;
    Ok(true)
}

pub fn remove_passkey(conn: &Connection, user_id: i64, id: &str) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "DELETE FROM passkeys WHERE id = ? AND user_id = ?",
        params![id, user_id],
    )?;
    if n > 0 {
        drop_recovery_if_unused(conn, user_id)?;
    }
    Ok(n > 0)
}

/// An admin resets a locked-out person's second step.
pub fn reset(conn: &Connection, user_id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM user_mfa WHERE user_id = ?", [user_id])?;
    conn.execute("DELETE FROM passkeys WHERE user_id = ?", [user_id])?;
    Ok(())
}

// ---- Tickets: between the password and the second step -----------------------------------

const TICKET_LIFETIME: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub struct Tickets {
    map: Mutex<HashMap<String, (i64, Instant)>>,
}

impl Tickets {
    pub fn issue(&self, user_id: i64) -> String {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let at = Instant::now();
        map.retain(|_, (_, until)| *until >= at);
        let t = new_secret("mfa");
        map.insert(t.clone(), (user_id, at + TICKET_LIFETIME));
        t
    }

    /// Who the ticket is for, without using it up.
    pub fn user(&self, ticket: &str) -> Option<i64> {
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.get(ticket)
            .filter(|(_, until)| *until > Instant::now())
            .map(|(u, _)| *u)
    }

    pub fn end(&self, ticket: &str) {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).remove(ticket);
    }
}

// ---- Passkeys --------------------------------------------------------------------------

const CHALLENGE_LIFETIME: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CeremonyKind {
    Create,
    Get,
}

/// Who a challenge was issued for (None: whoever signs in), until when, and what for.
type OpenChallenge = (Option<i64>, Instant, CeremonyKind);

/// Open passkey challenges: who they were for and what for, in memory for five minutes.
#[derive(Default)]
pub struct Challenges {
    map: Mutex<HashMap<String, OpenChallenge>>,
}

impl Challenges {
    fn issue(&self, user_id: Option<i64>, kind: CeremonyKind) -> String {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let at = Instant::now();
        map.retain(|_, (_, until, _)| *until >= at);
        let c = crate::webauthn::new_challenge();
        map.insert(c.clone(), (user_id, at + CHALLENGE_LIFETIME, kind));
        c
    }

    /// Takes the challenge out of the client data, checking it was issued for this.
    fn take(&self, client_data_json: &str, kind: CeremonyKind) -> Result<(String, Option<i64>), String> {
        let challenge = crate::webauthn::client_challenge(client_data_json);
        let entry = self.map.lock().unwrap_or_else(|e| e.into_inner()).remove(&challenge);
        match entry {
            Some((user, until, k)) if until >= Instant::now() && k == kind => Ok((challenge, user)),
            _ => Err("The passkey request expired; try again".into()),
        }
    }
}

const PASSKEY_TIMEOUT_MS: u64 = 5 * 60_000;

fn passkey_ids(conn: &Connection, user_id: i64, rp_id: Option<&str>) -> rusqlite::Result<Vec<serde_json::Value>> {
    let mut stmt = conn.prepare("SELECT id, rp_id FROM passkeys WHERE user_id = ? ORDER BY created_at")?;
    let rows = stmt.query_map([user_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, rp) = row?;
        if rp_id.is_none_or(|want| want == rp) {
            out.push(serde_json::json!({ "type": "public-key", "id": id }));
        }
    }
    Ok(out)
}

/// Options for `navigator.credentials.create()`.
pub fn registration_options(
    conn: &Connection,
    challenges: &Challenges,
    user: &crate::users::UserRecord,
    rp_id: &str,
) -> rusqlite::Result<serde_json::Value> {
    Ok(serde_json::json!({
        "challenge": challenges.issue(Some(user.id), CeremonyKind::Create),
        "rp": { "id": rp_id, "name": "LootDen" },
        "user": {
            "id": URL_SAFE_NO_PAD.encode(user.id.to_string()),
            "name": user.username,
            "displayName": user.display_name,
        },
        "pubKeyCredParams": ([-7, -8, -257].map(|alg| serde_json::json!({ "type": "public-key", "alg": alg })).to_vec()),
        "authenticatorSelection": { "residentKey": "required", "userVerification": "preferred" },
        "excludeCredentials": passkey_ids(conn, user.id, None)?,
        "attestation": "none",
        "timeout": PASSKEY_TIMEOUT_MS,
    }))
}

/// Checks and stores a new passkey.
pub fn add_passkey(
    conn: &Connection,
    challenges: &Challenges,
    user_id: i64,
    credential: &serde_json::Value,
    rp_id: &str,
    name: &str,
) -> Result<PasskeyInfo, String> {
    let client_data = credential
        .get("response")
        .and_then(|r| r.get("clientDataJSON"))
        .and_then(|c| c.as_str())
        .unwrap_or("");
    let (challenge, for_user) = challenges.take(client_data, CeremonyKind::Create)?;
    if for_user != Some(user_id) {
        return Err("The passkey request was for someone else".into());
    }
    let key = crate::webauthn::verify_registration(credential, &challenge, rp_id)?;
    let created = crate::scanner::now();
    let name: String = name.trim().chars().take(60).collect();
    let name = if name.is_empty() { "Passkey".to_string() } else { name };
    conn.execute(
        "INSERT INTO passkeys (id, user_id, name, public_key, alg, sign_count, rp_id, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        params![key.id, user_id, name, key.public_key, key.alg, key.sign_count, rp_id, created],
    )
    .map_err(|e| match e {
        rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation => {
            "That passkey is already added".to_string()
        }
        e => e.to_string(),
    })?;
    Ok(PasskeyInfo {
        id: key.id,
        name,
        created_at: created,
        last_used_at: None,
    })
}

/// Options for `navigator.credentials.get()`: any of the person's passkeys, or (no one yet)
/// whichever the device offers.
pub fn assertion_options(
    conn: &Connection,
    challenges: &Challenges,
    user_id: Option<i64>,
    rp_id: &str,
) -> rusqlite::Result<serde_json::Value> {
    let allow = match user_id {
        Some(u) => passkey_ids(conn, u, Some(rp_id))?,
        None => Vec::new(),
    };
    Ok(serde_json::json!({
        "challenge": challenges.issue(user_id, CeremonyKind::Get),
        "rpId": rp_id,
        "allowCredentials": allow,
        "userVerification": if user_id.is_none() { "required" } else { "preferred" },
        "timeout": PASSKEY_TIMEOUT_MS,
    }))
}

/// Checks a passkey sign-in and answers whose it is.
pub fn use_passkey(
    conn: &Connection,
    challenges: &Challenges,
    credential: &serde_json::Value,
    rp_id: &str,
) -> Result<i64, String> {
    let client_data = credential
        .get("response")
        .and_then(|r| r.get("clientDataJSON"))
        .and_then(|c| c.as_str())
        .unwrap_or("");
    let (challenge, for_user) = challenges.take(client_data, CeremonyKind::Get)?;
    let id = credential.get("id").and_then(|i| i.as_str()).unwrap_or("");
    let row: Option<(i64, String, i64, i64, String)> = conn
        .query_row(
            "SELECT user_id, public_key, alg, sign_count, rp_id FROM passkeys WHERE id = ?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((owner, public_key, alg, count, _)) = row.filter(|r| r.4 == rp_id) else {
        return Err("LootDen doesn't know that passkey".into());
    };
    if for_user.is_some_and(|u| u != owner) {
        return Err("That passkey belongs to someone else".into());
    }
    let count = u32::try_from(count).unwrap_or(0);
    let next = crate::webauthn::verify_assertion(credential, &challenge, rp_id, &public_key, alg, count)?;
    conn.execute(
        "UPDATE passkeys SET sign_count = ?, last_used_at = ? WHERE id = ?",
        params![next, crate::scanner::now(), id],
    )
    .map_err(|e| e.to_string())?;
    Ok(owner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn does_totp_the_rfc_6238_way() {
        // RFC 6238's SHA-1 test secret, at 59 seconds: 94287082 -> its last 6 digits.
        let secret = base32_encode(b"12345678901234567890");
        assert_eq!(totp(&secret, 59_000), "287082");
        assert_eq!(totp(&secret, 1_111_111_109_000), "081804");
        assert_eq!(base32_decode(&secret).unwrap(), b"12345678901234567890");
        let step = verify_totp(&secret, "287082", 59_000, -1);
        assert_eq!(step, Some(1));
        assert_eq!(verify_totp(&secret, "287082", 59_000, 1), None, "a code works once");
    }

    #[test]
    fn vault_round_trip_and_node_format() {
        let v = Vault::from_secret("passphrase");
        let enc = v.encrypt("JBSWY3DPEHPK3PXP");
        assert!(Vault::is_encrypted(&enc));
        assert_eq!(enc.split('.').count(), 3);
        assert_eq!(v.decrypt(&enc).unwrap(), "JBSWY3DPEHPK3PXP");
        assert_eq!(v.decrypt("plain").unwrap(), "plain");
        assert!(Vault::from_secret("other").decrypt(&enc).is_err());
        // Written by vault.ts (Node) with Vault.fromSecret("passphrase").
        let node = "enc:v1:AAECAwQFBgcICQoL.HQrdJH7fG9lOf7z_jlgOsA.rq2XotOvXzPVJKwDJ8YrYg";
        assert_eq!(v.decrypt(node).unwrap(), "JBSWY3DPEHPK3PXP");
    }

    #[test]
    fn otpauth_uri_matches_ts() {
        assert_eq!(
            otpauth_uri("ABC", "mum"),
            "otpauth://totp/LootDen:mum?secret=ABC&issuer=LootDen&algorithm=SHA1&digits=6&period=30"
        );
        assert_eq!(uri_component("a b@c"), "a%20b%40c");
    }

    #[test]
    fn recovery_codes_work_once() {
        let conn = crate::db::open_in_memory().unwrap();
        let v = Vault::from_secret("k");
        conn.execute(
            "INSERT INTO users (username, display_name, role, avatar, created_at) VALUES ('mum', 'Mum', 'admin', 'x', 't')",
            [],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        let codes = new_recovery_codes(&conn, id).unwrap();
        assert_eq!(codes.len(), 10);
        assert!(check_code(&conn, &v, id, &codes[0].to_uppercase()).unwrap());
        assert!(!check_code(&conn, &v, id, &codes[0]).unwrap());
        assert_eq!(status(&conn, id).unwrap().recovery_left, 9);
    }
}
