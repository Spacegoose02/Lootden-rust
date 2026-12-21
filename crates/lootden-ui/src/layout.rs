//! The app's frame (Layout.tsx): the top bar with the brand, the main menu and the person, a
//! second row of links for the section's pages, and the page.

use dioxus::prelude::*;
use lootden_client::{Client, Me};

use crate::nav::{Nav, section_of};
use crate::{BrandLogo, Route, Session, t};

/// One link of the main menu; `pages` are the section's pages, shown under the top bar.
#[derive(Clone, PartialEq)]
struct NavItem {
    to: &'static str,
    label: &'static str,
    pages: Vec<(&'static str, &'static str)>,
}

/// The sections, like a console's home menu (Layout.tsx `links`). Pages not ported yet open the
/// "not here yet" page; the desktop-only and Android-only links are left out as the web app does.
fn links(admin: bool) -> Vec<NavItem> {
    let mut v = vec![
        NavItem {
            to: "/",
            label: "Home",
            pages: vec![],
        },
        NavItem {
            to: "/library",
            label: "Library",
            pages: vec![
                ("/library", "Games"),
                ("/emulation", "Emulation"),
                // The Android app: Android games and apps installed on the handheld itself.
                ("/handheld", "On this handheld"),
                ("/updates", "Updates"),
                ("/apps", "Get the app"),
            ],
        },
        NavItem {
            to: "/discover",
            label: "Discover",
            pages: vec![
                ("/discover", "Discover"),
                ("/wishlist", "Wishlist"),
                ("/calendar", "Calendar"),
                ("/requests", "Requests"),
                ("/news", "News"),
            ],
        },
        NavItem {
            to: "/game-night",
            label: "Family",
            pages: vec![("/game-night", "Game night"), ("/screenshots", "Family wall")],
        },
    ];
    if crate::local::handheld_page().is_none() {
        v[1].pages.retain(|(to, _)| *to != "/handheld");
    }
    if admin {
        v.push(NavItem {
            to: "/downloads",
            label: "Downloads",
            pages: vec![],
        });
    }
    v.push(NavItem {
        to: "/settings",
        label: "Settings",
        pages: vec![],
    });
    v
}

/// Whether a path is this page (exact for Home, else the page and anything under it; a game's
/// page counts as the Library's Games).
fn page_is_on(to: &str, path: &str) -> bool {
    let p = path.split('?').next().unwrap_or(path);
    if to == "/" {
        return p == "/";
    }
    p == to
        || p.starts_with(&format!("{to}/"))
        || (to == "/library" && (p.starts_with("/games/") || p.starts_with("/store/") || p.starts_with("/play/")))
}

pub(crate) fn avatar_url(seed: &str) -> String {
    let enc: String = seed
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("/api/avatars/{enc}.svg")
}

/// The signed-in person, given by [`crate::LootDen`] to the pages through context.
pub fn use_me() -> Me {
    match use_context::<Memo<Session>>().read().clone() {
        Session::SignedIn(me) => me,
        _ => Me {
            user: None,
            role: lootden_shared::Role::User,
            via: String::new(),
        },
    }
}

pub fn is_admin(me: &Me) -> bool {
    me.role == lootden_shared::Role::Admin
}

/// The frame around every page.
#[component]
pub fn Shell() -> Element {
    crate::marks::provide_marks();
    crate::live::provide_live();
    let me = use_me();
    let admin = is_admin(&me);
    let client = use_context::<Client>();
    let route = use_route::<Route>();
    let path = route.to_string();
    let nav = use_context::<Nav>();
    let navigator = navigator();
    let sign_out = use_context::<crate::SignOut>();
    let mut menu_open = use_signal(|| false);
    let here = path.clone();
    use_effect(use_reactive!(|(here, admin)| {
        nav.attach(navigator, here, admin);
        // A new page closes the menu.
        menu_open.set(false);
    }));

    // The browser's keys and gamepads; what needs the router comes back here.
    #[cfg(feature = "web")]
    use_hook(move || {
        if !crate::web_navigation() {
            return;
        }
        let (tx, mut rx) = futures_channel::mpsc::unbounded::<crate::nav_web::Action>();
        crate::nav_web::install(tx, admin);
        spawn(async move {
            use futures_util::StreamExt;
            while let Some(a) = rx.next().await {
                match a {
                    crate::nav_web::Action::Back => navigator.go_back(),
                    crate::nav_web::Action::Go(p) => {
                        navigator.push(Route::from_path(&p));
                    }
                }
            }
        });
    });

    let items = links(admin);
    let hub = items.iter().find(|i| i.to == section_of(&path)).cloned();
    let user = me.user.clone();
    let avatar = user.as_ref().map(|u| client.url(&avatar_url(&u.avatar)));
    let on = |to: &str| if section_of(&path) == to { "active" } else { "" };
    rsx! {
        div { class: "shell",
            header { class: "topbar",
                Link { to: Route::Home {}, class: "brand", aria_label: t("Home"),
                    BrandLogo { size: 36 }
                    span { "LootDen" }
                }
                nav { class: "nav", aria_label: "Main",
                    for i in items.iter() {
                        Link { key: "{i.to}", to: Route::from_path(i.to), class: on(i.to), {t(i.label)} }
                    }
                }
                button {
                    class: "nav-burger",
                    aria_label: t("Menu"),
                    aria_haspopup: "menu",
                    aria_expanded: *menu_open.read(),
                    onclick: move |_| menu_open.toggle(),
                    span { aria_hidden: "true", "☰" }
                }
                if *menu_open.read() {
                    div { class: "nav-menu", role: "menu",
                        for i in items.iter() {
                            Link {
                                key: "{i.to}",
                                to: Route::from_path(i.to),
                                class: if section_of(&path) == i.to { "nav-menu-fits active" } else { "nav-menu-fits" },
                                {t(i.label)}
                            }
                        }
                        button { class: "ghost nav-menu-signout", role: "menuitem", onclick: move |_| sign_out.call(()), {t("Sign out")} }
                    }
                }
                div { class: "topbar-right",
                    if admin {
                        crate::alerts::AlertsBell {}
                    }
                    if let Some(u) = user {
                        Link { to: Route::from_path("/profile"), class: "me", aria_label: t("Profile"),
                            img { src: avatar.unwrap_or_default(), alt: "", width: 36, height: 36, class: "avatar" }
                            span { class: "me-name", "{u.display_name}" }
                        }
                    } else {
                        span { class: "muted", {t("Service token")} }
                    }
                    button { class: "ghost topbar-signout", onclick: move |_| sign_out.call(()), {t("Sign out")} }
                }
            }
            main {
                if let Some(hub) = hub.filter(|h| h.pages.len() >= 2) {
                    nav { class: "subnav", aria_label: "{hub.label}",
                        for (to , label) in hub.pages.iter().copied() {
                            Link { key: "{to}", to: Route::from_path(to), class: if page_is_on(to, &path) { "active" } else { "" }, {t(label)} }
                        }
                    }
                }
                Outlet::<Route> {}
            }
            // The desktop app's downloads and messages (nothing in a browser).
            crate::local::LocalDock {}
            crate::preview::AttractMode {}
            crate::bandit::Bandit {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_match_like_layout_tsx() {
        assert!(page_is_on("/library", "/games/abc"));
        assert!(page_is_on("/library", "/library?tab=all"));
        assert!(!page_is_on("/emulation", "/library"));
        assert!(page_is_on("/", "/"));
        assert!(!page_is_on("/", "/library"));
        assert_eq!(avatar_url("a b"), "/api/avatars/a%20b.svg");
        assert_eq!(links(true).len(), 6);
        assert_eq!(links(false).len(), 5);
    }
}
