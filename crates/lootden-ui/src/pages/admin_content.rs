//! Settings, News & apps (pages/Settings.tsx `ContentSection`): the News page's feeds, the
//! YouTube rows (components/AdminVideos.tsx) and the app builds (pages/apps.rs).

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use serde_json::{Value, json};

use crate::Select;
use crate::pages::settings::Say;
use crate::settings_ui::Card;

#[component]
pub fn ContentSection(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut feeds = use_signal(Vec::<Value>::new);
    let mut feed_url = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let load = use_callback({
        let client = client.clone();
        move |_| {
            let client = client.clone();
            spawn(async move {
                if let Ok(v) = client.get_json("/api/news/feeds").await {
                    feeds.set(v.as_array().cloned().unwrap_or_default());
                }
            });
        }
    });
    use_hook(move || load.call(()));
    // Runs a call, says `done`, then reloads the feeds.
    let act = use_callback(
        move |(method, path, body, done): (&'static str, String, Option<Value>, &'static str)| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                match client.send_json(method, &path, body.as_ref()).await {
                    Ok(_) => {
                        say.call((done.into(), false));
                        load.call(());
                    }
                    Err(e) => say.call((e.message(), true)),
                }
                busy.set(false);
            });
        },
    );
    rsx! {
        Card { title: "News feeds", description: "RSS or Atom feeds on the News page.",
            ul { class: "list",
                for f in feeds.read().iter().cloned() {
                    {
                        let id = f["id"].as_str().map(String::from).unwrap_or_else(|| f["id"].to_string());
                        let path = format!("/api/news/feeds/{}", encode_component(&id));
                        rsx! {
                            li { key: "{id}",
                                span {
                                    "{f[\"title\"].as_str().unwrap_or_default()} "
                                    small { class: "muted", "{f[\"url\"].as_str().unwrap_or_default()}" }
                                }
                                button {
                                    class: "ghost small",
                                    onclick: move |_| act.call(("DELETE", path.clone(), None, "Feed removed")),
                                    "Remove"
                                }
                            }
                        }
                    }
                }
            }
            form {
                class: "inline",
                onsubmit: move |e| {
                    e.prevent_default();
                    let url = feed_url.read().clone();
                    feed_url.set(String::new());
                    act.call(("POST", "/api/news/feeds".into(), Some(json!({ "url": url })), "Feed added"));
                },
                input {
                    r#type: "url",
                    placeholder: "https://example.com/feed.xml",
                    value: "{feed_url}",
                    required: true,
                    style: "flex: 1",
                    oninput: move |e| feed_url.set(e.value()),
                }
                button { r#type: "submit", disabled: *busy.read(), "Add feed" }
            }
        }
        div { class: "settings-legacy",
            AdminVideos { say }
        }
        div { class: "settings-legacy",
            crate::pages::apps::AdminApps { say }
        }
    }
}

/// A YouTube row being edited: its channels one per line, "id  # name".
#[derive(Clone, PartialEq, Debug)]
struct Draft {
    id: Option<String>,
    title: String,
    interval_minutes: i64,
    channels: String,
}

fn to_drafts(groups: &Value) -> Vec<Draft> {
    groups
        .as_array()
        .into_iter()
        .flatten()
        .map(|g| Draft {
            id: g["id"].as_str().map(String::from),
            title: g["title"].as_str().unwrap_or_default().to_string(),
            interval_minutes: g["intervalMinutes"].as_i64().unwrap_or(60),
            channels: g["channels"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| {
                    format!(
                        "{}  # {}",
                        c["id"].as_str().unwrap_or_default(),
                        c["name"].as_str().unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
        })
        .collect()
}

/// The channels typed in a row: one per line, comments after `#` dropped.
fn channel_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.split('#').next().unwrap_or_default().trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

fn to_body(drafts: &[Draft]) -> Value {
    Value::Array(
        drafts
            .iter()
            .map(|d| {
                let mut g = json!({ "title": d.title, "intervalMinutes": d.interval_minutes, "channels": channel_lines(&d.channels) });
                if let Some(id) = &d.id {
                    g["id"] = json!(id);
                }
                g
            })
            .collect(),
    )
}

fn interval_label(m: i64) -> String {
    if m < 60 {
        format!("{m} min")
    } else {
        format!("{} h", m / 60)
    }
}

/// Admin: YouTube rows for the news and home pages, each a list of channels.
#[component]
fn AdminVideos(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut drafts = use_signal(|| None::<Vec<Draft>>);
    let mut busy = use_signal(|| false);
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                match client.get_json("/api/videos/groups").await {
                    Ok(g) => drafts.set(Some(to_drafts(&g))),
                    Err(e) => say.call((e.message(), false)),
                }
            });
        }
    });
    let save = move |_| {
        let client = client.clone();
        let Some(body) = drafts.peek().as_deref().map(to_body) else {
            return;
        };
        spawn(async move {
            busy.set(true);
            match client.send_json("PUT", "/api/videos/groups", Some(&body)).await {
                Ok(g) => {
                    drafts.set(Some(to_drafts(&g)));
                    say.call(("Video rows saved.".into(), false));
                }
                // The TS app shows this like any other message.
                Err(e) => say.call((e.message(), false)),
            }
            busy.set(false);
        });
    };
    let Some(list) = drafts.read().clone() else {
        return rsx! {};
    };
    let intervals: Vec<(String, String)> = [30, 60, 180, 360, 720, 1440]
        .into_iter()
        .map(|m| (m.to_string(), interval_label(m)))
        .collect();
    let mut update = move |i: usize, f: &dyn Fn(&mut Draft)| {
        if let Some(d) = drafts.write().as_mut().and_then(|l| l.get_mut(i)) {
            f(d);
        }
    };
    let b = *busy.read();
    rsx! {
        section { class: "panel",
            h2 { "YouTube videos" }
            p { class: "muted small",
                "Each row shows the newest videos from its channels on the News and Home pages. One channel per line: a channel id (UC…), an @handle or a channel link."
            }
            for (i , d) in list.into_iter().enumerate() {
                div { key: "{d.id.clone().unwrap_or_else(|| i.to_string())}", class: "video-group",
                    div { class: "inline",
                        input {
                            value: "{d.title}",
                            placeholder: "Row title, e.g. Game Reviews",
                            style: "flex: 1",
                            oninput: move |e| {
                                let v = e.value();
                                update(i, &|d: &mut Draft| d.title = v.clone());
                            },
                        }
                        label { class: "inline small",
                            "Check every"
                            Select {
                                value: d.interval_minutes.to_string(),
                                options: intervals.clone(),
                                onchange: move |v: String| {
                                    let m = v.parse().unwrap_or(60);
                                    update(i, &|d: &mut Draft| d.interval_minutes = m);
                                },
                            }
                        }
                        button {
                            class: "danger",
                            onclick: move |_| {
                                if let Some(l) = drafts.write().as_mut() {
                                    l.remove(i);
                                }
                            },
                            "Remove row"
                        }
                    }
                    textarea {
                        rows: (d.channels.lines().count() + 1).max(3),
                        value: "{d.channels}",
                        placeholder: "@IGN\nUCjBp_7RuDBUYbd1LegWEJ8g",
                        oninput: move |e| {
                            let v = e.value();
                            update(i, &|d: &mut Draft| d.channels = v.clone());
                        },
                    }
                }
            }
            div { class: "inline",
                button {
                    onclick: move |_| {
                        if let Some(l) = drafts.write().as_mut() {
                            l.push(Draft { id: None, title: String::new(), interval_minutes: 60, channels: String::new() });
                        }
                    },
                    "Add row"
                }
                button { class: "primary", disabled: b, onclick: save, if b { "Looking up channels…" } else { "Save" } }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_rows_round_trip() {
        let g = json!([{ "id": "g1", "title": "Reviews", "intervalMinutes": 180, "channels": [{ "id": "UC1", "name": "IGN" }] }]);
        let d = to_drafts(&g);
        assert_eq!(d[0].channels, "UC1  # IGN");
        assert_eq!(
            to_body(&d),
            json!([{ "id": "g1", "title": "Reviews", "intervalMinutes": 180, "channels": ["UC1"] }])
        );
        assert_eq!(channel_lines("@IGN\n\n  UC2 # x \n# only a note"), ["@IGN", "UC2"]);
        assert_eq!(interval_label(30), "30 min");
        assert_eq!(interval_label(1440), "24 h");
    }
}
