//! Requests (pages/Requests.tsx): anyone (kid profiles too) asks for a game and follows it from
//! waiting to ready; admins approve (onto the wanted list) or decline, and answer kids' bonus
//! time requests (PlayTime.tsx `TimeRequestsAdmin`). Everyone else sees their play time today
//! (`playtime::PlayTimeCard`).

use dioxus::prelude::*;
use lootden_client::Client;
use serde_json::{Value, json};

use crate::Route;
use crate::layout::{is_admin, use_me};

fn status_label(s: &str) -> &'static str {
    match s {
        "pending" => "Waiting for an admin",
        "searching" => "Approved · looking for it",
        "downloading" => "Downloading",
        "ready" => "Ready to play",
        "declined" => "Declined",
        _ => "",
    }
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

type Run = Callback<(&'static str, String, Option<Value>)>;

#[component]
pub fn Requests() -> Element {
    let admin = is_admin(&use_me());
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let list = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            async move { client.get_json("/api/requests").await.map_err(|e| e.message()) }
        }
    });
    let mut title = use_signal(String::new);
    let mut note = use_signal(String::new);
    let mut error = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let run: Run = use_callback({
        let client = client.clone();
        move |(method, path, body): (&'static str, String, Option<Value>)| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                if let Err(e) = client.send_json(method, &path, body.as_ref()).await {
                    error.set(e.message());
                }
                reload += 1;
                busy.set(false);
            });
        }
    });
    let b = *busy.read();
    let items: Option<Vec<Value>> = match &*list.read() {
        Some(Ok(v)) => Some(v.as_array().cloned().unwrap_or_default()),
        Some(Err(e)) => {
            if error.peek().is_empty() {
                return rsx! { p { class: "error", "{e}" } };
            }
            None
        }
        None => None,
    };
    let open: Vec<Value> = items
        .iter()
        .flatten()
        .filter(|r| r["status"] == "pending")
        .cloned()
        .collect();
    let rest: Vec<Value> = items
        .iter()
        .flatten()
        .filter(|r| r["status"] != "pending")
        .cloned()
        .collect();
    rsx! {
        div { class: "requests",
            h1 { "Requests" }
            if admin {
                TimeRequestsAdmin {}
            } else {
                crate::pages::playtime::PlayTimeCard {}
            }
            form {
                class: "panel request-form",
                "data-nav-zone": "",
                onsubmit: move |e| {
                    e.prevent_default();
                    let n = note.read().trim().to_string();
                    let body = json!({ "title": title.read().trim(), "note": if n.is_empty() { Value::Null } else { Value::String(n) } });
                    title.set(String::new());
                    note.set(String::new());
                    run.call(("POST", "/api/requests".into(), Some(body)));
                },
                h2 { "Ask for a game" }
                p { class: "muted small",
                    if admin {
                        "Requests from everyone land here for you to approve. Approving puts the game on the wanted list, where it's searched until it's in the library."
                    } else {
                        "An admin approves it, then LootDen looks for it. It shows here as ready once it's in the library."
                    }
                }
                div { class: "inline wrap",
                    input { placeholder: "Game name", value: "{title}", aria_label: "Game name", style: "flex: 2", oninput: move |e| title.set(e.value()) }
                    input { placeholder: "A note (optional)", value: "{note}", aria_label: "Note", style: "flex: 3", oninput: move |e| note.set(e.value()) }
                    button { class: "primary", r#type: "submit", disabled: b || title.read().trim().is_empty(), "Request it" }
                }
            }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
            match items {
                None => rsx! { p { class: "muted", "Loading…" } },
                Some(l) if l.is_empty() => rsx! { p { class: "muted", "No requests yet." } },
                Some(_) => rsx! {
                    if !open.is_empty() {
                        section {
                            h2 { class: "collection-title",
                                if admin { "Waiting for you " } else { "Waiting " }
                                span { class: "muted small", "{open.len()}" }
                            }
                            ul { class: "request-list", "data-nav-zone": "",
                                for r in open {
                                    RequestRow { key: "{r[\"id\"]}", r, admin, busy: b, run }
                                }
                            }
                        }
                    }
                    if !rest.is_empty() {
                        section {
                            h2 { class: "collection-title", "Approved and earlier" }
                            ul { class: "request-list", "data-nav-zone": "",
                                for r in rest {
                                    RequestRow { key: "{r[\"id\"]}", r, admin, busy: b, run }
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}

#[component]
fn RequestRow(r: Value, admin: bool, busy: bool, run: Run) -> Element {
    let client = use_context::<Client>();
    let mut declining = use_signal(|| false);
    let mut reason = use_signal(String::new);
    let id = r["id"].as_i64().unwrap_or(0);
    let status = s(&r, "status");
    let title = s(&r, "title");
    let initial: String = title.chars().take(1).collect();
    let mut meta = String::new();
    if admin {
        meta.push_str(&format!("{} · ", r["requestedBy"]["name"].as_str().unwrap_or_default()));
    }
    meta.push_str(s(&r, "createdAt").get(..10).unwrap_or_default());
    if !s(&r, "note").is_empty() {
        meta.push_str(&format!(" · “{}”", s(&r, "note")));
    }
    let library_id = s(&r, "libraryId");
    let removable = status == "pending" || (admin && status == "declined");
    rsx! {
        li { class: "request request-{status}",
            div { class: "request-art",
                match r["image"].as_str() {
                    Some(img) => rsx! { img { src: client.url(img), alt: "", loading: "lazy" } },
                    None => rsx! { span { "{initial}" } },
                }
            }
            div { class: "request-main",
                strong {
                    match r["url"].as_str() {
                        Some(u) => rsx! { a { href: "{u}", target: "_blank", rel: "noreferrer", "{title}" } },
                        None => rsx! { "{title}" },
                    }
                }
                span { class: "muted small", "{meta}" }
                if status == "declined" && !s(&r, "reason").is_empty() {
                    span { class: "muted small", "Why: {s(&r, \"reason\")}" }
                }
                if *declining.read() {
                    form {
                        class: "inline",
                        onsubmit: move |e| {
                            e.prevent_default();
                            run.call(("POST", format!("/api/requests/{id}/decline"), Some(json!({ "reason": reason.read().clone() }))));
                            declining.set(false);
                            reason.set(String::new());
                        },
                        input { autofocus: true, placeholder: "Why not? (optional, they'll see it)", value: "{reason}", aria_label: "Reason", oninput: move |e| reason.set(e.value()) }
                        button { class: "secondary small", r#type: "submit", disabled: busy, "Decline" }
                        button { r#type: "button", class: "ghost small", onclick: move |_| declining.set(false), "Cancel" }
                    }
                }
            }
            span { class: "request-status status-{status}", "{status_label(&status)}" }
            span { class: "request-actions",
                if !library_id.is_empty() {
                    Link { class: "button primary small", to: Route::game(&library_id), "Open" }
                }
                if admin && status == "pending" {
                    button { class: "primary small", disabled: busy, onclick: move |_| run.call(("POST", format!("/api/requests/{id}/approve"), None)), "Approve" }
                    button { class: "ghost small", disabled: busy, onclick: move |_| declining.set(true), "Decline" }
                }
                if removable {
                    button {
                        class: "ghost small",
                        disabled: busy,
                        title: if admin && status == "declined" { "Remove it from the list" } else { "Withdraw the request" },
                        onclick: move |_| run.call(("DELETE", format!("/api/requests/{id}"), None)),
                        if status == "pending" && !admin { "Withdraw" } else { "Remove" }
                    }
                }
            }
        }
    }
}

/// Admins: kids' requests for bonus play time.
#[component]
fn TimeRequestsAdmin() -> Element {
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let list = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            async move { client.get_json("/api/time-requests").await.map_err(|e| e.message()) }
        }
    });
    let mut error = use_signal(String::new);
    let run = use_callback(move |(path, body): (String, Option<Value>)| {
        let client = client.clone();
        spawn(async move {
            if let Err(e) = client.send_json("POST", &path, body.as_ref()).await {
                error.set(e.message());
            }
            reload += 1;
        });
    });
    let items: Vec<Value> = match &*list.read() {
        Some(Ok(v)) => v.as_array().cloned().unwrap_or_default(),
        Some(Err(e)) => return rsx! { p { class: "error", "{e}" } },
        None => Vec::new(),
    };
    if items.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "panel time-requests",
            h2 { "Bonus time" }
            if !error.read().is_empty() {
                p { class: "error small", "{error}" }
            }
            ul { class: "list",
                for r in items {
                    {
                        let id = r["id"].as_i64().unwrap_or(0);
                        let minutes = r["minutes"].as_i64().unwrap_or(0);
                        let state = s(&r, "state");
                        let when = s(&r, "createdAt").get(..16).unwrap_or_default().replace('T', " ");
                        rsx! {
                            li { key: "{id}", class: "time-request state-{state}",
                                span {
                                    strong { "{s(&r, \"name\")}" }
                                    " asked for "
                                    strong { "{minutes} minutes" }
                                    if !s(&r, "note").is_empty() {
                                        span { class: "muted", " · “{s(&r, \"note\")}”" }
                                    }
                                    small { class: "muted", " · {when}" }
                                }
                                if state == "pending" {
                                    span { class: "inline",
                                        button { class: "primary small", onclick: move |_| run.call((format!("/api/time-requests/{id}/approve"), Some(json!({})))), "Yes" }
                                        if minutes > 10 {
                                            button {
                                                class: "secondary small",
                                                onclick: move |_| run.call((format!("/api/time-requests/{id}/approve"), Some(json!({ "minutes": (minutes as f64 / 2.0).round().max(5.0) as i64 })))),
                                                "Half"
                                            }
                                        }
                                        button { class: "ghost small", onclick: move |_| run.call((format!("/api/time-requests/{id}/decline"), None)), "No" }
                                    }
                                } else {
                                    span { class: if state == "approved" { "pill good" } else { "pill muted" },
                                        if state == "approved" { "Granted" } else { "Not today" }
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
