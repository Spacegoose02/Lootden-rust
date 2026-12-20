//! Release sources: Settings, Release sources (pages/Settings.tsx `SourcesSection`) and what
//! they list on Discover (components/SourceReleases.tsx).

use std::collections::HashMap;

use dioxus::prelude::*;
use lootden_client::Client;
use serde_json::{Value, json};

use crate::pages::settings::Say;
use crate::{Query, Route};

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

#[component]
pub fn SourcesSection(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut list = use_signal(|| None::<Vec<Value>>);
    use_hook(move || {
        spawn(async move {
            match client.get_json("/api/sources").await {
                Ok(v) => list.set(Some(v.as_array().cloned().unwrap_or_default())),
                Err(e) => say.call((e.message(), true)),
            }
        });
    });
    let Some(all) = list.read().clone() else {
        return rsx! { p { class: "muted", "Loading…" } };
    };
    rsx! {
        p { class: "muted small settings-intro",
            "Sources list newly released games. LootDen checks the ones you switch on every half hour, shows what they list on Discover, and alerts you when a wishlist game appears. To add your own, see "
            code { "crates/lootden-server/src/sources" }
            "."
        }
        for src in all {
            SourceCard { key: "{s(&src, \"id\")}", source: src, say, list }
        }
    }
}

#[component]
fn SourceCard(source: Value, say: Say, list: Signal<Option<Vec<Value>>>) -> Element {
    let client = use_context::<Client>();
    let cfg = source["config"].clone();
    let mut c = use_signal(|| cfg.clone());
    let mut hosts = use_signal(|| {
        cfg["extraHosts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|h| h.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    });
    let mut busy = use_signal(|| false);
    let id = s(&source, "id");
    let payload = move || {
        let mut p = c.read().clone();
        p["extraHosts"] = json!(
            hosts
                .read()
                .split([',', ' '])
                .filter(|h| !h.is_empty())
                .collect::<Vec<_>>()
        );
        p
    };
    let save = use_callback({
        let (client, id) = (client.clone(), id.clone());
        move |check: bool| {
            let (client, id) = (client.clone(), id.clone());
            let body = payload();
            spawn(async move {
                busy.set(true);
                let r = async {
                    let v = client
                        .send_json("PUT", &format!("/api/sources/{id}"), Some(&body))
                        .await?;
                    let name = s(&v, "name");
                    if let Some(l) = list.write().as_mut()
                        && let Some(x) = l.iter_mut().find(|x| x["id"] == v["id"])
                    {
                        *x = v;
                    }
                    if !check {
                        return Ok(format!("{name} saved"));
                    }
                    let r = client
                        .send_json("POST", &format!("/api/sources/{id}/test"), None)
                        .await?;
                    list.set(r["sources"].as_array().cloned());
                    Ok::<_, lootden_client::Error>(format!("{name}: {}", s(&r, "message")))
                }
                .await;
                match r {
                    Ok(m) => say.call((m, false)),
                    Err(e) => say.call((e.message(), true)),
                }
                busy.set(false);
            });
        }
    });
    let st = source["status"].clone();
    let cur = c.read().clone();
    let enabled = cur["enabled"] == true;
    let name = s(&source, "name");
    let default_name = s(&source, "defaultName");
    let description = if name != default_name {
        format!("{default_name}. {}", s(&source, "description"))
    } else {
        s(&source, "description")
    };
    let (pill_class, pill) = if !enabled {
        ("pill muted", "Off".to_string())
    } else if !st["error"].is_null() {
        ("pill bad", "Failing".to_string())
    } else {
        ("pill good", format!("On · {} listed", st["items"]))
    };
    let b = *busy.read();
    let mut set = move |k: &str, v: Value| {
        c.write()[k] = v;
    };
    let default_base = s(&source, "defaultBaseUrl");
    rsx! {
        section { class: "panel",
            div { class: "inline", style: "justify-content: space-between",
                h3 { "{name} " span { class: "{pill_class}", "{pill}" } }
                span { class: "inline",
                    button { class: "ghost", disabled: b || s(&cur, "baseUrl").is_empty(), onclick: move |_| save.call(true), "Save and check now" }
                    button { class: "primary", disabled: b, onclick: move |_| save.call(false), "Save" }
                }
            }
            p { class: "muted small", "{description}" }
            label { class: "check",
                input { r#type: "checkbox", checked: enabled, onchange: move |e| set("enabled", json!(e.checked())) }
                "Use this source"
            }
            div { class: "field-grid",
                if source["nameable"] == true {
                    label { class: "field",
                        span { class: "field-label", "Name (optional)" }
                        input { placeholder: "{default_name}", maxlength: 80, value: "{s(&cur, \"displayName\")}", oninput: move |e| set("displayName", json!(e.value())) }
                        small { class: "muted", "Shown on Discover and in alerts" }
                    }
                }
                label { class: "field",
                    span { class: "field-label", "Address" }
                    input {
                        placeholder: if default_base.is_empty() { "https://example.com/releases.json".to_string() } else { default_base.clone() },
                        value: "{s(&cur, \"baseUrl\")}",
                        oninput: move |e| set("baseUrl", json!(e.value())),
                    }
                    small { class: "muted",
                        {if default_base.is_empty() { "The feed or API address".to_string() } else { format!("Default: {default_base}") }}
                    }
                }
                if source["needsKey"] == true {
                    label { class: "field",
                        span { class: "field-label", "API key (optional)" }
                        input { r#type: "password", value: "{s(&cur, \"apiKey\")}", oninput: move |e| set("apiKey", json!(e.value())) }
                        small { class: "muted", "Sent as a Bearer token" }
                    }
                }
                label { class: "field",
                    span { class: "field-label", "Requests per minute" }
                    input { r#type: "number", min: 1, max: 120, value: "{cur[\"perMinute\"]}", oninput: move |e| set("perMinute", json!(e.value().parse::<f64>().unwrap_or(0.0))) }
                }
                label { class: "field",
                    span { class: "field-label", "Requests per hour" }
                    input { r#type: "number", min: 1, max: 5000, value: "{cur[\"perHour\"]}", oninput: move |e| set("perHour", json!(e.value().parse::<f64>().unwrap_or(0.0))) }
                }
                label { class: "field",
                    span { class: "field-label", "Extra hosts (optional)" }
                    input { placeholder: "api.example.com", value: "{hosts}", oninput: move |e| hosts.set(e.value()) }
                    small { class: "muted", "Other domains this source may call, comma separated" }
                }
            }
            label { class: "check", title: "Allow a 192.168.x.x or .lan address. Leave off for internet sources.",
                input { r#type: "checkbox", checked: cur["onMyNetwork"] == true, onchange: move |e| set("onMyNetwork", json!(e.checked())) }
                "On my network"
            }
            if !st["lastRunAt"].is_null() || !st["error"].is_null() {
                p { class: if st["error"].is_null() { "small muted" } else { "small error" },
                    {
                        let what = st["error"].as_str().map(String::from).unwrap_or_else(|| {
                            format!("Checked {}", s(&st, "lastRunAt").get(..16).unwrap_or_default().replace('T', " "))
                        });
                        format!("{what} · {} requests this hour", st["usedThisHour"])
                    }
                }
            }
        }
    }
}

/// "Source · 12 Oct · Store: GOG · Price: 9.99".
fn meta(r: &Value) -> String {
    let date = r["date"]
        .as_str()
        .map(|d| crate::components::day_month(d.get(..10).unwrap_or(d)));
    let details = r["details"]
        .as_object()
        .map(|d| {
            d.iter()
                .map(|(k, v)| format!("{k}: {}", v.as_str().unwrap_or_default()))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    [Some(s(r, "sourceName")), date]
        .into_iter()
        .flatten()
        .chain(details)
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Discover: what the release sources listed lately. Hidden when none are on.
#[component]
pub fn SourceReleases(admin: bool) -> Element {
    let client = use_context::<Client>();
    let items = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            async move {
                client
                    .get_json("/api/sources/latest?limit=40")
                    .await
                    .ok()
                    .and_then(|v| v.as_array().cloned())
                    .unwrap_or_default()
            }
        }
    });
    // Per release: busy while starting, then what the server said (or why it couldn't).
    let mut state = use_signal(HashMap::<String, (bool, Option<String>, Option<String>)>::new);
    let list = items.read().clone().unwrap_or_default();
    if list.is_empty() {
        return rsx! {};
    }
    let download = use_callback(move |id: String| {
        let client = client.clone();
        state.write().insert(id.clone(), (true, None, None));
        spawn(async move {
            let r = client
                .send_json("POST", "/api/sources/download", Some(&json!({ "id": id })))
                .await;
            state.write().insert(
                id,
                match r {
                    Ok(v) => (false, Some(s(&v, "message")), None),
                    Err(e) => (false, None, Some(e.message())),
                },
            );
        });
    });
    rsx! {
        section { class: "row source-releases",
            div { class: "row-head",
                h2 { "From your sources" }
                if admin {
                    Link { to: Route::Settings { section: "sources".into() }, class: "muted small", "Sources" }
                }
            }
            ul { class: "source-list",
                for r in list {
                    {
                        let id = s(&r, "id");
                        let title = s(&r, "title");
                        let initial: String = title.chars().take(1).collect();
                        let m = meta(&r);
                        let st = state.read().get(&id).cloned().unwrap_or((false, None, None));
                        let has_links = r["downloads"].as_array().is_some_and(|d| !d.is_empty());
                        let hint = r["downloads"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|d| [d["title"].as_str(), d["size"].as_str()].into_iter().flatten().collect::<Vec<_>>().join(" · "))
                            .collect::<Vec<_>>()
                            .join("\n");
                        let id2 = id.clone();
                        rsx! {
                            li { key: "{id}",
                                match r["image"].as_str() {
                                    Some(i) => rsx! { img { src: "{i}", alt: "", loading: "lazy", referrerpolicy: "no-referrer" } },
                                    None => rsx! { span { class: "source-blank", "{initial}" } },
                                }
                                span { class: "source-body",
                                    match r["url"].as_str() {
                                        Some(u) => rsx! { a { href: "{u}", target: "_blank", rel: "noreferrer", title: "{title}", strong { "{title}" } } },
                                        None => rsx! { strong { title: "{title}", "{title}" } },
                                    }
                                    small { class: "muted", title: "{m}", "{m}" }
                                    if let Some(e) = &st.2 {
                                        small { class: "error small", "{e}" }
                                    }
                                    if let Some(ok) = &st.1 {
                                        small { class: "notice small", "{ok}" }
                                    }
                                }
                                if admin && has_links {
                                    button {
                                        r#type: "button",
                                        class: "button small",
                                        disabled: st.0 || st.1.is_some(),
                                        title: "{hint}",
                                        onclick: move |_| download.call(id2.clone()),
                                        if st.0 { "Starting…" } else if st.1.is_some() { "Added" } else { "Download" }
                                    }
                                } else {
                                    Link { class: "button small ghost", to: Route::Discover { query: Query::from_pairs(&[("q", &title)]) }, "Look up" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
