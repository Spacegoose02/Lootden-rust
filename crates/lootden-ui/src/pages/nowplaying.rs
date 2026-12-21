//! Home's family strips (components/NowPlaying.tsx): "Playing now", who plays what on which PC
//! with the play time left, where grown-ups can send a message, add time or close the game; and
//! the next game night as a one-line banner.

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use lootden_shared::presence::{NowPlaying, played_for};
use serde_json::{Value, json};

use crate::Route;
use crate::components::{now_ms, parse_iso_ms};
use crate::layout::avatar_url;
use crate::pages::settings::ConfirmButton;

const QUICK_MESSAGES: [&str; 4] = [
    "Dinner time!",
    "5 more minutes, then save your game",
    "Time for homework",
    "Come say goodnight",
];

/// "12 min left", "1 h 5 min left".
pub fn minutes_left(seconds: f64) -> String {
    let m = (seconds / 60.0).floor() as i64;
    if m >= 60 {
        format!("{} h {} min left", m / 60, m % 60)
    } else {
        format!("{m} min left")
    }
}

/// The time left now, counted down from when the server answered.
pub fn left_now(remaining: Option<i64>, fetched_ms: f64, now: f64) -> Option<f64> {
    remaining.map(|r| (r as f64 - (now - fetched_ms) / 1000.0).max(0.0))
}

/// "Playing now" on Home.
#[component]
pub fn NowPlayingStrip() -> Element {
    let client = use_context::<Client>();
    // The list and when it arrived, so time left can count down between refreshes.
    let mut list = use_signal(|| (Vec::<NowPlaying>::new(), 0.0f64));
    let mut tick = use_signal(|| 0u32);
    let mut open = use_signal(|| None::<String>);
    let mut note = use_signal(|| None::<(String, bool)>);
    let load = use_callback({
        let client = client.clone();
        move |_| {
            let client = client.clone();
            spawn(async move {
                let l = match client.get_json("/api/family/now-playing").await {
                    Ok(v) => serde_json::from_value(v).unwrap_or_default(),
                    Err(_) => Vec::new(),
                };
                list.set((l, now_ms()));
            });
        }
    });
    // At first and whenever someone starts or stops a game.
    let live = crate::live::use_live();
    use_effect(move || {
        let _ = live.tick("playing");
        load.call(());
    });
    // Minutes played and left move on their own; the list itself comes with live events, and
    // every two minutes in case they're missed (the desktop app has no event stream yet).
    use_future(move || async move {
        let mut n = 0u32;
        loop {
            crate::sleep(30_000).await;
            n += 1;
            tick += 1;
            if n.is_multiple_of(4) {
                load.call(());
            }
        }
    });
    let run = use_callback({
        let client = client.clone();
        move |(method_path, body, done): (String, Value, String)| {
            let client = client.clone();
            spawn(async move {
                match client.send_json("POST", &method_path, Some(&body)).await {
                    Ok(_) => {
                        note.set(Some((done, false)));
                        open.set(None);
                        load.call(());
                    }
                    Err(e) => note.set(Some((e.message(), true))),
                }
            });
        }
    });
    let _ = tick();
    let (items, fetched) = list.read().clone();
    if items.is_empty() {
        return rsx! {};
    }
    let now = now_ms();
    rsx! {
        section { class: "row now-playing", aria_label: "Playing now",
            div { class: "row-head",
                h2 {
                    span { class: "live-dot", aria_hidden: "true" }
                    " Playing now"
                }
                if let Some((text, error)) = note.read().clone() {
                    span { class: if error { "error small" } else { "muted small" }, role: "status", "{text}" }
                }
            }
            div { class: "now-playing-list",
                for p in items {
                    {
                        let key = format!("{}|{}|{}", p.device, p.game_id, p.user_id);
                        let left = left_now(p.remaining_seconds, fetched, now);
                        let played = parse_iso_ms(&p.started_at).map(|t| played_for((now - t) as i64));
                        let meta = [p.store.clone(), Some(p.device.clone()), played]
                            .into_iter()
                            .flatten()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · ");
                        let cover = rsx! {
                            match &p.cover_url {
                                Some(c) => rsx! { img { src: client.url(c), alt: "", loading: "lazy", class: "now-playing-cover" } },
                                None => rsx! { span { class: "now-playing-cover blank", aria_hidden: "true", "🎮" } },
                            }
                        };
                        let is_open = open.read().as_deref() == Some(key.as_str());
                        let dev = encode_component(&p.device);
                        rsx! {
                            article { key: "{key}", class: "now-playing-card panel",
                                match &p.href {
                                    Some(h) => rsx! { Link { to: Route::from_path(h), tabindex: "-1", {cover} } },
                                    None => cover,
                                }
                                div { class: "now-playing-body",
                                    p { class: "now-playing-who",
                                        img { src: client.url(&avatar_url(&p.avatar)), alt: "", width: "28", height: "28", class: "avatar" }
                                        strong { "{p.name}" }
                                    }
                                    p { class: "now-playing-title",
                                        match &p.href {
                                            Some(h) => rsx! { Link { to: Route::from_path(h), "{p.title}" } },
                                            None => rsx! { "{p.title}" },
                                        }
                                    }
                                    p { class: "muted small", "{meta}" }
                                    if let Some(l) = left {
                                        p { class: if l < 600.0 { "small warn-text" } else { "small muted" }, "{minutes_left(l)}" }
                                    }
                                    if p.can_control {
                                        div { class: "now-playing-actions",
                                            button {
                                                class: "button small",
                                                aria_expanded: is_open,
                                                onclick: {
                                                    let key = key.clone();
                                                    move |_| open.set(if is_open { None } else { Some(key.clone()) })
                                                },
                                                "Message"
                                            }
                                            button {
                                                class: "button small",
                                                onclick: {
                                                    let (id, name) = (p.user_id, p.name.clone());
                                                    move |_| run.call((
                                                        format!("/api/family/now-playing/{id}/bonus"),
                                                        json!({ "minutes": 15 }),
                                                        format!("Gave {name} 15 more minutes"),
                                                    ))
                                                },
                                                "+15 min"
                                            }
                                            if !p.game_id.is_empty() {
                                                ConfirmButton {
                                                    label: "Close game",
                                                    class: "button small danger",
                                                    question: format!("Close {} on {}? {} gets a minute's warning to save.", p.title, p.device, p.name),
                                                    onconfirm: {
                                                        let (dev, game, title) = (dev.clone(), p.game_id.clone(), p.title.clone());
                                                        move |_| run.call((
                                                            format!("/api/pcs/{dev}/close"),
                                                            json!({ "gameId": game }),
                                                            format!("Closing {title} in a minute"),
                                                        ))
                                                    },
                                                }
                                            }
                                        }
                                    }
                                    if is_open {
                                        MessageForm {
                                            on_send: {
                                                let (dev, device) = (dev.clone(), p.device.clone());
                                                move |text: String| run.call((
                                                    format!("/api/pcs/{dev}/message"),
                                                    json!({ "text": text }),
                                                    format!("Sent to {device}"),
                                                ))
                                            },
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn MessageForm(on_send: EventHandler<String>) -> Element {
    let mut text = use_signal(String::new);
    let trimmed = text.read().trim().to_string();
    rsx! {
        form {
            class: "now-playing-message",
            onsubmit: move |e| {
                e.prevent_default();
                let t = text.read().trim().to_string();
                if !t.is_empty() {
                    on_send.call(t);
                }
            },
            div { class: "chips",
                for m in QUICK_MESSAGES {
                    button { key: "{m}", r#type: "button", class: "chip", onclick: move |_| on_send.call(m.to_string()), "{m}" }
                }
            }
            input {
                value: "{text}",
                oninput: move |e| text.set(e.value()),
                placeholder: "Or type a message",
                maxlength: "160",
                aria_label: "Message",
            }
            button { class: "button small primary", r#type: "submit", disabled: trimmed.is_empty(), "Send" }
        }
    }
}

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// "Friday 26 Dec" for a YYYY-MM-DD date.
pub fn night_day(date: &str) -> String {
    let Some(ms) = parse_iso_ms(&format!("{date}T12:00:00Z")) else {
        return date.to_string();
    };
    let days = (ms / 86_400_000.0).floor() as i64;
    let wd = WEEKDAYS[(days + 4).rem_euclid(7) as usize];
    let m: usize = date.get(5..7).and_then(|x| x.parse().ok()).unwrap_or(1);
    let d: u32 = date.get(8..10).and_then(|x| x.parse().ok()).unwrap_or(1);
    format!("{wd} {d} {}", MONTHS[m.clamp(1, 12) - 1])
}

/// Home: the next game night, as a one-line banner.
#[component]
pub fn NextGameNight() -> Element {
    let client = use_context::<Client>();
    let data = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            async move { client.get_json("/api/game-nights").await.ok() }
        }
    });
    let Some(next) = data
        .read()
        .clone()
        .flatten()
        .and_then(|d| d["upcoming"].get(0).cloned())
    else {
        return rsx! {};
    };
    let s = |k: &str| next[k].as_str().unwrap_or_default().to_string();
    let game = next["game"]["title"]
        .as_str()
        .map(|t| format!(" · {t}"))
        .unwrap_or_default();
    let players = next["players"].as_array().cloned().unwrap_or_default();
    rsx! {
        Link { to: Route::from_path("/game-night"), class: "next-game-night panel",
            span { aria_hidden: "true", "🎲" }
            span {
                strong { "{s(\"title\")}" }
                " · {night_day(&s(\"date\"))} at {s(\"time\")}{game}"
            }
            span { class: "game-night-players",
                for p in players {
                    {
                        let name = p["name"].as_str().unwrap_or_default().to_string();
                        let avatar = client.url(&avatar_url(p["avatar"].as_str().unwrap_or_default()));
                        rsx! {
                            img { key: "{p[\"id\"]}", src: avatar, alt: "{name}", title: "{name}", width: "24", height: "24", class: "avatar" }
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
    fn says_time_left() {
        assert_eq!(minutes_left(59.0), "0 min left");
        assert_eq!(minutes_left(25.0 * 60.0 + 30.0), "25 min left");
        assert_eq!(minutes_left(65.0 * 60.0), "1 h 5 min left");
    }

    #[test]
    fn counts_down_from_the_answer() {
        assert_eq!(left_now(None, 0.0, 1000.0), None);
        assert_eq!(left_now(Some(600), 1000.0, 61_000.0), Some(540.0));
        assert_eq!(left_now(Some(10), 0.0, 60_000.0), Some(0.0));
    }

    #[test]
    fn names_the_night() {
        assert_eq!(night_day("2026-12-25"), "Friday 25 Dec");
    }
}
