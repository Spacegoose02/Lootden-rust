//! Other languages (the TS app's `packages/web/src/i18n.ts`). English text is the key, so a
//! string with no translation yet simply shows in English. Each person picks a language per
//! device, like the theme, kept under the same `gm-language` key; the default follows the
//! browser or the computer. Adding a language: a column in `strings.rs` and an entry in
//! [`LANGUAGES`].

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use dioxus::core::Runtime;
use dioxus::prelude::*;

use crate::prefs;

mod strings;

/// The languages, in the picker's order: (code, name in that language).
pub const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("es", "Español"),
    ("fr", "Français"),
    ("de", "Deutsch"),
    ("pt", "Português"),
];

const KEY: &str = "gm-language";

/// The language in use, as an index into [`LANGUAGES`]; set by [`init`] and [`set_language`].
static CURRENT: AtomicUsize = AtomicUsize::new(usize::MAX);

/// Bumped on every change, so components that drew text with [`t`] draw it again.
static CHANGED: GlobalSignal<u32> = Signal::global(|| 0);

fn table() -> &'static HashMap<&'static str, &'static [&'static str; 4]> {
    static TABLE: OnceLock<HashMap<&'static str, &'static [&'static str; 4]>> = OnceLock::new();
    TABLE.get_or_init(|| strings::STRINGS.iter().map(|(k, v)| (*k, v)).collect())
}

fn index_of(code: &str) -> Option<usize> {
    LANGUAGES.iter().position(|(c, _)| *c == code)
}

/// The language picked on this device, if any (an unknown saved code counts as none).
fn stored() -> Option<usize> {
    prefs::get(KEY).and_then(|c| index_of(&c))
}

/// The first of the device's languages that LootDen has, else English. `langs` are BCP 47
/// tags like "fr-CA", best first.
fn first_known<'a>(langs: impl IntoIterator<Item = &'a str>) -> usize {
    langs
        .into_iter()
        .find_map(|l| index_of(&l.get(..2).unwrap_or(l).to_ascii_lowercase()))
        .unwrap_or(0)
}

/// The browser's languages, or the computer's on the desktop.
fn from_device() -> usize {
    #[cfg(target_arch = "wasm32")]
    let langs: Vec<String> = {
        #[cfg(feature = "web")]
        {
            web_sys::window()
                .map(|w| w.navigator())
                .map(|nav| {
                    let langs: Vec<String> = nav.languages().iter().filter_map(|v| v.as_string()).collect();
                    if langs.is_empty() {
                        nav.language().into_iter().collect()
                    } else {
                        langs
                    }
                })
                .unwrap_or_default()
        }
        #[cfg(not(feature = "web"))]
        {
            Vec::new()
        }
    };
    #[cfg(not(target_arch = "wasm32"))]
    let langs: Vec<String> = sys_locale::get_locales().collect();
    first_known(langs.iter().map(String::as_str))
}

fn current_index() -> usize {
    match CURRENT.load(Ordering::Relaxed) {
        usize::MAX => {
            let i = stored().unwrap_or_else(from_device);
            CURRENT.store(i, Ordering::Relaxed);
            i
        }
        i => i,
    }
}

/// Settles the language before the first draw and tells the page (`<html lang>`).
pub fn init() {
    let _ = current_index();
    set_document_lang();
}

fn set_document_lang() {
    #[cfg(feature = "web")]
    if let Some(root) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    {
        let _ = root.set_attribute("lang", language().current);
    }
}

/// The language in use, and what was picked on this device ("" follows the device).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanguageChoice {
    pub current: &'static str,
    pub picked: &'static str,
}

pub fn language() -> LanguageChoice {
    LanguageChoice {
        current: LANGUAGES[current_index()].0,
        picked: stored().map(|i| LANGUAGES[i].0).unwrap_or(""),
    }
}

/// Picks a language for this device ("" follows the device). The web app reloads, as the TS
/// app does, so every page redraws in it; the desktop app redraws in place.
pub fn set_language(code: &str) {
    let i = index_of(code);
    prefs::set(KEY, i.map(|i| LANGUAGES[i].0).unwrap_or(""));
    CURRENT.store(i.unwrap_or_else(from_device), Ordering::Relaxed);
    set_document_lang();
    #[cfg(feature = "web")]
    if crate::web_navigation()
        && let Some(w) = web_sys::window()
    {
        let _ = w.location().reload();
        return;
    }
    if Runtime::try_current().is_some() {
        *CHANGED.write() += 1;
    }
}

/// Translates English text into the language in use. Unknown text stays English.
pub fn t(text: &str) -> String {
    // Inside a component this makes it draw again when the language changes.
    if Runtime::try_current().is_some_and(|r| r.try_current_scope_id().is_some()) {
        let _ = CHANGED.read();
    }
    translate(text, current_index()).to_string()
}

/// [`t`] with `{name}` placeholders filled from `vars`.
pub fn t_with(text: &str, vars: &[(&str, &dyn std::fmt::Display)]) -> String {
    let mut out = t(text);
    for (k, v) in vars {
        out = out.replace(&format!("{{{k}}}"), &v.to_string());
    }
    out
}

fn translate(text: &str, lang: usize) -> &str {
    match lang {
        0 => text,
        i => table().get(text).map(|v| v[i - 1]).unwrap_or(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_and_falls_back_to_english() {
        let es = index_of("es").unwrap();
        let de = index_of("de").unwrap();
        assert_eq!(translate("Library", es), "Biblioteca");
        assert_eq!(translate("Settings", de), "Einstellungen");
        assert_eq!(translate("Library", 0), "Library");
        assert_eq!(translate("Not a key", es), "Not a key");
    }

    #[test]
    fn every_language_has_every_string() {
        assert_eq!(LANGUAGES.len(), 5);
        for (k, v) in strings::STRINGS {
            assert!(v.iter().all(|s| !s.is_empty()), "{k}");
            // Placeholders survive translation.
            if k.contains("{n}") {
                assert!(v.iter().all(|s| s.contains("{n}")), "{k}");
            }
        }
        assert_eq!(table().len(), strings::STRINGS.len(), "no duplicate keys");
    }

    #[test]
    fn device_language_picks_the_first_known() {
        assert_eq!(first_known(["fr-CA", "en-US"]), index_of("fr").unwrap());
        assert_eq!(first_known(["ja-JP", "PT-br"]), index_of("pt").unwrap());
        assert_eq!(first_known(["ja"]), 0);
        assert_eq!(first_known([]), 0);
    }

    #[test]
    fn placeholders_are_filled() {
        CURRENT.store(index_of("fr").unwrap(), Ordering::Relaxed);
        assert_eq!(t_with("After {n} minutes", &[("n", &5)]), "Après 5 minutes");
        CURRENT.store(0, Ordering::Relaxed);
        assert_eq!(t_with("After {n} minutes", &[("n", &5)]), "After 5 minutes");
    }
}
