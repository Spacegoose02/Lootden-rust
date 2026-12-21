//! Panels on a game's page that come from their own TS components: the ROM check badge
//! (RomChecks.tsx), play history (Achievements.tsx `GameSessionsPanel`), Send to PC
//! (SendToPc.tsx), earn locks (EarnLock.tsx), saves (SavesPanel.tsx), the developer's
//! latest updates (UpdatesPanel.tsx) and PS3 licences (Licences.tsx).

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use lootden_shared::GameDetail as Game;
use serde_json::{Value, json};

use crate::components::{format_bytes, format_playtime};
use crate::layout::{is_admin, use_me};
use crate::pages::settings::ConfirmButton;

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

fn game_path(id: &str, tail: &str) -> String {
    format!("/api/games/{}{tail}", encode_component(id))
}

/// Energy as the web app shows it (api.ts `formatEnergy`): "850 Wh", "1.2 kWh".
pub fn format_energy(wh: f64) -> String {
    if wh >= 1000.0 {
        format!("{:.1} kWh", wh / 1000.0)
    } else {
        format!("{} Wh", wh.round() as i64)
    }
}

/// 16000 as "16,000", like toLocaleString.
pub fn thousands(n: i64) -> String {
    let digits = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// An ISO time without the browser's help: "2026-12-19 10:20" (UTC), or the date alone.
pub fn plain_time(iso: &str, with_time: bool) -> String {
    if with_time {
        iso.get(..16)
            .map(|t| t.replace('T', " "))
            .unwrap_or_else(|| iso.to_string())
    } else {
        iso.get(..10).unwrap_or(iso).to_string()
    }
}

/// Date and time fields for `local_time`, as `toLocaleString()` shows with no options.
pub const DATE_TIME: &[(&str, &str)] = &[
    ("year", "numeric"),
    ("month", "numeric"),
    ("day", "numeric"),
    ("hour", "numeric"),
    ("minute", "2-digit"),
    ("second", "2-digit"),
];
/// The date alone, as `toLocaleDateString()` shows it.
pub const DATE_ONLY: &[(&str, &str)] = &[("year", "numeric"), ("month", "numeric"), ("day", "numeric")];

/// An ISO time in the person's own time zone and language, the way the TS app's
/// `toLocaleString(undefined, opts)` shows it. The native app has no Intl, so it shows the
/// plain UTC time instead.
pub fn local_time(iso: &str, opts: &[(&str, &str)]) -> String {
    #[cfg(feature = "web")]
    {
        use wasm_bindgen::JsValue;
        let d = js_sys::Date::new(&JsValue::from_str(iso));
        if !d.get_time().is_nan() {
            let o = js_sys::Object::new();
            for (k, v) in opts {
                let _ = js_sys::Reflect::set(&o, &JsValue::from_str(k), &JsValue::from_str(v));
            }
            let lang = web_sys::window()
                .and_then(|w| w.navigator().language())
                .unwrap_or_else(|| "en".into());
            return String::from(d.to_locale_string(&lang, &o));
        }
    }
    plain_time(iso, opts.iter().any(|(k, _)| *k == "hour"))
}

const fn rom_label(status: &str) -> &'static str {
    match status.as_bytes() {
        b"verified" => "✔ Verified dump",
        b"partial" => "Partly verified",
        b"unknown" => "Not in the DATs",
        _ => "Can't check (packed)",
    }
}

/// The hover text on a ROM check: what matched, each file, and when it was checked.
fn rom_title(check: Option<&Value>) -> String {
    let Some(c) = check else {
        return "Check this game's files against the uploaded No-Intro and Redump DATs".into();
    };
    let matched = s(c, "matched");
    let mut lines = vec![if matched.is_empty() {
        "No file matched a No-Intro or Redump DAT. It could be a hack, a patched or bad dump, or a system with no DAT uploaded.".to_string()
    } else if !s(c, "dat").is_empty() {
        format!("{matched} in {}", s(c, "dat"))
    } else {
        matched
    }];
    for f in c["files"].as_array().into_iter().flatten() {
        let mark = if f["match"].as_str().is_some_and(|m| !m.is_empty()) {
            "✔"
        } else {
            "✘"
        };
        lines.push(format!("{mark} {}", s(f, "path")));
    }
    lines.push(format!("Checked {}", local_time(&s(c, "checkedAt"), DATE_TIME)));
    lines.join("\n")
}

/// The game page's No-Intro/Redump badge for an emulated game; admins can check it again
/// (RomChecks.tsx `RomBadge`).
#[component]
pub fn RomBadge(game_id: String, admin: bool) -> Element {
    let client = use_context::<Client>();
    let mut check = use_signal(|| None::<Value>);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let gid = game_id.clone();
    let c2 = client.clone();
    use_resource(use_reactive!(|gid| {
        let client = c2.clone();
        async move {
            check.set(None);
            let v = client.get_json(&game_path(&gid, "/rom-check")).await.ok();
            // The server answers null for a game that was never checked.
            check.set(v.filter(|v| v.is_object()));
        }
    }));
    let current = check.read().clone();
    if current.is_none() && !admin {
        return rsx! {};
    }
    let title = rom_title(current.as_ref());
    let run = move |_| {
        let client = client.clone();
        let path = game_path(&game_id, "/rom-check");
        spawn(async move {
            busy.set(true);
            error.set(String::new());
            match client.send_json("POST", &path, None).await {
                Ok(v) => check.set(Some(v)),
                Err(e) => error.set(e.message()),
            }
            busy.set(false);
        });
    };
    let b = *busy.read();
    rsx! {
        p { class: "compat-badges",
            if let Some(c) = &current {
                span { class: "badge rom-{s(c, \"status\")}", title: "{title}", {rom_label(&s(c, "status"))} }
            }
            if admin {
                button { class: "ghost small", disabled: b, title: "{title}", onclick: run,
                    if b { "Checking…" } else if current.is_some() { "Check again" } else { "Check ROM" }
                }
            }
            if !error.read().is_empty() {
                span { class: "error small", " {error}" }
            }
        }
    }
}

/// This person's sessions in one game: how often, how long, on which PC
/// (Achievements.tsx `GameSessionsPanel`).
#[component]
pub fn GameSessionsPanel(game_id: String) -> Element {
    let client = use_context::<Client>();
    let mut all = use_signal(|| false);
    let gid = game_id.clone();
    let data = use_resource(use_reactive!(|gid| {
        let client = client.clone();
        async move { client.get_json(&game_path(&gid, "/sessions")).await.ok() }
    }));
    let Some(d) = data.read().clone().flatten() else {
        return rsx! {};
    };
    let count = d["count"].as_i64().unwrap_or(0);
    if count == 0 {
        return rsx! {};
    }
    let secs = |k: &str| format_playtime(d[k].as_i64().unwrap_or(0));
    let total_wh = d["totalWh"].as_f64();
    let mut tiles = vec![
        ("Sessions", thousands(count)),
        ("Total", secs("totalSeconds")),
        ("Average", secs("averageSeconds")),
        ("Longest", secs("longestSeconds")),
    ];
    if let Some(wh) = total_wh {
        tiles.push(("Power used", format_energy(wh)));
    }
    let sessions = d["sessions"].as_array().cloned().unwrap_or_default();
    let shown = if *all.read() {
        sessions.len()
    } else {
        sessions.len().min(5)
    };
    let first = s(&d, "firstPlayedAt");
    rsx! {
        section { class: "panel play-history",
            h2 { "My play history" }
            div { class: "stat-tiles",
                for (label , value) in tiles {
                    div { key: "{label}", class: "stat-tile",
                        small { class: "muted", "{label}" }
                        strong { "{value}" }
                    }
                }
            }
            table { class: "table",
                thead {
                    tr {
                        th { "When" }
                        th { "PC" }
                        th { class: "num", "Played" }
                        if total_wh.is_some() {
                            th { class: "num", "Power" }
                        }
                    }
                }
                tbody {
                    for x in sessions.iter().take(shown) {
                        tr { key: "{s(x, \"startedAt\")}",
                            td {
                                {local_time(&s(x, "startedAt"), &[("weekday", "short"), ("day", "numeric"), ("month", "short"), ("hour", "2-digit"), ("minute", "2-digit")])}
                            }
                            td { {x["device"].as_str().unwrap_or("—").to_string()} }
                            td { class: "num", {format_playtime(x["seconds"].as_i64().unwrap_or(0))} }
                            if total_wh.is_some() {
                                td { class: "num", {x["energyWh"].as_f64().map(format_energy).unwrap_or_else(|| "—".into())} }
                            }
                        }
                    }
                }
            }
            if sessions.len() > shown {
                button { class: "ghost small", onclick: move |_| all.set(true), "Show the last {sessions.len()}" }
            }
            if !first.is_empty() {
                p { class: "muted small",
                    "First played {local_time(&first, &[(\"day\", \"numeric\"), (\"month\", \"short\"), (\"year\", \"numeric\")])}."
                }
            }
        }
    }
}

/// Which devices can take a game: PC games only go to PCs, Android games (APKs) only to
/// Android handhelds, console games to either.
pub fn send_target_fits(game_platform: &str, target_platform: Option<&str>) -> bool {
    match game_platform {
        "pc" => target_platform != Some("android"),
        "android" => target_platform == Some("android"),
        _ => true,
    }
}

/// Send to PC on a game's page (SendToPc.tsx `SendToPcButton`): pick one of the household's
/// PCs and the LootDen app there downloads and installs the game by itself, now or when the PC
/// next comes on. Console games can go to Android handhelds with the LootDen app too.
#[component]
pub fn SendToPcButton(game_id: String, title: String, size_bytes: u64, platform: String) -> Element {
    let client = use_context::<Client>();
    let mut open = use_signal(|| false);
    let mut note = use_signal(|| None::<(String, bool)>);
    let all = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            async move {
                client
                    .get_json("/api/pcs/targets")
                    .await
                    .ok()
                    .and_then(|v| v.as_array().cloned())
                    .unwrap_or_default()
            }
        }
    });
    let targets: Vec<Value> = all
        .read()
        .clone()
        .unwrap_or_default()
        .into_iter()
        .filter(|t| send_target_fits(&platform, t["platform"].as_str()))
        .collect();
    if targets.is_empty() {
        return rsx! {};
    }
    let handhelds = targets.iter().any(|t| t["platform"] == "android");
    let send = use_callback(move |(name, online): (String, bool)| {
        let client = client.clone();
        let (gid, title) = (game_id.clone(), title.clone());
        spawn(async move {
            let path = format!("/api/pcs/{}/install", encode_component(&name));
            match client.send_json("POST", &path, Some(&json!({ "gameId": gid }))).await {
                Ok(_) => {
                    note.set(Some((
                        if online {
                            format!("Sent! {title} is downloading on {name}.")
                        } else {
                            format!("Sent! {title} downloads when {name} is next on.")
                        },
                        false,
                    )));
                    open.set(false);
                }
                Err(e) => note.set(Some((e.message(), true))),
            }
        });
    });
    rsx! {
        div {
            class: "shelf-button",
            onkeydown: move |e: KeyboardEvent| {
                if e.key() == Key::Escape {
                    open.set(false);
                }
            },
            button { class: "secondary", aria_haspopup: "menu", aria_expanded: *open.read(), onclick: move |_| open.toggle(),
                if handhelds { "🎮 Send to…" } else { "🖥️ Send to PC" }
            }
            if *open.read() {
                div { class: "shelf-menu panel", role: "menu",
                    for t in targets {
                        {
                            let name = s(&t, "name");
                            let online = t["online"] == true;
                            let free = t["freeBytes"].as_f64().unwrap_or(0.0);
                            let tight = free > 0.0 && free < size_bytes as f64 * 1.5;
                            let user = s(&t, "lastUser");
                            let android = t["platform"] == "android";
                            let n2 = name.clone();
                            rsx! {
                                button { key: "{name}", role: "menuitem", class: "menu-item", onclick: move |_| send.call((n2.clone(), online)),
                                    span {
                                        if online { "🟢 " } else { "⚪ " }
                                        if android { "🎮 " }
                                        strong { "{name}" }
                                        if !user.is_empty() {
                                            small { class: "muted", " · {user}" }
                                        }
                                    }
                                    if free > 0.0 {
                                        small { class: if tight { "warn-text" } else { "muted" }, "{format_bytes(free as u64)} free" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some((text, err)) = note.read().clone() {
                p { class: if err { "error small" } else { "notice small" }, role: "status", "{text}" }
            }
        }
    }
}

/// A game's page: "earn this in Den Duty first", or how long a reward keeps it unlocked
/// (EarnLock.tsx `EarnLockBanner`).
#[component]
pub fn EarnLockBanner(game_id: String) -> Element {
    let client = use_context::<Client>();
    let gid = game_id.clone();
    let lock = use_resource(use_reactive!(|gid| {
        let client = client.clone();
        async move { client.get_json(&game_path(&gid, "/lock")).await.ok() }
    }));
    let Some(l) = lock.read().clone().flatten() else {
        return rsx! {};
    };
    if let Some(reason) = l["reason"].as_str() {
        return rsx! { p { class: "notice earn-lock", "🔒 {reason}" } };
    }
    if let Some(until) = l["unlockedUntil"].as_str() {
        let when = local_time(
            until,
            &[("weekday", "short"), ("hour", "2-digit"), ("minute", "2-digit")],
        );
        return rsx! { p { class: "notice earn-lock", "🔓 Unlocked with a Den Duty reward until {when}" } };
    }
    rsx! {}
}

/// Admin tab: kids who have to earn this game with a Den Duty shop reward before they can
/// play it (EarnLock.tsx `EarnersAdmin`).
#[component]
pub fn EarnersAdmin(game_id: String) -> Element {
    let client = use_context::<Client>();
    let mut ids = use_signal(|| None::<Vec<i64>>);
    let mut msg = use_signal(|| None::<(String, bool)>);
    let gid = game_id.clone();
    let c2 = client.clone();
    let kids = use_resource(use_reactive!(|gid| {
        let client = c2.clone();
        async move {
            let earners = client.get_json(&game_path(&gid, "/earners")).await.ok();
            ids.set(earners.and_then(|v| serde_json::from_value(v["userIds"].clone()).ok()));
            client
                .get_json("/api/users")
                .await
                .ok()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default()
                .into_iter()
                .filter(|u| u["kidMode"] == true)
                .collect::<Vec<_>>()
        }
    }));
    let kids = kids.read().clone().unwrap_or_default();
    let Some(now) = ids.read().clone() else { return rsx! {} };
    if kids.is_empty() {
        return rsx! {};
    }
    let toggle = use_callback(move |(id, on): (i64, bool)| {
        let client = client.clone();
        let current = ids.peek().clone().unwrap_or_default();
        let next: Vec<i64> = if on {
            current.into_iter().chain(std::iter::once(id)).collect()
        } else {
            current.into_iter().filter(|x| *x != id).collect()
        };
        let path = game_path(&game_id, "/earners");
        spawn(async move {
            match client.send_json("PUT", &path, Some(&json!({ "userIds": next }))).await {
                Ok(v) => {
                    ids.set(serde_json::from_value(v["userIds"].clone()).ok());
                    msg.set(Some(("Saved".into(), false)));
                }
                Err(e) => msg.set(Some((e.message(), true))),
            }
        });
    });
    rsx! {
        section { class: "panel",
            h3 { "🔒 Earn it in Den Duty" }
            p { class: "muted small",
                "Kids ticked here can only play this game after buying it as a reward in Den Duty's shop (make a shop item that unlocks it, for a few hours or a weekend). Needs the Den Duty link in Settings, Family."
            }
            div { class: "inline wrap",
                for k in kids {
                    {
                        let id = k["id"].as_i64().unwrap_or(0);
                        rsx! {
                            label { key: "{id}", class: "check",
                                input {
                                    r#type: "checkbox",
                                    checked: now.contains(&id),
                                    onchange: move |e: FormEvent| toggle.call((id, e.checked())),
                                }
                                span { "{s(&k, \"displayName\")}" }
                            }
                        }
                    }
                }
            }
            if let Some((text, err)) = msg.read().clone() {
                p { class: if err { "error small" } else { "notice small" }, "{text}" }
            }
        }
    }
}

/// What a backup came from, after its device: a recomp's name, or "save state".
pub fn runner_label(runner: Option<&str>) -> String {
    match runner {
        Some(r) if r.starts_with("recomp:") => {
            let name = lootden_shared::recomps::recomp_info(&r[7..], &[])
                .and_then(|i| i["name"].as_str().map(str::to_string))
                .unwrap_or_else(|| "recomp".into());
            format!(" · {name}")
        }
        Some(r) if r.starts_with("state:") => " · save state".into(),
        _ => String::new(),
    }
}

/// Save sync (SavesPanel.tsx `SavesPanel`): your backups for this game and where the game
/// keeps its saves. Backing up and restoring on a PC is the desktop app's; the web lists the
/// backups, uploads a zip, downloads and deletes, and admins set the save folder.
#[component]
pub fn SavesPanel(game: Game, on_change: EventHandler<Game>) -> Element {
    let me = use_me();
    let admin = is_admin(&me);
    let client = use_context::<Client>();
    let base = game_path(&game.summary.id, "/saves");
    let mut reload = use_signal(|| 0u32);
    let mut error = use_signal(String::new);
    let mut message = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let b2 = base.clone();
    let c2 = client.clone();
    let saves = use_resource(use_reactive!(|b2| {
        let client = c2.clone();
        let _ = reload();
        async move {
            match client.get_json(&b2).await {
                Ok(v) => Some(v.as_array().cloned().unwrap_or_default()),
                Err(e) => {
                    error.set(e.message());
                    None
                }
            }
        }
    }));
    if me.user.is_none() {
        return rsx! {};
    }
    let upload = {
        let (client, base) = (client.clone(), base.clone());
        move |e: FormEvent| {
            let (client, base) = (client.clone(), base.clone());
            let files = e.files();
            spawn(async move {
                let Some(f) = files.into_iter().next() else { return };
                busy.set(true);
                error.set(String::new());
                message.set(String::new());
                let path = format!("{base}?device={}", encode_component("Web upload"));
                let r = match f.read_bytes().await {
                    Ok(bytes) => client
                        .send_bytes::<Value>("POST", &path, bytes.to_vec(), "application/octet-stream")
                        .await
                        .map_err(|e| e.message()),
                    Err(e) => Err(e.to_string()),
                };
                match r {
                    Ok(_) => message.set("Uploaded.".into()),
                    Err(e) => error.set(e),
                }
                busy.set(false);
                reload += 1;
            });
        }
    };
    let delete = use_callback({
        let (client, base) = (client.clone(), base.clone());
        move |save_id: i64| {
            let (client, base) = (client.clone(), base.clone());
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                message.set(String::new());
                if let Err(e) = client.send_json("DELETE", &format!("{base}/{save_id}"), None).await {
                    error.set(e.message());
                }
                busy.set(false);
                reload += 1;
            });
        }
    });
    let emulated = game.summary.platform != "pc";
    let emulator = emulated
        .then(|| lootden_shared::emulation::platform_info(&game.summary.platform).emulator)
        .flatten()
        .and_then(|id| lootden_shared::emulation::emulator_info(&id));
    let emu_line = match emulator {
        Some(e) if e.save_sync => format!(
            "Saves and memory cards from {} sync on their own: newer ones come down before you play, and the ones that changed go up when you stop. Playing in the browser uses the same save.",
            e.name
        ),
        Some(e) => format!("{} keeps saves on each PC for now.", e.name),
        None => "This emulator keeps saves on each PC for now.".into(),
    };
    let desktop = crate::local::use_local().is_some();
    let list = saves.read().clone().flatten();
    let b = *busy.read();
    rsx! {
        section { class: "panel saves",
            h2 { "Saves" }
            p { class: "muted small",
                "Your save backups follow you between computers. They're private to your profile; the server keeps your last 10 per game."
                if desktop { " The app backs up automatically every time you close the game." }
            }
            if emulated {
                p { class: "small", "{emu_line}" }
            } else if let Some(p) = &game.save_path {
                p { class: "small",
                    "Save folder: "
                    code { "{p}" }
                }
            } else {
                p { class: "muted small",
                    if admin { "Set the save folder below to turn on sync for this game." } else { "An admin hasn't set where this game keeps its saves yet. You can still upload a zip." }
                }
            }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
            if !message.read().is_empty() {
                p { class: "notice", "{message}" }
            }
            div { class: "inline",
                label { class: "button", aria_disabled: b,
                    "Upload a zip"
                    input { r#type: "file", accept: ".zip,application/zip", hidden: true, disabled: b, onchange: upload }
                }
            }
            match list {
                Some(list) if !list.is_empty() => rsx! {
                    table { class: "table",
                        tbody {
                            for sv in list {
                                {
                                    let sid = sv["id"].as_i64().unwrap_or(0);
                                    let href = client.url(&format!("{base}/{sid}"));
                                    rsx! {
                                        tr { key: "{sid}",
                                            td { {local_time(&s(&sv, "createdAt"), DATE_TIME)} }
                                            td { class: "muted", "{s(&sv, \"device\")}{runner_label(sv[\"runner\"].as_str())}" }
                                            td { class: "num", "{format_bytes(sv[\"size\"].as_u64().unwrap_or(0))}" }
                                            td { class: "actions",
                                                a { class: "button", href: "{href}", download: "", "Download" }
                                                ConfirmButton {
                                                    label: "Delete",
                                                    class: "danger",
                                                    disabled: b,
                                                    question: "Delete this backup?",
                                                    onconfirm: move |_| delete.call(sid),
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
                Some(_) => rsx! { p { class: "muted small", "No backups yet." } },
                None => rsx! {},
            }
            if admin && !emulated {
                SavePathEditor { game: game.clone(), on_change }
            }
        }
    }
}

/// Admin: where the game keeps its saves, with PCGamingWiki's suggestions.
#[component]
fn SavePathEditor(game: Game, on_change: EventHandler<Game>) -> Element {
    let client = use_context::<Client>();
    let current = game.save_path.clone().unwrap_or_default();
    let mut value = use_signal(|| current.clone());
    let mut suggestions = use_signal(|| None::<Vec<String>>);
    let mut error = use_signal(String::new);
    // Follow the saved value when the game changes, as the TS effect on savePath does.
    use_effect(use_reactive!(|current| value.set(current)));
    let id = game.summary.id.clone();
    let save = {
        let (client, id) = (client.clone(), id.clone());
        move |_| {
            let (client, path) = (client.clone(), game_path(&id, "/save-path"));
            let v = value.read().trim().to_string();
            spawn(async move {
                let body = json!({ "path": if v.is_empty() { None } else { Some(v) } });
                match client.send_as::<Game>("PUT", &path, Some(&body)).await {
                    Ok(g) => {
                        on_change.call(g);
                        error.set(String::new());
                    }
                    Err(e) => error.set(e.message()),
                }
            });
        }
    };
    let suggest = move |_| {
        let (client, path) = (client.clone(), game_path(&id, "/save-path/suggest"));
        spawn(async move {
            match client.get_json(&path).await {
                Ok(v) => suggestions.set(Some(serde_json::from_value(v["paths"].clone()).unwrap_or_default())),
                Err(e) => error.set(e.message()),
            }
        });
    };
    rsx! {
        div { class: "save-path",
            h3 { "Save folder (admin)" }
            p { class: "muted small",
                "Use "
                code { "%APPDATA%" }
                ", "
                code { "%LOCALAPPDATA%" }
                ", "
                code { "%USERPROFILE%" }
                ", "
                code { "%DOCUMENTS%" }
                " or "
                code { "{{game}}" }
                " for the install folder. A "
                code { "*" }
                " folder matches the newest one (handy for user ids)."
            }
            div { class: "inline",
                input {
                    value: "{value}",
                    placeholder: "%APPDATA%/Studio/Game/Saves",
                    style: "flex: 1; min-width: 220px",
                    oninput: move |e| value.set(e.value()),
                }
                button { onclick: save, "Save" }
                button { onclick: suggest, "Look up on PCGamingWiki" }
            }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
            if let Some(list) = suggestions.read().clone() {
                div { class: "inline",
                    if list.is_empty() {
                        span { class: "muted small", "PCGamingWiki has no Windows save location for this game." }
                    }
                    for p in list {
                        button {
                            key: "{p}",
                            class: "chip",
                            onclick: {
                                let p = p.clone();
                                move |_| value.set(p.clone())
                            },
                            "{p}"
                        }
                    }
                }
            }
        }
    }
}

/// The developer's latest announcements and patch notes, from Steam (UpdatesPanel.tsx).
#[component]
pub fn UpdatesPanel(game_id: String) -> Element {
    let client = use_context::<Client>();
    let mut open = use_signal(|| None::<usize>);
    let mut all = use_signal(|| false);
    let gid = game_id.clone();
    let items = use_resource(use_reactive!(|gid| {
        let client = client.clone();
        async move {
            client
                .get_json(&game_path(&gid, "/updates"))
                .await
                .ok()
                .and_then(|v| v["items"].as_array().cloned())
                .unwrap_or_default()
        }
    }));
    let items = items.read().clone().unwrap_or_default();
    if items.is_empty() {
        return rsx! {};
    }
    let shown = if *all.read() { items.len() } else { items.len().min(3) };
    let opened = *open.read();
    rsx! {
        section { class: "panel updates",
            h2 { "Latest updates" }
            ul { class: "list",
                for (i , u) in items.iter().take(shown).enumerate() {
                    li { key: "{s(u, \"url\")}", class: "update",
                        button {
                            class: "update-head",
                            aria_expanded: opened == Some(i),
                            onclick: move |_| open.set(if opened == Some(i) { None } else { Some(i) }),
                            span {
                                strong { "{s(u, \"title\")}" }
                                if u["patchNotes"] == true {
                                    span { class: "badge small", "Patch notes" }
                                }
                            }
                            small { class: "muted", {local_time(&s(u, "date"), DATE_ONLY)} }
                        }
                        if opened == Some(i) {
                            div { class: "update-body",
                                p {
                                    if s(u, "body").is_empty() { "No text in this post." } else { "{s(u, \"body\")}" }
                                }
                                a { href: "{s(u, \"url\")}", target: "_blank", rel: "noreferrer", class: "small", "Read on Steam" }
                            }
                        }
                    }
                }
            }
            if items.len() > 3 {
                button { class: "ghost small", onclick: move |_| all.toggle(),
                    if *all.read() { "Show fewer" } else { "Show all {items.len()}" }
                }
            }
        }
    }
}

/// A PS3 game's licence files (.rap), from Licences.tsx `LicencesPanel`. Admins upload them
/// once; every PC's RPCS3 and every handheld's ARMSX3 gets them when the game is installed, so
/// PSN games start without copying keys.
#[component]
pub fn LicencesPanel(game_id: String, is_admin: bool) -> Element {
    let client = use_context::<Client>();
    let loader = client.clone();
    let mut reload = use_signal(|| 0u32);
    let gid = game_id.clone();
    let list = use_resource(use_reactive!(|gid| {
        let client = loader.clone();
        let _ = reload();
        async move {
            client
                .send_as::<Vec<lootden_shared::licences::GameLicence>>("GET", &game_path(&gid, "/licences"), None)
                .await
                .unwrap_or_default()
        }
    }));
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let upload = {
        let client = client.clone();
        let gid = game_id.clone();
        move |e: FormEvent| {
            let client = client.clone();
            let gid = gid.clone();
            let files = e.files();
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                for f in files {
                    let name = f.name();
                    let Ok(bytes) = f.read_bytes().await else { continue };
                    let path = game_path(&gid, &format!("/licences/{}", encode_component(&name)));
                    if let Err(e) = client
                        .send_bytes::<Value>("PUT", &path, bytes.to_vec(), "application/octet-stream")
                        .await
                    {
                        error.set(e.message());
                        break;
                    }
                }
                busy.set(false);
                reload += 1;
            });
        }
    };
    let remove = use_callback({
        let client = client.clone();
        let gid = game_id.clone();
        move |name: String| {
            let client = client.clone();
            let path = game_path(&gid, &format!("/licences/{}", encode_component(&name)));
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                if let Err(e) = client.send_json("DELETE", &path, None).await {
                    error.set(e.message());
                }
                busy.set(false);
                reload += 1;
            });
        }
    });
    let Some(licences) = list.read().clone() else {
        return rsx! {};
    };
    if licences.is_empty() && !is_admin {
        return rsx! {};
    }
    let b = *busy.read();
    rsx! {
        section { class: "panel",
            h2 { "Licences" }
            p { class: "muted small",
                if is_admin {
                    "PSN games need their .rap licence to start. Upload it here once: it goes into RPCS3 on every PC and into ARMSX3 on every handheld when the game is installed or played. Name it after the content id it unlocks (UP0001-BLUS30001_00-….rap); a game that's one .pkg works it out from the package."
                } else {
                    "This game's licence goes to your emulator by itself when you install or play it."
                }
            }
            if is_admin {
                div { class: "inline",
                    label { class: "button primary", aria_disabled: b,
                        "Upload .rap files"
                        input { r#type: "file", accept: ".rap", multiple: true, hidden: true, disabled: b, onchange: upload }
                    }
                }
            }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
            if !licences.is_empty() {
                table { class: "table",
                    tbody {
                        for l in licences {
                            tr { key: "{l.name}",
                                td { "{l.content_id}" }
                                td { class: "muted small", "Added {local_time(&l.uploaded_at, DATE_ONLY)}" }
                                if is_admin {
                                    td { class: "actions",
                                        ConfirmButton {
                                            label: "Delete",
                                            class: "danger",
                                            disabled: b,
                                            question: "Delete the licence {l.name}?",
                                            onconfirm: {
                                                let name = l.name.clone();
                                                move |_| remove.call(name.clone())
                                            },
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
    use super::*;

    #[test]
    fn energy_reads_like_the_web_app() {
        assert_eq!(format_energy(849.6), "850 Wh");
        assert_eq!(format_energy(1234.0), "1.2 kWh");
    }

    #[test]
    fn counts_and_plain_times() {
        assert_eq!(thousands(16000), "16,000");
        assert_eq!(thousands(999), "999");
        assert_eq!(plain_time("2026-12-19T10:20:30.000Z", true), "2026-12-19 10:20");
        assert_eq!(plain_time("2026-12-19T10:20:30.000Z", false), "2026-12-19");
        assert_eq!(local_time("2026-12-19T10:20:30.000Z", DATE_ONLY), "2026-12-19");
    }

    #[test]
    fn send_targets_match_the_game() {
        assert!(send_target_fits("pc", None));
        assert!(!send_target_fits("pc", Some("android")));
        assert!(send_target_fits("android", Some("android")));
        assert!(!send_target_fits("android", Some("windows")));
        assert!(send_target_fits("snes", Some("android")));
    }

    #[test]
    fn rom_and_runner_labels() {
        assert_eq!(rom_label("verified"), "✔ Verified dump");
        assert_eq!(rom_label("unchecked"), "Can't check (packed)");
        assert_eq!(runner_label(Some("state:1")), " · save state");
        assert_eq!(runner_label(Some("recomp:nope-not-a-recomp")), " · recomp");
        assert_eq!(runner_label(None), "");
        let t = rom_title(Some(&json!({
            "matched": "Game (USA)", "dat": "Nintendo - SNES", "checkedAt": "2026-12-19T10:20:00Z",
            "files": [{ "path": "game.sfc", "match": "Game (USA)" }, { "path": "x.txt", "match": null }]
        })));
        assert_eq!(
            t,
            "Game (USA) in Nintendo - SNES\n✔ game.sfc\n✘ x.txt\nChecked 2026-12-19 10:20"
        );
    }
}
