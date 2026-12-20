//! The app's pages and their addresses, the same paths as the TS web app (App.tsx), so links
//! and bookmarks keep working. On the web they are real URLs (browser history); the desktop app
//! keeps its history in memory.

use std::collections::BTreeMap;
use std::fmt;

use dioxus::prelude::*;

use crate::layout::Shell;
use crate::pages::apps::Apps;
use crate::pages::device::{Handheld, WebBrowser};
use crate::pages::discover::{Calendar, Discover, DiscoverGame};
use crate::pages::downloads::Downloads;
use crate::pages::emulation::{Emulation, EmulationSystem};
use crate::pages::game::GameDetail;
use crate::pages::gamenight::GameNight;
use crate::pages::home::Home;
use crate::pages::library::Library;
use crate::pages::news::News;
use crate::pages::not_yet::NotYet;
use crate::pages::play::PlayInBrowser;
use crate::pages::profile::Profile;
use crate::pages::requests::Requests;
use crate::pages::settings::{Settings, SettingsIndex};
use crate::pages::setup::EmulatorSetup;
use crate::pages::store::StoreGame;
use crate::pages::updates::Updates;
use crate::pages::wall::FamilyWall;
use crate::pages::wishlist::Wishlist;

// dioxus-router 0.7's `Routable` derive expands to code that rustc 1.100+ flags as unreachable.
// Lint attributes on the enum don't reach the derived impls, so the allow sits on this module.
mod route_enum {
    #![allow(unreachable_code)]

    use super::*;

    #[derive(Routable, Clone, PartialEq, Debug)]
    #[rustfmt::skip]
    #[allow(clippy::enum_variant_names)]
    pub enum Route {
        #[layout(Shell)]
            #[route("/")]
            Home {},
            #[route("/library?:..query")]
            Library { query: Query },
            #[route("/games/:id?:..query")]
            GameDetail { id: String, query: Query },
            #[route("/emulation")]
            Emulation {},
            #[route("/emulation/setup")]
            EmulatorSetup {},
            #[route("/emulation/:platform?:..query")]
            EmulationSystem { platform: String, query: Query },
            #[route("/game-night")]
            GameNight {},
            #[route("/screenshots")]
            FamilyWall {},
            #[route("/wishlist")]
            Wishlist {},
            #[route("/requests")]
            Requests {},
            #[route("/downloads?:..query")]
            Downloads { query: Query },
            #[route("/discover?:..query")]
            Discover { query: Query },
            #[route("/discover/:provider/:id")]
            DiscoverGame { provider: String, id: String },
            #[route("/calendar")]
            Calendar {},
            #[route("/play/:id")]
            PlayInBrowser { id: String },
            #[route("/apps")]
            Apps {},
            #[route("/handheld")]
            Handheld {},
            #[route("/browser")]
            WebBrowser {},
            #[route("/news")]
            News {},
            #[route("/store/:addon/:id?:..query")]
            StoreGame { addon: String, id: String, query: Query },
            #[route("/updates")]
            Updates {},
            #[route("/profile")]
            Profile {},
            #[route("/settings")]
            SettingsIndex {},
            #[route("/settings/:section")]
            Settings { section: String },
            /// Pages of the TS app that later phases port (Updates, Discover, Downloads...).
            #[route("/:..segments")]
            NotYet { segments: Vec<String> },
    }
}
pub use route_enum::Route;

impl Route {
    pub fn library(params: &[(&str, &str)]) -> Self {
        Route::Library {
            query: Query::from_pairs(params),
        }
    }

    pub fn game(id: &str) -> Self {
        Route::GameDetail {
            id: id.to_string(),
            query: Query::default(),
        }
    }

    /// A path of the TS app (the nav menu's links): the page, or NotYet for one not ported.
    pub fn from_path(path: &str) -> Self {
        path.parse().unwrap_or(Route::Home {})
    }
}

/// A page's query string as name/value pairs, like `URLSearchParams`: the Library keeps its
/// tab, filters and sort in it so Back and bookmarks land on the same list.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Query(pub BTreeMap<String, String>);

impl Query {
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        Query(
            pairs
                .iter()
                .filter(|(_, v)| !v.is_empty())
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        )
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }

    /// The value, or "" when missing (`params.get(key) ?? ""`).
    pub fn str(&self, key: &str) -> &str {
        self.get(key).unwrap_or("")
    }

    /// A copy with `key` set, or removed when `value` is empty.
    pub fn with(&self, key: &str, value: &str) -> Self {
        let mut q = self.clone();
        if value.is_empty() {
            q.0.remove(key);
        } else {
            q.0.insert(key.to_string(), value.to_string());
        }
        q
    }
}

impl From<&str> for Query {
    fn from(s: &str) -> Self {
        let s = s.strip_prefix('?').unwrap_or(s);
        Query(
            s.split('&')
                .filter(|p| !p.is_empty())
                .filter_map(|p| {
                    let (k, v) = p.split_once('=').unwrap_or((p, ""));
                    let (k, v) = (decode(k), decode(v));
                    (!k.is_empty() && !v.is_empty()).then_some((k, v))
                })
                .collect(),
        )
    }
}

impl fmt::Display for Query {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: Vec<String> = self
            .0
            .iter()
            .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
            .collect();
        f.write_str(&parts.join("&"))
    }
}

/// `application/x-www-form-urlencoded` decoding: `+` is a space, `%XX` a byte.
fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                match u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_round_trip() {
        let q = Query::from("?tab=all&search=half+life&genre=Role-playing%20%28RPG%29&empty=");
        assert_eq!(q.str("tab"), "all");
        assert_eq!(q.str("search"), "half life");
        assert_eq!(q.str("genre"), "Role-playing (RPG)");
        assert_eq!(q.get("empty"), None);
        assert_eq!(Query::from(q.to_string().as_str()), q);
        assert_eq!(q.with("tab", "").get("tab"), None);
        assert_eq!(Query::from("a=%2"), Query::from_pairs(&[("a", "%2")]));
    }

    #[test]
    fn paths_match_the_ts_app() {
        assert_eq!(Route::from_path("/"), Route::Home {});
        assert_eq!(Route::from_path("/games/abc"), Route::game("abc"));
        assert_eq!(
            Route::from_path("/settings/themes"),
            Route::Settings {
                section: "themes".into()
            }
        );
        assert_eq!(Route::from_path("/library?tab=all"), Route::library(&[("tab", "all")]));
        assert_eq!(Route::from_path("/apps"), Route::Apps {});
        assert!(matches!(Route::from_path("/nowhere"), Route::NotYet { .. }));
        assert_eq!(Route::from_path("/emulation/setup"), Route::EmulatorSetup {});
        assert!(matches!(
            Route::from_path("/emulation/snes"),
            Route::EmulationSystem { .. }
        ));
        assert!(matches!(Route::from_path("/store/steam/620"), Route::StoreGame { .. }));
        assert_eq!(
            Route::library(&[("tab", "all"), ("sort", "added")]).to_string(),
            "/library?sort=added&tab=all"
        );
    }
}
