//! The LootDen interface in Dioxus, shared by the web app (`lootden-web`) and the
//! native desktop app (`lootden-desktop`).
//!
//! A port of the TS web app (packages/web): the same markup and class names, drawn by its own
//! styles.css, fx.css and fun.css, with its 50 themes. Pages: sign-in, Home, Library, a game's
//! page and Settings; the rest of the TS pages say they aren't here yet. Navigation is the
//! router ([`Route`], real URLs on the web) plus keys and controllers ([`Nav`]).

mod alerts;
mod bandit;
mod chat_buttons;
mod components;
pub mod i18n;
mod layout;
mod live;
pub mod local;
mod login;
mod marks;
pub mod nav;
pub mod nav_web;
mod pages;
mod passkeys;
pub mod prefs;
mod preview;
mod router;
mod select;
pub mod settings_ui;
pub mod theme;

use std::sync::OnceLock;

use dioxus::prelude::*;
use lootden_client::{Client, Me};

pub use i18n::{t, t_with};
pub use login::{BrandLogo, Login, logo_svg, set_sso_starter};
pub use nav::{Nav, NavKey, grid_columns_for_width, grid_columns_for_window, set_spatial_navigation};
pub use prefs::{PrefStore, set_pref_store};
pub use router::{Query, Route};
pub use select::{Select, opts};
pub use theme::Appearance;

/// The web app's stylesheet, copied from packages/web/src (theme tokens, shell, cards, pages).
pub const STYLES: &str = include_str!("../assets/styles.css");
/// The web app's hover and focus effects.
pub const FX: &str = include_str!("../assets/fx.css");
/// The web app's playful extras (fun.css).
pub const FUN: &str = include_str!("../assets/fun.css");
/// What the Rust app adds on top.
pub const SPIKE: &str = include_str!("../assets/spike.css");

static SERVER: OnceLock<String> = OnceLock::new();
static TOKEN: OnceLock<String> = OnceLock::new();

/// The LootDen server to talk to. Call once, before launching.
pub fn set_server(url: impl Into<String>) {
    let _ = SERVER.set(url.into());
}

static TOKEN_SAVER: OnceLock<fn(Option<&str>)> = OnceLock::new();

/// The API token to sign requests (and cover images) in with, e.g. one the desktop app kept
/// from its last sign-in. Call once, before launching. The web UI needs none: the browser's
/// session cookie signs it in.
pub fn set_token(token: impl Into<String>) {
    let _ = TOKEN.set(token.into());
}

/// Makes the sign-in page ask for a personal API token (the desktop app, which has no cookie
/// jar) and hands each new token, or None after signing out, to `save`. Call before launching.
pub fn set_token_saver(save: fn(Option<&str>)) {
    let _ = TOKEN_SAVER.set(save);
}

static NATIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tells the UI it is drawn by the native renderer (Blitz, the desktop app), which works
/// around what Blitz lacks: the logo gets fixed colours (inline SVG there doesn't see the
/// page's CSS variables), the password field is masked by the UI (Blitz 0.2 draws
/// `type="password"` text in the clear), the theme sits on the app's root element instead of
/// `<html>`, and navigation uses the native model in `nav.rs`. Call once, before launching.
pub fn set_native_renderer() {
    NATIVE.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn native_renderer() -> bool {
    NATIVE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether keys and controllers go through the browser's DOM (the web build in a browser).
pub(crate) fn web_navigation() -> bool {
    cfg!(feature = "web") && !native_renderer()
}

/// Whether this app signs in with API tokens rather than a session cookie.
pub(crate) fn token_mode() -> bool {
    TOKEN_SAVER.get().is_some()
}

/// Uses `token` from now on and keeps it (desktop), or forgets it.
pub(crate) fn save_token(client: &Client, token: Option<String>) {
    client.set_token(token.clone());
    if let Some(save) = TOKEN_SAVER.get() {
        save(token.as_deref());
    }
}

/// Who the app is signed in as, as far as it knows.
#[derive(Debug, Clone, PartialEq)]
pub enum Session {
    Checking,
    SignedOut,
    SignedIn(Me),
    /// The server couldn't be reached or answered an error.
    Unreachable(String),
}

/// Waits `ms` milliseconds (the browser's timer on the web, Tokio's on the desktop).
pub(crate) async fn sleep(ms: u32) {
    #[cfg(target_arch = "wasm32")]
    {
        let p = js_sys::Promise::new(&mut |resolve, _| {
            if let Some(w) = web_sys::window() {
                let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms as i32);
            }
        });
        let _ = wasm_bindgen_futures::JsFuture::from(p).await;
    }
    #[cfg(not(target_arch = "wasm32"))]
    tokio::time::sleep(std::time::Duration::from_millis(ms as u64)).await;
}

/// Asks the server again who is signed in (after a name or avatar change).
pub type RefreshMe = Callback<()>;

/// Signs out (shared through context for the top bar and its menu).
pub type SignOut = Callback<()>;

fn client() -> Client {
    let c = Client::new(server());
    match TOKEN.get() {
        Some(t) => c.with_token(t.clone()),
        None => c,
    }
}

fn server() -> String {
    SERVER.get().cloned().unwrap_or_else(|| "http://localhost:8080".into())
}

/// The stylesheets in order; on the native renderer the `<html>` selectors point at the root.
fn stylesheets() -> &'static [String; 4] {
    static SHEETS: OnceLock<[String; 4]> = OnceLock::new();
    SHEETS.get_or_init(|| {
        let fix = |s: &str| {
            if native_renderer() {
                theme::native_stylesheet(s)
            } else {
                s.to_string()
            }
        };
        [fix(STYLES), fix(FX), fix(FUN), fix(SPIKE)]
    })
}

/// The whole interface. `children` render alongside it (the desktop app's controller bridge).
#[component]
pub fn LootDen(children: Element) -> Element {
    use_hook(i18n::init);
    let client = use_context_provider(client);
    let look = use_context_provider(Appearance::load);
    let nav = use_context_provider(Nav::new);
    local::provide_local();
    // Bumped to ask the server again who we are (after signing in or out).
    let mut recheck = use_signal(|| 0u32);
    let me = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = recheck();
            async move { client.me().await }
        }
    });
    let session_memo = use_memo(move || match &*me.read() {
        None => Session::Checking,
        Some(Ok(m)) => Session::SignedIn(m.clone()),
        Some(Err(e)) if e.status() == Some(401) => Session::SignedOut,
        Some(Err(e)) => Session::Unreachable(e.message()),
    });
    use_context_provider(|| session_memo);
    let session = session_memo.read().clone();
    use_context_provider(|| -> RefreshMe { Callback::new(move |_: ()| recheck += 1) });
    use_context_provider(|| {
        let client = client.clone();
        Callback::new(move |_: ()| {
            let client = client.clone();
            spawn(async move {
                // The browser session ends on the server; the desktop forgets its token.
                let _ = client.logout().await;
                if token_mode() {
                    save_token(&client, None);
                }
                recheck += 1;
            });
        })
    });
    // The theme on <html> (web), as theme.ts does on every change.
    use_effect(move || look.apply_to_document());
    // Bumped on every click so the focus sink below is mounted afresh and autofocused again.
    let mut sink_gen = use_signal(|| 0u32);
    let sink_gen_now = *sink_gen.read();

    let [styles_css, fx_css, fun_css, spike_css] = stylesheets();
    let styles = rsx! {
        // No document::Title: on the web it sets the title through JS eval (`new Function`),
        // which the server's Content-Security-Policy blocks, and the failure stops the app.
        // index.html already says "LootDen". Avoid document::eval for the same reason.
        document::Style { {styles_css.as_str()} }
        document::Style { {fx_css.as_str()} }
        document::Style { {fun_css.as_str()} }
        document::Style { {spike_css.as_str()} }
        // Installing as an app (the server serves these; see lootden-server/src/pwa.rs).
        document::Link { rel: "manifest", href: "/manifest.webmanifest" }
        document::Link { rel: "apple-touch-icon", href: "/apple-touch-icon.png" }
        document::Link { rel: "icon", r#type: "image/png", href: "/icon-192.png" }
        document::Meta { name: "apple-mobile-web-app-capable", content: "yes" }
        document::Meta { name: "mobile-web-app-capable", content: "yes" }
        document::Meta { name: "theme-color", content: "#120c24" }
    };
    let body = match session {
        Session::Checking => rsx! { p { class: "muted", "Loading…" } },
        Session::SignedOut => rsx! {
            Login { on_signed_in: move |_| recheck += 1 }
        },
        Session::Unreachable(err) => rsx! {
            div { class: "login",
                div { class: "panel login-panel",
                    BrandLogo { size: 88 }
                    h1 { "Can't reach LootDen" }
                    p { class: "error", "{err}" }
                    p { class: "muted small", "{client.base()}" }
                    button { class: "primary", onclick: move |_| recheck += 1, "Try again" }
                }
            }
        },
        Session::SignedIn(_) => rsx! { Router::<Route> {} },
    };
    let native = native_renderer();
    // On the native renderer the theme sits here instead of on <html>.
    let (style, attrs) = if native {
        (
            theme::inline_style(theme::theme(&look.theme.read())),
            look.data_attributes(),
        )
    } else {
        (String::new(), Vec::new())
    };
    let attr = |name: &str| attrs.iter().find(|(k, _)| *k == name).map(|(_, v)| v.clone());

    rsx! {
        {styles}
        div {
            class: "ld-root",
            style: if native { "{style}" },
            "data-theme": attr("data-theme"),
            "data-scheme": attr("data-scheme"),
            "data-family": attr("data-family"),
            "data-logo": attr("data-logo"),
            "data-touch": attr("data-touch"),
            "data-poster": attr("data-poster"),
            // The native renderer (Blitz 0.2) clears focus on every click on anything but a
            // form control, so put it back on the sink once the click has been handled.
            onclick: move |_| {
                if native {
                    sink_gen += 1;
                }
            },
            // In a browser nav_web listens on the window; the native renderer's keys come here.
            onkeydown: move |e: KeyboardEvent| {
                if !native {
                    return;
                }
                let key = match e.key() {
                    Key::ArrowLeft => NavKey::Left,
                    Key::ArrowRight => NavKey::Right,
                    Key::ArrowUp => NavKey::Up,
                    Key::ArrowDown => NavKey::Down,
                    Key::Enter => NavKey::Select,
                    Key::Escape | Key::Backspace => NavKey::Back,
                    Key::PageUp => NavKey::PrevSection,
                    Key::PageDown => NavKey::NextSection,
                    Key::Home => NavKey::Top,
                    _ => return,
                };
                e.prevent_default();
                nav.press(key);
            },
            // Blitz sends keys only to the focused element (or <html> when none), and it
            // decides focusability when an element is created, before Dioxus sets its
            // attributes: a `tabindex` div never gets focus, but a <button> does. This
            // hidden button takes autofocus, and its key events bubble up to here.
            if native {
                for g in std::iter::once(sink_gen_now) {
                    button { key: "{g}", class: "focus-sink", autofocus: true, aria_hidden: "true" }
                }
            }
            {body}
            {children}
        }
    }
}
