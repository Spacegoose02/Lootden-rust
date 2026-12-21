//! Settings, Chat (components/Integrations.tsx `ChatSection`): the link to Dendrop, the family's
//! self-hosted chat. A webhook is enough for posts; a bot adds buttons and Bandit in a channel.

use dioxus::prelude::*;
use lootden_client::Client;
use lootden_shared::User;
use serde_json::{Value, json};

use crate::pages::settings::Say;
use crate::settings_ui::{Field, Toggle};
use crate::{Select, opts};

/// What LootDen can post to chat (Integrations.tsx `CHAT_POSTS`).
const CHAT_POSTS: [(&str, &str, &str); 6] = [
    (
        "requests",
        "Game requests",
        "With Approve and Decline buttons, in the grown-ups channel",
    ),
    ("timeAsks", "More-time asks", "+15, +30 or Not now, straight from chat"),
    (
        "alerts",
        "Alerts",
        "The kinds switched on under Scanning & alerts, in the grown-ups channel (Dendrop's phone app then pushes them)",
    ),
    ("newGames", "New games", "With Install on my PC"),
    ("achievements", "Rare achievements", "Ones 10% of players or fewer have"),
    (
        "finished",
        "Finished games",
        "When someone marks a game Done or Completed 100%",
    ),
];

/// What to say after a save, and whether it's an error (the bot didn't connect).
pub fn saved_message(x: &Value) -> (String, bool) {
    let enabled = x["enabled"] == true;
    let bot = x["hasBot"] == true;
    let error = x["error"].as_str();
    let text = if enabled && bot {
        if x["connected"] == true || error.is_none() {
            "Saved. The bot is listening.".to_string()
        } else {
            format!("Saved, but the bot isn't connected: {}", error.unwrap_or_default())
        }
    } else {
        "Saved.".to_string()
    };
    (text, enabled && bot && error.is_some())
}

fn id_str(v: &Value) -> String {
    v.as_i64().map(|n| n.to_string()).unwrap_or_default()
}

fn id_value(s: &str) -> Value {
    s.parse::<i64>().map(Value::from).unwrap_or(Value::Null)
}

#[component]
pub fn ChatSection(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut s = use_signal(|| None::<Value>);
    let mut form = use_signal(|| json!({}));
    let mut channels = use_signal(|| None::<Vec<Value>>);
    let mut people = use_signal(Vec::<User>::new);
    let load_channels = use_callback({
        let client = client.clone();
        move |_| {
            let client = client.clone();
            spawn(async move {
                match client.get_json("/api/chat/channels").await {
                    Ok(v) => channels.set(Some(v.as_array().cloned().unwrap_or_default())),
                    Err(e) => {
                        channels.set(None);
                        say.call((e.message(), true));
                    }
                }
            });
        }
    });
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                match client.get_json("/api/chat").await {
                    Ok(x) => {
                        let bot = x["hasBot"] == true;
                        form.set(x.clone());
                        s.set(Some(x));
                        if bot {
                            load_channels.call(());
                        }
                    }
                    Err(e) => say.call((e.message(), true)),
                }
                let grownups = client
                    .send_as::<Vec<User>>("GET", "/api/users", None)
                    .await
                    .map(|u| u.into_iter().filter(|p| !p.kid_mode).collect())
                    .unwrap_or_default();
                people.set(grownups);
            });
        }
    });
    let save = use_callback({
        let client = client.clone();
        move |patch: Value| {
            let client = client.clone();
            spawn(async move {
                match client.send_json("PUT", "/api/chat", Some(&patch)).await {
                    Ok(x) => {
                        let need_channels = x["hasBot"] == true && channels.peek().is_none();
                        form.set(x.clone());
                        let said = saved_message(&x);
                        s.set(Some(x));
                        if need_channels {
                            load_channels.call(());
                        }
                        say.call(said);
                    }
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    let test = {
        let client = client.clone();
        move |_| {
            let client = client.clone();
            spawn(async move {
                match client.send_json("POST", "/api/chat/test", None).await {
                    Ok(r) => {
                        let posted: Vec<&str> = r["posted"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|p| p.as_str())
                            .collect();
                        say.call((format!("Posted a test to {}.", posted.join(" and ")), false));
                    }
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    };
    let Some(state) = s.read().clone() else {
        return rsx! { p { class: "muted", "Loading…" } };
    };
    let f = form.read().clone();
    let enabled = state["enabled"] == true;
    let has_bot = state["hasBot"] == true;
    let chans = channels.read().clone();
    let text = |k: &'static str, label: &'static str, placeholder: &'static str, secret: bool| {
        let value = f[k].as_str().unwrap_or_default().to_string();
        rsx! {
            Field { label,
                input {
                    r#type: if secret { "password" } else { "text" },
                    placeholder,
                    value: "{value}",
                    oninput: move |e| form.write()[k] = json!(e.value()),
                }
            }
        }
    };
    let channel = |k: &'static str, label: &'static str, none: &'static str| {
        let mut options = opts([("", none)]);
        options.extend(chans.iter().flatten().map(|c| {
            (
                id_str(&c["id"]),
                format!(
                    "{} · #{}",
                    c["serverName"].as_str().unwrap_or_default(),
                    c["name"].as_str().unwrap_or_default()
                ),
            )
        }));
        rsx! {
            Field { label,
                Select {
                    value: id_str(&f[k]),
                    options,
                    onchange: move |v: String| form.write()[k] = id_value(&v),
                }
            }
        }
    };
    let mut helpers = opts([("", "Pick a grown-up's allowance")]);
    helpers.extend(people.read().iter().map(|p| (p.id.to_string(), p.display_name.clone())));
    let post = f["post"]
        .as_object()
        .cloned()
        .unwrap_or_else(|| state["post"].as_object().cloned().unwrap_or_default());
    rsx! {
        section { class: "panel",
            p { class: "muted small",
                "Link "
                a { href: "https://github.com/Spacegoose02/dendrop", target: "_blank", rel: "noreferrer", "Dendrop" }
                ", the family chat. A "
                strong { "webhook" }
                " (Dendrop, Server settings, Webhooks) is enough for Share to chat and alerts. A "
                strong { "bot" }
                " (Server settings, Bots) adds buttons: approve requests, give more time, Install on my PC, I'm in, and Bandit answering in a channel (switch on "
                em { "reads messages" }
                " for that)."
            }
            p { class: "small",
                "Status: "
                if !enabled {
                    span { class: "muted", "off" }
                } else if has_bot {
                    if state["connected"] == true {
                        strong { class: "good", "bot connected" }
                    } else {
                        strong { class: "error",
                            "bot not connected"
                            if let Some(e) = state["error"].as_str() {
                                " ({e})"
                            }
                        }
                    }
                } else {
                    strong { class: "good", "webhook" }
                }
            }
            form {
                class: "stack",
                onsubmit: move |e| {
                    e.prevent_default();
                    let mut patch = form.read().clone();
                    patch["enabled"] = json!(true);
                    save.call(patch);
                },
                {text("webhookUrl", "Webhook address", "https://chat.example.com/api/hooks/3/…", true)}
                div { class: "inline wrap",
                    {text("url", "Dendrop's address (for a bot)", "https://chat.example.com", false)}
                    {text("botToken", "Bot token", "", true)}
                }
                if chans.is_some() {
                    div { class: "inline wrap",
                        {channel("familyChannelId", "Family channel", "Pick one")}
                        {channel("grownupsChannelId", "Grown-ups channel", "Same as family")}
                    }
                    div { class: "inline wrap",
                        {channel("helperChannelId", "Bandit's channel", "Off")}
                        Field { label: "Bandit answers using",
                            Select {
                                value: id_str(&f["helperUserId"]),
                                options: helpers,
                                onchange: move |v: String| form.write()["helperUserId"] = id_value(&v),
                            }
                        }
                    }
                    Toggle {
                        checked: f["helperKidSafe"].as_bool().unwrap_or(true),
                        onchange: move |v: bool| form.write()["helperKidSafe"] = json!(v),
                        label: "Kid-safe answers in chat",
                        hint: "Leave on when kids can read Bandit's channel",
                    }
                }
                h4 { "What LootDen posts" }
                for (key , label , hint) in CHAT_POSTS {
                    {
                        let post = post.clone();
                        rsx! {
                            Toggle {
                                key: "{key}",
                                checked: post.get(key).and_then(Value::as_bool).unwrap_or(true),
                                onchange: move |v: bool| {
                                    let mut next = post.clone();
                                    next.insert(key.to_string(), json!(v));
                                    form.write()["post"] = Value::Object(next);
                                },
                                label,
                                hint,
                            }
                        }
                    }
                }
                div { class: "inline",
                    button { class: "primary", r#type: "submit", if enabled { "Save" } else { "Link Dendrop" } }
                    if enabled {
                        button { r#type: "button", onclick: test, "Send a test" }
                        button {
                            r#type: "button",
                            class: "ghost",
                            onclick: move |_| save.call(json!({ "enabled": false })),
                            "Switch off"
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
    fn says_how_the_save_went() {
        assert_eq!(saved_message(&json!({ "enabled": false })), ("Saved.".into(), false));
        assert_eq!(
            saved_message(&json!({ "enabled": true, "hasBot": false, "error": null })),
            ("Saved.".into(), false)
        );
        assert_eq!(
            saved_message(&json!({ "enabled": true, "hasBot": true, "connected": true, "error": null })),
            ("Saved. The bot is listening.".into(), false)
        );
        assert_eq!(
            saved_message(&json!({ "enabled": true, "hasBot": true, "connected": false, "error": "401" })),
            ("Saved, but the bot isn't connected: 401".into(), true)
        );
        assert_eq!(id_value("12"), json!(12));
        assert_eq!(id_value(""), Value::Null);
        assert_eq!(id_str(&json!(7)), "7");
    }
}
