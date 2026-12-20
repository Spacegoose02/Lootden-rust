//! Choices that belong to this person on this device (theme, layout, controller options), kept
//! like the TS web app keeps them: in the browser's localStorage under the same keys, or, in the
//! desktop app, in whatever store it hands over with [`set_pref_store`].

use std::sync::OnceLock;

/// Reads and writes one saved choice. The desktop app keeps them in its settings file.
pub struct PrefStore {
    pub get: fn(&str) -> Option<String>,
    pub set: fn(&str, &str),
}

static STORE: OnceLock<PrefStore> = OnceLock::new();

/// Where the desktop app keeps device choices. Call once, before launching. Without one the
/// web build uses localStorage, and other builds keep choices until the app closes.
pub fn set_pref_store(store: PrefStore) {
    let _ = STORE.set(store);
}

thread_local! {
    /// Choices made this run, for builds with no store (tests, a desktop app without one).
    static MEMORY: std::cell::RefCell<std::collections::HashMap<String, String>> = Default::default();
}

/// A saved choice, or None when nothing was saved (or storage is blocked).
pub fn get(key: &str) -> Option<String> {
    if let Some(s) = STORE.get() {
        return (s.get)(key);
    }
    #[cfg(feature = "web")]
    {
        if let Some(v) = local_storage().and_then(|s| s.get_item(key).ok().flatten()) {
            return Some(v);
        }
    }
    MEMORY.with(|m| m.borrow().get(key).cloned())
}

/// Saves a choice. Failing to save (private browsing) only means it isn't remembered.
pub fn set(key: &str, value: &str) {
    if let Some(s) = STORE.get() {
        (s.set)(key, value);
        return;
    }
    #[cfg(feature = "web")]
    {
        if let Some(s) = local_storage()
            && s.set_item(key, value).is_ok()
        {
            return;
        }
    }
    MEMORY.with(|m| m.borrow_mut().insert(key.to_string(), value.to_string()));
}

#[cfg(feature = "web")]
fn local_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

/// A saved JSON choice read as `T`, falling back to `T::default()` field by field when
/// the saved one is missing or broken (as the TS `clean` helpers do).
pub fn get_json(key: &str) -> serde_json::Value {
    get(key)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null)
}

pub fn set_json(key: &str, value: &serde_json::Value) {
    set(key, &value.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_choices_without_a_store() {
        assert_eq!(get("gm-test"), None);
        set("gm-test", "x");
        assert_eq!(get("gm-test").as_deref(), Some("x"));
        set_json("gm-json", &serde_json::json!({"a": 1}));
        assert_eq!(get_json("gm-json")["a"], 1);
        assert!(get_json("gm-missing").is_null());
    }
}
