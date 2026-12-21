//! Emulators and BIOS (pages/EmulatorSetup.tsx), as the browser sees it: what each emulator
//! plays and needs, the recomps list, and for admins the PS2-in-the-browser switch, adding and
//! removing recomps, the BIOS files kept on the server and the No-Intro/Redump DATs for ROM
//! checks. Setting emulators and recomps up
//! on a PC is the desktop app's (a later phase), so the web shows the same notice as TS does.
//!
//! Not here yet: the connected-controller line and the arcade setup panel.

use dioxus::prelude::*;
use lootden_client::{Client, encode_component, with_query};
use lootden_shared::platform_info;
use serde_json::{Value, json};

use crate::Select;
use crate::components::format_bytes;
use crate::layout::{is_admin, use_me};
use crate::pages::settings::ConfirmButton;

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

fn arr(v: &Value, k: &str) -> Vec<Value> {
    v[k].as_array().cloned().unwrap_or_default()
}

/// "github.com" from "https://github.com/owner/name".
pub fn host_of(url: &str) -> String {
    url.split("://")
        .nth(1)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or_default()
        .to_string()
}

#[component]
pub fn EmulatorSetup() -> Element {
    let admin = is_admin(&use_me());
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let mut message = use_signal(String::new);
    let mut error = use_signal(String::new);
    let data = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            async move {
                let overview = client.get_json("/api/emulation").await.map_err(|e| e.message())?;
                let recomps = client.get_json("/api/recomps").await.unwrap_or(Value::Null);
                Ok::<_, String>((overview, recomps))
            }
        }
    });
    let again = use_callback(move |_| reload += 1);
    let (d, recomps) = match &*data.read() {
        None => return rsx! { p { class: "muted", "Loading…" } },
        Some(Err(e)) => return rsx! { p { class: "error", "{e}" } },
        Some(Ok(v)) => v.clone(),
    };
    let list: Vec<Value> = arr(&recomps, "builtIn")
        .into_iter()
        .chain(arr(&recomps, "added"))
        .collect();
    let consoles: Vec<(String, String)> = arr(&d, "platforms")
        .iter()
        .filter(|p| p["id"] != "pc")
        .map(|p| (s(p, "id"), s(p, "name")))
        .collect();
    let remove_recomp = use_callback({
        let client = client.clone();
        move |(id, name): (String, String)| {
            let client = client.clone();
            spawn(async move {
                match client
                    .send_json("DELETE", &format!("/api/recomps/{}", encode_component(&id)), None)
                    .await
                {
                    Ok(_) => message.set(format!("{name} is off the list.")),
                    Err(e) => error.set(e.message()),
                }
                again.call(());
            });
        }
    });
    rsx! {
        div { class: "emulator-setup",
            h1 { "Emulators and BIOS" }
            p { class: "notice",
                "Emulators are set up on each PC from the LootDen desktop app. Open this page in the app to download them and add BIOS files."
            }
            if !message.read().is_empty() {
                p { class: "notice", "{message}" }
            }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
            div { class: "emulator-list",
                for e in arr(&d, "emulators") {
                    EmulatorCard { key: "{s(&e, \"id\")}", info: e }
                }
            }
            h2 { "Recomps" }
            p { class: "muted small",
                "Native PC versions of console games, rebuilt by their developers from the original game. They play the copy in your library instead of an emulator, with widescreen, high frame rates and mods where the recomp has them. Each one downloads from its developer's GitHub releases, checked against GitHub's checksum. Once it's set up, the game's page has a Play with button for it."
            }
            p { class: "notice", "Recomps are set up on each PC from the LootDen desktop app (update it if this message stays in the app)." }
            div { class: "emulator-list",
                for r in list {
                    RecompCard { key: "{s(&r, \"id\")}", info: r, admin, on_delete: remove_recomp }
                }
            }
            if admin {
                AddRecomp { consoles, on_added: again }
                Ps2BrowserPanel { status: d["ps2Browser"].clone(), on_change: again }
                ServerBios { data: d.clone(), on_change: again }
                RomDats {}
            }
        }
    }
}

#[component]
fn EmulatorCard(info: Value) -> Element {
    let systems = arr(&info, "platforms")
        .iter()
        .filter_map(|p| p.as_str())
        .map(|p| platform_info(p).short)
        .collect::<Vec<_>>()
        .join(", ");
    let home = s(&info, "homepage");
    rsx! {
        section { class: "panel emulator-card",
            div { class: "inline", style: "justify-content: space-between",
                div {
                    h2 { "{s(&info, \"name\")}" }
                    p { class: "muted small",
                        "{systems} · "
                        a { href: "{home}", target: "_blank", rel: "noreferrer", "{host_of(&home)}" }
                    }
                }
            }
            if let Some(n) = info["note"].as_str() {
                p { class: "muted small", "{n}" }
            }
            if !arr(&info, "bios").is_empty() {
                ul { class: "bios-list",
                    for b in arr(&info, "bios") {
                        {
                            let required = b["required"] == true;
                            let examples = arr(&b, "examples").iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ");
                            let system = b["platform"].as_str().map(|p| format!(" ({})", platform_info(p).short)).unwrap_or_default();
                            rsx! {
                                li { key: "{s(&b, \"id\")}",
                                    span { class: if required { "missing" } else { "muted" }, if required { "✗" } else { "○" } }
                                    " {s(&b, \"label\")}{system}"
                                    span { class: "muted small",
                                        " e.g. {examples}"
                                        if b["autoFetch"] == true { ", downloaded with the emulator" }
                                    }
                                    if let Some(u) = b["officialUrl"].as_str() {
                                        " "
                                        a { href: "{u}", target: "_blank", rel: "noreferrer", class: "small", "Official download" }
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

#[component]
fn RecompCard(info: Value, admin: bool, on_delete: Callback<(String, String)>) -> Element {
    let repo = s(&info, "repo");
    let name = s(&info, "name");
    let id = s(&info, "id");
    let titles = arr(&info, "titles")
        .iter()
        .filter_map(|x| x.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    rsx! {
        section { class: "panel emulator-card",
            div {
                h2 { "{name}" }
                p { class: "muted small",
                    "{s(&info, \"game\")} ({platform_info(&s(&info, \"platform\")).short}) · "
                    a { href: "https://github.com/{repo}", target: "_blank", rel: "noreferrer", "github.com/{repo}" }
                }
            }
            if let Some(n) = info["note"].as_str() {
                p { class: "muted small", "{n}" }
            }
            if info["custom"] == true {
                p { class: "muted small",
                    "Added by an admin · plays {titles}"
                    if admin {
                        " "
                        ConfirmButton {
                            label: "Take off the list",
                            class: "small ghost",
                            question: "Take {name} off the list for everyone? PCs that set it up keep it until they remove it.",
                            onconfirm: move |_| on_delete.call((id.clone(), name.clone())),
                        }
                    }
                }
            }
        }
    }
}

/// Admin: a recomp LootDen doesn't know yet, from its GitHub link.
#[component]
fn AddRecomp(consoles: Vec<(String, String)>, on_added: Callback<()>) -> Element {
    let client = use_context::<Client>();
    let mut repo = use_signal(String::new);
    let mut platform = use_signal(String::new);
    let mut title = use_signal(String::new);
    let mut name = use_signal(String::new);
    let mut error = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let add = move |_| {
        let client = client.clone();
        let n = name.read().trim().to_string();
        let mut body = json!({ "repo": *repo.read(), "platform": *platform.read(), "titles": [*title.read()], "game": *title.read() });
        if !n.is_empty() {
            body["name"] = Value::String(n);
        }
        spawn(async move {
            busy.set(true);
            error.set(String::new());
            match client.send_json("POST", "/api/recomps", Some(&body)).await {
                Ok(_) => {
                    repo.set(String::new());
                    title.set(String::new());
                    name.set(String::new());
                    on_added.call(());
                }
                Err(e) => error.set(e.message()),
            }
            busy.set(false);
        });
    };
    let ready = !*busy.read() && !repo.read().is_empty() && !platform.read().is_empty() && !title.read().is_empty();
    rsx! {
        section { class: "panel",
            h2 { "Add a recomp" }
            p { class: "muted small",
                "For a recomp LootDen doesn't list yet. Paste its GitHub link and name the game it plays as it appears in your library; that game's page then offers it. PCs download it from the developer's releases. Recomps that ship a "
                code { "recomplauncher.json" }
                " are handed the game file and get their settings on the game's page; others start as they are and ask for the game themselves."
            }
            div { class: "inline",
                input { value: "{repo}", placeholder: "https://github.com/owner/name", aria_label: "GitHub link", oninput: move |e| repo.set(e.value()) }
                Select {
                    aria_label: "Console",
                    value: platform.read().clone(),
                    options: [(String::new(), "Console…".to_string())]
                        .into_iter()
                        .chain(consoles.iter().map(|(id, n)| (id.to_string(), n.to_string())))
                        .collect::<Vec<_>>(),
                    onchange: move |v| platform.set(v),
                }
                input { value: "{title}", placeholder: "Game title, e.g. NBA Street Vol. 2", aria_label: "Game title", oninput: move |e| title.set(e.value()) }
                input { value: "{name}", placeholder: "Name (optional)", aria_label: "Recomp name", oninput: move |e| name.set(e.value()) }
                button { class: "primary", disabled: !ready, onclick: add, "Add" }
            }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
        }
    }
}

/// The admin's switch for PS2 games in the browser (TabStationToo), which needs a fast PC.
#[component]
fn Ps2BrowserPanel(status: Value, on_change: Callback<()>) -> Element {
    let client = use_context::<Client>();
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let enabled = status["enabled"] == true;
    rsx! {
        section { class: "panel",
            h2 { "PS2 in the browser (experimental)" }
            label { class: "check",
                input {
                    r#type: "checkbox",
                    checked: enabled,
                    disabled: *busy.read(),
                    onchange: move |e| {
                        let client = client.clone();
                        let on = e.checked();
                        spawn(async move {
                            busy.set(true);
                            error.set(String::new());
                            match client.send_json("PUT", "/api/emulation/settings", Some(&json!({ "ps2Browser": on }))).await {
                                Ok(_) => on_change.call(()),
                                Err(e) => error.set(e.message()),
                            }
                            busy.set(false);
                        });
                    },
                }
                "Let players play PS2 games in the browser"
            }
            p { class: "muted small",
                "Runs PCSX2 in the browser through "
                a { href: "https://github.com/TabStationToo/TabStationToo", target: "_blank", rel: "noreferrer", "TabStationToo" }
                " (GPL-3.0), streaming the disc from this server. It needs a fast PC with Chrome or Edge, doesn't work on phones, and keeps memory cards in each browser. Turn it off if it's too demanding for your PCs; the desktop app still plays PS2 games in PCSX2."
            }
            if enabled {
                p { class: "muted small",
                    if status["available"] == true {
                        "Ready, with {s(&status, \"bios\")} from the BIOS files below."
                    } else {
                        "{s(&status, \"reason\")}"
                    }
                }
            }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
        }
    }
}

/// Admin: BIOS files dumped from your own consoles, kept on the server for every PC in the house.
#[component]
fn ServerBios(data: Value, on_change: Callback<()>) -> Element {
    let client = use_context::<Client>();
    let mut emulator = use_signal(String::new);
    let mut error = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let emulators = arr(&data, "emulators");
    let names: Vec<(String, String)> = emulators.iter().map(|e| (s(e, "id"), s(e, "name"))).collect();
    let upload = {
        let client = client.clone();
        move |e: FormEvent| {
            let client = client.clone();
            let files = e.files();
            let emu = emulator.read().clone();
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                for f in files {
                    let name = f.name();
                    let Ok(bytes) = f.read_bytes().await else { continue };
                    let path = with_query(
                        &format!("/api/emulation/bios/{}", encode_component(&name)),
                        &[("emulator", &emu)],
                    );
                    if let Err(e) = client
                        .send_bytes::<Value>("PUT", &path, bytes.to_vec(), "application/octet-stream")
                        .await
                    {
                        error.set(e.message());
                        break;
                    }
                }
                busy.set(false);
                on_change.call(());
            });
        }
    };
    let remove = use_callback(move |name: String| {
        let client = client.clone();
        spawn(async move {
            busy.set(true);
            if let Err(e) = client
                .send_json(
                    "DELETE",
                    &format!("/api/emulation/bios/{}", encode_component(&name)),
                    None,
                )
                .await
            {
                error.set(e.message());
            }
            busy.set(false);
            on_change.call(());
        });
    });
    let b = *busy.read();
    rsx! {
        section { class: "panel",
            h2 { "BIOS files on the server" }
            p { class: "muted small",
                "Upload BIOS and firmware files dumped from your own consoles once, and every PC can fetch them with \"Get BIOS files from the server\". They're only shared with signed-in players."
            }
            div { class: "inline",
                Select {
                    aria_label: "Emulator",
                    value: emulator.read().clone(),
                    options: [(String::new(), "Work out the emulator from the file name".to_string())]
                        .into_iter()
                        .chain(names.iter().map(|(id, n)| (id.to_string(), n.to_string())))
                        .collect::<Vec<_>>(),
                    onchange: move |v| emulator.set(v),
                }
                label { class: "button primary", aria_disabled: b,
                    "Upload BIOS files"
                    input { r#type: "file", multiple: true, hidden: true, disabled: b, onchange: upload }
                }
            }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
            if !arr(&data, "bios").is_empty() {
                table { class: "table",
                    tbody {
                        for f in arr(&data, "bios") {
                            {
                                let name = s(&f, "name");
                                let emu = names.iter().find(|(id, _)| *id == s(&f, "emulator")).map(|(_, n)| n.clone()).unwrap_or_default();
                                let sha: String = s(&f, "sha1").chars().take(10).collect();
                                rsx! {
                                    tr { key: "{name}",
                                        td { "{name}" }
                                        td { class: "muted", "{emu}" }
                                        td { class: "num", "{format_bytes(f[\"size\"].as_u64().unwrap_or(0))}" }
                                        td { class: "muted small", "SHA-1 {sha}" }
                                        td { class: "actions",
                                            ConfirmButton {
                                                label: "Delete",
                                                class: "danger",
                                                question: "Delete {name}?",
                                                onconfirm: move |_| remove.call(name.clone()),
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

/// "Checking 3 of 40: Game…" while a check of every game runs.
pub fn rom_progress(p: &Value) -> Option<String> {
    if p["running"] != true {
        return None;
    }
    let done = p["done"].as_u64().unwrap_or(0);
    let total = p["total"].as_u64().unwrap_or(0);
    let current = s(p, "current");
    let tail = if current.is_empty() {
        String::new()
    } else {
        format!(": {current}")
    };
    Some(format!("Checking {} of {total}{tail}…", done + 1))
}

/// Admins: No-Intro and Redump DATs, and checking every game against them
/// (components/RomChecks.tsx `RomDats`).
#[component]
fn RomDats() -> Element {
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let mut error = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let data = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            async move { client.get_json("/api/emulation/dats").await.ok() }
        }
    });
    let d = data.read().clone().flatten().unwrap_or(Value::Null);
    let dats = arr(&d, "dats");
    let no_dats = dats.is_empty();
    let progress = d["progress"].clone();
    let running = progress["running"] == true;
    // Follow a running check.
    use_effect(move || {
        let running = data
            .read()
            .as_ref()
            .is_some_and(|d| d.as_ref().is_some_and(|d| d["progress"]["running"] == true));
        if running {
            spawn(async move {
                crate::sleep(2000).await;
                reload += 1;
            });
        }
    });
    let upload = {
        let client = client.clone();
        move |e: FormEvent| {
            let client = client.clone();
            let files = e.files();
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                for f in files {
                    let res = match f.read_bytes().await {
                        Ok(bytes) => client
                            .send_bytes::<Value>(
                                "POST",
                                "/api/emulation/dats",
                                bytes.to_vec(),
                                "application/octet-stream",
                            )
                            .await
                            .map_err(|e| e.message()),
                        Err(e) => Err(e.to_string()),
                    };
                    if let Err(e) = res {
                        error.set(e);
                        break;
                    }
                }
                busy.set(false);
                reload += 1;
            });
        }
    };
    let act = use_callback({
        let client = client.clone();
        move |(method, path): (&'static str, String)| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                if let Err(e) = client.send_json(method, &path, None).await {
                    error.set(e.message());
                }
                busy.set(false);
                reload += 1;
            });
        }
    });
    let b = *busy.read();
    rsx! {
        section { class: "panel",
            h2 { "ROM checks" }
            p { class: "muted small",
                "Upload the "
                a { href: "https://datomatic.no-intro.org/index.php?page=download", target: "_blank", rel: "noreferrer", "No-Intro" }
                " (cartridges) and "
                a { href: "http://redump.org/downloads/", target: "_blank", rel: "noreferrer", "Redump" }
                " (discs) .dat files for your systems, and LootDen checks every console game against them, like RomVault does. A match means a known good, unmodified dump. Zipped ROMs are checked without unpacking; 7z, CHD and RVZ files can't be. New games are checked after each scan."
            }
            div { class: "inline wrap",
                label { class: "button primary", aria_disabled: b,
                    "Upload DAT files"
                    input { r#type: "file", accept: ".dat,.xml", multiple: true, hidden: true, disabled: b, onchange: upload }
                }
                button {
                    class: "secondary",
                    disabled: b || no_dats || running,
                    onclick: move |_| act.call(("POST", "/api/emulation/rom-check".to_string())),
                    "Check all games"
                }
                if let Some(text) = rom_progress(&progress) {
                    span { class: "muted small", "{text}" }
                }
            }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
            if !no_dats {
                table { class: "table",
                    tbody {
                        for dat in dats {
                            {
                                let id = dat["id"].as_i64().unwrap_or(0);
                                let name = s(&dat, "name");
                                let games = crate::pages::gamepanels::thousands(dat["games"].as_i64().unwrap_or(0));
                                rsx! {
                                    tr { key: "{id}",
                                        td { "{name}" }
                                        td { class: "muted small", "{s(&dat, \"version\")}" }
                                        td { class: "num", "{games} games" }
                                        td { class: "actions",
                                            ConfirmButton {
                                                label: "Remove",
                                                class: "danger",
                                                disabled: b,
                                                question: "Remove {name}?",
                                                onconfirm: move |_| act.call(("DELETE", format!("/api/emulation/dats/{id}"))),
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

#[cfg(test)]
mod tests {
    use super::rom_progress;
    use serde_json::json;

    #[test]
    fn rom_check_progress_reads_like_the_web_app() {
        assert_eq!(rom_progress(&json!({ "running": false, "done": 0, "total": 0 })), None);
        assert_eq!(
            rom_progress(&json!({ "running": true, "done": 2, "total": 40, "current": "Zelda" })).as_deref(),
            Some("Checking 3 of 40: Zelda…")
        );
        assert_eq!(
            rom_progress(&json!({ "running": true, "done": 0, "total": 5, "current": null })).as_deref(),
            Some("Checking 1 of 5…")
        );
    }

    #[test]
    fn shows_the_homepage_host() {
        assert_eq!(super::host_of("https://www.retroarch.com/"), "www.retroarch.com");
        assert_eq!(super::host_of("https://pcsx2.net"), "pcsx2.net");
    }
}
