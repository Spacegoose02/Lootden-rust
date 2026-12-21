//! Settings sections for outside services: Home Assistant and Discord
//! (components/Integrations.tsx `HomeAssistantSection`, `DiscordSection`) and Steam & wishlist
//! (pages/Settings.tsx `SteamSection`).

use dioxus::prelude::*;
use lootden_client::Client;
use serde_json::{Value, json};

use crate::pages::gamepanels::{DATE_TIME, local_time};
use crate::pages::settings::Say;
use crate::settings_ui::{Card, Field, Pill, Toggle};
use crate::{Select, opts};

// ---- Home Assistant -----------------------------------------------------------------------

/// What to say after saving the broker settings, and whether it's an error (not connected).
pub fn ha_saved_message(x: &Value) -> (String, bool) {
    let enabled = x["enabled"] == true;
    let connected = x["connected"] == true;
    if !enabled {
        return ("Saved.".into(), false);
    }
    if connected {
        return ("Connected to the broker.".into(), false);
    }
    let why = x["error"]
        .as_str()
        .filter(|e| !e.is_empty())
        .map(|e| format!(": {e}"))
        .unwrap_or_default();
    (format!("Saved, but not connected{why}"), true)
}

/// Settings, Home Assistant: an MQTT broker, with sensors that set themselves up.
#[component]
pub fn HomeAssistantSection(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut s = use_signal(|| None::<Value>);
    let mut form = use_signal(|| json!({}));
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                match client.get_json("/api/homeassistant").await {
                    Ok(x) => {
                        form.set(x.clone());
                        s.set(Some(x));
                    }
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    let save = use_callback({
        let client = client.clone();
        move |patch: Value| {
            let client = client.clone();
            spawn(async move {
                match client.send_json("PUT", "/api/homeassistant", Some(&patch)).await {
                    Ok(x) => {
                        let said = ha_saved_message(&x);
                        form.set(x.clone());
                        s.set(Some(x));
                        say.call(said);
                    }
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    let send_now = move |_| {
        let client = client.clone();
        spawn(async move {
            match client.send_json("POST", "/api/homeassistant/test", None).await {
                Ok(x) => {
                    s.set(Some(x));
                    say.call(("Sent the sensors again.".into(), false));
                }
                Err(e) => say.call((e.message(), true)),
            }
        });
    };
    let Some(state) = s.read().clone() else {
        return rsx! { p { class: "muted", "Loading…" } };
    };
    let f = form.read().clone();
    let enabled = state["enabled"] == true;
    let field = |k: &'static str, label: &'static str, placeholder: &'static str, secret: bool| {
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
    rsx! {
        section { class: "panel",
            p { class: "muted small",
                "LootDen publishes sensors to Home Assistant through an MQTT broker (the Mosquitto add-on works): one per person with the game they're playing, plus games in the library, people playing, PCs online and downloads running. With MQTT discovery on (the default) they appear under a LootDen device by themselves, ready for automations like dimming the lights when a game starts."
            }
            p { class: "small",
                "Status: "
                if !enabled {
                    span { class: "muted", "off" }
                } else if state["connected"] == true {
                    strong { class: "good", "connected" }
                } else {
                    strong { class: "error",
                        "not connected"
                        if let Some(e) = state["error"].as_str().filter(|e| !e.is_empty()) {
                            " ({e})"
                        }
                    }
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
                {field("url", "Broker address", "mqtt://192.168.1.10:1883", false)}
                div { class: "inline wrap",
                    {field("username", "User name", "", false)}
                    {field("password", "Password", "", true)}
                }
                div { class: "inline wrap",
                    {field("prefix", "Topic prefix", "", false)}
                    {field("discovery", "Discovery prefix", "", false)}
                }
                label { class: "check",
                    input {
                        r#type: "checkbox",
                        checked: f["controls"].as_bool().unwrap_or(true),
                        onchange: move |e| form.write()["controls"] = json!(e.checked()),
                    }
                    span {
                        "Buttons and switches in Home Assistant"
                        small { class: "muted", " a \"games allowed\" switch and a +30 minutes button per kid, and wake and stop buttons per PC" }
                    }
                }
                PlugPicker {
                    power: if f["power"].is_object() { f["power"].clone() } else { json!({}) },
                    onchange: move |p: Value| form.write()["power"] = p,
                }
                div { class: "inline",
                    button { class: "primary", r#type: "submit", if enabled { "Save and reconnect" } else { "Switch on" } }
                    if enabled {
                        button { r#type: "button", onclick: send_now, "Send now" }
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

/// The plugs with one PC's topic or field changed; a PC with no topic left is dropped.
fn set_plug(power: &Value, pc: &str, topic: Option<String>, field: Option<String>) -> Value {
    let mut next = power.as_object().cloned().unwrap_or_default();
    let cur = next
        .get(pc)
        .cloned()
        .unwrap_or_else(|| json!({ "topic": "", "field": "" }));
    let topic = topic.unwrap_or_else(|| cur["topic"].as_str().unwrap_or_default().to_string());
    let field = field.unwrap_or_else(|| cur["field"].as_str().unwrap_or_default().to_string());
    if topic.trim().is_empty() {
        next.remove(pc);
    } else {
        next.insert(pc.to_string(), json!({ "topic": topic, "field": field }));
    }
    Value::Object(next)
}

/// A smart plug per gaming PC (Shelly, Tasmota, Zigbee2MQTT…), for power use next to play time.
#[component]
fn PlugPicker(power: Value, onchange: EventHandler<Value>) -> Element {
    let client = use_context::<Client>();
    let mut pcs = use_signal(Vec::<Value>::new);
    use_hook(move || {
        spawn(async move {
            if let Ok(v) = client.get_json("/api/homeassistant/pcs").await {
                pcs.set(v.as_array().cloned().unwrap_or_default());
            }
        });
    });
    let list = pcs.read().clone();
    if list.is_empty() {
        return rsx! {};
    }
    let count = power.as_object().map_or(0, |o| o.len());
    rsx! {
        details { class: "stack",
            summary { "⚡ Smart plugs ({count} of {list.len()} PCs)" }
            p { class: "muted small",
                "A plug that reports watts over MQTT shows each PC's power use, in Home Assistant and next to play time. For a Shelly Plug that's like "
                code { "shellies/plug-den/relay/0/power" }
                " (a bare number, leave the field blank); for Tasmota "
                code { "tele/den-plug/SENSOR" }
                " with field "
                code { "ENERGY.Power" }
                "; for Zigbee2MQTT "
                code { "zigbee2mqtt/den-plug" }
                " with field "
                code { "power" }
                "."
            }
            for pc in list {
                {
                    let name = pc["name"].as_str().unwrap_or_default().to_string();
                    let topic = power[&name]["topic"].as_str().unwrap_or_default().to_string();
                    let field = power[&name]["field"].as_str().unwrap_or_default().to_string();
                    let watts = pc["watts"].as_f64().map(f64::round);
                    let (p1, p2, n1, n2) = (power.clone(), power.clone(), name.clone(), name.clone());
                    rsx! {
                        div { key: "{name}", class: "inline wrap",
                            strong { style: "min-width: 8rem",
                                "{name}"
                                if let Some(w) = watts {
                                    small { class: "muted", " {w} W now" }
                                }
                            }
                            input {
                                value: "{topic}",
                                placeholder: "Plug's MQTT topic",
                                aria_label: "{name} plug topic",
                                oninput: move |e| onchange.call(set_plug(&p1, &n1, Some(e.value()), None)),
                            }
                            input {
                                value: "{field}",
                                placeholder: "JSON field (optional)",
                                aria_label: "{name} plug field",
                                oninput: move |e| onchange.call(set_plug(&p2, &n2, None, Some(e.value()))),
                            }
                        }
                    }
                }
            }
        }
    }
}

// ---- Discord ------------------------------------------------------------------------------

/// Settings, Discord: a channel webhook for new games, game nights and achievements.
#[component]
pub fn DiscordSection(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut s = use_signal(|| None::<Value>);
    let mut url = use_signal(String::new);
    let webhook = |x: &Value| x["webhookUrl"].as_str().unwrap_or_default().to_string();
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                match client.get_json("/api/discord").await {
                    Ok(x) => {
                        url.set(webhook(&x));
                        s.set(Some(x));
                    }
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    let save = use_callback({
        let client = client.clone();
        move |(patch, done): (Value, String)| {
            let client = client.clone();
            spawn(async move {
                match client.send_json("PUT", "/api/discord", Some(&patch)).await {
                    Ok(x) => {
                        url.set(webhook(&x));
                        s.set(Some(x));
                        say.call((done, false));
                    }
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    let send_test = move |_| {
        let client = client.clone();
        spawn(async move {
            match client.send_json("POST", "/api/discord/test", None).await {
                Ok(x) => {
                    s.set(Some(x));
                    say.call(("Sent a test message.".into(), false));
                }
                Err(e) => say.call((e.message(), true)),
            }
        });
    };
    let Some(state) = s.read().clone() else {
        return rsx! { p { class: "muted", "Loading…" } };
    };
    let connected = state["connected"] == true;
    let toggle = |k: &'static str, label: &'static str, hint: &'static str| {
        rsx! {
            label { class: "check",
                input {
                    r#type: "checkbox",
                    checked: state[k] == true,
                    onchange: move |e| save.call((json!({ k: e.checked() }), "Saved.".into())),
                }
                span {
                    "{label}"
                    small { class: "muted", " {hint}" }
                }
            }
        }
    };
    rsx! {
        section { class: "panel stack",
            p { class: "muted small",
                "Posts to a Discord channel: new games in the library, game nights (and a reminder an hour before), achievements and finished games. In Discord, open the channel's settings, Integrations, Webhooks, New Webhook, and copy its URL here. No bot needed."
            }
            p { class: "small",
                "Status: "
                if !connected {
                    span { class: "muted", "not set up" }
                } else if let Some(e) = state["error"].as_str().filter(|e| !e.is_empty()) {
                    strong { class: "error", "last post failed ({e})" }
                } else {
                    strong { class: "good", "connected" }
                }
            }
            form {
                class: "inline wrap",
                onsubmit: move |e| {
                    e.prevent_default();
                    let u = url.read().clone();
                    let done = if u.is_empty() { "Removed the webhook." } else { "Saved the webhook." };
                    save.call((json!({ "webhookUrl": u }), done.into()));
                },
                input {
                    value: "{url}",
                    placeholder: "https://discord.com/api/webhooks/…",
                    aria_label: "Discord webhook URL",
                    style: "flex: 1; min-width: 16rem",
                    oninput: move |e| url.set(e.value()),
                }
                button { class: "primary", r#type: "submit", "Save" }
                if connected {
                    button { r#type: "button", onclick: send_test, "Send a test" }
                }
            }
            {toggle("newGames", "New games", "when a game lands in the library")}
            {toggle("gameNights", "Game nights", "when one's planned, and an hour before")}
            {toggle("finished", "Finished games", "when someone marks a game Done or Completed 100%")}
            Field { label: "Achievements",
                Select {
                    value: state["achievements"].as_str().unwrap_or("off").to_string(),
                    options: opts([("off", "Don't post"), ("rare", "Rare ones (10% of players or fewer)"), ("all", "Every one")]),
                    onchange: move |v: String| save.call((json!({ "achievements": v }), "Saved.".into())),
                }
            }
            {toggle("kidSafeOnly", "Kid-safe games only", "leave out games not marked kid-safe, when kids read the channel")}
        }
    }
}

// ---- Steam & wishlist ---------------------------------------------------------------------

/// The Steam ID box shows the profile link or name as typed, else the ID.
fn steam_input(d: &Value) -> String {
    let st = &d["steam"];
    [st["profile"].as_str(), st["steamId"].as_str()]
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// A wishlist call: method, path, body, then what to say.
type WishCall = (&'static str, String, Option<Value>, String);

/// Settings, Steam & wishlist: the Steam ID for the wishlist, auto-sync, and list feeds.
#[component]
pub fn SteamSection(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut data = use_signal(|| None::<Value>);
    let mut steam_id = use_signal(String::new);
    let mut auto_sync = use_signal(|| true);
    let mut feed_url = use_signal(String::new);
    let mut feed_name = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut apply = move |d: Value| {
        steam_id.set(steam_input(&d));
        auto_sync.set(d["steam"]["autoSync"] != false);
        data.set(Some(d));
    };
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                match client.get_json("/api/wishlist").await {
                    Ok(d) => apply(d),
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    let run = use_callback(move |(method, path, body, done): WishCall| {
        let client = client.clone();
        spawn(async move {
            busy.set(true);
            match client.send_json(method, &path, body.as_ref()).await {
                Ok(d) => {
                    apply(d);
                    say.call((done, false));
                }
                Err(e) => say.call((e.message(), true)),
            }
            busy.set(false);
        });
    });
    let d = data.read().clone().unwrap_or(Value::Null);
    let steam = d["steam"].clone();
    let linked = steam["steamId"].as_str().is_some_and(|s| !s.is_empty());
    let b = *busy.read();
    let status = if linked {
        let error = steam["error"].as_str().is_some_and(|e| !e.is_empty());
        let count = steam["count"].as_i64().unwrap_or(0);
        rsx! {
            Pill { tone: if error { "bad" } else { "good" },
                if error { "Sync failed" } else { "Linked · {count} games" }
            }
        }
    } else {
        rsx! { Pill { tone: "muted", "Not linked" } }
    };
    let typed = steam_id.read().clone();
    let feeds = d["feeds"].as_array().cloned().unwrap_or_default();
    rsx! {
        Card {
            title: "Steam integration",
            description: "Your Steam ID lets LootDen read your Steam wishlist and show it on the Wishlist page.",
            status,
            Field {
                label: "Steam ID (64-bit)",
                hint: "The 17-digit number starting 7656…, found on your Steam profile's address or at steamid.io. A profile link or custom URL name works too. The wishlist must be public: Steam, Edit Profile, Privacy Settings, Game details: Public.",
                span { class: "inline",
                    input {
                        placeholder: "76561198000000000",
                        value: "{typed}",
                        style: "flex: 1",
                        inputmode: "text",
                        oninput: move |e| steam_id.set(e.value()),
                    }
                    button {
                        class: "primary",
                        disabled: b,
                        onclick: move |_| {
                            let id = steam_id.read().clone();
                            let done = if id.trim().is_empty() { "Steam unlinked" } else { "Steam ID saved and wishlist synced" };
                            let auto = *auto_sync.read();
                            run.call(("PUT", "/api/wishlist/steam".into(), Some(json!({ "profile": id, "autoSync": auto })), done.into()));
                        },
                        if linked && typed.trim().is_empty() { "Unlink" } else { "Save ID" }
                    }
                }
            }
            if let Some(e) = steam["error"].as_str().filter(|e| !e.is_empty()) {
                p { class: "error small", "{e}" }
            }
            if let Some(t) = steam["syncedAt"].as_str() {
                p { class: "muted small", "Last synced {local_time(t, DATE_TIME)}." }
            }
            Toggle {
                checked: *auto_sync.read(),
                onchange: move |v: bool| auto_sync.set(v),
                label: "Auto-Sync Wishlist",
                hint: "Checks your Steam wishlist every six hours and adds new games.",
            }
            footer { class: "settings-actions",
                button {
                    class: "ghost",
                    disabled: b || !linked,
                    onclick: move |_| run.call(("POST", "/api/wishlist/sync".into(), None, "Synced".into())),
                    "Sync now"
                }
                button {
                    disabled: b || !linked,
                    onclick: move |_| {
                        let auto = *auto_sync.read();
                        let done = if auto { "Auto-sync is on" } else { "Auto-sync is off" };
                        run.call(("PUT", "/api/wishlist/steam/auto".into(), Some(json!({ "autoSync": auto })), done.into()));
                    },
                    "Save sync settings"
                }
            }
        }
        Card {
            title: "List feeds",
            description: "Any RSS or Atom feed of games, such as a curator or a Backloggd list. Each item becomes a wishlist entry, and a game already on the list isn't added twice.",
            if !feeds.is_empty() {
                ul { class: "list",
                    for f in feeds {
                        {
                            let id = f["id"].as_i64().unwrap_or_default();
                            let name = f["name"].as_str().unwrap_or_default().to_string();
                            let url = f["url"].as_str().unwrap_or_default().to_string();
                            let items = f["itemCount"].as_i64().unwrap_or(0);
                            let checked = f["checkedAt"]
                                .as_str()
                                .map(|t| format!(" · checked {}", local_time(t, DATE_TIME)))
                                .unwrap_or_default();
                            let error = f["error"].as_str().filter(|e| !e.is_empty()).map(String::from);
                            let done = format!("Removed {name} and the games only it added");
                            rsx! {
                                li { key: "{id}",
                                    span {
                                        strong { "{name}" }
                                        br {}
                                        small { class: "muted", "{url} · {items} items{checked}" }
                                        if let Some(e) = error {
                                            small { class: "error", " · {e}" }
                                        }
                                    }
                                    button {
                                        class: "ghost small",
                                        disabled: b,
                                        onclick: move |_| run.call(("DELETE", format!("/api/wishlist/feeds/{id}"), None, done.clone())),
                                        "Remove"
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
                    let url = feed_url.read().trim().to_string();
                    let name = feed_name.read().trim().to_string();
                    let mut body = json!({ "url": url });
                    if !name.is_empty() {
                        body["name"] = json!(name);
                    }
                    run.call(("POST", "/api/wishlist/feeds".into(), Some(body), "Feed added".into()));
                    feed_url.set(String::new());
                    feed_name.set(String::new());
                },
                input {
                    r#type: "url",
                    placeholder: "https://example.com/list/rss",
                    value: "{feed_url}",
                    style: "flex: 2; min-width: 220px",
                    oninput: move |e| feed_url.set(e.value()),
                }
                input {
                    placeholder: "Name (optional)",
                    value: "{feed_name}",
                    style: "flex: 1; min-width: 140px",
                    oninput: move |e| feed_name.set(e.value()),
                }
                button { r#type: "submit", disabled: b || feed_url.read().trim().is_empty(), "Add feed" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_how_the_broker_save_went() {
        assert_eq!(ha_saved_message(&json!({ "enabled": false })), ("Saved.".into(), false));
        assert_eq!(
            ha_saved_message(&json!({ "enabled": true, "connected": true })),
            ("Connected to the broker.".into(), false)
        );
        assert_eq!(
            ha_saved_message(&json!({ "enabled": true, "connected": false, "error": "refused" })),
            ("Saved, but not connected: refused".into(), true)
        );
        assert_eq!(
            ha_saved_message(&json!({ "enabled": true, "connected": false, "error": null })),
            ("Saved, but not connected".into(), true)
        );
    }

    #[test]
    fn plugs_are_set_and_dropped() {
        let p = set_plug(&json!({}), "Den", Some("tele/den/SENSOR".into()), None);
        assert_eq!(p, json!({ "Den": { "topic": "tele/den/SENSOR", "field": "" } }));
        let p = set_plug(&p, "Den", None, Some("ENERGY.Power".into()));
        assert_eq!(p["Den"]["field"], "ENERGY.Power");
        assert_eq!(set_plug(&p, "Den", Some("  ".into()), None), json!({}));
    }

    #[test]
    fn steam_box_prefers_the_profile() {
        assert_eq!(
            steam_input(&json!({ "steam": { "profile": "gaben", "steamId": "7656" } })),
            "gaben"
        );
        assert_eq!(
            steam_input(&json!({ "steam": { "profile": "", "steamId": "7656" } })),
            "7656"
        );
        assert_eq!(steam_input(&json!({ "steam": null })), "");
    }
}
