//! Admins' alerts in the top bar (components/AlertsBell.tsx): releases, finds, downloads,
//! imports, updates and scan results, with an unread count. Read again every 5 minutes (the
//! TS app also hears about new ones live; the event stream isn't wired here yet).

use dioxus::prelude::*;
use lootden_client::Client;
use serde_json::Value;

use crate::Route;

fn icon(kind: &str) -> &'static str {
    match kind {
        "released" => "🎉",
        "found" => "🔎",
        "grabbed" => "⬇️",
        "imported" => "✅",
        "updates" => "🔄",
        "flagged" => "🛡️",
        "sources" => "📰",
        "failed" => "⚠️",
        _ => "🔔",
    }
}

#[component]
pub fn AlertsBell() -> Element {
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let live = crate::live::use_live();
    let mut open = use_signal(|| false);
    let mut read_now = use_signal(|| false);
    let data = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            let _ = live.tick("alerts");
            async move { client.get_json("/api/alerts").await.unwrap_or(Value::Null) }
        }
    });
    use_future(move || async move {
        loop {
            crate::sleep(5 * 60_000).await;
            reload += 1;
        }
    });
    let d = data.read().clone().unwrap_or(Value::Null);
    let unread = if *read_now.read() {
        0
    } else {
        d["unread"].as_u64().unwrap_or(0)
    };
    let alerts = d["alerts"].as_array().cloned().unwrap_or_default();
    let toggle = move |_| {
        let was = *open.read();
        open.set(!was);
        if !was && unread > 0 {
            let client = client.clone();
            spawn(async move {
                if client.send_json("POST", "/api/alerts/read", None).await.is_ok() {
                    read_now.set(true);
                }
            });
        }
    };
    let label = if unread > 0 {
        format!("Alerts, {unread} new")
    } else {
        "Alerts".to_string()
    };
    rsx! {
        div { class: "alerts",
            button { class: "ghost bell", aria_label: "{label}", aria_expanded: *open.read(), onclick: toggle,
                svg { view_box: "0 0 24 24", width: "20", height: "20", "aria-hidden": "true",
                    path {
                        fill: "currentColor",
                        d: "M12 22a2.5 2.5 0 0 0 2.45-2h-4.9A2.5 2.5 0 0 0 12 22Zm7-6V11a7 7 0 0 0-5.5-6.84V3.5a1.5 1.5 0 0 0-3 0v.66A7 7 0 0 0 5 11v5l-2 2v1h18v-1l-2-2Z",
                    }
                }
                if unread > 0 {
                    span { class: "bell-count", if unread > 99 { "99+" } else { "{unread}" } }
                }
            }
            if *open.read() {
                div { class: "alerts-menu", role: "dialog", aria_label: "Alerts",
                    header {
                        strong { "Alerts" }
                        Link { to: Route::Settings { section: "safety".into() }, class: "small", onclick: move |_| open.set(false), "Alert settings" }
                    }
                    if alerts.is_empty() {
                        p { class: "muted small", "Nothing yet. Wishlist releases, finds, downloads, imports and updates show up here." }
                    } else {
                        ul {
                            for a in alerts.into_iter().take(30) {
                                {
                                    let title = a["title"].as_str().unwrap_or_default().to_string();
                                    let when = crate::pages::wall::ago(a["createdAt"].as_str().unwrap_or_default());
                                    let body = rsx! {
                                        span { aria_hidden: "true", "{icon(a[\"kind\"].as_str().unwrap_or_default())}" }
                                        span {
                                            strong { "{title}" }
                                            if let Some(b) = a["body"].as_str() {
                                                small { class: "muted", "{b}" }
                                            }
                                            small { class: "muted", "{when}" }
                                        }
                                    };
                                    rsx! {
                                        li { key: "{a[\"id\"]}", class: if a["read"] == true { "" } else { "unread" },
                                            match a["link"].as_str() {
                                                Some(l) => rsx! { Link { to: Route::from_path(l), onclick: move |_| open.set(false), {body} } },
                                                None => rsx! { div { {body} } },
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
}
