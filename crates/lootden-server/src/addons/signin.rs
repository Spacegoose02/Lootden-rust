//! "Sign in with Steam" (Steam's OpenID 2.0) so people don't have to find their Steam ID. It only
//! proves which Steam account someone has; reading its games still takes a Web API key, theirs or
//! the server-wide one. The callback finds the LootDen person by a one-time state value rather
//! than their cookie, because the desktop app finishes the sign-in in the system browser.
//! Port of the TS `addons/steam-signin.ts`.

use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use fancy_regex::Regex;

use crate::metadata::http::{Fetch, Req, query};

const OPENID: &str = "https://steamcommunity.com/openid/login";
const NS: &str = "http://specs.openid.net/auth/2.0";
const SELECT: &str = "http://specs.openid.net/auth/2.0/identifier_select";
const LIFETIME_MS: u64 = 10 * 60_000;
pub const STEAM_CALLBACK: &str = "/api/addons/steam/signin/callback";

struct Pending {
    user_id: i64,
    return_to: String,
    expires: u64,
}

#[derive(Default)]
pub struct SteamSignIn(Mutex<HashMap<String, Pending>>);

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl SteamSignIn {
    /// Steam's sign-in page for this person. `base` is the server's public address.
    pub fn start(&self, user_id: i64, base: &str, at: u64) -> String {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, v| v.expires > at);
        let state = URL_SAFE_NO_PAD.encode(crate::auth::random_bytes::<24>());
        let return_to = format!("{base}{STEAM_CALLBACK}?state={state}");
        map.insert(
            state,
            Pending {
                user_id,
                return_to: return_to.clone(),
                expires: at + LIFETIME_MS,
            },
        );
        let pairs = [
            ("openid.ns", NS),
            ("openid.mode", "checkid_setup"),
            ("openid.return_to", return_to.as_str()),
            ("openid.realm", base),
            ("openid.identity", SELECT),
            ("openid.claimed_id", SELECT),
        ];
        format!("{OPENID}?{}", query(&pairs))
    }

    /// Checks what Steam sent back, with Steam itself (check_authentication), and answers whose
    /// LootDen account it was for and their 17-digit Steam ID.
    pub async fn finish(&self, q: &BTreeMap<String, String>, f: &dyn Fetch, at: u64) -> Result<(i64, String), String> {
        static CLAIMED: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^https://steamcommunity\.com/openid/id/(\d{17})$").expect("valid regex"));
        static VALID: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(^|\n)is_valid:true(\n|$)").expect("valid regex"));
        let get = |k: &str| q.get(k).map(String::as_str);
        let state = get("state").unwrap_or("");
        let entry = self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(state);
        let Some(entry) = entry.filter(|e| e.expires > at) else {
            return Err("This Steam sign-in expired or was already used; start it again from your profile".into());
        };
        if get("openid.mode") != Some("id_res") {
            return Err("Steam sign-in was cancelled".into());
        }
        if get("openid.op_endpoint") != Some(OPENID) {
            return Err("That answer didn't come from Steam".into());
        }
        // An answer meant for another site (or another sign-in) can't be replayed here.
        if get("openid.return_to") != Some(entry.return_to.as_str()) {
            return Err("That Steam answer was for a different sign-in".into());
        }
        let claimed = get("openid.claimed_id").unwrap_or("");
        let steam_id = match CLAIMED.captures(claimed) {
            Ok(Some(c)) if get("openid.identity") == Some(claimed) => c[1].to_string(),
            _ => return Err("Steam didn't say which account signed in".into()),
        };
        let mut pairs: Vec<(&str, &str)> = q
            .iter()
            .filter(|(k, _)| k.starts_with("openid.") && k.as_str() != "openid.mode")
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        pairs.push(("openid.mode", "check_authentication"));
        let req = Req::post(OPENID, query(&pairs))
            .header("content-type", "application/x-www-form-urlencoded")
            .timeout(Duration::from_secs(15));
        let valid = match f.fetch(req).await {
            Ok(res) => res.ok() && VALID.is_match(&String::from_utf8_lossy(&res.body)).unwrap_or(false),
            Err(_) => false,
        };
        if !valid {
            return Err("Steam couldn't confirm the sign-in; try again".into());
        }
        Ok((entry.user_id, steam_id))
    }
}
