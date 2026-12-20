//! The family wall (pages/Screenshots.tsx): screenshots taken while playing or uploaded from a
//! phone, newest first, with emoji reactions, a picture view, uploads and older pages.

use dioxus::prelude::*;
use lootden_client::{Client, encode_component, with_query};
use serde_json::{Value, json};

use crate::Route;
use crate::components::{day_month, now_ms, parse_iso_ms};
use crate::pages::settings::ConfirmButton;

/// The reactions anyone can leave (shared `SCREENSHOT_REACTIONS`).
pub const REACTIONS: [&str; 6] = ["😂", "🔥", "😮", "❤️", "👏", "🏆"];

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

/// "just now", "5 min ago", "3 h ago", or the day.
pub fn ago(iso: &str) -> String {
    let mins = parse_iso_ms(iso)
        .map(|t| ((now_ms() - t) / 60_000.0).round() as i64)
        .unwrap_or(0);
    if mins < 1 {
        "just now".into()
    } else if mins < 60 {
        format!("{mins} min ago")
    } else if mins < 24 * 60 {
        format!("{} h ago", (mins as f64 / 60.0).round())
    } else {
        day_month(iso)
    }
}

#[component]
pub fn FamilyWall() -> Element {
    let client = use_context::<Client>();
    let mut shots = use_signal(|| None::<Vec<Value>>);
    let mut more = use_signal(|| true);
    let mut open = use_signal(|| None::<i64>);
    let mut error = use_signal(String::new);
    let load = use_callback({
        let client = client.clone();
        move |_| {
            let client = client.clone();
            spawn(async move {
                match client.get_json("/api/screenshots?limit=30").await {
                    Ok(v) => {
                        let l = v.as_array().cloned().unwrap_or_default();
                        more.set(l.len() == 30);
                        shots.set(Some(l));
                    }
                    Err(e) => error.set(e.message()),
                }
            });
        }
    });
    // At first, and again when someone shares or reacts.
    let live = crate::live::use_live();
    use_effect(move || {
        let _ = live.tick("screenshots");
        load.call(());
    });
    let older = {
        let client = client.clone();
        move |_| {
            let client = client.clone();
            let before = shots
                .read()
                .as_ref()
                .and_then(|l| l.last())
                .and_then(|x| x["id"].as_i64())
                .unwrap_or(0);
            spawn(async move {
                if let Ok(v) = client
                    .get_json(&with_query(
                        "/api/screenshots",
                        &[("before", &before.to_string()), ("limit", "30")],
                    ))
                    .await
                {
                    let l = v.as_array().cloned().unwrap_or_default();
                    more.set(l.len() == 30);
                    if let Some(all) = shots.write().as_mut() {
                        all.extend(l);
                    }
                }
            });
        }
    };
    // A reaction answers the screenshot as it is now.
    let update = use_callback(move |s: Value| {
        if let Some(all) = shots.write().as_mut()
            && let Some(x) = all.iter_mut().find(|x| x["id"] == s["id"])
        {
            *x = s;
        }
    });
    let list = shots.read().clone();
    let shown = open
        .read()
        .and_then(|id| list.as_ref().and_then(|l| l.iter().find(|x| x["id"] == id).cloned()));
    let delete = {
        let client = client.clone();
        move |id: i64| {
            let client = client.clone();
            spawn(async move {
                let _ = client
                    .send_json("DELETE", &format!("/api/screenshots/{id}"), None)
                    .await;
                open.set(None);
                load.call(());
            });
        }
    };
    rsx! {
        div { class: "screenshot-wall",
            header { class: "page-head",
                h1 { "📸 Family wall" }
                p { class: "muted",
                    if crate::native_renderer() {
                        "Press Ctrl+Shift+S while you play to share what's on screen."
                    } else {
                        "In the LootDen app, press Ctrl+Shift+S while you play to share what's on screen."
                    }
                    " Or upload a picture from this device."
                }
            }
            Uploader { on_done: load }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
            if list.as_ref().is_some_and(|l| l.is_empty()) {
                p { class: "muted", "No screenshots yet. Be the first!" }
            }
            div { class: "shot-grid",
                for shot in list.clone().unwrap_or_default() {
                    ShotCard { key: "{shot[\"id\"]}", shot: shot.clone(), on_open: move |id| open.set(Some(id)), on_change: update }
                }
            }
            if *more.read() && list.as_ref().is_some_and(|l| !l.is_empty()) {
                p {
                    button { class: "button", onclick: older, "Show older" }
                }
            }
            if let Some(shot) = shown {
                Lightbox { shot, on_close: move |_| open.set(None), on_change: update, on_delete: delete }
            }
        }
    }
}

#[component]
fn Reactions(shot: Value, on_change: Callback<Value>) -> Element {
    let client = use_context::<Client>();
    let id = shot["id"].as_i64().unwrap_or(0);
    let reactions = shot["reactions"].as_array().cloned().unwrap_or_default();
    rsx! {
        div { class: "shot-reactions",
            for e in REACTIONS {
                {
                    let r = reactions.iter().find(|x| x["emoji"] == e).cloned();
                    let mine = r.as_ref().is_some_and(|r| r["mine"] == true);
                    let client = client.clone();
                    rsx! {
                        button {
                            key: "{e}",
                            class: if mine { "reaction mine" } else { "reaction" },
                            aria_pressed: mine,
                            aria_label: "React {e}",
                            onclick: move |_| {
                                let client = client.clone();
                                spawn(async move {
                                    if let Ok(s) = client.send_json("POST", &format!("/api/screenshots/{id}/react"), Some(&json!({ "emoji": e }))).await {
                                        on_change.call(s);
                                    }
                                });
                            },
                            "{e}"
                            if let Some(r) = &r {
                                span { "{r[\"count\"]}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ShotCard(shot: Value, on_open: EventHandler<i64>, on_change: Callback<Value>) -> Element {
    let client = use_context::<Client>();
    let id = shot["id"].as_i64().unwrap_or(0);
    let by = shot["by"].clone();
    let name = s(&by, "name");
    let game = shot["game"].clone();
    let alt = match shot["caption"].as_str() {
        Some(c) => c.to_string(),
        None if !game.is_null() => format!("{name}'s screenshot from {}", s(&game, "title")),
        None => format!("{name}'s screenshot"),
    };
    rsx! {
        figure { class: "shot-card panel",
            button { class: "shot-open", aria_label: "Open {name}'s screenshot", onclick: move |_| on_open.call(id),
                img { src: client.url(&s(&shot, "imageUrl")), alt: "{alt}", loading: "lazy" }
            }
            figcaption {
                span { class: "shot-who",
                    img { src: client.url(&format!("/api/avatars/{}.svg", encode_component(&s(&by, "avatar")))), alt: "", width: 24, height: 24, class: "avatar" }
                    strong { "{name}" }
                    span { class: "muted small", "{ago(&s(&shot, \"createdAt\"))}" }
                }
                if !game.is_null() {
                    span { class: "small",
                        match game["id"].as_str() {
                            Some(gid) => rsx! { Link { to: Route::game(gid), "{s(&game, \"title\")}" } },
                            None => rsx! { "{s(&game, \"title\")}" },
                        }
                    }
                }
                if let Some(c) = shot["caption"].as_str() {
                    span { class: "small", "“{c}”" }
                }
                Reactions { shot: shot.clone(), on_change }
            }
        }
    }
}

#[component]
fn Lightbox(
    shot: Value,
    on_close: EventHandler<()>,
    on_change: Callback<Value>,
    on_delete: EventHandler<i64>,
) -> Element {
    let client = use_context::<Client>();
    let id = shot["id"].as_i64().unwrap_or(0);
    let url = client.url(&s(&shot, "imageUrl"));
    let game = shot["game"]["title"]
        .as_str()
        .map(|t| format!(" · {t}"))
        .unwrap_or_default();
    let caption = shot["caption"]
        .as_str()
        .map(|c| format!(" · “{c}”"))
        .unwrap_or_default();
    rsx! {
        div { class: "lightbox", role: "dialog", aria_modal: "true", aria_label: "Screenshot",
            div { class: "lightbox-body",
                img { src: "{url}", alt: "", class: "lightbox-image" }
                div { class: "shot-lightbox-bar",
                    span {
                        strong { "{s(&shot[\"by\"], \"name\")}" }
                        "{game}{caption}"
                    }
                    Reactions { shot: shot.clone(), on_change }
                    a { class: "button small", href: "{url}", download: "", "Download" }
                    if shot["canDelete"] == true {
                        ConfirmButton { label: "Delete", class: "button small danger", question: "Delete this screenshot?", onconfirm: move |_| on_delete.call(id) }
                    }
                    button { class: "button small", autofocus: true, onclick: move |_| on_close.call(()), "Close" }
                }
            }
        }
    }
}

#[component]
fn Uploader(on_done: Callback<()>) -> Element {
    let client = use_context::<Client>();
    let mut file = use_signal(|| None::<(String, Vec<u8>)>);
    let mut title = use_signal(String::new);
    let mut caption = use_signal(String::new);
    let mut msg = use_signal(|| None::<(String, bool)>);
    let mut busy = use_signal(|| false);
    let pick = move |e: FormEvent| {
        let files = e.files();
        spawn(async move {
            if let Some(f) = files.into_iter().next() {
                let name = f.name().to_lowercase();
                if let Ok(bytes) = f.read_bytes().await {
                    file.set(Some((name, bytes.to_vec())));
                }
            }
        });
    };
    let share = move |e: FormEvent| {
        e.prevent_default();
        let client = client.clone();
        let Some((name, bytes)) = file.read().clone() else {
            return;
        };
        let mime = if name.ends_with(".jpg") || name.ends_with(".jpeg") {
            "image/jpeg"
        } else if name.ends_with(".webp") {
            "image/webp"
        } else {
            "image/png"
        };
        let path = with_query(
            "/api/screenshots",
            &[("title", &title.read()), ("caption", &caption.read())],
        );
        spawn(async move {
            busy.set(true);
            match client.send_bytes::<Value>("POST", &path, bytes, mime).await {
                Ok(_) => {
                    msg.set(Some(("Shared! 📸".into(), false)));
                    file.set(None);
                    title.set(String::new());
                    caption.set(String::new());
                    on_done.call(());
                }
                Err(e) => msg.set(Some((e.message(), true))),
            }
            busy.set(false);
        });
    };
    rsx! {
        form { class: "inline-form shot-upload", onsubmit: share,
            input { r#type: "file", accept: "image/png,image/jpeg,image/webp", aria_label: "Picture", onchange: pick }
            input { value: "{title}", placeholder: "Game (optional)", maxlength: 200, aria_label: "Game", oninput: move |e| title.set(e.value()) }
            input { value: "{caption}", placeholder: "Say something (optional)", maxlength: 140, aria_label: "Caption", oninput: move |e| caption.set(e.value()) }
            button { class: "button primary", r#type: "submit", disabled: file.read().is_none() || *busy.read(), "Share" }
            if let Some((t, err)) = msg.read().clone() {
                span { class: if err { "error small" } else { "notice small" }, role: "status", "{t}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn says_how_long_ago() {
        assert_eq!(super::ago("2001-01-05T10:00:00Z"), "5 Jan");
    }
}
