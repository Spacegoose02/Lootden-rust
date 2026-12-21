//! Single sign-on for the desktop app (the TS app's `startSignIn` / `lootden://auth`): Google
//! and other providers refuse to sign in inside an app window, so the provider's page opens in
//! the system browser with a one-time nonce; the server sends the browser back to
//! `lootden://auth?code=...`, and the app trades the code (with its nonce) for a session, then
//! that session for a personal API token, which is what the desktop app signs in with.

use std::sync::Mutex;

static NONCE: Mutex<Option<String>> = Mutex::new(None);

fn server() -> String {
    crate::SERVER.get().cloned().unwrap_or_default()
}

/// Opens the provider's sign-in page in the system browser.
pub fn start() {
    let mut bytes = [0u8; 32];
    if getrandom::fill(&mut bytes).is_err() {
        return;
    }
    let nonce: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    *NONCE.lock().unwrap_or_else(|e| e.into_inner()) = Some(nonce.clone());
    let url = format!("{}/api/auth/oidc/login?returnTo=%2F&app={nonce}", server());
    crate::open_in_browser(&url);
}

/// Finishes a sign-in the browser handed back: keeps the new token and starts the app again
/// signed in.
pub async fn finish(code: &str) -> Result<(), String> {
    let nonce = NONCE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .ok_or("This sign-in wasn't started in this copy of the app")?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let res = http
        .get(format!("{}/api/auth/oidc/app", server()))
        .query(&[("code", code), ("app", nonce.as_str())])
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let session_cookie = res
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|c| c.split(';').next())
        .find(|kv| kv.contains('=') && !kv.ends_with('='))
        .map(String::from)
        .ok_or("The server didn't finish the sign-in (it may have expired); try again")?;
    let device = lootden_client::engine::hostname();
    let token: serde_json::Value = http
        .post(format!("{}/api/me/tokens", server()))
        .header("cookie", session_cookie.clone())
        .json(&serde_json::json!({ "name": format!("LootDen app ({device})") }))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let token = token["token"]
        .as_str()
        .ok_or("The server didn't give the app a token")?;
    // The browser-style session was only the way to the token: end it.
    let _ = http
        .post(format!("{}/api/auth/logout", server()))
        .header("cookie", session_cookie)
        .json(&serde_json::json!({}))
        .send()
        .await;
    crate::save_token(Some(token));
    // Start again signed in (the UI reads its token at start).
    if let Ok(me) = std::env::current_exe() {
        let _ = std::process::Command::new(me).arg(server()).spawn();
        std::process::exit(0);
    }
    Ok(())
}
