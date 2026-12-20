//! Trailer previews: a game's trailer, muted, over its card when the pointer or the
//! controller's selection rests on it (GameCard.tsx `useHoverPreview`), and attract mode,
//! trailers full screen when the app sits idle with a controller (AttractMode.tsx). Both are
//! per-device choices (prefs.ts `MediaPrefs`). The desktop renderer has no video or frames, so
//! this only plays in the browser.

use std::cell::RefCell;
use std::collections::HashMap;

use dioxus::prelude::*;

use crate::i18n::{t, t_with};
use lootden_client::Client;
#[cfg(feature = "web")]
use lootden_shared::{GameSummary, PackageKind};
use serde_json::{Value, json};

const MEDIA_KEY: &str = "gm-media-prefs";
/// How long the pointer rests on a card before its trailer starts.
const PREVIEW_DELAY: u32 = 900;
/// How long one game stays up in attract mode when its trailer doesn't end first (or it has none).
#[cfg(feature = "web")]
const SLIDE_MS: u32 = 40_000;
#[cfg(feature = "web")]
const STILL_MS: u32 = 9_000;
pub const ATTRACT_CHOICES: [u32; 5] = [0, 2, 5, 10, 20];

/// Video previews and attract mode, per device (prefs.ts `MediaPrefs`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MediaPrefs {
    pub previews: bool,
    /// Minutes idle with a controller before attract mode starts; 0 is never.
    pub attract_minutes: u32,
}

pub fn media_prefs() -> MediaPrefs {
    clean(&crate::prefs::get_json(MEDIA_KEY))
}

fn clean(v: &Value) -> MediaPrefs {
    MediaPrefs {
        previews: v["previews"].as_bool().unwrap_or(true),
        attract_minutes: v["attractMinutes"]
            .as_u64()
            .map(|n| n as u32)
            .filter(|n| ATTRACT_CHOICES.contains(n))
            .unwrap_or(5),
    }
}

pub fn set_media_prefs(p: MediaPrefs) {
    crate::prefs::set_json(
        MEDIA_KEY,
        &json!({ "previews": p.previews, "attractMinutes": p.attract_minutes }),
    );
}

/// Whether the system asks for less motion (motion.ts `reducedMotion`).
fn reduced_motion() -> bool {
    #[cfg(feature = "web")]
    {
        web_sys::window()
            .and_then(|w| w.match_media("(prefers-reduced-motion: reduce)").ok().flatten())
            .is_some_and(|m| m.matches())
    }
    #[cfg(not(feature = "web"))]
    true
}

/// Whether the controller is driving the page (nav.ts sets `data-nav="pad"`).
#[cfg(feature = "web")]
fn pad_mode() -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
        .and_then(|e| e.get_attribute("data-nav"))
        .as_deref()
        == Some("pad")
}

thread_local! {
    static CACHE: RefCell<HashMap<String, Option<Value>>> = RefCell::new(HashMap::new());
}

/// A game's trailer (`{youtubeId}` or `{url, poster}`), asked once per game per page load and
/// shared by the cards and attract mode (GameManuals.tsx `previewFor`).
pub async fn preview_for(client: &Client, id: &str) -> Option<Value> {
    if let Some(hit) = CACHE.with(|c| c.borrow().get(id).cloned()) {
        return hit;
    }
    let path = format!("/api/games/{}/preview", lootden_client::encode_component(id));
    let trailer = client
        .get_json(&path)
        .await
        .ok()
        .map(|r| r["trailer"].clone())
        .filter(|t| t["youtubeId"].is_string() || t["url"].is_string());
    CACHE.with(|c| c.borrow_mut().insert(id.to_string(), trailer.clone()));
    trailer
}

/// Plays a trailer muted for a preview: a video file directly, or YouTube's player looping
/// (GameManuals.tsx `TrailerVideo` with `preview`).
#[component]
pub fn TrailerPreview(trailer: Value, title: String, #[props(default)] onended: Option<EventHandler<()>>) -> Element {
    if let Some(yt) = trailer["youtubeId"].as_str() {
        let src = format!(
            "https://www.youtube-nocookie.com/embed/{yt}?autoplay=1&mute=1&controls=0&playsinline=1&loop=1&playlist={yt}&rel=0"
        );
        return rsx! {
            iframe { src: "{src}", title: "{title} trailer", allow: "autoplay; encrypted-media; picture-in-picture; fullscreen" }
        };
    }
    let url = trailer["url"].as_str().unwrap_or_default().to_string();
    let poster = trailer["poster"].as_str().unwrap_or_default().to_string();
    let looped = onended.is_none();
    rsx! {
        video {
            src: "{url}",
            poster: "{poster}",
            autoplay: true,
            muted: true,
            playsinline: true,
            "loop": looped,
            onended: move |_| {
                if let Some(h) = onended {
                    h.call(());
                }
            },
        }
    }
}

/// The card's preview state: `start` when the pointer or pad selection arrives, `stop` when
/// it leaves. A generation count drops a trailer that arrives after the pointer has gone.
#[derive(Clone, Copy)]
pub struct HoverPreview {
    pub trailer: Signal<Option<Value>>,
    generation: Signal<u64>,
    id: Signal<String>,
    client: Signal<Client>,
}

pub fn use_hover_preview(id: &str) -> HoverPreview {
    let client = use_context::<Client>();
    let mut id_sig = use_signal(|| id.to_string());
    if *id_sig.peek() != id {
        id_sig.set(id.to_string());
    }
    HoverPreview {
        trailer: use_signal(|| None),
        generation: use_signal(|| 0),
        id: id_sig,
        client: use_signal(|| client),
    }
}

impl HoverPreview {
    pub fn start(mut self) {
        if !cfg!(feature = "web") || !media_prefs().previews || reduced_motion() {
            return;
        }
        let g = *self.generation.peek() + 1;
        self.generation.set(g);
        let client = self.client.peek().clone();
        let id = self.id.peek().clone();
        spawn(async move {
            crate::sleep(PREVIEW_DELAY).await;
            if *self.generation.peek() != g {
                return;
            }
            let t = preview_for(&client, &id).await;
            if *self.generation.peek() == g {
                self.trailer.set(t);
            }
        });
    }

    pub fn stop(mut self) {
        let g = *self.generation.peek() + 1;
        self.generation.set(g);
        if self.trailer.peek().is_some() {
            self.trailer.set(None);
        }
    }
}

/// Attract mode, like an arcade cabinet: when the app sits idle with a controller, trailers
/// from the library play full screen (muted) until someone touches anything.
#[component]
pub fn AttractMode() -> Element {
    #[cfg(feature = "web")]
    {
        let mut active = use_signal(|| false);
        use_hook(idle::listen);
        use_future(move || async move {
            let mut seen = idle::pad_state();
            loop {
                let up = *active.peek();
                crate::sleep(if up { 100 } else { 500 }).await;
                let now = idle::pad_state();
                if now != seen {
                    seen = now;
                    idle::touch();
                }
                let idle_ms = idle::idle_ms();
                if up {
                    if idle_ms < 300.0 {
                        active.set(false);
                    }
                    continue;
                }
                let minutes = media_prefs().attract_minutes;
                if minutes > 0 && pad_mode() && !idle::busy() && idle_ms > minutes as f64 * 60_000.0 {
                    active.set(true);
                }
            }
        });
        if *active.read() {
            return rsx! { Attract {} };
        }
    }
    rsx! {}
}

#[cfg(feature = "web")]
mod idle {
    use std::cell::Cell;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;

    thread_local! {
        static LAST: Cell<f64> = Cell::new(js_sys::Date::now());
    }

    pub fn touch() {
        LAST.with(|l| l.set(js_sys::Date::now()));
    }

    pub fn idle_ms() -> f64 {
        js_sys::Date::now() - LAST.with(|l| l.get())
    }

    fn attract_up() -> bool {
        web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.query_selector(".attract").ok().flatten())
            .is_some()
    }

    /// Playing in the browser and signing in are never interrupted; a hidden tab neither.
    pub fn busy() -> bool {
        let Some(w) = web_sys::window() else { return true };
        let path = w.location().pathname().unwrap_or_default();
        path.starts_with("/play/") || path.starts_with("/login") || w.document().is_none_or(|d| d.hidden())
    }

    /// Any key, click, pointer move or wheel counts as someone being there. While attract mode
    /// is up, the key that dismisses it does nothing else.
    pub fn listen() {
        let Some(w) = web_sys::window() else { return };
        let key = Closure::<dyn Fn(web_sys::Event)>::new(|e: web_sys::Event| {
            if attract_up() {
                e.prevent_default();
                e.stop_propagation();
            }
            touch();
        });
        let _ = w.add_event_listener_with_callback_and_bool("keydown", key.as_ref().unchecked_ref(), true);
        key.forget();
        // The controller's selection resting on a game card plays its preview, as the mouse
        // does. The card is a router Link, which takes no focus handlers of its own.
        for (name, to) in [("focusin", "pointerenter"), ("focusout", "pointerleave")] {
            let relay = Closure::<dyn Fn(web_sys::Event)>::new(move |e: web_sys::Event| {
                if to == "pointerenter" && !super::pad_mode() {
                    return;
                }
                let Some(card) = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) else {
                    return;
                };
                if !card.class_list().contains("card") {
                    return;
                }
                let Ok(Some(hover)) = card.query_selector(":scope > .card-hover") else {
                    return;
                };
                let init = web_sys::PointerEventInit::new();
                init.set_pointer_type("pad");
                if let Ok(ev) = web_sys::PointerEvent::new_with_event_init_dict(to, &init) {
                    let _ = hover.dispatch_event(&ev);
                }
            });
            let _ = w.add_event_listener_with_callback_and_bool(name, relay.as_ref().unchecked_ref(), true);
            relay.forget();
        }
        for name in ["pointerdown", "pointermove", "wheel"] {
            let any = Closure::<dyn Fn()>::new(touch);
            let _ = w.add_event_listener_with_callback_and_bool(name, any.as_ref().unchecked_ref(), true);
            any.forget();
        }
    }

    /// A fingerprint of every pad's buttons and sticks, so any touch counts.
    pub fn pad_state() -> String {
        let Some(w) = web_sys::window() else {
            return String::new();
        };
        let Ok(list) = w.navigator().get_gamepads() else {
            return String::new();
        };
        let mut out = String::new();
        for p in list.iter().filter_map(|p| p.dyn_into::<web_sys::Gamepad>().ok()) {
            for b in p.buttons().iter() {
                let on = b.dyn_into::<web_sys::GamepadButton>().is_ok_and(|b| b.pressed());
                out.push(if on { '1' } else { '0' });
            }
            for a in p.axes().iter() {
                let v = a.as_f64().unwrap_or(0.0);
                out.push(if v > 0.3 {
                    '+'
                } else if v < -0.3 {
                    '-'
                } else {
                    '0'
                });
            }
            out.push('|');
        }
        out
    }
}

#[cfg(feature = "web")]
fn shuffle<T>(list: &mut [T]) {
    for i in (1..list.len()).rev() {
        let j = (js_sys::Math::random() * (i + 1) as f64) as usize;
        list.swap(i, j.min(i));
    }
}

#[cfg(feature = "web")]
#[component]
fn Attract() -> Element {
    let client = use_context::<Client>();
    let mut at = use_signal(|| 0usize);
    let games = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            async move {
                let mut all: Vec<GameSummary> = client
                    .games_where(&[("sort", "added"), ("order", "desc")])
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|g| g.kind == PackageKind::Game && g.cover_url.is_some())
                    .collect();
                shuffle(&mut all);
                all.truncate(40);
                all
            }
        }
    });
    let list = games.read().clone().unwrap_or_default();
    let game = (!list.is_empty()).then(|| list[*at.read() % list.len()].clone());
    let trailer = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = at();
            let gid = games
                .read()
                .as_ref()
                .and_then(|l| (!l.is_empty()).then(|| l[*at.peek() % l.len()].id.clone()));
            async move {
                match gid {
                    Some(id) => Some(preview_for(&client, &id).await),
                    None => None,
                }
            }
        }
    });
    let shown: Option<Option<Value>> = trailer.read().clone().flatten();
    // A game with no trailer shows its art for a few seconds; a trailer plays to its end (or SLIDE_MS).
    use_effect(move || {
        let Some(t) = trailer.read().clone().flatten() else {
            return;
        };
        let now = *at.peek();
        let wait = if t.is_some() { SLIDE_MS } else { STILL_MS };
        spawn(async move {
            crate::sleep(wait).await;
            if *at.peek() == now {
                at.set(now + 1);
            }
        });
    });
    rsx! {
        div { class: "attract", role: "dialog", aria_label: t("Attract mode"),
            if let Some(g) = game {
                {
                    let cover = g.cover_url.as_deref().map(|u| client.url(u)).unwrap_or_default();
                    let meta = [
                        g.release_year.map(|y| y.to_string()).unwrap_or_default(),
                        g.genres.iter().take(2).cloned().collect::<Vec<_>>().join(", "),
                    ]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                    rsx! {
                        match shown {
                            Some(Some(t)) => rsx! {
                                div { class: "attract-video",
                                    TrailerPreview {
                                        trailer: t,
                                        title: g.title.clone(),
                                        onended: move |_| {
                                            let n = *at.peek();
                                            at.set(n + 1);
                                        },
                                    }
                                }
                            },
                            _ => rsx! {
                                div { class: "attract-still", style: "background-image: url(\"{cover}\")" }
                            },
                        }
                        div { class: "attract-caption",
                            img { src: "{cover}", alt: "" }
                            div {
                                h2 { "{g.title}" }
                                p { class: "muted", "{meta}" }
                            }
                        }
                    }
                }
            }
            p { class: "attract-hint", {t("Press any button")} }
        }
    }
}

/// Settings, You, Appearance: video previews and attract mode, on this device.
#[component]
pub fn MediaSettings() -> Element {
    use crate::settings_ui::{Card, Field, Toggle};
    let mut prefs = use_signal(media_prefs);
    let mut save = move |p: MediaPrefs| {
        set_media_prefs(p);
        prefs.set(p);
    };
    let p = *prefs.read();
    rsx! {
        Card {
            title: t("Video previews"),
            description: t("Play a game's trailer, muted, when you rest on it in the library."),
            Toggle {
                checked: p.previews,
                label: t("Video previews"),
                onchange: move |v| save(MediaPrefs { previews: v, ..p }),
            }
            Field {
                label: t("Attract mode"),
                hint: t("When the app sits idle with a controller, show trailers from the library until someone presses a button."),
                select {
                    value: "{p.attract_minutes}",
                    onchange: move |e| save(MediaPrefs { attract_minutes: e.value().parse().unwrap_or(5), ..p }),
                    for n in ATTRACT_CHOICES {
                        option { key: "{n}", value: "{n}", selected: n == p.attract_minutes,
                            if n == 0 { {t("Off")} } else { {t_with("After {n} minutes", &[("n", &n)])} }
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
    fn media_prefs_fall_back_per_field() {
        assert_eq!(
            clean(&Value::Null),
            MediaPrefs {
                previews: true,
                attract_minutes: 5
            }
        );
        assert_eq!(
            clean(&json!({ "previews": false, "attractMinutes": 7 })),
            MediaPrefs {
                previews: false,
                attract_minutes: 5
            }
        );
        assert_eq!(clean(&json!({ "attractMinutes": 0 })).attract_minutes, 0);
    }
}
