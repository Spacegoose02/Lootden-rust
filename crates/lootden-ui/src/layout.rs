//! The app's frame (Layout.tsx): the top bar with the brand, the main menu and the person, a
//! second row of links for the section's pages, and the page.
//!
//! In a browser the main menu keeps as many links as fit in the bar and moves the rest into a
//! "More ▾" menu (Layout.tsx `MainNav`); on phones every link is behind the ☰ button. The native
//! desktop app can't measure the bar, so it always shows every link.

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

    // How many main links fit in the bar; the rest go in More. Until measured (and always on
    // the desktop app, which can't measure) every link shows.
    #[cfg_attr(not(feature = "web"), allow(unused_mut))]
    let mut fit = use_signal(|| usize::MAX);
    #[cfg(feature = "web")]
    {
        // Measured again when the links change (a sign-in as an admin adds Downloads).
        let count = links(admin).len();
        let watch = use_hook(|| std::rc::Rc::new(std::cell::RefCell::new(None::<navfit::Watch>)));
        let w = watch.clone();
        use_effect(use_reactive!(|(count)| {
            let _ = count;
            let mut measure = move || {
                if let Some(n) = navfit::measure()
                    && *fit.peek() != n
                {
                    fit.set(n);
                }
            };
            measure();
            let mut w = w.borrow_mut();
            if w.is_none() {
                *w = navfit::Watch::new(measure, move || {
                    if *menu_open.peek() {
                        menu_open.set(false);
                    }
                });
            }
        }));
        use_drop(move || {
            watch.borrow_mut().take();
        });
    }

    let items = links(admin);
    let hub = items.iter().find(|i| i.to == section_of(&path)).cloned();
    let user = me.user.clone();
    let avatar = user.as_ref().map(|u| client.url(&avatar_url(&u.avatar)));
    let on = |to: &str| if section_of(&path) == to { "active" } else { "" };
    let shown = (*fit.read()).min(items.len());
    let active_hidden = items[shown..].iter().any(|i| section_of(&path) == i.to);
    let open = *menu_open.read();
    rsx! {
        div { class: "shell",
            header { class: "topbar",
                Link { to: Route::Home {}, class: "brand", aria_label: t("Home"),
                    BrandLogo { size: 36 }
                    span { "LootDen" }
                }
                nav { class: "nav", aria_label: "Main",
                    for i in items.iter().take(shown) {
                        Link { key: "{i.to}", to: Route::from_path(i.to), class: on(i.to), {t(i.label)} }
                    }
                    if shown < items.len() {
                        button {
                            class: if active_hidden { "nav-more active" } else { "nav-more" },
                            aria_haspopup: "menu",
                            aria_expanded: open,
                            onclick: move |_| menu_open.toggle(),
                            {t("More ▾")}
                        }
                    }
                    // Every link at its own width, out of sight, so the bar knows how many fit.
                    if cfg!(feature = "web") {
                        div { class: "nav-measure", aria_hidden: "true",
                            for i in items.iter() {
                                a { key: "{i.to}", {t(i.label)} }
                            }
                            button { class: "nav-more", tabindex: "-1", {t("More ▾")} }
                        }
                    }
                }
                button {
                    class: "nav-burger",
                    aria_label: t("Menu"),
                    aria_haspopup: "menu",
                    aria_expanded: open,
                    onclick: move |_| menu_open.toggle(),
                    span { aria_hidden: "true", "☰" }
                }
                if open {
                    div { class: "nav-menu", role: "menu",
                        // On phones every link is here; on wider screens only the ones that didn't fit.
                        for (n , i) in items.iter().enumerate() {
                            Link {
                                key: "{i.to}",
                                to: Route::from_path(i.to),
                                class: menu_class(n < shown, section_of(&path) == i.to),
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

/// A link's class in the ☰ / More menu: the ones already in the bar only show on phones.
fn menu_class(fits: bool, active: bool) -> &'static str {
    match (fits, active) {
        (true, true) => "nav-menu-fits active",
        (true, false) => "nav-menu-fits",
        (false, true) => " active",
        (false, false) => "",
    }
}

/// How many links fit in a bar `room` wide (Layout.tsx `update`): `widths` are the links' widths
/// with their gaps, `more` the More button's. All of them when they fit with room for More, else
/// as many as fit beside More.
#[cfg_attr(not(feature = "web"), allow(dead_code))]
fn links_that_fit(widths: &[f64], more: f64, room: f64) -> usize {
    let all: f64 = widths.iter().sum::<f64>() + more + 2.0;
    if all <= room {
        return widths.len();
    }
    let mut used = more + 4.0;
    let mut n = 0;
    for w in widths {
        if used + w > room {
            break;
        }
        used += w;
        n += 1;
    }
    n
}

/// Measuring the main menu in a browser, and watching the bar's size (Layout.tsx's
/// ResizeObserver) and clicks outside the open menu.
#[cfg(feature = "web")]
mod navfit {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::{JsCast, JsValue};
    use web_sys::{Element, HtmlElement};

    /// How many links fit now, from the hidden measuring row.
    pub fn measure() -> Option<usize> {
        let doc = web_sys::window()?.document()?;
        let bar = doc.query_selector(".topbar .nav").ok()??;
        let cells = doc.query_selector_all(".topbar .nav-measure > *").ok()?;
        let mut widths = Vec::new();
        for i in 0..cells.length() {
            let el: HtmlElement = cells.get(i)?.dyn_into().ok()?;
            widths.push(f64::from(el.offset_width()) + 2.0);
        }
        // The last one is the More button, measured without the gap.
        let more = widths.pop().map(|w| w - 2.0).unwrap_or(90.0);
        Some(super::links_that_fit(&widths, more, f64::from(bar.client_width())))
    }

    /// The bar's watcher and the outside-click listeners; dropping it stops them.
    pub struct Watch {
        observer: Option<JsValue>,
        on_size: Closure<dyn FnMut()>,
        on_close: Closure<dyn FnMut(web_sys::Event)>,
    }

    impl Watch {
        pub fn new(measure: impl FnMut() + 'static, mut close: impl FnMut() + 'static) -> Option<Watch> {
            let window = web_sys::window()?;
            let doc = window.document()?;
            let bar = doc.query_selector(".topbar .nav").ok()??;
            let on_size = Closure::<dyn FnMut()>::new(measure);
            // ResizeObserver isn't among the crate's web-sys features, so it's reached through
            // JS; an old browser without it measures on window resizes instead.
            let observer = observe(&window, &bar, &on_size);
            if observer.is_none() {
                let _ = window.add_event_listener_with_callback("resize", on_size.as_ref().unchecked_ref());
            }
            // A click outside the menu, or Escape, closes it.
            let on_close = Closure::<dyn FnMut(web_sys::Event)>::new(move |e: web_sys::Event| {
                let close_it = match e.dyn_ref::<web_sys::KeyboardEvent>() {
                    Some(k) => k.key() == "Escape",
                    None => !e
                        .target()
                        .and_then(|t| t.dyn_into::<Element>().ok())
                        .and_then(|el| el.closest(".nav-menu, .nav-more, .nav-burger").ok().flatten())
                        .is_some(),
                };
                if close_it {
                    close();
                }
            });
            for ev in ["mousedown", "keydown"] {
                let _ = doc.add_event_listener_with_callback(ev, on_close.as_ref().unchecked_ref());
            }
            Some(Watch {
                observer,
                on_size,
                on_close,
            })
        }
    }

    fn observe(window: &web_sys::Window, bar: &Element, f: &Closure<dyn FnMut()>) -> Option<JsValue> {
        use js_sys::{Array, Function, Reflect};
        let ctor: Function = Reflect::get(window, &"ResizeObserver".into()).ok()?.dyn_into().ok()?;
        let ro = Reflect::construct(&ctor, &Array::of1(f.as_ref())).ok()?;
        let observe: Function = Reflect::get(&ro, &"observe".into()).ok()?.dyn_into().ok()?;
        observe.call1(&ro, bar).ok()?;
        Some(ro)
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            use js_sys::{Function, Reflect};
            match &self.observer {
                Some(ro) => {
                    if let Some(f) = Reflect::get(ro, &"disconnect".into())
                        .ok()
                        .and_then(|f| f.dyn_into::<Function>().ok())
                    {
                        let _ = f.call0(ro);
                    }
                }
                None => {
                    if let Some(w) = web_sys::window() {
                        let _ = w.remove_event_listener_with_callback("resize", self.on_size.as_ref().unchecked_ref());
                    }
                }
            }
            if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
                for ev in ["mousedown", "keydown"] {
                    let _ = doc.remove_event_listener_with_callback(ev, self.on_close.as_ref().unchecked_ref());
                }
            }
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

    #[test]
    fn links_fit_like_layout_tsx() {
        let w = [60.0, 80.0, 90.0, 100.0];
        // Everything (and More's width) fits: all of them.
        assert_eq!(links_that_fit(&w, 70.0, 402.0), 4);
        // Not quite: as many as fit beside More.
        assert_eq!(links_that_fit(&w, 70.0, 400.0), 3);
        assert_eq!(links_that_fit(&w, 70.0, 214.0), 2);
        assert_eq!(links_that_fit(&w, 70.0, 50.0), 0);
        assert_eq!(menu_class(true, true), "nav-menu-fits active");
        assert_eq!(menu_class(false, false), "");
    }
}
