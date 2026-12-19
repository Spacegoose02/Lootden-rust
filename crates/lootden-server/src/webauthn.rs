//! Just enough WebAuthn for passkeys: port of packages/server/src/auth/webauthn.ts. "none"
//! attestation on sign-up (the household trusts its own devices), and ES256, RS256 or EdDSA
//! signatures on sign-in. Keys are stored as SPKI DER (base64url) in `passkeys.public_key`,
//! as the TS server stores them, so passkeys added on either server work on the other.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

// ---- CBOR (the subset authenticators send) -------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Cbor {
    Int(i128),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Cbor>),
    Map(Vec<(Cbor, Cbor)>),
    Bool(bool),
    Null,
    Undefined,
}

impl Cbor {
    /// A map's value for an integer key (COSE keys) or a text key (attestation objects).
    pub fn get_int(&self, key: i128) -> Option<&Cbor> {
        self.find(|k| *k == Cbor::Int(key))
    }

    pub fn get_text(&self, key: &str) -> Option<&Cbor> {
        self.find(|k| matches!(k, Cbor::Text(t) if t == key))
    }

    fn find(&self, pick: impl Fn(&Cbor) -> bool) -> Option<&Cbor> {
        match self {
            Cbor::Map(m) => m.iter().find(|(k, _)| pick(k)).map(|(_, v)| v),
            _ => None,
        }
    }

    fn bytes(&self) -> Option<&[u8]> {
        match self {
            Cbor::Bytes(b) => Some(b),
            _ => None,
        }
    }
}

/// Decodes one CBOR item; answers it and how many bytes it took.
pub fn decode_cbor(buf: &[u8]) -> Result<(Cbor, usize), String> {
    let mut p = 0usize;
    let v = item(buf, &mut p, 0)?;
    Ok((v, p))
}

fn take<'a>(buf: &'a [u8], p: &mut usize, n: usize) -> Result<&'a [u8], String> {
    let end = p.checked_add(n).filter(|e| *e <= buf.len()).ok_or("CBOR ends early")?;
    let s = &buf[*p..end];
    *p = end;
    Ok(s)
}

fn arg(buf: &[u8], p: &mut usize, info: u8) -> Result<u64, String> {
    Ok(match info {
        0..=23 => u64::from(info),
        24 => u64::from(take(buf, p, 1)?[0]),
        25 => u64::from(u16::from_be_bytes(take(buf, p, 2)?.try_into().unwrap())),
        26 => u64::from(u32::from_be_bytes(take(buf, p, 4)?.try_into().unwrap())),
        27 => u64::from_be_bytes(take(buf, p, 8)?.try_into().unwrap()),
        _ => return Err("Unsupported CBOR length".into()),
    })
}

fn item(buf: &[u8], p: &mut usize, depth: u32) -> Result<Cbor, String> {
    if depth > 32 {
        return Err("CBOR nests too deep".into());
    }
    let first = take(buf, p, 1)?[0];
    let (major, info) = (first >> 5, first & 31);
    Ok(match major {
        0 => Cbor::Int(i128::from(arg(buf, p, info)?)),
        1 => Cbor::Int(-1 - i128::from(arg(buf, p, info)?)),
        2 => {
            let n = arg(buf, p, info)? as usize;
            Cbor::Bytes(take(buf, p, n)?.to_vec())
        }
        3 => {
            let n = arg(buf, p, info)? as usize;
            Cbor::Text(String::from_utf8_lossy(take(buf, p, n)?).into_owned())
        }
        4 => {
            let n = arg(buf, p, info)?;
            let mut out = Vec::new();
            for _ in 0..n {
                out.push(item(buf, p, depth + 1)?);
            }
            Cbor::Array(out)
        }
        5 => {
            let n = arg(buf, p, info)?;
            let mut out = Vec::new();
            for _ in 0..n {
                let k = item(buf, p, depth + 1)?;
                out.push((k, item(buf, p, depth + 1)?));
            }
            Cbor::Map(out)
        }
        7 => match info {
            20 => Cbor::Bool(false),
            21 => Cbor::Bool(true),
            22 => Cbor::Null,
            23 => Cbor::Undefined,
            _ => return Err("Unsupported CBOR value".into()),
        },
        _ => return Err("Unsupported CBOR type".into()),
    })
}

// ---- Authenticator data ------------------------------------------------------------

pub struct AuthData {
    pub rp_id_hash: [u8; 32],
    pub user_present: bool,
    pub user_verified: bool,
    pub sign_count: u32,
    pub credential_id: Option<Vec<u8>>,
    pub public_key: Option<Cbor>,
}

pub fn parse_auth_data(data: &[u8]) -> Result<AuthData, String> {
    if data.len() < 37 {
        return Err("Authenticator data is too short".into());
    }
    let flags = data[32];
    let mut out = AuthData {
        rp_id_hash: data[..32].try_into().unwrap(),
        user_present: flags & 1 != 0,
        user_verified: flags & 4 != 0,
        sign_count: u32::from_be_bytes(data[33..37].try_into().unwrap()),
        credential_id: None,
        public_key: None,
    };
    if flags & 0x40 != 0 {
        if data.len() < 55 {
            return Err("Authenticator data is too short".into());
        }
        let len = usize::from(u16::from_be_bytes([data[53], data[54]]));
        let id = data.get(55..55 + len).ok_or("Authenticator data is too short")?;
        out.credential_id = Some(id.to_vec());
        let (key, _) = decode_cbor(&data[55 + len..])?;
        if !matches!(key, Cbor::Map(_)) {
            return Err("Bad credential key".into());
        }
        out.public_key = Some(key);
    }
    Ok(out)
}

/// A COSE key as SPKI DER, and its algorithm (-7 ES256, -257 RS256, -8 EdDSA).
pub fn cose_to_spki(cose: &Cbor) -> Result<(Vec<u8>, i64), String> {
    use p256::pkcs8::EncodePublicKey;
    let unsupported = || "This passkey uses a key type LootDen doesn't support".to_string();
    let alg = match cose.get_int(3) {
        Some(Cbor::Int(a)) => *a as i64,
        _ => 0,
    };
    let b = |k: i128| cose.get_int(k).and_then(Cbor::bytes).ok_or_else(unsupported);
    let der = match (cose.get_int(1), cose.get_int(-1)) {
        // EC2 on P-256.
        (Some(Cbor::Int(2)), Some(Cbor::Int(1))) => {
            let (x, y) = (b(-2)?, b(-3)?);
            if x.len() != 32 || y.len() != 32 {
                return Err(unsupported());
            }
            let point = p256::EncodedPoint::from_affine_coordinates(x.into(), y.into(), false);
            let key = p256::PublicKey::from_sec1_bytes(point.as_bytes()).map_err(|_| unsupported())?;
            key.to_public_key_der().map_err(|e| e.to_string())?.into_vec()
        }
        // RSA.
        (Some(Cbor::Int(3)), _) => {
            let n = rsa::BigUint::from_bytes_be(b(-1)?);
            let e = rsa::BigUint::from_bytes_be(b(-2)?);
            let key = rsa::RsaPublicKey::new(n, e).map_err(|_| unsupported())?;
            key.to_public_key_der().map_err(|e| e.to_string())?.into_vec()
        }
        // OKP Ed25519.
        (Some(Cbor::Int(1)), Some(Cbor::Int(6))) => {
            let x: [u8; 32] = b(-2)?.try_into().map_err(|_| unsupported())?;
            let key = ed25519_dalek::VerifyingKey::from_bytes(&x).map_err(|_| unsupported())?;
            key.to_public_key_der().map_err(|e| e.to_string())?.into_vec()
        }
        _ => return Err(unsupported()),
    };
    Ok((der, alg))
}

/// Checks `sig` over `msg` with a stored SPKI key: ECDSA P-256 or RSA PKCS#1 v1.5 with
/// SHA-256 (as Node's `verify("sha256", ...)`), or Ed25519 for alg -8.
pub fn verify_signature(spki: &[u8], alg: i64, msg: &[u8], sig: &[u8]) -> bool {
    use p256::pkcs8::DecodePublicKey;
    if alg == -8 {
        let (Ok(key), Ok(sig)) = (
            ed25519_dalek::VerifyingKey::from_public_key_der(spki),
            ed25519_dalek::Signature::from_slice(sig),
        ) else {
            return false;
        };
        return key.verify_strict(msg, &sig).is_ok();
    }
    if let Ok(key) = p256::ecdsa::VerifyingKey::from_public_key_der(spki) {
        use p256::ecdsa::signature::Verifier;
        return p256::ecdsa::Signature::from_der(sig).is_ok_and(|s| key.verify(msg, &s).is_ok());
    }
    if let Ok(key) = rsa::RsaPublicKey::from_public_key_der(spki) {
        use rsa::signature::Verifier;
        let key = rsa::pkcs1v15::VerifyingKey::<Sha256>::new(key);
        return rsa::pkcs1v15::Signature::try_from(sig).is_ok_and(|s| key.verify(msg, &s).is_ok());
    }
    false
}

// ---- Ceremonies ------------------------------------------------------------------------

pub fn new_challenge() -> String {
    URL_SAFE_NO_PAD.encode(crate::auth::random_bytes::<32>())
}

fn b64(s: &str) -> Result<Vec<u8>, String> {
    URL_SAFE_NO_PAD
        .decode(s.trim_end_matches('='))
        .map_err(|_| "Bad passkey data".to_string())
}

/// The challenge inside base64url client data, if it parses.
pub fn client_challenge(client_data_json: &str) -> String {
    b64(client_data_json)
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("challenge").and_then(|c| c.as_str()).map(String::from))
        .unwrap_or_default()
}

/// The host name of an origin URL ("http://localhost:5173" -> "localhost").
fn origin_host(origin: &str) -> String {
    let rest = origin.split_once("://").map(|(_, r)| r).unwrap_or("");
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
    if let Some(v6) = authority.strip_prefix('[') {
        return v6.split(']').next().unwrap_or("").to_lowercase();
    }
    authority.split(':').next().unwrap_or("").to_lowercase()
}

fn check_client_data(json: &str, kind: &str, challenge: &str, rp_id: &str) -> Result<(), String> {
    let c: serde_json::Value = b64(json)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or("Bad client data")?;
    if c.get("type").and_then(|t| t.as_str()) != Some(kind) {
        return Err("Wrong kind of passkey request".into());
    }
    if c.get("challenge").and_then(|t| t.as_str()) != Some(challenge) {
        return Err("The passkey request expired; try again".into());
    }
    let origin = c.get("origin").and_then(|o| o.as_str()).unwrap_or("");
    // The page's origin must be on the site's host name (any port, so a reverse proxy in front
    // doesn't matter).
    if origin_host(origin) != rp_id {
        return Err("The passkey was made for a different address".into());
    }
    Ok(())
}

/// A new passkey, ready to store.
pub struct NewKey {
    pub id: String,
    /// SPKI DER, base64url.
    pub public_key: String,
    pub alg: i64,
    pub sign_count: u32,
}

/// Checks a `navigator.credentials.create()` answer.
pub fn verify_registration(r: &serde_json::Value, challenge: &str, rp_id: &str) -> Result<NewKey, String> {
    let s = |v: Option<&serde_json::Value>| v.and_then(|x| x.as_str()).unwrap_or("").to_string();
    let id = s(r.get("id"));
    let resp = r.get("response");
    check_client_data(
        &s(resp.and_then(|x| x.get("clientDataJSON"))),
        "webauthn.create",
        challenge,
        rp_id,
    )?;
    let (att, _) = decode_cbor(&b64(&s(resp.and_then(|x| x.get("attestationObject"))))?)?;
    let auth_data = att
        .get_text("authData")
        .and_then(Cbor::bytes)
        .ok_or("Bad attestation")?;
    let auth = parse_auth_data(auth_data)?;
    if auth.rp_id_hash[..] != Sha256::digest(rp_id.as_bytes())[..] {
        return Err("The passkey was made for a different site".into());
    }
    if !auth.user_present {
        return Err("The passkey wasn't confirmed".into());
    }
    let (Some(cred), Some(key)) = (auth.credential_id, auth.public_key) else {
        return Err("The passkey sent no key".into());
    };
    let (der, alg) = cose_to_spki(&key)?;
    if URL_SAFE_NO_PAD.encode(&cred) != id {
        return Err("Passkey id mismatch".into());
    }
    Ok(NewKey {
        id,
        public_key: URL_SAFE_NO_PAD.encode(der),
        alg,
        sign_count: auth.sign_count,
    })
}

/// Checks a sign-in with a stored passkey; answers the new signature counter.
pub fn verify_assertion(
    r: &serde_json::Value,
    challenge: &str,
    rp_id: &str,
    public_key: &str,
    alg: i64,
    stored_count: u32,
) -> Result<u32, String> {
    let s = |k: &str| {
        r.get("response")
            .and_then(|x| x.get(k))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    };
    let client_data = s("clientDataJSON");
    check_client_data(&client_data, "webauthn.get", challenge, rp_id)?;
    let auth_bytes = b64(&s("authenticatorData"))?;
    let auth = parse_auth_data(&auth_bytes)?;
    if auth.rp_id_hash[..] != Sha256::digest(rp_id.as_bytes())[..] {
        return Err("The passkey was made for a different site".into());
    }
    if !auth.user_present {
        return Err("The passkey wasn't confirmed".into());
    }
    let mut signed = auth_bytes.clone();
    signed.extend_from_slice(&Sha256::digest(b64(&client_data)?));
    let key = b64(public_key)?;
    if !verify_signature(&key, alg, &signed, &b64(&s("signature"))?) {
        return Err("The passkey's signature didn't check out".into());
    }
    // Counters only ever go up; synced passkeys always send 0.
    if auth.sign_count != 0 && auth.sign_count <= stored_count {
        return Err("This passkey looks cloned; remove it and add it again".into());
    }
    Ok(auth.sign_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_cbor_maps_and_negative_keys() {
        // {"a": -7}
        let (v, n) = decode_cbor(&[0xa1, 0x61, b'a', 0x26]).unwrap();
        assert_eq!(n, 4);
        assert_eq!(v.get_text("a"), Some(&Cbor::Int(-7)));
        assert!(
            decode_cbor(&[0x5a, 0xff, 0xff, 0xff, 0xff]).is_err(),
            "a length past the end"
        );
    }

    #[test]
    fn origin_hosts() {
        assert_eq!(origin_host("http://localhost:5173"), "localhost");
        assert_eq!(origin_host("https://Games.Example.com/x"), "games.example.com");
        assert_eq!(origin_host("https://[::1]:8080"), "::1");
        assert_eq!(origin_host("nonsense"), "");
    }

    /// Keys, SPKI exports and signatures made by Node (tests/fixtures/passkey-keys.json, the
    /// same crypto calls webauthn.ts uses): Rust reads Node's stored keys, writes the same SPKI
    /// from the COSE coordinates, and verifies Node's signatures.
    #[test]
    fn matches_node_keys_and_signatures() {
        let v: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/passkey-keys.json")).unwrap();
        let msg = b"lootden passkey test";
        let get = |k: &str, f: &str| b64(v[k][f].as_str().unwrap()).unwrap();
        let jwk = |k: &str, f: &str| Cbor::Bytes(b64(v[k]["jwk"][f].as_str().unwrap()).unwrap());
        let cases = [
            (
                "ec",
                -7,
                Cbor::Map(vec![
                    (Cbor::Int(1), Cbor::Int(2)),
                    (Cbor::Int(3), Cbor::Int(-7)),
                    (Cbor::Int(-1), Cbor::Int(1)),
                    (Cbor::Int(-2), jwk("ec", "x")),
                    (Cbor::Int(-3), jwk("ec", "y")),
                ]),
            ),
            (
                "rsa",
                -257,
                Cbor::Map(vec![
                    (Cbor::Int(1), Cbor::Int(3)),
                    (Cbor::Int(3), Cbor::Int(-257)),
                    (Cbor::Int(-1), jwk("rsa", "n")),
                    (Cbor::Int(-2), jwk("rsa", "e")),
                ]),
            ),
            (
                "ed",
                -8,
                Cbor::Map(vec![
                    (Cbor::Int(1), Cbor::Int(1)),
                    (Cbor::Int(3), Cbor::Int(-8)),
                    (Cbor::Int(-1), Cbor::Int(6)),
                    (Cbor::Int(-2), jwk("ed", "x")),
                ]),
            ),
        ];
        for (k, alg, cose) in cases {
            let spki = get(k, "spki");
            let (der, got_alg) = cose_to_spki(&cose).unwrap();
            assert_eq!(der, spki, "{k}: same SPKI bytes as Node's export");
            assert_eq!(got_alg, alg);
            assert!(verify_signature(&spki, alg, msg, &get(k, "sig")), "{k}");
            assert!(!verify_signature(&spki, alg, b"something else", &get(k, "sig")), "{k}");
        }
    }
}
