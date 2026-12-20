//! Web Push (the TS `alerts/webpush.ts` and `routes/push.ts`): notifications on phones and
//! desktops through the browser's own push service, when LootDen is installed as an app (or the
//! tab is closed). Admins get the alerts the bell shows; anyone gets news about their own
//! requests and time asks.
//!
//! Messages are encrypted for the browser (RFC 8291, aes128gcm) and signed with the server's
//! VAPID key (RFC 8292), kept in `<data>/vapid.json` like the TS server, so subscriptions made
//! with either server keep working.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce};
use axum::http::HeaderMap;
use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use hmac::{Hmac, Mac};
use lootden_shared::family::js_string;
use lootden_shared::organize::slice_utf16;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;

use crate::AppState;
use crate::alerts::Sent;
use crate::http::{AppError, Body, Person};
use crate::metadata::http::Req;
use crate::scanner::now;

fn hmac(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("any key length");
    m.update(data);
    m.finalize().into_bytes().into()
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("the OS has no random numbers");
    b
}

/// A fresh P-256 key (32 random bytes, again in the rare case they aren't a valid scalar).
fn new_key() -> SecretKey {
    loop {
        if let Ok(k) = SecretKey::from_slice(&random::<32>()) {
            return k;
        }
    }
}

fn uncompressed(k: &PublicKey) -> Vec<u8> {
    k.to_encoded_point(false).as_bytes().to_vec()
}

/// The server's VAPID key pair, as base64url: the uncompressed public point and the private scalar.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VapidKeys {
    pub public_key: String,
    private_key: String,
}

impl VapidKeys {
    /// Reads `<data>/vapid.json`, or makes a pair and keeps it there.
    pub fn open(data_dir: &Path) -> std::io::Result<Self> {
        let file = data_dir.join("vapid.json");
        if file.exists() {
            let text = std::fs::read_to_string(&file)?;
            return serde_json::from_str(&text).map_err(std::io::Error::other);
        }
        std::fs::create_dir_all(data_dir)?;
        let key = new_key();
        let keys = Self {
            public_key: B64.encode(uncompressed(&key.public_key())),
            private_key: B64.encode(key.to_bytes()),
        };
        std::fs::write(&file, serde_json::to_string(&keys).map_err(std::io::Error::other)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
        }
        Ok(keys)
    }

    /// The Authorization header for a push service: a signed JWT for its origin.
    pub fn authorization(&self, endpoint: &str, subject: &str) -> Result<String, String> {
        use p256::ecdsa::{Signature, SigningKey, signature::Signer};
        let d = B64.decode(&self.private_key).map_err(|e| e.to_string())?;
        let key = SigningKey::from_slice(&d).map_err(|e| e.to_string())?;
        let aud = url::Url::parse(endpoint)
            .map_err(|e| e.to_string())?
            .origin()
            .ascii_serialization();
        let exp = crate::family::now_ms() / 1000 + 12 * 3600;
        let header = B64.encode(json!({ "typ": "JWT", "alg": "ES256" }).to_string());
        let claims = B64.encode(json!({ "aud": aud, "exp": exp, "sub": subject }).to_string());
        let sig: Signature = key.sign(format!("{header}.{claims}").as_bytes());
        Ok(format!(
            "vapid t={header}.{claims}.{}, k={}",
            B64.encode(sig.to_bytes()),
            self.public_key
        ))
    }
}

/// A browser's push subscription, as `PushSubscription.toJSON()` gives it.
#[derive(Debug, Clone)]
pub struct PushSub {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
}

/// RFC 8291 message encryption (aes128gcm, one record), so only the subscribed browser can read it.
pub fn encrypt_push(sub: &PushSub, plaintext: &[u8], salt: [u8; 16]) -> Result<Vec<u8>, String> {
    let ua_public = B64.decode(&sub.p256dh).map_err(|e| e.to_string())?;
    let auth_secret = B64.decode(&sub.auth).map_err(|e| e.to_string())?;
    let ua_key = PublicKey::from_sec1_bytes(&ua_public).map_err(|e| e.to_string())?;
    let server = new_key();
    let as_public = uncompressed(&server.public_key());
    let shared = p256::ecdh::diffie_hellman(server.to_nonzero_scalar(), ua_key.as_affine());
    let prk_key = hmac(&auth_secret, shared.raw_secret_bytes());
    let mut info = b"WebPush: info\0".to_vec();
    info.extend_from_slice(&ua_public);
    info.extend_from_slice(&as_public);
    info.push(1);
    let ikm = hmac(&prk_key, &info);
    let prk = hmac(&salt, &ikm);
    let cek = hmac(&prk, b"Content-Encoding: aes128gcm\0\x01");
    let nonce = hmac(&prk, b"Content-Encoding: nonce\0\x01");
    let cipher = Aes128Gcm::new_from_slice(&cek[..16]).map_err(|e| e.to_string())?;
    let mut record = plaintext.to_vec();
    // The last (and only) record's delimiter.
    record.push(2);
    let body = cipher
        .encrypt(Nonce::from_slice(&nonce[..12]), record.as_slice())
        .map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(21 + as_public.len() + body.len());
    out.extend_from_slice(&salt);
    out.extend_from_slice(&4096u32.to_be_bytes());
    out.push(as_public.len() as u8);
    out.extend_from_slice(&as_public);
    out.extend_from_slice(&body);
    Ok(out)
}

/// The VAPID keys, read or made on first use.
#[derive(Default)]
pub struct Push {
    vapid: Mutex<Option<Arc<VapidKeys>>>,
}

/// What a notification says. Every field goes out (null when empty), as the TS sends it.
#[derive(Debug, Clone, Default)]
pub struct PushMessage {
    pub title: String,
    pub body: Option<String>,
    /// A page in LootDen to open when the notification is tapped.
    pub link: Option<String>,
    /// Notifications with the same tag replace each other.
    pub tag: Option<String>,
}

fn subscriptions(c: &Connection, sql: &str, args: impl rusqlite::Params) -> rusqlite::Result<Vec<PushSub>> {
    let mut stmt = c.prepare(sql)?;
    stmt.query_map(args, |r| {
        Ok(PushSub {
            endpoint: r.get("endpoint")?,
            p256dh: r.get("p256dh")?,
            auth: r.get("auth")?,
        })
    })?
    .collect()
}

pub fn count(c: &Connection, user_id: i64) -> rusqlite::Result<i64> {
    c.query_row(
        "SELECT count(*) FROM push_subscriptions WHERE user_id = ?",
        [user_id],
        |r| r.get(0),
    )
}

/// Saves a subscription for this person (a device that subscribed before moves over).
pub fn subscribe(c: &Connection, user_id: i64, sub: Option<&Value>, user_agent: Option<&str>) -> Result<(), AppError> {
    let bad = || AppError::BadRequest("That isn't a push subscription".into());
    let sub = sub.ok_or_else(bad)?;
    let endpoint = sub["endpoint"].as_str().unwrap_or_default();
    let key = |k: &str| js_string(sub["keys"].get(k));
    let (p256dh, auth) = (key("p256dh"), key("auth"));
    if !endpoint.starts_with("https://") || p256dh.is_empty() || auth.is_empty() {
        return Err(bad());
    }
    // Buffer.from(…, "base64url") skips characters it doesn't know; the length is what counts.
    let cleaned: String = p256dh
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_+/".contains(*c))
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            c => c,
        })
        .collect();
    if B64.decode(cleaned.trim_end_matches('=')).map(|b| b.len()).unwrap_or(0) != 65 {
        return Err(bad());
    }
    c.execute(
        "INSERT INTO push_subscriptions (endpoint, user_id, p256dh, auth, user_agent, created_at) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT(endpoint) DO UPDATE SET user_id = excluded.user_id, p256dh = excluded.p256dh, auth = excluded.auth, user_agent = excluded.user_agent",
        params![endpoint, user_id, p256dh, auth, user_agent.map(|u| slice_utf16(u, 200)), now()],
    )?;
    Ok(())
}

impl AppState {
    pub fn vapid(&self) -> Result<Arc<VapidKeys>, AppError> {
        let mut v = self.push.vapid.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(k) = v.as_ref() {
            return Ok(k.clone());
        }
        let keys = Arc::new(VapidKeys::open(&self.data_dir).map_err(|e| AppError::Internal(e.into()))?);
        *v = Some(keys.clone());
        Ok(keys)
    }

    /// Sends to every device a person turned notifications on for. Never fails; answers how
    /// many devices took it.
    pub async fn push_to_user(&self, user_id: i64, msg: PushMessage) -> usize {
        let subs = self
            .with_db(move |c, _| {
                Ok(subscriptions(
                    c,
                    "SELECT * FROM push_subscriptions WHERE user_id = ?",
                    [user_id],
                )?)
            })
            .await
            .unwrap_or_default();
        self.push_all(subs, &msg).await
    }

    /// Sends to every admin's devices.
    pub async fn push_to_admins(&self, msg: PushMessage) {
        let subs = self
            .with_db(|c, _| {
                Ok(subscriptions(
                    c,
                    "SELECT s.* FROM push_subscriptions s JOIN users u ON u.id = s.user_id WHERE u.role = 'admin'",
                    [],
                )?)
            })
            .await
            .unwrap_or_default();
        self.push_all(subs, &msg).await;
    }

    async fn push_all(&self, subs: Vec<PushSub>, msg: &PushMessage) -> usize {
        let sends = subs.iter().map(|s| self.push_send(s, msg));
        futures_util::future::join_all(sends)
            .await
            .into_iter()
            .filter(|ok| *ok)
            .count()
    }

    async fn push_send(&self, sub: &PushSub, msg: &PushMessage) -> bool {
        let payload = json!({ "title": msg.title, "body": msg.body, "link": msg.link, "tag": msg.tag });
        let subject = if self.config.public_url.is_empty() {
            "mailto:admin@lootden.local".to_string()
        } else {
            self.config.public_url.clone()
        };
        let prepared = self.vapid().map_err(|e| format!("{e:?}")).and_then(|v| {
            let body = encrypt_push(sub, payload.to_string().as_bytes(), random())?;
            Ok((body, v.authorization(&sub.endpoint, &subject)?))
        });
        let (body, authorization) = match prepared {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(err = %e, "Push notification failed");
                return false;
            }
        };
        let req = Req::post(&sub.endpoint, body)
            .header("Content-Type", "application/octet-stream")
            .header("Content-Encoding", "aes128gcm")
            .header("TTL", "86400")
            .header("Urgency", "normal")
            .header("Authorization", authorization)
            .timeout(Duration::from_secs(15));
        match self.metadata.fetch.fetch(req).await {
            Ok(res) => {
                // Gone: the browser unsubscribed or the app was removed.
                if res.status == 404 || res.status == 410 {
                    let endpoint = sub.endpoint.clone();
                    let _ = self
                        .with_db(move |c, _| {
                            Ok(c.execute("DELETE FROM push_subscriptions WHERE endpoint = ?", [endpoint])?)
                        })
                        .await;
                } else if !res.ok() {
                    tracing::warn!(status = res.status, "Push notification refused");
                }
                res.ok()
            }
            Err(e) => {
                tracing::warn!(err = %e, "Push notification failed");
                false
            }
        }
    }

    /// The alert hook: admins hear about the alerts that are switched on.
    pub(crate) fn push_on_alert(&self, a: &Sent) {
        if !a.wanted {
            return;
        }
        let msg = PushMessage {
            title: a.title.clone(),
            body: a.body.clone(),
            link: a.link.clone(),
            tag: Some(a.kind.clone()),
        };
        let st = self.clone();
        tokio::spawn(async move { st.push_to_admins(msg).await });
    }

    /// Sends in the background (callers don't wait for push services).
    pub(crate) fn push_later(&self, user_id: i64, msg: PushMessage) {
        let st = self.clone();
        tokio::spawn(async move {
            st.push_to_user(user_id, msg).await;
        });
    }
}

// ---- Routes -------------------------------------------------------------------------------

async fn info(State(state): State<AppState>, Person(me): Person) -> Result<Json<Value>, AppError> {
    let key = state.vapid()?.public_key.clone();
    let devices = state.with_db(move |c, _| Ok(count(c, me.id)?)).await?;
    Ok(Json(json!({ "publicKey": key, "devices": devices })))
}

async fn subscribe_route(
    State(state): State<AppState>,
    Person(me): Person,
    headers: HeaderMap,
    Body(b): Body,
) -> Result<Json<Value>, AppError> {
    let ua = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let devices = state
        .with_db(move |c, _| {
            subscribe(c, me.id, b.get("subscription"), ua.as_deref())?;
            Ok(count(c, me.id)?)
        })
        .await?;
    Ok(Json(json!({ "devices": devices })))
}

async fn unsubscribe(
    State(state): State<AppState>,
    Person(me): Person,
    Body(b): Body,
) -> Result<Json<Value>, AppError> {
    let endpoint = js_string(b.get("endpoint"));
    let devices = state
        .with_db(move |c, _| {
            c.execute(
                "DELETE FROM push_subscriptions WHERE endpoint = ? AND user_id = ?",
                params![endpoint, me.id],
            )?;
            Ok(count(c, me.id)?)
        })
        .await?;
    Ok(Json(json!({ "devices": devices })))
}

async fn test(State(state): State<AppState>, Person(me): Person) -> Result<Json<Value>, AppError> {
    let msg = PushMessage {
        title: "LootDen notifications work".into(),
        body: Some("You'll hear about the things you turned on here.".into()),
        link: Some("/profile".into()),
        tag: Some("test".into()),
    };
    let sent = state.push_to_user(me.id, msg).await;
    if sent == 0 {
        return Err(AppError::BadRequest(
            "No device took the notification; turn notifications on again on this device".into(),
        ));
    }
    Ok(Json(json!({ "sent": sent })))
}

/// Web Push: the installed app (or a browser) turns notifications on for this person.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/push", get(info))
        .route("/api/push/subscribe", post(subscribe_route))
        .route("/api/push/unsubscribe", post(unsubscribe))
        .route("/api/push/test", post(test))
}
