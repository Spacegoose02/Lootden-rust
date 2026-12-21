//! This person's favourites, hidden games, tags and custom fields (components/Marks.tsx):
//! loaded once by the page frame and shared by every page, the ♥ Favourite and Hide buttons, the
//! tags and fields panel on a game's page, and the bar for changing many games at once.

use std::collections::HashMap;

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use lootden_shared::organize::GameMarks;
use serde_json::{Value, json};

use crate::pages::views::BACKLOG;

/// Everyone's marks for the person signed in, by game key (a library id or `store:<addon>:<id>`).
/// None until the first answer.
#[derive(Clone, Copy)]
pub struct Marks(pub Signal<Option<HashMap<String, GameMarks>>>);

impl Marks {
    pub fn get(&self, key: &str) -> GameMarks {
        self.0
            .read()
            .as_ref()
            .and_then(|m| m.get(key).cloned())
            .unwrap_or_default()
    }

    pub fn ready(&self) -> bool {
        self.0.read().is_some()
    }

    pub fn all(&self) -> HashMap<String, GameMarks> {
        self.0.read().clone().unwrap_or_default()
    }
}

/// Loads the marks (from the page frame); a service token or an error means none.
pub fn provide_marks() {
    let client = use_context::<Client>();
    let marks = use_context_provider(|| Marks(Signal::new(None)));
    use_hook(move || reload(client, marks));
}

fn reload(client: Client, mut marks: Marks) {
    spawn(async move {
        let got = client
            .send_as::<HashMap<String, GameMarks>>("GET", "/api/me/marks", None)
            .await
            .unwrap_or_default();
        marks.0.set(Some(got));
    });
}

pub fn use_marks() -> Marks {
    use_context::<Marks>()
}

/// Changes one game's marks; the answer replaces them in the shared copy.
fn set_marks(client: Client, mut marks: Marks, key: String, patch: Value, error: Option<Signal<String>>) {
    spawn(async move {
        let path = format!("/api/me/marks/{}", encode_component(&key));
        match client.send_as::<GameMarks>("PATCH", &path, Some(&patch)).await {
            Ok(next) => {
                if let Some(map) = marks.0.write().as_mut() {
                    map.insert(key, next);
                }
                if let Some(mut e) = error {
                    e.set(String::new());
                }
            }
            Err(e) => {
                if let Some(mut s) = error {
                    s.set(e.message());
                }
            }
        }
    });
}

/// Every tag this person has used, most used first.
pub fn tag_list(all: &HashMap<String, GameMarks>) -> Vec<String> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for m in all.values() {
        for t in &m.tags {
            match counts.iter_mut().find(|(n, _)| n == t) {
                Some(c) => c.1 += 1,
                None => counts.push((t.clone(), 1)),
            }
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    counts.into_iter().map(|(t, _)| t).collect()
}

/// Whether a game passes the library's mark filters: `hidden` is "" (leave hidden out), "1"
/// (show them too) or "only"; `tag` matches without case.
pub fn passes(m: &GameMarks, hidden: &str, favourites: bool, tag: &str) -> bool {
    let hidden_ok = match hidden {
        "only" => m.hidden,
        "1" => true,
        _ => !m.hidden,
    };
    hidden_ok
        && (!favourites || m.favourite)
        && (tag.is_empty() || m.tags.iter().any(|t| t.to_lowercase() == tag.to_lowercase()))
}

/// ♥ Favourite and Hide buttons for a game page.
#[component]
pub fn MarkButtons(game_key: String) -> Element {
    let marks = use_marks();
    let client = use_context::<Client>();
    if !marks.ready() {
        return rsx! {};
    }
    let m = marks.get(&game_key);
    let (k1, k2) = (game_key.clone(), game_key.clone());
    let c2 = client.clone();
    rsx! {
        button {
            class: if m.favourite { "secondary active" } else { "ghost" },
            aria_pressed: m.favourite,
            onclick: move |_| set_marks(client.clone(), marks, k1.clone(), json!({ "favourite": !m.favourite }), None),
            if m.favourite { "♥ Favourite" } else { "♡ Favourite" }
        }
        button {
            class: "ghost",
            aria_pressed: m.hidden,
            title: "Hidden games stay out of the library and shelves until you show hidden games",
            onclick: move |_| set_marks(c2.clone(), marks, k2.clone(), json!({ "hidden": !m.hidden }), None),
            if m.hidden { "Unhide" } else { "Hide" }
        }
    }
}

/// Tags and custom fields on a game page.
#[component]
pub fn TagsPanel(game_key: String) -> Element {
    let marks = use_marks();
    let client = use_context::<Client>();
    let mut tag = use_signal(String::new);
    let mut field_name = use_signal(String::new);
    let mut field_value = use_signal(String::new);
    let error = use_signal(String::new);
    if !marks.ready() {
        return rsx! {};
    }
    let m = marks.get(&game_key);
    let known: Vec<String> = tag_list(&marks.all())
        .into_iter()
        .filter(|t| !m.tags.contains(t))
        .collect();
    let run = {
        let (client, key) = (client.clone(), game_key.clone());
        move |patch: Value| set_marks(client.clone(), marks, key.clone(), patch, Some(error))
    };
    let (r1, r2, r3, r4) = (run.clone(), run.clone(), run.clone(), run);
    let list_id = format!("tags-{}", game_key.replace(':', "-"));
    rsx! {
        section { class: "panel tags-panel",
            h2 { "My tags and fields" }
            div { class: "tag-chips",
                for t in m.tags.clone() {
                    {
                        let r = r1.clone();
                        let t2 = t.clone();
                        rsx! {
                            span { key: "{t}", class: "tag-chip",
                                "{t}"
                                button { class: "ghost small", aria_label: "Remove tag {t}", onclick: move |_| r(json!({ "removeTags": [t2] })), "✕" }
                            }
                        }
                    }
                }
                form {
                    class: "inline",
                    onsubmit: move |e| {
                        e.prevent_default();
                        let t = tag.read().trim().to_string();
                        if !t.is_empty() {
                            r2(json!({ "addTags": [t] }));
                            tag.set(String::new());
                        }
                    },
                    input { list: "{list_id}", value: "{tag}", placeholder: "Add a tag", aria_label: "Add a tag", oninput: move |e| tag.set(e.value()) }
                    datalist { id: "{list_id}",
                        for t in known {
                            option { key: "{t}", value: "{t}" }
                        }
                    }
                    button { class: "small", r#type: "submit", disabled: tag.read().trim().is_empty(), "Add" }
                }
            }
            if !m.fields.is_empty() {
                dl { class: "custom-fields",
                    for (k , v) in m.fields.clone() {
                        {
                            let r = r3.clone();
                            let k2 = k.clone();
                            rsx! {
                                div { key: "{k}",
                                    dt { "{k}" }
                                    dd {
                                        "{v} "
                                        button {
                                            class: "ghost small",
                                            aria_label: "Remove {k}",
                                            onclick: move |_| {
                                                let mut f = serde_json::Map::new();
                                                f.insert(k2.clone(), json!(""));
                                                r(json!({ "fields": f }));
                                            },
                                            "✕"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            form {
                class: "inline wrap",
                onsubmit: move |e| {
                    e.prevent_default();
                    let (n, v) = (field_name.read().trim().to_string(), field_value.read().trim().to_string());
                    if !n.is_empty() && !v.is_empty() {
                        let mut f = serde_json::Map::new();
                        f.insert(n, json!(v));
                        r4(json!({ "fields": f }));
                        field_name.set(String::new());
                        field_value.set(String::new());
                    }
                },
                input { value: "{field_name}", placeholder: "Field, like Mods installed", aria_label: "Field name", oninput: move |e| field_name.set(e.value()) }
                input { value: "{field_value}", placeholder: "Value", aria_label: "Field value", oninput: move |e| field_value.set(e.value()) }
                button { class: "small", r#type: "submit", disabled: field_name.read().trim().is_empty() || field_value.read().trim().is_empty(), "Set field" }
            }
            if !error.read().is_empty() {
                p { class: "error small", "{error}" }
            }
        }
    }
}

/// The bar shown while games are selected in the library: the same change to all of them.
#[component]
pub fn BulkBar(keys: Vec<String>, on_clear: EventHandler<()>) -> Element {
    let marks = use_marks();
    let client = use_context::<Client>();
    let tags = tag_list(&marks.all());
    let mut tag = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut note = use_signal(String::new);
    let shelves = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            async move {
                client
                    .get_json("/api/shelves")
                    .await
                    .ok()
                    .and_then(|v| v.as_array().cloned())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|s| s["mine"] == true && s["rules"].is_null())
                    .collect::<Vec<_>>()
            }
        }
    });
    let n = keys.len();
    let run = use_callback({
        let (client, keys) = (client.clone(), keys.clone());
        move |(edit, what): (Value, String)| {
            let client = client.clone();
            let mut body = edit;
            body["keys"] = json!(keys);
            let count = keys.len();
            spawn(async move {
                busy.set(true);
                note.set(String::new());
                match client.send_json("POST", "/api/me/marks/bulk", Some(&body)).await {
                    Ok(_) => {
                        note.set(format!("{what}: {count} game{}.", if count == 1 { "" } else { "s" }));
                        reload(client, marks);
                    }
                    Err(e) => note.set(e.message()),
                }
                busy.set(false);
            });
        }
    });
    let b = *busy.read() || n == 0;
    let t = tag.read().trim().to_string();
    let shelves = shelves.read().clone().unwrap_or_default();
    rsx! {
        div { class: "bulk-bar panel", role: "toolbar", aria_label: "Change the selected games",
            strong { "{n} selected" }
            button { class: "small", disabled: b, onclick: move |_| run.call((json!({ "patch": { "favourite": true } }), "Favourited".into())), "♥ Favourite" }
            button { class: "small", disabled: b, onclick: move |_| run.call((json!({ "patch": { "favourite": false } }), "Unfavourited".into())), "♡ Unfavourite" }
            button { class: "small", disabled: b, onclick: move |_| run.call((json!({ "patch": { "hidden": true } }), "Hidden".into())), "Hide" }
            button { class: "small", disabled: b, onclick: move |_| run.call((json!({ "patch": { "hidden": false } }), "Shown".into())), "Unhide" }
            span { class: "inline",
                input { list: "bulk-tags", value: "{tag}", placeholder: "Tag", aria_label: "Tag", oninput: move |e| tag.set(e.value()) }
                datalist { id: "bulk-tags",
                    for x in tags {
                        option { key: "{x}", value: "{x}" }
                    }
                }
                button {
                    class: "small",
                    disabled: b || t.is_empty(),
                    onclick: {
                        let t = t.clone();
                        move |_| run.call((json!({ "patch": { "addTags": [t] } }), format!("Tagged {t}")))
                    },
                    "+ Tag"
                }
                button {
                    class: "small",
                    disabled: b || t.is_empty(),
                    onclick: {
                        let t = t.clone();
                        move |_| run.call((json!({ "patch": { "removeTags": [t] } }), format!("Untagged {t}")))
                    },
                    "− Tag"
                }
            }
            crate::Select {
                aria_label: "Set status",
                disabled: b,
                value: String::new(),
                options: std::iter::once((String::new(), "Set status…".to_string()))
                    .chain(BACKLOG.iter().map(|(s, label)| (s.to_string(), label.to_string())))
                    .chain(std::iter::once(("none".to_string(), "No status".to_string())))
                    .collect::<Vec<_>>(),
                onchange: move |v: String| {
                    if !v.is_empty() {
                        let status = if v == "none" { Value::Null } else { json!(v) };
                        run.call((json!({ "status": status }), "Status set".into()));
                    }
                },
            }
            if !shelves.is_empty() {
                crate::Select {
                    aria_label: "Add to shelf",
                    disabled: b,
                    value: String::new(),
                    options: std::iter::once((String::new(), "Add to shelf…".to_string()))
                        .chain(shelves.iter().map(|s| {
                            (
                                s["id"].to_string(),
                                format!("{} {}", s["emoji"].as_str().unwrap_or_default(), s["name"].as_str().unwrap_or_default()),
                            )
                        }))
                        .collect::<Vec<_>>(),
                    onchange: move |v: String| {
                        if let Ok(id) = v.parse::<i64>() {
                            run.call((json!({ "shelfId": id }), "Added to the shelf".into()));
                        }
                    },
                }
            }
            button { class: "ghost small", onclick: move |_| on_clear.call(()), "Done" }
            if !note.read().is_empty() {
                span { class: "muted small", "{note}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_and_counts_marks() {
        let fav = GameMarks {
            favourite: true,
            tags: vec!["Co-op".into()],
            ..Default::default()
        };
        let hidden = GameMarks {
            hidden: true,
            ..Default::default()
        };
        assert!(passes(&fav, "", true, "co-op"));
        assert!(!passes(&hidden, "", false, ""));
        assert!(passes(&hidden, "only", false, ""));
        assert!(!passes(&fav, "only", false, ""));
        assert!(passes(&hidden, "1", false, ""));
        let mut all = HashMap::new();
        all.insert("a".to_string(), fav.clone());
        all.insert(
            "b".to_string(),
            GameMarks {
                tags: vec!["Co-op".into(), "Weekend".into()],
                ..Default::default()
            },
        );
        assert_eq!(tag_list(&all), ["Co-op", "Weekend"]);
    }
}
