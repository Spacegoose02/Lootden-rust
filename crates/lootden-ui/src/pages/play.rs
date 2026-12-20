//! Plays an emulated game in the browser (pages/PlayInBrowser.tsx): the server's player page
//! (`/api/games/{id}/play`) in a frame. Play time counts like the app's: today's limits and
//! bedtime apply before it starts, heads-ups come at 10, 5 and 1 minutes, a hard stop closes
//! it a minute after time's up, and the session is recorded when the page closes.

use dioxus::prelude::*;
use lootden_client::Client;
use lootden_shared::GameDetail;
use lootden_shared::family::{Allowance, seconds_left};

use crate::Route;
use crate::components::now_ms;

/// Time to save before a hard stop closes the game, as in the desktop app.
const GRACE_SECONDS: f64 = 60.0;

/// What a check of today's allowance says while the game runs.
#[derive(Debug, Clone, PartialEq)]
pub enum Check {
    Nothing,
    /// A heads-up at 10, 5 or 1 minutes left: the minutes to say.
    Warn(i64),
    /// Time's up (the first time it's seen).
    Up,
    /// A hard stop's minute to save is over: close the game.
    Close,
}

/// The TS player's check, as a pure step: `used` is this session's seconds (the server doesn't
/// count it yet), `warned` the heads-ups already given, `up_at` when time ran out.
pub fn check(a: &Allowance, used: f64, warned: &mut Vec<i64>, up_at: &mut Option<f64>, now: f64) -> Check {
    if !a.limited {
        return Check::Nothing;
    }
    let mut a2 = a.clone();
    a2.remaining_seconds = a.remaining_seconds.map(|r| r - used as i64);
    let Some(left) = seconds_left(&a2) else {
        return Check::Nothing;
    };
    if left > 0 {
        *up_at = None;
        let due: Vec<i64> = [10, 5, 1].into_iter().filter(|m| left <= m * 60).collect();
        if due.iter().any(|m| !warned.contains(m)) {
            warned.extend(due);
            return Check::Warn(((left as f64) / 60.0).ceil().max(1.0) as i64);
        }
        return Check::Nothing;
    }
    match *up_at {
        None => {
            *up_at = Some(now);
            Check::Up
        }
        Some(at) if a.hard_stop && now - at >= GRACE_SECONDS * 1000.0 => Check::Close,
        Some(_) => Check::Nothing,
    }
}

#[component]
pub fn PlayInBrowser(id: String) -> Element {
    let client = use_context::<Client>();
    let mut game = use_signal(|| None::<GameDetail>);
    let mut error = use_signal(String::new);
    let mut today = use_signal(|| None::<Option<Allowance>>);
    let mut notice = use_signal(String::new);
    let mut closed = use_signal(|| false);
    let id2 = id.clone();
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                match client.game(&id2).await {
                    Ok(g) => game.set(Some(g)),
                    Err(e) => error.set(e.message()),
                }
                let a = client.send_as::<Allowance>("GET", "/api/me/allowance", None).await.ok();
                today.set(Some(a));
            });
        }
    });
    let blocked = today
        .read()
        .clone()
        .flatten()
        .filter(|a| a.limited && !a.can_play)
        .map(|a| a.reason.unwrap_or_else(|| "No play time left today".into()));
    let running = game.read().is_some() && today.read().is_some() && blocked.is_none() && !*closed.read();

    // While it runs: heads-ups every 20 seconds, and the session reported when it ends.
    let id3 = id.clone();
    let poll = client.clone();
    use_effect(use_reactive!(|running| {
        if !running {
            return;
        }
        web::report_when_closed(&id3);
        let client = poll.clone();
        let started = now_ms();
        spawn(async move {
            let (mut warned, mut up_at) = (Vec::new(), None);
            loop {
                if *closed.peek() {
                    break;
                }
                if let Ok(a) = client.send_as::<Allowance>("GET", "/api/me/allowance", None).await {
                    let now = now_ms();
                    match check(&a, (now - started) / 1000.0, &mut warned, &mut up_at, now) {
                        Check::Nothing => {}
                        Check::Warn(m) => notice.set(format!(
                            "{m} minute{} of play time left. Time to find a save point!",
                            if m > 1 { "s" } else { "" }
                        )),
                        Check::Up => {
                            notice.set(if a.hard_stop {
                                format!("Time's up! Save your game now: it closes in {GRACE_SECONDS} seconds.")
                            } else {
                                "That's today's play time. Save and take a break!".into()
                            });
                            web::ask_to_save();
                        }
                        Check::Close => {
                            // Removing the frame saves once more (the player uploads on pagehide).
                            closed.set(true);
                            notice.set(a.reason.unwrap_or_else(|| "That's all the play time for today.".into()));
                            break;
                        }
                    }
                }
                crate::sleep(20_000).await;
            }
        });
    }));
    use_drop(web::report_now);

    if !error.read().is_empty() {
        return rsx! { p { class: "error", "{error}" } };
    }
    let g = game.read().clone();
    let info = g
        .as_ref()
        .map(|g| lootden_shared::emulation::platform_info(&g.summary.platform));
    let ps2 = info.as_ref().is_some_and(|p| p.browser_player.is_some());
    if crate::native_renderer() {
        return rsx! {
            p { class: "panel",
                "Games play in their emulator from the desktop app. "
                Link { to: Route::game(&id), {crate::t("Back to the game")} }
            }
        };
    }
    // Over plain http no browser isolates the page, so the emulator would only stop with a "service worker" message.
    if ps2 && !web::secure_context() {
        return rsx! {
            p { class: "panel",
                "PS2 in the browser needs LootDen opened over https (or on localhost), and this address is plain http. "
                a { href: "/games/{id}", {crate::t("Back to the game")} }
                " to play it in the desktop app or the Android app instead."
            }
        };
    }
    // PS2 (TabStationToo) needs this page cross-origin isolated, which only a full page load gives.
    if ps2 && web::reload_for_isolation() {
        return rsx! {};
    }
    let title = g.as_ref().map(|g| g.summary.title.clone()).unwrap_or_default();
    let how = if ps2 {
        "experimental · memory cards stay in this browser · click the TV to give it the keyboard"
    } else {
        "your save syncs with the desktop app · click the game to give it the controller"
    };
    rsx! {
        div { class: "play-browser",
            div { class: "inline play-bar",
                // This page is cross-origin isolated for PS2: leave it with a full page load so the rest of LootDen isn't.
                if ps2 {
                    a { href: "/games/{id}", class: "button", "← Back" }
                } else {
                    Link { to: Route::game(&id), class: "button", "← Back" }
                }
                strong { "{title}" }
                if let Some(p) = &info {
                    span { class: "muted small", "{p.name} in the browser · {how}" }
                }
                span { style: "flex: 1" }
                if !ps2 {
                    button { disabled: !running, onclick: move |_| web::ask_to_save(), "Sync save now" }
                }
                button { disabled: !running, onclick: move |_| web::fullscreen(), "Fullscreen" }
            }
            if !notice.read().is_empty() {
                p { class: "panel", role: "status", "⏱️ {notice}" }
            }
            if let Some(b) = blocked {
                p { class: "panel", "🌙 {b}" }
            } else if running {
                iframe {
                    class: "play-frame",
                    src: client.url(&format!("/api/games/{id}/play")),
                    title: if title.is_empty() { "Game".to_string() } else { title.clone() },
                    allow: "fullscreen; gamepad; autoplay; cross-origin-isolated",
                    allowfullscreen: true,
                    // Focused so keys and the controller go to the game, not LootDen's menus.
                    onload: move |_| web::focus_frame(),
                }
            } else if today.read().is_none() {
                p { class: "muted", "Loading…" }
            }
        }
    }
}

/// Whether a game can play in the browser: one file the emulator can load (TS `browserRomFile`).
pub fn plays_in_browser(g: &GameDetail) -> bool {
    let files: Vec<lootden_shared::emulation::IndexedFile> = g
        .files
        .iter()
        .map(|f| lootden_shared::emulation::IndexedFile {
            path: f.path.clone(),
            index: f.index,
        })
        .collect();
    lootden_shared::emulation::browser_rom_file(&files, &lootden_shared::emulation::platform_info(&g.summary.platform))
        .is_some()
}

/// On a game's page (GameDetail.tsx `PlayInBrowserButton`): EmulatorJS systems always offer
/// it. PS2 needs the server's player, a PS2 BIOS and the admin's switch, and https; its page is
/// cross-origin isolated, so it opens as a full page load.
#[component]
pub fn PlayInBrowserButton(game: GameDetail) -> Element {
    let client = use_context::<Client>();
    let ps2 = lootden_shared::emulation::platform_info(&game.summary.platform)
        .browser_player
        .is_some();
    let status = use_resource(move || {
        let client = client.clone();
        async move {
            if !ps2 {
                return None;
            }
            client.get_json("/api/emulation/ps2-browser").await.ok()
        }
    });
    let id = game.summary.id.clone();
    if crate::native_renderer() {
        return rsx! {};
    }
    if !ps2 {
        return rsx! {
            div { class: "inline",
                Link { class: "button primary", to: Route::from_path(&format!("/play/{id}")), "▶ Play in the browser" }
                span { class: "muted small", "Your save carries over to and from the desktop app." }
            }
        };
    }
    // Switched off or not in this image: nothing to offer. Only a missing BIOS is worth a word.
    let Some(st) = status.read().clone().flatten() else {
        return rsx! {};
    };
    if st["enabled"] != true || st["installed"] != true {
        return rsx! {};
    }
    if st["available"] != true {
        return rsx! { p { class: "muted small", "PS2 in the browser: {st[\"reason\"].as_str().unwrap_or_default()}" } };
    }
    if !web::secure_context() {
        return rsx! {
            p { class: "muted small",
                "PS2 in the browser needs LootDen opened over https, and this address is plain http, so the browser won't run the emulator. Use the desktop app, or open LootDen through an https address."
            }
        };
    }
    rsx! {
        div { class: "inline",
            a { class: "button primary", href: "/play/{id}", "▶ Play in the browser (experimental)" }
            span { class: "muted small", "Needs a fast PC with Chrome or Edge. Memory card saves stay in this browser; the desktop app plays PS2 best." }
        }
    }
}

/// The browser's side: the player frame, full screen, page isolation and the closing report.
#[cfg(feature = "web")]
mod web {
    use std::cell::RefCell;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::prelude::Closure;

    /// The running game's report: sends once, from the pagehide listener or on leaving the page.
    type Report = std::rc::Rc<dyn Fn()>;
    /// The pagehide listener and the report it calls.
    type Running = (Closure<dyn FnMut()>, Report);

    thread_local! {
        /// The pagehide listener and the report it calls, while a game runs.
        static REPORT: RefCell<Option<Running>> = const { RefCell::new(None) };
    }

    fn frame() -> Option<web_sys::HtmlIFrameElement> {
        web_sys::window()?
            .document()?
            .query_selector(".play-frame")
            .ok()??
            .dyn_into()
            .ok()
    }

    /// Asks the player to save (and upload the save) now.
    pub fn ask_to_save() {
        let origin = web_sys::window()
            .and_then(|w| w.location().origin().ok())
            .unwrap_or_default();
        if let Some(w) = frame().and_then(|f| f.content_window()) {
            let _ = w.post_message(&"lootden:save".into(), &origin);
        }
    }

    pub fn fullscreen() {
        if let Some(f) = frame() {
            let _ = f.request_fullscreen();
        }
    }

    pub fn focus_frame() {
        if let Some(f) = frame() {
            let _ = f.focus();
        }
    }

    pub fn secure_context() -> bool {
        web_sys::window().is_some_and(|w| w.is_secure_context())
    }

    /// True when the page is reloading to become cross-origin isolated. A reload within the
    /// last 10 seconds that didn't isolate it won't do better: then the emulator says why.
    pub fn reload_for_isolation() -> bool {
        let Some(w) = web_sys::window() else { return false };
        let isolated = js_sys::Reflect::get(&w, &"crossOriginIsolated".into())
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if isolated {
            return false;
        }
        let Some(store) = w.session_storage().ok().flatten() else {
            return false;
        };
        let last: f64 = store
            .get_item("lootden-isolate")
            .ok()
            .flatten()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.0);
        let now = js_sys::Date::now();
        if now - last <= 10_000.0 {
            return false;
        }
        let _ = store.set_item("lootden-isolate", &now.to_string());
        let _ = w.location().reload();
        true
    }

    /// Reports the session (`POST /api/me/activity`) when the page closes or the game ends.
    pub fn report_when_closed(id: &str) {
        report_now();
        let (id, started) = (id.to_string(), js_sys::Date::now());
        let done = std::cell::Cell::new(false);
        let report: Report = std::rc::Rc::new(move || {
            if done.replace(true) {
                return;
            }
            let seconds = ((js_sys::Date::now() - started) / 1000.0).round();
            if seconds < 1.0 {
                return;
            }
            let ended = String::from(js_sys::Date::new_0().to_iso_string());
            let body = serde_json::json!({ "gameId": id, "device": "Browser", "event": "played", "seconds": seconds as i64, "endedAt": ended });
            // A beacon still goes out while the page closes; the session cookie signs it in.
            let props = web_sys::BlobPropertyBag::new();
            props.set_type("application/json");
            let parts = js_sys::Array::of1(&body.to_string().into());
            if let (Some(w), Ok(blob)) = (
                web_sys::window(),
                web_sys::Blob::new_with_str_sequence_and_options(&parts, &props),
            ) {
                let _ = w.navigator().send_beacon_with_opt_blob("/api/me/activity", Some(&blob));
            }
        });
        let call = report.clone();
        let listener = Closure::<dyn FnMut()>::new(move || call());
        if let Some(w) = web_sys::window() {
            let _ = w.add_event_listener_with_callback("pagehide", listener.as_ref().unchecked_ref());
        }
        REPORT.with(|r| *r.borrow_mut() = Some((listener, report)));
    }

    /// Sends the report now (leaving the page inside the app) and stops listening.
    pub fn report_now() {
        if let Some((listener, report)) = REPORT.with(|r| r.borrow_mut().take()) {
            if let Some(w) = web_sys::window() {
                let _ = w.remove_event_listener_with_callback("pagehide", listener.as_ref().unchecked_ref());
            }
            report();
        }
    }
}

/// The desktop app plays games in their emulators instead.
#[cfg(not(feature = "web"))]
mod web {
    pub fn ask_to_save() {}
    pub fn fullscreen() {}
    pub fn focus_frame() {}
    pub fn secure_context() -> bool {
        false
    }
    pub fn reload_for_isolation() -> bool {
        false
    }
    pub fn report_when_closed(_id: &str) {}
    pub fn report_now() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowance(remaining: Option<i64>, hard_stop: bool) -> Allowance {
        serde_json::from_value(serde_json::json!({
            "limited": true, "date": "2026-12-20", "timeZone": "UTC", "usedSeconds": 0, "bonusSeconds": 0,
            "allowedSeconds": 3600, "remainingSeconds": remaining, "bedtime": null, "bedtimeNow": false,
            "bedtimeInSeconds": null, "hardStop": hard_stop, "canPlay": true, "reason": null,
        }))
        .unwrap()
    }

    #[test]
    fn warns_then_stops_like_the_ts_player() {
        let (mut warned, mut up) = (Vec::new(), None);
        // 9 minutes left once this session's 60 s count: the 10-minute heads-up, once.
        let a = allowance(Some(600), true);
        assert_eq!(check(&a, 60.0, &mut warned, &mut up, 0.0), Check::Warn(9));
        assert_eq!(check(&a, 61.0, &mut warned, &mut up, 0.0), Check::Nothing);
        // Out of time: time's up, then closed a minute later with a hard stop.
        let a = allowance(Some(100), true);
        assert_eq!(check(&a, 100.0, &mut warned, &mut up, 1_000.0), Check::Up);
        assert_eq!(check(&a, 120.0, &mut warned, &mut up, 30_000.0), Check::Nothing);
        assert_eq!(check(&a, 170.0, &mut warned, &mut up, 61_000.0), Check::Close);
        // Without a hard stop it never closes.
        let (mut warned, mut up) = (vec![10, 5, 1], None);
        let a = allowance(Some(0), false);
        assert_eq!(check(&a, 0.0, &mut warned, &mut up, 0.0), Check::Up);
        assert_eq!(check(&a, 0.0, &mut warned, &mut up, 999_000.0), Check::Nothing);
    }
}
