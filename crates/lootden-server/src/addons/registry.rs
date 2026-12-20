//! The stored side of the add-on registry: each account's settings (encrypted with the vault, as
//! the TS server stores them) and the admin's server-wide switches in the `settings` row "addons".

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::mfa::Vault;
use crate::settings_row;

const KEY: &str = "addons";

pub type Config = BTreeMap<String, String>;

fn parse(text: &str) -> Config {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .map(|o| {
            o.into_iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

/// The server-wide switches: `{ "<addon>": { "enabled": bool, "shared": "<sealed JSON>" } }`.
pub fn switches(conn: &Connection) -> Value {
    settings_row::load(conn, KEY)
}

pub fn enabled(conn: &Connection, id: &str) -> bool {
    switches(conn)[id]["enabled"] != Value::Bool(false)
}

/// Values an admin set for everyone, decrypted. Server side only.
pub fn shared(conn: &Connection, vault: &Vault, id: &str) -> Config {
    match switches(conn)[id]["shared"].as_str() {
        Some(sealed) if !sealed.is_empty() => vault.decrypt(sealed).map(|t| parse(&t)).unwrap_or_default(),
        _ => Config::new(),
    }
}

/// A person's settings for one add-on, decrypted (empty when there's no account, or it was
/// encrypted with another key). Server side only: never send this to a browser.
pub fn own_config(conn: &Connection, vault: &Vault, user_id: i64, id: &str) -> rusqlite::Result<Config> {
    let sealed: Option<String> = conn
        .query_row(
            "SELECT config FROM addon_accounts WHERE user_id = ? AND addon = ?",
            params![user_id, id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(sealed
        .and_then(|s| vault.decrypt(&s).ok())
        .map(|t| parse(&t))
        .unwrap_or_default())
}

/// What an add-on is given: the person's values, with the shared ones filling the gaps.
pub fn effective(conn: &Connection, vault: &Vault, id: &str, mut own: Config) -> Config {
    for (k, v) in shared(conn, vault, id) {
        let slot = own.entry(k).or_default();
        if slot.is_empty() {
            *slot = v;
        }
    }
    own
}

/// The Steam Web API key this person's Steam account uses, else the one an admin set for everyone.
pub fn steam_key(conn: &Connection, vault: &Vault, user_id: Option<i64>) -> rusqlite::Result<String> {
    let own = match user_id {
        Some(u) => own_config(conn, vault, u, "steam")?,
        None => Config::new(),
    };
    Ok(effective(conn, vault, "steam", own)
        .remove("apiKey")
        .unwrap_or_default())
}

/// A connected account's settings with the shared values filled in (`accountConfig` in TS): None
/// when the person hasn't connected that add-on or an admin switched it off. Server side only.
pub fn account_config(conn: &Connection, vault: &Vault, user_id: i64, id: &str) -> rusqlite::Result<Option<Config>> {
    let connected: bool = conn
        .query_row(
            "SELECT 1 FROM addon_accounts WHERE user_id = ? AND addon = ?",
            params![user_id, id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !connected || !enabled(conn, id) {
        return Ok(None);
    }
    let own = own_config(conn, vault, user_id, id)?;
    Ok(Some(effective(conn, vault, id, own)))
}
