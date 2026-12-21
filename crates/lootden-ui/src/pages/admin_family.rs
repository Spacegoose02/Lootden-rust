//! Settings, Family: the household's PCs (components/AdminPcs.tsx `PcsSection`) and the link to
//! Den Duty, the family's chore tracker (components/AdminDenDuty.tsx `DenDutySection`).

use std::collections::HashMap;

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use lootden_shared::User;
use lootden_shared::presence::{PcInfo, played_for};
use serde_json::{Value, json};

use crate::components::{day_month, format_bytes, now_ms, parse_iso_ms};
use crate::pages::settings::{ConfirmButton, Say};
use crate::settings_ui::{Card, Field, Pill, Toggle};
use crate::{Select, opts};

/// How long ago a PC was last seen (AdminPcs.tsx `ago`), in its own wording.
pub fn seen_ago(iso: &str, now: f64) -> String {
    let mins = parse_iso_ms(iso)
        .map(|t| ((now - t) / 60_000.0).round() as i64)
        .unwrap_or(0);
    if mins < 2 {
        "just now".into()
    } else if mins < 60 {
        format!("{mins} minutes ago")
    } else if mins < 48 * 60 {
        format!("{} hours ago", (mins as f64 / 60.0).round())
    } else {
        format!("{} days ago", (mins as f64 / 1440.0).round())
    }
}

/// The OS name the desktop app reports, as people say it.
pub fn platform_name(p: &str) -> String {
    match p {
        "win32" => "Windows".into(),
        "linux" => "Linux".into(),
        "android" => "Android handheld".into(),
        other => other.into(),
    }
}

/// The line under a PC's name: who signed in last, the OS and the app version.
pub fn pc_line(pc: &PcInfo) -> String {
    [
        pc.last_user.as_ref().map(|u| format!("Last signed in: {u}")),
        pc.platform.as_deref().filter(|p| !p.is_empty()).map(platform_name),
        pc.app_version
            .as_ref()
            .filter(|v| !v.is_empty())
            .map(|v| format!("app {v}")),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ")
}

/// How full a drive is, 0 to 1.
pub fn used_share(free: f64, total: f64) -> f64 {
    if total <= 0.0 { 0.0 } else { 1.0 - free / total }
}

/// Settings, PCs: every PC the desktop app runs on, whether it's on, what runs there, how full
/// its drives are, and a Wake button (Wake-on-LAN) for the ones that are off.
#[component]
pub fn PcsSection(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut pcs = use_signal(|| None::<Vec<PcInfo>>);
    let mut busy = use_signal(|| false);
    let mut mac = use_signal(HashMap::<String, String>::new);
    let load = use_callback({
        let client = client.clone();
        move |_| {
            let client = client.clone();
            spawn(async move {
                match client.send_as::<Vec<PcInfo>>("GET", "/api/pcs", None).await {
                    Ok(l) => pcs.set(Some(l)),
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    // At first, and again when someone starts or stops a game.
    let live = crate::live::use_live();
    use_effect(move || {
        let _ = live.tick("playing");
        load.call(());
    });
    // PCs switch on and off without telling anyone, so look again every half minute.
    use_future(move || async move {
        loop {
            crate::sleep(30_000).await;
            load.call(());
        }
    });
    let run = use_callback({
        let client = client.clone();
        move |(method, path, body, done): (&'static str, String, Option<Value>, String)| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                match client.send_json(method, &path, body.as_ref()).await {
                    Ok(_) => {
                        say.call((done, false));
                        load.call(());
                    }
                    Err(e) => say.call((e.message(), true)),
                }
                busy.set(false);
            });
        }
    });
    let b = *busy.read();
    let Some(list) = pcs.read().clone() else {
        return rsx! { p { class: "muted", "Loading…" } };
    };
    let now = now_ms();
    rsx! {
        Card { title: "PCs in the house",
            p { class: "muted small",
                "Every PC with the LootDen app shows up here once someone opens the app on it. "
                strong { "Wake" }
                " switches a PC on over the network (Wake-on-LAN): turn on “Wake on Magic Packet” in the PC's network card settings, and run the LootDen server with host networking ("
                code { "network_mode: host" }
                ") so the packet reaches your home network."
            }
        }
        if list.is_empty() {
            p { class: "muted", "No PCs yet. Open the LootDen app on a PC and it appears here within a minute." }
        }
        for pc in list {
            {
                let name = pc.name.clone();
                let enc = encode_component(&name);
                let status = if pc.online {
                    rsx! { Pill { tone: "good", "On" } }
                } else {
                    rsx! { Pill { tone: "muted", "Off · seen {seen_ago(&pc.last_seen_at, now)}" } }
                };
                let typed = mac.read().get(&name).cloned().unwrap_or_default();
                let playing = pc
                    .playing
                    .iter()
                    .map(|g| {
                        let ms = parse_iso_ms(&g.started_at).map(|t| now - t).unwrap_or(0.0);
                        format!("{}: {} ({})", g.name, g.title, played_for(ms as i64))
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let foot = format!(
                    "{}{}{}{}",
                    if pc.sunshine { "Sunshine (streams games to other screens) · " } else { "" },
                    if pc.moonlight { "Moonlight (plays games streamed from another PC) · " } else { "" },
                    pc.macs.first().map(|m| format!("Network card {m}")).unwrap_or_else(|| "Network card not known yet".into()),
                    if pc.addresses.is_empty() { String::new() } else { format!(" · {}", pc.addresses.join(", ")) },
                );
                let (wake_name, wake_path) = (name.clone(), format!("/api/pcs/{enc}/wake"));
                let (forget_name, forget_path) = (name.clone(), format!("/api/pcs/{enc}"));
                let mac_path = format!("/api/pcs/{enc}/mac");
                let mac_key = name.clone();
                let mac_key2 = name.clone();
                let can_wake = !pc.macs.is_empty();
                rsx! {
                    Card {
                        key: "{name}",
                        title: name.clone(),
                        description: pc_line(&pc),
                        status,
                        actions: rsx! {
                            if !pc.online {
                                button {
                                    class: "button primary",
                                    disabled: b || !can_wake,
                                    onclick: move |_| run.call(("POST", wake_path.clone(), None, format!("Sent the wake-up signal to {wake_name}. It takes a minute to start."))),
                                    "Wake"
                                }
                            }
                            ConfirmButton {
                                label: "Forget",
                                class: "button ghost",
                                disabled: b,
                                question: "Forget {name}? It comes back the next time the app runs there.",
                                onconfirm: move |_| run.call(("DELETE", forget_path.clone(), None, format!("Forgot {forget_name}"))),
                            }
                        },
                        if !playing.is_empty() {
                            p { "🎮 {playing}" }
                        }
                        if !pc.disks.is_empty() {
                            ul { class: "pc-disks",
                                for d in pc.disks.iter() {
                                    {
                                        let free = d.free_bytes.as_f64().unwrap_or(0.0);
                                        let total = d.total_bytes.as_f64().unwrap_or(0.0);
                                        let pct = (used_share(free, total) * 100.0).round() as i64;
                                        rsx! {
                                            li { key: "{d.path}",
                                                span { "{d.path}" }
                                                span {
                                                    class: "pc-disk-bar",
                                                    role: "meter",
                                                    aria_valuemin: 0,
                                                    aria_valuemax: 100,
                                                    aria_valuenow: pct,
                                                    aria_label: "{d.path} used",
                                                    span { style: "width: {pct}%", class: if pct > 90 { "full" } else { "" } }
                                                }
                                                span { class: "muted small",
                                                    "{format_bytes(free as u64)} free of {format_bytes(total as u64)}"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        p { class: "muted small", "{foot}" }
                        form {
                            class: "inline-form",
                            onsubmit: move |e| {
                                e.prevent_default();
                                let m = mac.read().get(&mac_key).cloned().unwrap_or_default();
                                run.call(("PUT", mac_path.clone(), Some(json!({ "mac": m })), "Saved the network card".into()));
                            },
                            input {
                                placeholder: "Wake a different network card: aa:bb:cc:dd:ee:ff",
                                value: "{typed}",
                                aria_label: "MAC address for {name}",
                                oninput: move |e| {
                                    mac.write().insert(mac_key2.clone(), e.value());
                                },
                            }
                            button { class: "button", r#type: "submit", disabled: b || typed.trim().is_empty(), "Save" }
                        }
                    }
                }
            }
        }
    }
}

/// An ISO time as this device's clock time (toLocaleTimeString); the desktop shows it in UTC.
fn clock(iso: &str) -> String {
    #[cfg(all(feature = "web", target_arch = "wasm32"))]
    {
        let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_str(iso));
        if !d.get_time().is_nan() {
            return String::from(d.to_locale_time_string("default"));
        }
    }
    iso.get(11..19).unwrap_or(iso).to_string()
}

/// An ISO time as a date (toLocaleDateString); the desktop shows "12 Dec 2026".
fn date(iso: &str) -> String {
    #[cfg(all(feature = "web", target_arch = "wasm32"))]
    {
        let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_str(iso));
        if !d.get_time().is_nan() {
            return String::from(d.to_locale_date_string("default", &wasm_bindgen::JsValue::UNDEFINED));
        }
    }
    format!("{} {}", day_month(iso), iso.get(..4).unwrap_or_default())
}

fn st(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

/// Settings, Den Duty: link LootDen to Den Duty, the family's chore tracker. Time-outs there
/// can lock games here, games can wait until chores are done, and game time bought in Den
/// Duty's shop turns into bonus time here by itself.
#[component]
pub fn DenDutySection(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut v = use_signal(|| None::<Value>);
    let mut users = use_signal(Vec::<User>::new);
    let mut token = use_signal(String::new);
    let mut busy = use_signal(|| false);
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                match client.get_json("/api/denduty").await {
                    Ok(x) => v.set(Some(x)),
                    Err(e) => say.call((e.message(), true)),
                }
                if let Ok(u) = client.send_as::<Vec<User>>("GET", "/api/users", None).await {
                    users.set(u);
                }
            });
        }
    });
    // Saves a change; the server answers the whole view, with an error when Den Duty can't be
    // reached, which is said instead of "Saved".
    let save = use_callback({
        let client = client.clone();
        move |(patch, done): (Value, String)| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                match client.send_json("PUT", "/api/denduty", Some(&patch)).await {
                    Ok(next) => {
                        let err = next["error"].as_str().map(str::to_string);
                        v.set(Some(next));
                        token.set(String::new());
                        match err {
                            Some(e) => say.call((e, true)),
                            None => say.call((done, false)),
                        }
                    }
                    Err(e) => say.call((e.message(), true)),
                }
                busy.set(false);
            });
        }
    });
    let sync = {
        let client = client.clone();
        move |_| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                match client.send_json("POST", "/api/denduty/sync", None).await {
                    Ok(next) => {
                        let err = next["error"].as_str().map(str::to_string);
                        v.set(Some(next));
                        match err {
                            Some(e) => say.call((e, true)),
                            None => say.call(("Den Duty answered".into(), false)),
                        }
                    }
                    Err(e) => say.call((e.message(), true)),
                }
                busy.set(false);
            });
        }
    };
    let Some(view) = v.read().clone() else {
        return rsx! { p { class: "muted", "Loading…" } };
    };
    let b = *busy.read();
    let has_token = view["hasToken"] == true;
    let connected = view["connected"] == true;
    let status = if connected {
        rsx! { Pill { tone: "good", "Linked" } }
    } else if view["error"].is_string() {
        rsx! { Pill { tone: "bad", "Not reachable" } }
    } else {
        rsx! { Pill { tone: "muted", "Not linked" } }
    };
    let url = st(&view, "url");
    let home_id = st(&view, "homeId");
    let mut kid_opts = opts([("", "Not in Den Duty")]);
    kid_opts.extend(
        view["denKids"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|k| (st(k, "id"), st(k, "name"))),
    );
    let kids = view["kids"].clone();
    let goals = view["goals"].as_array().cloned().unwrap_or_default();
    let people: Vec<User> = users
        .read()
        .iter()
        .filter(|u| u.kid_mode || u.role != lootden_shared::Role::Admin)
        .cloned()
        .collect();
    let save_link = move |_| {
        let mut patch = json!({ "url": url.clone(), "homeId": home_id.clone() });
        let t = token.read().trim().to_string();
        if !t.is_empty() {
            patch["token"] = json!(t);
        }
        save.call((patch, "Linked Den Duty".into()));
    };
    rsx! {
        Card {
            title: "Link Den Duty",
            status,
            actions: rsx! {
                if has_token {
                    button {
                        class: "button ghost",
                        disabled: b,
                        onclick: move |_| save.call((json!({ "token": null }), "Unlinked Den Duty".into())),
                        "Unlink"
                    }
                }
                button { class: "button", disabled: b || !has_token, onclick: sync, "Check now" }
                button { class: "button primary", disabled: b, onclick: save_link, "Save" }
            },
            p { class: "muted small",
                "Den Duty is the family's chore tracker. In Den Duty, open Settings, Home Assistant and API tokens, make a "
                strong { "control" }
                " token and copy your home id. LootDen checks Den Duty every minute."
            }
            Field { label: "Den Duty's address", hint: "Like http://192.168.1.10:8081 or https://chores.example.com",
                input {
                    value: "{st(&view, \"url\")}",
                    placeholder: "http://den-duty:8080",
                    oninput: move |e| {
                        if let Some(x) = v.write().as_mut() {
                            x["url"] = json!(e.value());
                        }
                    },
                }
            }
            Field { label: "Home id", hint: "From Den Duty's API tokens page. Pasting a Den Duty link with /homes/… in it works too.",
                input {
                    value: "{st(&view, \"homeId\")}",
                    oninput: move |e| {
                        if let Some(x) = v.write().as_mut() {
                            x["homeId"] = json!(e.value());
                        }
                    },
                }
            }
            Field {
                label: "Control token",
                hint: if has_token { "Saved. Paste a new one to replace it." } else { "Starts with dnk_" },
                input {
                    r#type: "password",
                    value: "{token}",
                    placeholder: if has_token { "••••••••" } else { "dnk_…" },
                    autocomplete: "off",
                    oninput: move |e| token.set(e.value()),
                }
            }
            if let Some(at) = view["lastSyncAt"].as_str() {
                p { class: "muted small", "Last checked {clock(at)}" }
            }
        }
        if connected {
            Card { title: "Who is who", description: "Match each LootDen profile to the same kid in Den Duty.",
                for u in people {
                    {
                        let id = u.id.to_string();
                        let current = kids[&id].as_str().unwrap_or_default().to_string();
                        let kids = kids.clone();
                        rsx! {
                            label { key: "{u.id}", class: "toggle-row",
                                span { style: "display: flex; align-items: center; gap: 0.5em",
                                    img {
                                        src: client.url(&format!("/api/avatars/{}.svg", encode_component(&u.avatar))),
                                        alt: "",
                                        width: 26,
                                        height: 26,
                                        class: "avatar",
                                    }
                                    "{u.display_name}"
                                }
                                Select {
                                    value: current,
                                    options: kid_opts.clone(),
                                    disabled: b,
                                    onchange: move |pick: String| {
                                        let mut next = kids.as_object().cloned().unwrap_or_default();
                                        if pick.is_empty() {
                                            next.remove(&id);
                                        } else {
                                            next.insert(id.clone(), json!(pick));
                                        }
                                        save.call((json!({ "kids": next }), "Saved".into()));
                                    },
                                }
                            }
                        }
                    }
                }
            }
            Card { title: "What the link does",
                Toggle {
                    checked: view["locks"] == true,
                    disabled: b,
                    onchange: move |x: bool| save.call((json!({ "locks": x }), "Saved".into())),
                    label: "Time-outs lock games",
                    hint: "A Den Duty time-out set to lock games stops them here, and closes a game that's running (after a minute's warning). “Lock Roblox” only stops Roblox.",
                }
                Toggle {
                    checked: view["choresFirst"] == true,
                    disabled: b,
                    onchange: move |x: bool| save.call((json!({ "choresFirst": x }), "Saved".into())),
                    label: "Chores first",
                    hint: "Games stay closed until today's chores are done in Den Duty. Chores waiting for a grown-up's OK count as done.",
                }
                Toggle {
                    checked: view["gameTime"] == true,
                    disabled: b,
                    onchange: move |x: bool| save.call((json!({ "gameTime": x }), "Saved".into())),
                    label: "Game time from the shop",
                    hint: "Rewards in Den Duty's shop with game minutes become bonus time here when a kid buys them, and show as handed over in Den Duty.",
                }
            }
            if !goals.is_empty() {
                Card {
                    title: "Family goals reached",
                    description: "Reached goals can unlock a family game night (Library, Game night).",
                    ul { class: "plain-list",
                        for g in goals {
                            li { key: "{st(&g, \"id\")}",
                                "{st(&g, \"icon\")} {st(&g, \"title\")}"
                                if let Some(r) = g["reward"].as_str().filter(|r| !r.is_empty()) {
                                    " · {r}"
                                }
                                " "
                                span { class: "muted small", "{date(&st(&g, \"reachedAt\"))}" }
                            }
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
    fn says_when_a_pc_was_seen() {
        let now = parse_iso_ms("2026-12-20T12:00:00Z").unwrap();
        assert_eq!(seen_ago("2026-12-20T11:59:00Z", now), "just now");
        assert_eq!(seen_ago("2026-12-20T11:30:00Z", now), "30 minutes ago");
        assert_eq!(seen_ago("2026-12-20T09:00:00Z", now), "3 hours ago");
        assert_eq!(seen_ago("2026-12-17T12:00:00Z", now), "3 days ago");
    }

    #[test]
    fn describes_a_pc() {
        assert_eq!(platform_name("win32"), "Windows");
        assert_eq!(platform_name("android"), "Android handheld");
        assert_eq!(platform_name("darwin"), "darwin");
        let pc: PcInfo = serde_json::from_value(json!({
            "name": "den", "online": true, "lastSeenAt": "2026-12-20T12:00:00Z", "lastUser": "Ben",
            "macs": [], "addresses": [], "platform": "linux", "appVersion": "1.2.0", "disks": [],
            "sunshine": false, "moonlight": false, "streamGames": [], "playing": []
        }))
        .unwrap();
        assert_eq!(pc_line(&pc), "Last signed in: Ben · Linux · app 1.2.0");
        assert_eq!(used_share(25.0, 100.0), 0.75);
        assert_eq!(used_share(0.0, 0.0), 0.0);
    }

    #[test]
    fn dates_without_a_browser() {
        assert_eq!(date("2026-12-12T08:00:00Z"), "12 Dec 2026");
        assert_eq!(clock("2026-12-12T08:05:09.000Z"), "08:05:09");
    }
}
