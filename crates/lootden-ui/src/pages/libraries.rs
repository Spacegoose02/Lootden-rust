//! Game libraries on the profile (components/GameLibraries.tsx): connect store accounts (Steam,
//! GOG, Epic, Humble, Xbox, PlayStation, RetroAchievements...) so their games show in the
//! Library. Admins also switch each add-on on or off and fill in shared keys for everyone.

use std::collections::BTreeMap;

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use lootden_shared::addons::AddonView;
use serde_json::{Value, json};

use crate::Route;
use crate::pages::gamepanels::{DATE_TIME, local_time};

type Say = Callback<(String, bool)>;

/// Back from Sign in with Steam the server lands on /profile?steam=<what happened> or
/// ?steamError=<why not>. The Profile route has no query, so read the address bar and tidy it.
fn steam_return() -> Option<(String, bool)> {
    #[cfg(feature = "web")]
    {
        let w = web_sys::window()?;
        let search = w.location().search().ok()?;
        let mut found = None;
        for pair in search.trim_start_matches('?').split('&') {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let v = js_sys::decode_uri_component(&v.replace('+', " "))
                .ok()
                .and_then(|s| s.as_string())
                .unwrap_or_default();
            match k {
                "steam" => found = Some((v, false)),
                "steamError" => found = Some((v, true)),
                _ => {}
            }
        }
        if found.is_some() {
            let history = js_sys::Reflect::get(&w, &"history".into()).ok()?;
            if let Ok(f) = js_sys::Reflect::get(&history, &"replaceState".into()) {
                let path = format!(
                    "{}{}",
                    w.location().pathname().unwrap_or_default(),
                    w.location().hash().unwrap_or_default()
                );
                let _ =
                    js_sys::Function::from(f).call3(&history, &wasm_bindgen::JsValue::NULL, &"".into(), &path.into());
            }
        }
        found
    }
    #[cfg(not(feature = "web"))]
    None
}

/// Profile: connect store accounts (Steam, GOG, Epic...) so their games show in the Library.
#[component]
pub fn GameLibraries(admin: bool) -> Element {
    let client = use_context::<Client>();
    let mut list = use_signal(|| None::<Vec<AddonView>>);
    let mut msg = use_signal(steam_return);
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                match client.send_as::<Vec<AddonView>>("GET", "/api/addons", None).await {
                    Ok(l) => list.set(Some(l)),
                    Err(e) => msg.set(Some((e.message(), true))),
                }
            });
        }
    });
    let on_list = use_callback(move |l: Vec<AddonView>| list.set(Some(l)));
    let say: Say = use_callback(move |m: (String, bool)| msg.set(Some(m)));
    let Some(l) = list.read().clone() else {
        return match msg.read().clone() {
            Some((text, _)) => rsx! { p { class: "error", "{text}" } },
            None => rsx! {},
        };
    };
    let shown: Vec<AddonView> = l.into_iter().filter(|a| a.enabled || admin).collect();
    rsx! {
        section { class: "panel game-libraries", id: "libraries",
            h2 { "Game libraries" }
            p { class: "muted small",
                "Connect your accounts on other stores and their games show up under "
                Link { to: Route::library(&[("tab", "all"), ("source", "stores")]), "your Library" }
                ", next to what's on this server. Only you see your accounts and games. They're kept with your LootDen account, not on this device, so every device you sign in on gets them without entering anything again; keys and tokens are stored encrypted and never sent back to a browser."
            }
            if let Some((text, bad)) = msg.read().clone() {
                p { class: if bad { "error" } else { "ok" }, "{text}" }
            }
            if shown.is_empty() {
                p { class: "muted", "No library add-ons are switched on." }
            }
            for a in shown {
                AddonCard { key: "{a.id}", addon: a, admin, on_list, say }
            }
        }
    }
}

fn saved_config(a: &AddonView) -> BTreeMap<String, String> {
    a.account.as_ref().map(|x| x.config.clone()).unwrap_or_default()
}

#[component]
fn AddonCard(addon: AddonView, admin: bool, on_list: Callback<Vec<AddonView>>, say: Say) -> Element {
    let client = use_context::<Client>();
    let mut config = use_signal(|| saved_config(&addon));
    // A sign-in on the store's site (or another device) can fill fields in; show what's saved.
    let saved = saved_config(&addon);
    use_effect(use_reactive!(|saved| config.set(saved)));
    let shared_fields: Vec<_> = addon.fields.iter().filter(|f| f.shared).cloned().collect();
    let mut shared = use_signal(|| {
        shared_fields
            .iter()
            .map(|f| {
                let v = if addon.shared_set.contains(&f.key) {
                    "********"
                } else {
                    ""
                };
                (f.key.clone(), v.to_string())
            })
            .collect::<BTreeMap<_, _>>()
    });
    let mut busy = use_signal(|| false);
    #[cfg_attr(feature = "web", allow(unused_mut))]
    let mut waiting = use_signal(|| false);
    #[cfg_attr(feature = "web", allow(unused_mut))]
    let mut sign_in_url = use_signal(|| None::<String>);
    let id = addon.id.clone();
    let name = addon.name.clone();
    // Runs a call that answers the new list and a message; on failure the account keeps the
    // error, so read the list again to show it there too.
    let run = use_callback({
        let client = client.clone();
        move |(method, path, body, done): (&'static str, String, Option<Value>, String)| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                match client.send_json(method, &path, body.as_ref()).await {
                    Ok(v) => {
                        let (addons, games) = if v.is_array() {
                            (v.clone(), None)
                        } else {
                            (v["addons"].clone(), v["games"].as_i64())
                        };
                        if let Ok(l) = serde_json::from_value::<Vec<AddonView>>(addons) {
                            on_list.call(l);
                        }
                        say.call((done.replace("{games}", &games.unwrap_or(0).to_string()), false));
                    }
                    Err(e) => {
                        say.call((e.message(), true));
                        if let Ok(l) = client.send_as::<Vec<AddonView>>("GET", "/api/addons", None).await {
                            on_list.call(l);
                        }
                    }
                }
                busy.set(false);
            });
        }
    });
    // The desktop app finishes a store sign-in in the system browser: look for the result for a
    // few minutes.
    #[cfg(not(feature = "web"))]
    let watch = {
        let client = client.clone();
        let id = id.clone();
        let name = name.clone();
        let before = serde_json::to_string(&saved_config(&addon)).unwrap_or_default();
        move || {
            let client = client.clone();
            let id = id.clone();
            let name = name.clone();
            let before = before.clone();
            spawn(async move {
                let started = crate::components::now_ms();
                while *waiting.peek() && crate::components::now_ms() - started < 5.0 * 60_000.0 {
                    crate::sleep(3000).await;
                    let Ok(l) = client.send_as::<Vec<AddonView>>("GET", "/api/addons", None).await else {
                        continue;
                    };
                    let now = l.iter().find(|a| a.id == id).map(saved_config).unwrap_or_default();
                    if serde_json::to_string(&now).unwrap_or_default() != before {
                        on_list.call(l);
                        say.call((format!("{name} linked"), false));
                        break;
                    }
                }
                waiting.set(false);
            });
        }
    };
    let sign_in = {
        let client = client.clone();
        let name = name.clone();
        let start = addon.sign_in.as_ref().map(|s| s.start.clone()).unwrap_or_default();
        move |_| {
            let client = client.clone();
            let name = name.clone();
            let start = start.clone();
            #[cfg(not(feature = "web"))]
            let watch = watch.clone();
            spawn(async move {
                busy.set(true);
                match client.send_json("POST", &start, None).await {
                    Ok(v) => {
                        let url = v["url"].as_str().unwrap_or_default().to_string();
                        #[cfg(feature = "web")]
                        {
                            if let Some(w) = web_sys::window() {
                                let _ = w.location().set_href(&url);
                            }
                            say.call((format!("Opening {name}…"), false));
                        }
                        #[cfg(not(feature = "web"))]
                        {
                            // No way to hand the browser a page from here: offer the link and
                            // watch for the account to change.
                            sign_in_url.set(Some(url));
                            waiting.set(true);
                            watch();
                            say.call((
                                format!("Finish signing in to {name} in your browser; this page updates by itself."),
                                false,
                            ));
                        }
                    }
                    Err(e) => say.call((e.message(), true)),
                }
                busy.set(false);
            });
        }
    };
    let acc = addon.account.clone();
    let b = *busy.read();
    let w = *waiting.read();
    let (tone, status) = if !addon.enabled {
        ("muted", "Off on this server".to_string())
    } else {
        match &acc {
            None => ("muted", "Not connected".to_string()),
            Some(a) if a.error.is_some() => ("bad", "Sync failing".to_string()),
            Some(a) => ("good", format!("{} games", a.games)),
        }
    };
    let path = |tail: &str| format!("/api/addons/{}{tail}", encode_component(&id));
    let account_path = path("/account");
    let sync_path = path("/sync");
    let shared_path = path("/shared");
    let enabled_path = path("");
    rsx! {
        section { class: "settings-card",
            header {
                div {
                    h2 { "{addon.name}" }
                    p { class: "muted small",
                        "{addon.description}"
                        if let Some(h) = addon.homepage.clone() {
                            " "
                            a { href: "{h}", target: "_blank", rel: "noreferrer", "More" }
                        }
                    }
                }
                div { class: "settings-status",
                    span { class: "pill {tone}", "{status}" }
                }
            }
            div { class: "settings-body",
                if addon.enabled && !addon.fields.is_empty() {
                    div { class: "field-grid",
                        for f in addon.fields.clone() {
                            label { key: "{f.key}", class: "field",
                                span { class: "field-label", "{f.label}" }
                                input {
                                    r#type: if f.secret { "password" } else { "text" },
                                    placeholder: if f.shared && addon.shared_set.contains(&f.key) { "Set by your admin for everyone; leave empty".to_string() } else { f.placeholder.clone().unwrap_or_default() },
                                    value: config.read().get(&f.key).cloned().unwrap_or_default(),
                                    autocomplete: "off",
                                    oninput: {
                                        let k = f.key.clone();
                                        move |e: FormEvent| {
                                            config.write().insert(k.clone(), e.value());
                                        }
                                    },
                                }
                                if f.link.is_some() || f.help.is_some() {
                                    small { class: "muted",
                                        if let Some(l) = f.link.clone() {
                                            a { href: "{l.url}", target: "_blank", rel: "noreferrer", "{l.label}" }
                                            if f.help.is_some() { ". " }
                                        }
                                        {f.help.clone().unwrap_or_default()}
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(a) = acc.clone() {
                    if let Some(e) = a.error.clone() {
                        p { class: "small error", "{e}" }
                    } else if let Some(t) = a.last_sync_at.clone() {
                        p { class: "small muted", "Synced {local_time(&t, DATE_TIME)}" }
                    }
                }
                if let Some(url) = sign_in_url.read().clone() {
                    p { class: "small",
                        a { href: "{url}", target: "_blank", rel: "noreferrer", "Open the {addon.name} sign-in page" }
                    }
                }
                if admin && addon.enabled && !shared_fields.is_empty() {
                    div { class: "addon-shared",
                        h4 { "For everyone on this server" }
                        p { class: "muted small", "Admins only: filled in here, people can leave it empty on their own card. Their own value still wins." }
                        div { class: "field-grid",
                            for f in shared_fields.clone() {
                                label { key: "{f.key}", class: "field",
                                    span { class: "field-label", "{f.label}" }
                                    input {
                                        r#type: if f.secret { "password" } else { "text" },
                                        value: shared.read().get(&f.key).cloned().unwrap_or_default(),
                                        autocomplete: "off",
                                        oninput: {
                                            let k = f.key.clone();
                                            move |e: FormEvent| {
                                                shared.write().insert(k.clone(), e.value());
                                            }
                                        },
                                    }
                                    if let Some(h) = f.help.clone() {
                                        small { class: "muted", "{h}" }
                                    }
                                }
                            }
                        }
                        button {
                            class: "secondary",
                            disabled: b,
                            onclick: {
                                let p = shared_path.clone();
                                let name = name.clone();
                                move |_| run.call(("PUT", p.clone(), Some(json!({ "config": shared.read().clone() })), format!("{name}: saved for everyone")))
                            },
                            "Save for everyone"
                        }
                    }
                }
                if admin {
                    crate::settings_ui::Toggle {
                        checked: addon.enabled,
                        label: "Available on this server",
                        hint: "Admins only: switching it off hides it and its games for everyone",
                        onchange: {
                            let p = enabled_path.clone();
                            let name = name.clone();
                            move |v: bool| run.call(("PUT", p.clone(), Some(json!({ "enabled": v })), format!("{name} {} for everyone", if v { "switched on" } else { "switched off" })))
                        },
                    }
                }
            }
            if addon.enabled {
                footer { class: "settings-actions",
                    if acc.is_some() {
                        button {
                            class: "ghost",
                            disabled: b,
                            onclick: {
                                let p = account_path.clone();
                                let name = name.clone();
                                move |_| run.call(("DELETE", p.clone(), None, format!("{name} disconnected")))
                            },
                            "Disconnect"
                        }
                        button {
                            class: "ghost",
                            disabled: b,
                            onclick: {
                                let p = sync_path.clone();
                                let name = name.clone();
                                move |_| run.call(("POST", p.clone(), None, format!("{name}: {{games}} games")))
                            },
                            "Sync now"
                        }
                    }
                    if let Some(s) = addon.sign_in.clone() {
                        button { class: "secondary", disabled: b || w, onclick: sign_in,
                            if w { "Waiting for the browser…" } else { "{s.label}" }
                        }
                    }
                    button {
                        class: "primary",
                        disabled: b,
                        onclick: {
                            let p = account_path.clone();
                            let name = name.clone();
                            move |_| run.call(("PUT", p.clone(), Some(json!({ "config": config.read().clone() })), format!("{name} connected: {{games}} games")))
                        },
                        if b { "Syncing…" } else if acc.is_some() { "Save" } else { "Connect" }
                    }
                }
            }
        }
    }
}
