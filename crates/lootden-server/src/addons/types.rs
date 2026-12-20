//! What an add-on is and what it is handed. Port of the TS `addons/types.ts`.

use std::sync::{Arc, Mutex};

use lootden_shared::addons::{AddonField, SignIn};
use serde_json::Value;

use super::registry::Config;
use crate::metadata::http::{BoxFuture, Fetch, Req, Resp};

/// A game as an add-on lists it; the registry fills in the rest.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OwnedGame {
    /// The store's own id: stable, used to keep play time and links when the list is synced again.
    pub external_id: String,
    pub title: String,
    pub cover_url: Option<String>,
    pub store_url: Option<String>,
    pub launch_url: Option<String>,
    pub playtime_seconds: Option<i64>,
    /// ISO date.
    pub last_played_at: Option<String>,
}

/// Handed to an add-on on every call.
pub struct AddonCtx {
    /// What the person entered when connecting, by field key, shared values filling the gaps.
    pub config: Config,
    /// Fetch with a 30 second timeout that keeps people off the server's own network.
    pub fetch: Arc<dyn Fetch>,
    saved: Mutex<Vec<Config>>,
}

impl AddonCtx {
    pub fn new(config: Config, fetch: Arc<dyn Fetch>) -> Self {
        Self {
            config,
            fetch,
            saved: Mutex::new(Vec::new()),
        }
    }

    /// Stores values the add-on needs next time, such as a refreshed sign-in token. They are
    /// kept even when the sync then fails.
    pub fn save(&self, patch: Config) {
        self.saved.lock().unwrap_or_else(|e| e.into_inner()).push(patch);
    }

    pub fn take_saved(&self) -> Vec<Config> {
        std::mem::take(&mut *self.saved.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// A config value, "" when missing.
    pub fn get(&self, key: &str) -> &str {
        self.config.get(key).map(String::as_str).unwrap_or("")
    }

    pub async fn send(&self, req: Req) -> Result<Resp, String> {
        self.fetch.fetch(req).await
    }
}

/// The parts of an add-on the profile page shows.
pub struct AddonInfo {
    pub id: &'static str,
    /// The store's name, shown on badges and filters.
    pub name: &'static str,
    pub description: &'static str,
    pub homepage: Option<&'static str>,
    pub fields: Vec<AddonField>,
    pub sign_in: Option<SignIn>,
}

/// A library add-on. To add one, write it in src/addons/ and list it in [`super::all`].
pub trait LibraryAddon: Send + Sync {
    fn info(&self) -> &AddonInfo;
    /// Every game the account owns. Errors are shown to the person as they are.
    fn games<'a>(&'a self, ctx: &'a AddonCtx) -> BoxFuture<'a, Result<Vec<OwnedGame>, String>>;
    /// A link to start a game, for add-ons whose list doesn't carry one.
    fn launch_url(&self, _external_id: &str) -> Option<String> {
        None
    }
}

/// A field with just a key and label; the rest is set with struct update syntax.
pub fn field(key: &str, label: &str) -> AddonField {
    AddonField {
        key: key.into(),
        label: label.into(),
        ..Default::default()
    }
}

/// A JSON body, or Null when it isn't JSON (`res.json().catch(() => ({}))`).
pub fn json_of(res: &Resp) -> Value {
    serde_json::from_slice(&res.body).unwrap_or(Value::Null)
}

/// A trimmed, non-empty string field.
pub fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}
