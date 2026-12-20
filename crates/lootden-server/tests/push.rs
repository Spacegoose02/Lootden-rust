//! Push notifications: ported from the TS server's test/push.test.ts.

mod family_support;

use std::sync::{Arc, Mutex};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use family_support::{Fake, make_app};
use hmac::{Hmac, Mac};
use lootden_server::alerts::AlertMeta;
use lootden_server::metadata::http::Resp;
use lootden_shared::Role;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use serde_json::{Value, json};
use sha2::Sha256;

fn hmac(k: &[u8], d: &[u8]) -> Vec<u8> {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(k).unwrap();
    m.update(d);
    m.finalize().into_bytes().to_vec()
}

/// What the browser does with an aes128gcm push message (RFC 8291), to check the server's side.
fn decrypt(body: &[u8], ua: &SecretKey, auth: &[u8]) -> Value {
    let salt = &body[..16];
    let idlen = body[20] as usize;
    let as_public = &body[21..21 + idlen];
    let data = &body[21 + idlen..];
    let as_key = PublicKey::from_sec1_bytes(as_public).unwrap();
    let shared = p256::ecdh::diffie_hellman(ua.to_nonzero_scalar(), as_key.as_affine());
    let ua_public = ua.public_key().to_encoded_point(false).as_bytes().to_vec();
    let mut info = b"WebPush: info\0".to_vec();
    info.extend_from_slice(&ua_public);
    info.extend_from_slice(as_public);
    info.push(1);
    let ikm = hmac(&hmac(auth, shared.raw_secret_bytes()), &info);
    let prk = hmac(salt, &ikm);
    let cek = hmac(&prk, b"Content-Encoding: aes128gcm\0\x01");
    let nonce = hmac(&prk, b"Content-Encoding: nonce\0\x01");
    let plain = Aes128Gcm::new_from_slice(&cek[..16])
        .unwrap()
        .decrypt(Nonce::from_slice(&nonce[..12]), data)
        .unwrap();
    assert_eq!(*plain.last().unwrap(), 2, "last record delimiter");
    serde_json::from_slice(&plain[..plain.len() - 1]).unwrap()
}

type Sent = Arc<Mutex<Vec<(String, Vec<(String, String)>, Vec<u8>)>>>;

#[tokio::test]
async fn encrypts_for_the_browser_signs_with_vapid_and_forgets_gone_devices() {
    let sent: Sent = Arc::default();
    let status = Arc::new(Mutex::new(201u16));
    let (rec, st) = (sent.clone(), status.clone());
    let fake = Fake::new(move |_, req| {
        rec.lock().unwrap().push((
            req.url.clone(),
            req.headers.clone(),
            req.body.clone().unwrap_or_default(),
        ));
        Some(Resp {
            status: *st.lock().unwrap(),
            headers: vec![],
            body: vec![],
        })
    });
    let t = make_app(Some(fake)).await;
    let dad = t.person("dad", Role::Admin, false).await;

    let ua = SecretKey::from_slice(&[7u8; 32]).unwrap();
    let auth = [9u8; 16];
    let subscription = json!({ "endpoint": "https://push.example/send/abc", "keys": {
        "p256dh": B64.encode(ua.public_key().to_encoded_point(false).as_bytes()), "auth": B64.encode(auth),
    } });
    let info = t.get("/api/push", &dad.h()).await.json();
    let public_key = info["publicKey"].as_str().unwrap().to_string();
    assert_eq!(B64.decode(&public_key).unwrap().len(), 65);
    let bad = t
        .post(
            "/api/push/subscribe",
            &dad.h(),
            json!({ "subscription": { "endpoint": "http://x" } }),
        )
        .await;
    assert_eq!(bad.code(), 400);
    let ok = t
        .post("/api/push/subscribe", &dad.h(), json!({ "subscription": subscription }))
        .await;
    assert_eq!(ok.json()["devices"], 1, "{}", ok.text);

    let test = t.post_empty("/api/push/test", &dad.h()).await;
    assert_eq!(test.code(), 200, "{}", test.text);
    let (url, headers, body) = sent.lock().unwrap().last().unwrap().clone();
    let header = |k: &str| headers.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap();
    assert_eq!(url, "https://push.example/send/abc");
    assert_eq!(header("Content-Encoding"), "aes128gcm");
    assert_eq!(decrypt(&body, &ua, &auth)["title"], "LootDen notifications work");

    // VAPID: a JWT for the push service's origin, signed with the key the browser subscribed with.
    let authz = header("Authorization");
    let rest = authz.strip_prefix("vapid t=").unwrap();
    let (jwt, k) = rest.split_once(", k=").unwrap();
    assert_eq!(k, public_key);
    let parts: Vec<&str> = jwt.split('.').collect();
    let claims: Value = serde_json::from_slice(&B64.decode(parts[1]).unwrap()).unwrap();
    assert_eq!(claims["aud"], "https://push.example");
    use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};
    let key = VerifyingKey::from_sec1_bytes(&B64.decode(k).unwrap()).unwrap();
    let sig = Signature::from_slice(&B64.decode(parts[2]).unwrap()).unwrap();
    key.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig)
        .expect("signed with the VAPID key");

    // Admin alerts go out as pushes too.
    t.state
        .notify("test", "Hello from the bell", None, None, AlertMeta::default())
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let body = sent.lock().unwrap().last().unwrap().2.clone();
    assert_eq!(decrypt(&body, &ua, &auth)["title"], "Hello from the bell");

    // The browser unsubscribed: the push service says 410 and the device is dropped.
    *status.lock().unwrap() = 410;
    t.post_empty("/api/push/test", &dad.h()).await;
    assert_eq!(t.get("/api/push", &dad.h()).await.json()["devices"], 0);
}

#[tokio::test]
async fn tells_a_kid_when_their_request_is_answered() {
    let sent: Sent = Arc::default();
    let rec = sent.clone();
    let fake = Fake::new(move |_, req| {
        rec.lock().unwrap().push((
            req.url.clone(),
            req.headers.clone(),
            req.body.clone().unwrap_or_default(),
        ));
        Some(Resp {
            status: 201,
            headers: vec![],
            body: vec![],
        })
    });
    let t = make_app(Some(fake)).await;
    let mom = t.person("mom", Role::Admin, false).await;
    let kit = t.person("kit", Role::User, true).await;
    let ua = SecretKey::from_slice(&[5u8; 32]).unwrap();
    let auth = [3u8; 16];
    let sub = json!({ "endpoint": "https://push.example/kit", "keys": {
        "p256dh": B64.encode(ua.public_key().to_encoded_point(false).as_bytes()), "auth": B64.encode(auth),
    } });
    t.post("/api/push/subscribe", &kit.h(), json!({ "subscription": sub }))
        .await;
    let ask = t.post("/api/requests", &kit.h(), json!({ "title": "Celeste" })).await;
    let id = ask.json()["id"].as_i64().unwrap();
    t.post(
        &format!("/api/requests/{id}/decline"),
        &mom.h(),
        json!({ "reason": "Not yet" }),
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let to_kit: Vec<Value> = sent
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.0 == "https://push.example/kit")
        .map(|s| decrypt(&s.2, &ua, &auth))
        .collect();
    let last = to_kit.last().expect("pushed to the kid");
    assert_eq!(last["title"], "Not this time: Celeste");
    assert_eq!(last["body"], "Not yet");
    assert_eq!(last["tag"], format!("request-{id}"));
}
