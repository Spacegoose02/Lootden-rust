//! The LootDen interface in Dioxus, shared by the web app (`lootden-web`) and the
//! native desktop app (`lootden-desktop`).
//!
//! Phase 0 spike: a library grid and a game page, styled with the web app's own
//! styles.css (the default Wavelength theme), driven by mouse, keyboard or a
//! controller through [`Nav`].

mod login;
mod passkeys;

use std::sync::OnceLock;

use dioxus::prelude::*;
use lootden_client::{Client, Me};

pub use login::{BrandLogo, Login, logo_svg};
use lootden_shared::{GameDetail, GameSummary};

/// The web app's stylesheet, copied from packages/web/src (theme tokens, shell, cards, game page).
pub const STYLES: &str = include_str!("../assets/styles.css");
/// The web app's hover and focus effects.
pub const FX: &str = include_str!("../assets/fx.css");
/// What the spike adds on top.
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
/// page's CSS variables) and the password field is masked by the UI (Blitz 0.2 draws
/// `type="password"` text in the clear). Call once, before launching.
pub fn set_native_renderer() {
    NATIVE.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn native_renderer() -> bool {
    NATIVE.load(std::sync::atomic::Ordering::Relaxed)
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

#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    Library,
    Game(String),
}

/// One step of keyboard or controller navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavKey {
    Left,
    Right,
    Up,
    Down,
    /// Open the selected game (Enter, controller A).
    Select,
    /// Back to the library (Escape, controller B).
    Back,
}

/// Where the interface is and what is selected; shared through context so the
/// desktop app's controller input can drive it.
#[derive(Clone, Copy, PartialEq)]
pub struct Nav {
    pub route: Signal<Route>,
    /// The selected card in the library grid.
    pub focused: Signal<usize>,
    games: Signal<Vec<String>>,
    columns: Signal<usize>,
}

/// How many columns the library grid has in a window `width` CSS pixels wide, following
/// styles.css: `main` has `max-width: 1600px` and side padding `clamp(1rem, 3vw, 2.5rem)`,
/// and `.grid` is `repeat(auto-fill, minmax(160px, 1fr))` with a 0.6rem gap.
pub fn grid_columns_for_window(width: f64) -> usize {
    let padding = (width * 0.03).clamp(16.0, 40.0);
    let content = width.min(1600.0) - 2.0 * padding;
    grid_columns_for_width(content)
}

/// Columns of `.grid` (min 160px cards, 0.6rem gap) in a box `width` CSS pixels wide.
pub fn grid_columns_for_width(width: f64) -> usize {
    const CARD: f64 = 160.0;
    const GAP: f64 = 9.6;
    ((width + GAP) / (CARD + GAP)).floor().max(1.0) as usize
}

impl Nav {
    /// Tells navigation the window width (CSS px), for renderers that don't send `onresize`
    /// (the native desktop app), so Up and Down move straight up and down the grid.
    pub fn set_window_width(mut self, width: f64) {
        let cols = grid_columns_for_window(width);
        if *self.columns.peek() != cols {
            self.columns.set(cols);
        }
    }

    pub fn press(mut self, key: NavKey) {
        let route = self.route.read().clone();
        match (route, key) {
            (Route::Library, NavKey::Select) => {
                let id = self.games.read().get(*self.focused.read()).cloned();
                if let Some(id) = id {
                    self.route.set(Route::Game(id));
                }
            }
            (Route::Library, dir) => {
                let count = self.games.read().len();
                if count == 0 {
                    return;
                }
                let cols = (*self.columns.read()).max(1);
                let at = *self.focused.read();
                let next = match dir {
                    NavKey::Left => at.saturating_sub(1),
                    NavKey::Right => at + 1,
                    NavKey::Up => at.saturating_sub(cols),
                    NavKey::Down => at + cols,
                    _ => at,
                };
                self.focused.set(next.min(count - 1));
            }
            (Route::Game(_), NavKey::Back) => self.route.set(Route::Library),
            _ => {}
        }
    }
}

/// The whole interface. `children` render alongside it (the desktop app's controller bridge).
#[component]
pub fn LootDen(children: Element) -> Element {
    let client = use_context_provider(client);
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
    let session = match &*me.read_unchecked() {
        None => Session::Checking,
        Some(Ok(m)) => Session::SignedIn(m.clone()),
        Some(Err(e)) if e.status() == Some(401) => Session::SignedOut,
        Some(Err(e)) => Session::Unreachable(e.message()),
    };
    let nav = use_context_provider(|| Nav {
        route: Signal::new(Route::Library),
        focused: Signal::new(0),
        games: Signal::new(Vec::new()),
        columns: Signal::new(6),
    });
    let route = nav.route.read().clone();
    let on_library = matches!(route, Route::Library);
    // Bumped on every click so the focus sink below is mounted afresh and autofocused again.
    let mut sink_gen = use_signal(|| 0u32);
    let sink_gen_now = *sink_gen.read();

    let styles = rsx! {
        // No document::Title: on the web it sets the title through JS eval (`new Function`),
        // which the server's Content-Security-Policy blocks, and the failure stops the app.
        // index.html already says "LootDen". Avoid document::eval for the same reason.
        document::Style { {STYLES} }
        document::Style { {FX} }
        document::Style { {SPIKE} }
    };
    let me = match session {
        Session::SignedIn(me) => me,
        Session::Checking => {
            return rsx! { {styles} p { class: "muted", "Loading…" } {children} };
        }
        Session::SignedOut => {
            return rsx! {
                {styles}
                Login {
                    on_signed_in: move |_| {
                        let mut r = nav.route;
                        r.set(Route::Library);
                        recheck += 1;
                    },
                }
                {children}
            };
        }
        Session::Unreachable(err) => {
            return rsx! {
                {styles}
                div { class: "login",
                    div { class: "panel login-panel",
                        BrandLogo { size: 88 }
                        h1 { "Can't reach LootDen" }
                        p { class: "error", "{err}" }
                        p { class: "muted small", "{client.base()}" }
                        button { class: "primary", onclick: move |_| recheck += 1, "Try again" }
                    }
                }
                {children}
            };
        }
    };
    let name = me
        .user
        .as_ref()
        .map(|u| u.display_name.clone())
        .unwrap_or_else(|| "Service token".into());
    let sign_out = {
        let client = client.clone();
        move |_| {
            let client = client.clone();
            spawn(async move {
                // The browser session ends on the server; the desktop forgets its token.
                let _ = client.logout().await;
                if token_mode() {
                    save_token(&client, None);
                }
                recheck += 1;
            });
        }
    };

    rsx! {
        {styles}
        div {
            class: "spike-root",
            tabindex: 0,
            autofocus: true,
            // The native renderer (Blitz 0.2) clears focus on every click on anything but a
            // form control, so put it back on the sink once the click has been handled.
            onclick: move |_| sink_gen += 1,
            onkeydown: move |e: KeyboardEvent| {
                let key = match e.key() {
                    Key::ArrowLeft => NavKey::Left,
                    Key::ArrowRight => NavKey::Right,
                    Key::ArrowUp => NavKey::Up,
                    Key::ArrowDown => NavKey::Down,
                    Key::Enter => NavKey::Select,
                    Key::Escape | Key::Backspace => NavKey::Back,
                    _ => return,
                };
                e.prevent_default();
                nav.press(key);
            },
            // Blitz sends keys only to the focused element (or <html> when none), and it
            // decides focusability when an element is created, before Dioxus sets its
            // attributes: a `tabindex` div never gets focus, but a <button> does. This
            // hidden button takes autofocus, and its key events bubble up to here.
            for g in std::iter::once(sink_gen_now) {
                button { key: "{g}", class: "focus-sink", autofocus: true, aria_hidden: "true" }
            }
            header { class: "topbar",
                a {
                    class: "brand",
                    onclick: move |_| { let mut r = nav.route; r.set(Route::Library) },
                    "LootDen"
                }
                nav { class: "nav",
                    a { class: if on_library { "active" }, onclick: move |_| { let mut r = nav.route; r.set(Route::Library) }, "Library" }
                }
                div { class: "topbar-right",
                    span { class: "spike-hint", "Arrows / d-pad to move, Enter / A to open, Esc / B to go back · {client.base()}" }
                    span { class: "muted small", "{name}" }
                    button { class: "ghost", onclick: sign_out, "Sign out" }
                }
            }
            main {
                match route {
                    Route::Library => rsx! { Library {} },
                    Route::Game(id) => rsx! { GamePage { key: "{id}", id } },
                }
            }
            {children}
        }
    }
}

#[component]
fn Library() -> Element {
    let client = use_context::<Client>();
    let mut nav = use_context::<Nav>();
    let games = use_resource(move || {
        let client = client.clone();
        async move { client.games().await }
    });

    // The grid's width decides how many columns Up and Down move across.
    let onresize = move |e: ResizeEvent| {
        if let Ok(size) = e.get_content_box_size() {
            nav.columns.set(grid_columns_for_width(size.width));
        }
    };

    match &*games.read_unchecked() {
        None => rsx! { p { class: "muted", "Loading the library…" } },
        Some(Err(err)) => {
            rsx! { div { class: "panel", h2 { "Couldn't load the library" } p { class: "muted", "{err}" } } }
        }
        Some(Ok(list)) => {
            let ids: Vec<String> = list.iter().map(|g| g.id.clone()).collect();
            if *nav.games.peek() != ids {
                nav.games.set(ids);
            }
            let focused = *nav.focused.read();
            rsx! {
                h1 { "Library" }
                p { class: "muted", "{list.len()} games" }
                div { class: "grid", onresize,
                    for (i, game) in list.iter().enumerate() {
                        GameCard { key: "{game.id}", game: game.clone(), index: i, focused: i == focused }
                    }
                }
            }
        }
    }
}

#[component]
fn GameCard(game: GameSummary, index: usize, focused: bool) -> Element {
    let mut nav = use_context::<Nav>();
    let client = use_context::<Client>();
    let id = game.id.clone();
    let meta = [game.release_year.map(|y| y.to_string()), game.genres.first().cloned()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    rsx! {
        div {
            class: if focused { "card pad-focus" } else { "card" },
            role: "link",
            aria_label: "{game.title}",
            onmouseenter: move |_| nav.focused.set(index),
            onclick: move |_| nav.route.set(Route::Game(id.clone())),
            Cover { id: game.id.clone(), title: game.title.clone(), url: game.cover_url.as_deref().map(|u| client.url(u)) }
            div { class: "card-body",
                div { class: "card-title", "{game.title}" }
                div { class: "card-meta", "{meta}" }
            }
        }
    }
}

/// Cover art, or a tile in the game's own colour with its title (as the web app's Cover).
#[component]
fn Cover(id: String, title: String, url: Option<String>, #[props(default)] hero: bool) -> Element {
    match url {
        Some(url) if hero => {
            rsx! { img { class: "cover cover-hero cover-natural", src: "{url}", alt: "" } }
        }
        Some(url) => rsx! {
            div { class: "cover cover-card cover-frame",
                span { class: "cover-blur", style: "background-image: url(\"{url}\")" }
                img { src: "{url}", alt: "" }
            }
        },
        None => {
            let hue = id.chars().fold(0u32, |h, c| h.wrapping_mul(31).wrapping_add(c as u32)) % 360;
            let hue2 = (hue + 50) % 360;
            let size = if hero { "cover-hero" } else { "cover-card" };
            rsx! {
                div {
                    class: "cover {size} cover-placeholder",
                    style: "background: linear-gradient(150deg, hsl({hue} 55% 32%), hsl({hue2} 60% 18%))",
                    span { "{title}" }
                }
            }
        }
    }
}

#[component]
fn GamePage(id: String) -> Element {
    let client = use_context::<Client>();
    let mut nav = use_context::<Nav>();
    let game = use_resource(move || {
        let client = client.clone();
        let id = id.clone();
        async move { client.game(&id).await }
    });
    let client = use_context::<Client>();

    match &*game.read_unchecked() {
        None => rsx! { p { class: "muted", "Loading…" } },
        Some(Err(err)) => {
            rsx! { div { class: "panel", h2 { "Couldn't load this game" } p { class: "muted", "{err}" } } }
        }
        Some(Ok(g)) => {
            let GameDetail { summary: s, .. } = g;
            let bg = g
                .background_url
                .as_ref()
                .or(s.cover_url.as_ref())
                .map(|u| client.url(u));
            let facts = [
                s.release_year.map(|y| y.to_string()),
                Some(s.platform.to_uppercase()),
                s.rating.map(|r| format!("Rated {r}")),
                s.controller_support
                    .map(|c| format!("Controller: {c:?}").to_lowercase()),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            rsx! {
                article { class: "detail",
                    if let Some(bg) = bg {
                        div { class: "detail-bg wide", style: "background-image: url(\"{bg}\")" }
                    }
                    p { a { class: "button secondary", onclick: move |_| nav.route.set(Route::Library), "← Library" } }
                    div { class: "detail-head",
                        Cover { id: s.id.clone(), title: s.title.clone(), url: s.cover_url.as_deref().map(|u| client.url(u)), hero: true }
                        div { class: "detail-info",
                            h1 { "{s.title}" }
                            p { class: "muted", "{facts}" }
                            div { class: "badges",
                                for genre in s.genres.iter() { span { class: "badge", "{genre}" } }
                            }
                            if let Some(text) = g.metadata.as_ref().and_then(|m| m.summary.as_ref()) { p { class: "summary", "{text}" } }
                            if let Some(ratings) = g.metadata.as_ref().map(|m| &m.age_ratings).filter(|r| !r.is_empty()) {
                                p { class: "muted small",
                                    "Age ratings: "
                                    {ratings.iter().map(|r| format!("{} {}", r.organization, r.rating)).collect::<Vec<_>>().join(", ")}
                                }
                            }
                            div { class: "install panel",
                                p { class: "muted small", "Installing comes in a later phase. Source: {s.source}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_columns_follow_the_window() {
        // 1400px window: 40px padding each side, 1320px grid, 7 columns of >= 160px.
        assert_eq!(grid_columns_for_window(1400.0), 7);
        // Narrow window: 3vw = 24px padding, 752px grid, 4 columns.
        assert_eq!(grid_columns_for_window(800.0), 4);
        // Tiny window: still one column.
        assert_eq!(grid_columns_for_window(200.0), 1);
        // Past 1600px the grid stops growing.
        assert_eq!(grid_columns_for_window(3440.0), grid_columns_for_window(1600.0));
    }

    #[test]
    fn grid_columns_for_exact_fits() {
        assert_eq!(grid_columns_for_width(160.0), 1);
        assert_eq!(grid_columns_for_width(330.0), 2);
        assert_eq!(grid_columns_for_width(320.0), 1);
    }
}
