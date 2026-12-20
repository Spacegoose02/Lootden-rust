//! Passkeys in the browser: port of packages/web/src/passkeys.ts. The server's JSON options
//! become WebAuthn's buffers, and the answer goes back as base64url JSON. Web only: the native
//! desktop renderer has no WebAuthn, so there [`passkeys_work`] is false.

/// Passkeys need a secure page (https, or localhost) and a browser that has them.
#[cfg(feature = "web")]
pub fn passkeys_work() -> bool {
    use js_sys::Reflect;
    let Some(w) = web_sys::window() else { return false };
    let secure = Reflect::get(&w, &"isSecureContext".into())
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    secure && Reflect::has(&w, &"PublicKeyCredential".into()).unwrap_or(false)
}

#[cfg(not(feature = "web"))]
pub fn passkeys_work() -> bool {
    false
}

// base64url without padding (and reading standard base64 too), for WebAuthn's buffers.
#[cfg_attr(not(feature = "web"), allow(dead_code))]
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

#[cfg_attr(not(feature = "web"), allow(dead_code))]
pub(crate) fn encode(b: &[u8]) -> String {
    let mut out = String::new();
    for chunk in b.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, x)| acc | (u32::from(*x) << (16 - 8 * i)));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

#[cfg_attr(not(feature = "web"), allow(dead_code))]
pub(crate) fn decode(s: &str) -> Vec<u8> {
    let vals: Vec<u32> = s
        .bytes()
        .filter_map(|c| match c {
            b'+' => Some(62),
            b'/' => Some(63),
            _ => ALPHABET.iter().position(|a| *a == c).map(|p| p as u32),
        })
        .collect();
    let mut out = Vec::new();
    for chunk in vals.chunks(4) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, v)| acc | (v << (18 - 6 * i)));
        for i in 0..chunk.len().saturating_sub(1) {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    out
}

#[cfg(feature = "web")]
mod web {
    use super::{decode, encode};
    use js_sys::{Array, Object, Reflect, Uint8Array};
    use serde_json::Value;
    use wasm_bindgen::JsValue;

    fn from_b64(s: &str) -> JsValue {
        let bytes = decode(s);
        Uint8Array::from(bytes.as_slice()).buffer().into()
    }

    fn to_b64(v: &JsValue) -> Value {
        if v.is_null() || v.is_undefined() {
            return Value::Null;
        }
        Value::String(encode(&Uint8Array::new(v).to_vec()))
    }

    fn err(e: JsValue) -> String {
        // A cancelled prompt is a NotAllowedError, as Login.tsx words it.
        let name = Reflect::get(&e, &"name".into()).ok().and_then(|n| n.as_string());
        if name.as_deref() == Some("NotAllowedError") {
            return "The passkey sign-in was cancelled".into();
        }
        Reflect::get(&e, &"message".into())
            .ok()
            .and_then(|m| m.as_string())
            .unwrap_or_else(|| "Passkeys don't work in this browser".into())
    }

    fn set(o: &JsValue, k: &str, v: &JsValue) -> Result<(), String> {
        Reflect::set(o, &k.into(), v).map(|_| ()).map_err(err)
    }

    fn get(o: &JsValue, k: &str) -> JsValue {
        Reflect::get(o, &k.into()).unwrap_or(JsValue::UNDEFINED)
    }

    /// `navigator.credentials.create({ publicKey })` with the server's registration options;
    /// answers the new credential as the server's JSON (passkeys.ts `createPasskey`).
    pub async fn create_passkey(options: &Value) -> Result<Value, String> {
        let public_key = js_sys::JSON::parse(&options.to_string()).map_err(err)?;
        set(
            &public_key,
            "challenge",
            &from_b64(options["challenge"].as_str().unwrap_or("")),
        )?;
        let user = get(&public_key, "user");
        set(&user, "id", &from_b64(options["user"]["id"].as_str().unwrap_or("")))?;
        let exclude = Array::new();
        for c in options["excludeCredentials"].as_array().into_iter().flatten() {
            let d = Object::new();
            set(&d, "type", &"public-key".into())?;
            set(&d, "id", &from_b64(c["id"].as_str().unwrap_or("")))?;
            exclude.push(&d);
        }
        set(&public_key, "excludeCredentials", &exclude)?;
        let request = Object::new();
        set(&request, "publicKey", &public_key)?;
        let window = web_sys::window().ok_or("No browser window")?;
        let credentials = get(&get(&window, "navigator"), "credentials");
        let call = js_sys::Function::from(get(&credentials, "create"));
        let promise = call.call1(&credentials, &request).map_err(err)?;
        let cred = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::from(promise))
            .await
            .map_err(err)?;
        if cred.is_null() {
            return Err("No passkey was made".into());
        }
        let r = get(&cred, "response");
        Ok(serde_json::json!({
            "id": get(&cred, "id").as_string().unwrap_or_default(),
            "response": {
                "clientDataJSON": to_b64(&get(&r, "clientDataJSON")),
                "attestationObject": to_b64(&get(&r, "attestationObject")),
            }
        }))
    }

    /// `navigator.credentials.get({ publicKey })` with the server's options; answers the
    /// credential as the server's JSON.
    pub async fn get_passkey(options: &Value) -> Result<Value, String> {
        let public_key = js_sys::JSON::parse(&options.to_string()).map_err(err)?;
        set(
            &public_key,
            "challenge",
            &from_b64(options["challenge"].as_str().unwrap_or("")),
        )?;
        let allow = Array::new();
        for c in options["allowCredentials"].as_array().into_iter().flatten() {
            let d = Object::new();
            set(&d, "type", &"public-key".into())?;
            set(&d, "id", &from_b64(c["id"].as_str().unwrap_or("")))?;
            allow.push(&d);
        }
        set(&public_key, "allowCredentials", &allow)?;
        let request = Object::new();
        set(&request, "publicKey", &public_key)?;

        let window = web_sys::window().ok_or("No browser window")?;
        let credentials = get(&get(&window, "navigator"), "credentials");
        let call = js_sys::Function::from(get(&credentials, "get"));
        let promise = call.call1(&credentials, &request).map_err(err)?;
        let cred = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::from(promise))
            .await
            .map_err(err)?;
        if cred.is_null() {
            return Err("No passkey was picked".into());
        }
        let r = get(&cred, "response");
        Ok(serde_json::json!({
            "id": get(&cred, "id").as_string().unwrap_or_default(),
            "response": {
                "clientDataJSON": to_b64(&get(&r, "clientDataJSON")),
                "authenticatorData": to_b64(&get(&r, "authenticatorData")),
                "signature": to_b64(&get(&r, "signature")),
                "userHandle": to_b64(&get(&r, "userHandle")),
            }
        }))
    }
}

#[cfg(feature = "web")]
pub use web::{create_passkey, get_passkey};

#[cfg(not(feature = "web"))]
pub async fn create_passkey(_options: &serde_json::Value) -> Result<serde_json::Value, String> {
    Err("Passkeys work in the browser".into())
}

#[cfg(not(feature = "web"))]
pub async fn get_passkey(_options: &serde_json::Value) -> Result<serde_json::Value, String> {
    Err("Passkeys work in the browser".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64url_round_trip() {
        for b in [&b""[..], b"a", b"ab", b"abc", b"\xff\xfe\x00soft-key-1"] {
            assert_eq!(super::decode(&super::encode(b)), b);
        }
        assert_eq!(super::encode(b"soft-key-1"), "c29mdC1rZXktMQ");
    }
}
