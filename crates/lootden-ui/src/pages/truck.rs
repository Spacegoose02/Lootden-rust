//! American Truck Simulator and Euro Truck Simulator 2 mods, as the browser sees them: the mods
//! kept on the server for every PC (components/TruckMods.tsx) with what game version each was
//! made for, Download and Delete; and the household's mod list (components/TruckModList.tsx)
//! with its filters, spreadsheet import, Workshop link checks, edit, retire and remove.
//!
//! This PC's mod folder, installing, checking web links in a real browser and the load order
//! are the desktop app's: here they say so, as the TS app does without the desktop bridge.

use dioxus::prelude::*;
use lootden_client::Client;
use lootden_shared::truckmods::{TrackedTruckMod, TruckGame, TruckMod, clean_mod_url, workshop_id_from_url};
use serde_json::{Value, json};

use crate::components::format_bytes;
use crate::pages::settings::ConfirmButton;

/// The game's name, short name and TruckyMods page.
pub fn truck_info(g: TruckGame) -> (&'static str, &'static str, &'static str) {
    match g {
        TruckGame::Ats => (
            "American Truck Simulator",
            "ATS",
            "https://truckymods.io/american-truck-simulator",
        ),
        TruckGame::Ets2 => (
            "Euro Truck Simulator 2",
            "ETS2",
            "https://truckymods.io/euro-truck-simulator-2",
        ),
    }
}

/// A library or store game is a truck game when its Steam app id or its title says so
/// (shared `truckGameFor`).
pub fn truck_game_for(steam_app_id: Option<&str>, title: &str) -> Option<TruckGame> {
    for g in [TruckGame::Ats, TruckGame::Ets2] {
        if steam_app_id == Some(g.steam_app_id()) {
            return Some(g);
        }
    }
    let t = title.to_lowercase();
    if t.contains("american truck simulator") {
        return Some(TruckGame::Ats);
    }
    if t.contains("euro truck simulator 2") {
        return Some(TruckGame::Ets2);
    }
    None
}

/// "1.53, 1.54" from "1.53.*", "1.54.*".
fn for_list(v: &[String]) -> String {
    v.iter()
        .map(|x| x.strip_suffix(".*").unwrap_or(x))
        .collect::<Vec<_>>()
        .join(", ")
}

#[component]
pub fn TruckModsPanel(game: TruckGame) -> Element {
    let client = use_context::<Client>();
    let (_, short, trucky) = truck_info(game);
    let mut reload = use_signal(|| 0u32);
    let mut error = use_signal(String::new);
    let shared = use_resource(use_reactive!(|game| {
        let client = client.clone();
        let _ = reload();
        async move {
            client
                .send_as::<Vec<TruckMod>>("GET", &format!("/api/truck-mods?game={}", game.id()), None)
                .await
                .unwrap_or_else(|e| {
                    error.set(e.message());
                    Vec::new()
                })
        }
    }));
    let remove = use_callback({
        let client = use_context::<Client>();
        move |id: i64| {
            let client = client.clone();
            spawn(async move {
                if let Err(e) = client.send_json("DELETE", &format!("/api/truck-mods/{id}"), None).await {
                    error.set(e.message());
                }
                reload += 1;
            });
        }
    });
    let client = use_context::<Client>();
    let list = shared.read().clone();
    rsx! {
        section { class: "row truck-mods",
            div { class: "inline wrap", style: "justify-content: space-between",
                h2 { "{short} mods" }
                span { class: "inline wrap",
                    a { class: "button small", href: trucky, target: "_blank", rel: "noreferrer", "Get mods on TruckyMods" }
                }
            }
            p { class: "muted small", "Open LootDen's desktop app to download mods straight into the game's mod folder. Mods kept on the server are below." }
            if !error.read().is_empty() {
                p { class: "error small", "{error}" }
            }
            h3 { class: "small",
                "On the server for every PC"
                if let Some(l) = &list {
                    " ({l.len()})"
                }
            }
            if list.as_ref().is_some_and(|l| l.is_empty()) {
                p { class: "muted small", "Nothing yet. Mods downloaded in LootDen's browser land here." }
            }
            if let Some(l) = list.filter(|l| !l.is_empty()) {
                ul { class: "pkg-list truck-mod-list",
                    for m in l {
                        {
                            let versions = for_list(&m.compatible_versions);
                            // Without this PC's game version the fit can't be told (shared `truckModFit`).
                            let hint = if versions.is_empty() {
                                "The mod doesn't say which game versions it's for, or LootDen couldn't read it".to_string()
                            } else {
                                format!("The mod doesn't say which game versions it's for, or LootDen couldn't read it. Made for {versions}")
                            };
                            let day = m.updated_at.get(..10).unwrap_or_default().to_string();
                            let added = m.added_by.as_ref().map(|a| format!(" · added by {a}")).unwrap_or_default();
                            let (id, title) = (m.id, m.title.clone());
                            rsx! {
                                li { key: "{id}",
                                    div { class: "pkg-title",
                                        strong { "{m.title}" }
                                        if let Some(v) = &m.mod_version {
                                            span { class: "muted small", "v{v}" }
                                        }
                                        span { class: "badge badge-muted", title: "{hint}",
                                            "Unknown"
                                            if !versions.is_empty() { " ({versions})" }
                                        }
                                    }
                                    div { class: "inline wrap small",
                                        span { class: "muted", "{format_bytes(m.size_bytes.max(0) as u64)} · {m.file_name}{added} · {day}" }
                                        if let Some(u) = &m.source_url {
                                            a { href: "{u}", target: "_blank", rel: "noreferrer", "Mod page" }
                                        }
                                        a { class: "button ghost small", href: client.url(&format!("/api/truck-mods/{id}/file")), "Download" }
                                        if m.can_delete {
                                            ConfirmButton {
                                                label: "Delete",
                                                class: "ghost small",
                                                question: "Delete {title} from the server? PCs that have it keep their copy.",
                                                onconfirm: move |_| remove.call(id),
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

// ---- The mod list ------------------------------------------------------------------------

/// A link check's badge: its words and class (TruckModList.tsx `LINK`).
fn link_badge(status: &str) -> (&'static str, &'static str) {
    match status {
        "live" => ("Link works", "badge truck-fit-ok"),
        "renamed" => ("Renamed", "badge truck-fit-newer"),
        "moved" => ("Moved", "badge truck-fit-newer"),
        "login" => ("Sign-in page", "badge truck-fit-newer"),
        "dead" => ("Dead link", "badge truck-fit-outdated"),
        "blocked" => ("Check by hand", "badge badge-muted"),
        _ => ("Not checked", "badge badge-muted"),
    }
}

/// Link checks that mean the mod's page needs fixing.
const PROBLEM: [&str; 4] = ["dead", "moved", "renamed", "login"];

fn is_problem(m: &TrackedTruckMod) -> bool {
    !m.retired && m.check.as_ref().is_some_and(|c| PROBLEM.contains(&c.status.as_str()))
}

/// A link's host without "www.", or "" when it isn't a link.
fn host(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else {
        return String::new();
    };
    let auth = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let auth = auth.rsplit('@').next().unwrap_or_default();
    let h = if auth.starts_with('[') {
        auth
    } else {
        auth.split(':').next().unwrap_or_default()
    };
    let h = h.to_lowercase();
    h.strip_prefix("www.").map(String::from).unwrap_or(h)
}

/// "2.4" as "v2.4"; one already starting with v (or not a number) as it is.
fn ver(v: &str) -> String {
    if v.starts_with(|c: char| c.is_ascii_digit()) {
        format!("v{v}")
    } else {
        v.to_string()
    }
}

/// A page title without the site's name after it ("Coast to Coast | Trucky Mods").
fn page_name(title: &str) -> String {
    let lower = title.to_lowercase();
    let mut cut = title.len();
    for (i, c) in title.char_indices() {
        if !matches!(c, '|' | '-' | '–' | '—') {
            continue;
        }
        let after = lower[i + c.len_utf8()..].trim_start();
        let trucky = after
            .strip_prefix("trucky")
            .is_some_and(|r| r.trim_start().starts_with("mods"));
        if trucky || after.starts_with("scs software") {
            cut = i;
            break;
        }
    }
    title[..cut].trim_end().chars().take(200).collect()
}

/// The meta line under a mod: its version, what it's for, what its page said, its files.
fn meta_line(m: &TrackedTruckMod) -> String {
    let c = m.check.as_ref();
    let versions = m.game_version.as_deref().map(|v| v.strip_suffix(".*").unwrap_or(v));
    let files = m.files.len();
    [
        m.mod_version.as_deref().filter(|v| !v.is_empty()).map(ver),
        versions.map(|v| format!("for {v}")),
        c.and_then(|c| c.latest_version.as_deref())
            .map(|v| format!("page: {}", ver(v))),
        c.and_then(|c| c.latest_game_version.as_deref())
            .map(|v| format!("page: for {v}")),
        c.and_then(|c| c.last_updated.as_deref())
            .map(|v| format!("updated {v}")),
        (files > 0).then(|| format!("{files} file{}", if files == 1 { "" } else { "s" })),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

fn looks_like_url(s: &str) -> bool {
    let t = s.trim();
    let starts = |p: &str| t.get(..p.len()).is_some_and(|x| x.eq_ignore_ascii_case(p));
    let rest = if starts("http://") {
        &t[7..]
    } else if starts("https://") {
        &t[8..]
    } else if starts("www.") {
        &t[4..]
    } else {
        return false;
    };
    !rest.is_empty() && !rest.chars().any(char::is_whitespace)
}

fn looks_like_version(s: &str) -> bool {
    let t = s.trim();
    let t = t.strip_prefix(['v', 'V']).unwrap_or(t);
    let t = t.strip_suffix(|c: char| c.is_ascii_alphabetic()).unwrap_or(t);
    let parts: Vec<&str> = t.split('.').collect();
    parts.len() >= 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// "1.53..." : a game version column.
fn starts_with_game_version(s: &str) -> bool {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && s[digits..].starts_with('.') && s[digits + 1..].starts_with(|c: char| c.is_ascii_digit())
}

/// Splits one line of a pasted sheet: tabs when there are any (Excel, Sheets), otherwise CSV.
fn cells(line: &str) -> Vec<String> {
    if line.contains('\t') {
        return line.split('\t').map(|c| c.trim().to_string()).collect();
    }
    if !line.contains(',') {
        return vec![line.trim().to_string()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if quoted {
            if ch == '"' && chars.peek() == Some(&'"') {
                cur.push('"');
                chars.next();
            } else if ch == '"' {
                quoted = false;
            } else {
                cur.push(ch);
            }
        } else if ch == '"' {
            quoted = true;
        } else if ch == ',' {
            out.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    out.push(cur.trim().to_string());
    // A name with a comma in it and nothing else that looks like a column: keep it whole.
    if out.len() > 1 && !out.iter().any(|c| looks_like_url(c) || looks_like_version(c)) {
        return vec![line.trim().to_string()];
    }
    out
}

fn first_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Mods from a pasted spreadsheet (shared `parseModSheet`): one per row, columns name, link,
/// game version, mod version, category, then anything else (kept as it is). A plain list of
/// names works too; a header row is skipped.
pub fn parse_mod_sheet(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for raw in text.lines() {
        if raw.trim().is_empty() {
            continue;
        }
        let row = cells(raw);
        let name = row[0].split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            continue;
        }
        let lower = name.to_lowercase();
        let header = lower.strip_prefix("mod").map(str::trim_start).unwrap_or(&lower) == "name";
        if out.is_empty() && header && row.len() > 1 {
            continue;
        }
        let rest = &row[1..];
        let mut i = 0;
        let link = match rest.first() {
            Some(c) if c.is_empty() || looks_like_url(c) => {
                i += 1;
                c.clone()
            }
            _ => String::new(),
        };
        let mut take = |ok: &dyn Fn(&str) -> bool| match rest.get(i) {
            Some(c) if c.is_empty() || ok(c) => {
                i += 1;
                c.trim().to_string()
            }
            _ => String::new(),
        };
        let game_version = take(&starts_with_game_version);
        let mod_version = take(&looks_like_version);
        let category = take(&|s| !looks_like_url(s) && s.encode_utf16().count() <= 60);
        let mut extra: Vec<String> = rest[i..].iter().map(|c| first_chars(c, 200)).collect();
        while extra.last().is_some_and(|c| c.is_empty()) {
            extra.pop();
        }
        let source = clean_mod_url(&link);
        let workshop = source.as_deref().and_then(workshop_id_from_url);
        let mod_version = mod_version.strip_prefix(['v', 'V']).unwrap_or(&mod_version).to_string();
        let opt = |s: String| if s.is_empty() { Value::Null } else { Value::String(s) };
        out.push(json!({
            "name": first_chars(&name, 200),
            "sourceUrl": source,
            "workshopId": workshop,
            "gameVersion": opt(game_version),
            "modVersion": opt(mod_version),
            "category": opt(category),
            "extra": extra,
        }));
    }
    out
}

/// The household's mod list for ATS or ETS2 (TruckModList.tsx `TruckModListPanel`): every mod
/// with its link, versions and what the last check of its page found. The load order lives in
/// the game profiles on each PC, so only the desktop app can read and set it.
#[component]
pub fn TruckModListPanel(game: TruckGame) -> Element {
    let client = use_context::<Client>();
    let (_, short, _) = truck_info(game);
    let mut tab = use_signal(|| "list");
    let mut mods = use_signal(|| None::<Vec<TrackedTruckMod>>);
    let busy = use_signal(|| None::<String>);
    let line = use_signal(String::new);
    let mut error = use_signal(String::new);
    use_effect(use_reactive!(|game| {
        let client = client.clone();
        mods.set(None);
        spawn(async move {
            let path = format!("/api/truck-mod-list?game={}", game.id());
            match client.send_as::<Vec<TrackedTruckMod>>("GET", &path, None).await {
                Ok(l) => mods.set(Some(l)),
                Err(e) => {
                    mods.set(Some(Vec::new()));
                    error.set(e.message());
                }
            }
        });
    }));
    let count = mods.read().as_ref().map(|l| l.iter().filter(|m| !m.retired).count());
    let list_tab = *tab.read() == "list";
    rsx! {
        section { class: "row truck-mods truck-mod-tracker",
            div { class: "inline wrap", style: "justify-content: space-between",
                h2 { "{short} mod list" }
                div { class: "segmented", role: "tablist", aria_label: "Mod list",
                    button { role: "tab", aria_selected: list_tab, class: if list_tab { "active" }, onclick: move |_| tab.set("list"),
                        "Mods"
                        if let Some(n) = count {
                            " ({n})"
                        }
                    }
                    button { role: "tab", aria_selected: !list_tab, class: if !list_tab { "active" }, onclick: move |_| tab.set("order"),
                        "Load order"
                    }
                }
            }
            if !line.read().is_empty() {
                p { class: "muted small truck-line", "{line}" }
            }
            if !error.read().is_empty() {
                p { class: "error small", "{error}" }
            }
            if list_tab {
                ModList { game, mods, busy, line, error }
            } else {
                p { class: "muted small", "Open LootDen's desktop app to read and set the load order in your game profiles." }
            }
        }
    }
}

/// Runs one change at a time: `key` says which (the button shows it working), a failure lands in `error`.
async fn guarded(
    mut busy: Signal<Option<String>>,
    mut error: Signal<String>,
    key: String,
    work: impl std::future::Future<Output = Result<(), String>>,
) {
    busy.set(Some(key));
    error.set(String::new());
    if let Err(e) = work.await {
        error.set(e);
    }
    busy.set(None);
}

#[component]
fn ModList(
    game: TruckGame,
    mods: Signal<Option<Vec<TrackedTruckMod>>>,
    busy: Signal<Option<String>>,
    line: Signal<String>,
    error: Signal<String>,
) -> Element {
    let client = use_context::<Client>();
    let mut filter = use_signal(|| "all");
    let mut pasting = use_signal(|| false);
    let mut paste = use_signal(String::new);
    let mut editing = use_signal(|| None::<i64>);

    // A changed mod (or None to drop it) replaces the one on the list.
    let patch = use_callback({
        let client = client.clone();
        move |(id, body, done): (i64, Option<Value>, bool)| {
            let client = client.clone();
            spawn(guarded(busy, error, format!("m{id}"), async move {
                let path = format!("/api/truck-mod-list/{id}");
                match body {
                    Some(b) => {
                        let m: TrackedTruckMod = client
                            .send_as("PATCH", &path, Some(&b))
                            .await
                            .map_err(|e| e.message())?;
                        mods.with_mut(|l| {
                            if let Some(x) = l.iter_mut().flatten().find(|x| x.id == m.id) {
                                *x = m;
                            }
                        });
                    }
                    None => {
                        client.send_json("DELETE", &path, None).await.map_err(|e| e.message())?;
                        mods.with_mut(|l| {
                            if let Some(l) = l {
                                l.retain(|x| x.id != id);
                            }
                        });
                    }
                }
                if done {
                    editing.set(None);
                }
                Ok(())
            }));
        }
    });
    let import_paste = {
        let client = client.clone();
        move |_| {
            let client = client.clone();
            let text = paste.read().clone();
            spawn(guarded(busy, error, "paste".into(), async move {
                let rows = parse_mod_sheet(&text);
                if rows.is_empty() {
                    return Err(
                        "Nothing to add: paste rows from your sheet (name, link, game version, mod version, category)"
                            .into(),
                    );
                }
                let body = json!({ "game": game.id(), "mods": rows });
                let r = client
                    .send_json("POST", "/api/truck-mod-list/import", Some(&body))
                    .await
                    .map_err(|e| e.message())?;
                mods.set(Some(serde_json::from_value(r["mods"].clone()).unwrap_or_default()));
                paste.set(String::new());
                pasting.set(false);
                line.set(format!(
                    "Added {} mods and updated {} already on the list",
                    r["added"].as_i64().unwrap_or(0),
                    r["updated"].as_i64().unwrap_or(0)
                ));
                Ok(())
            }));
        }
    };
    let check_all = {
        let client = client.clone();
        move |_| {
            let client = client.clone();
            let all = mods.read().clone().unwrap_or_default();
            spawn(guarded(busy, error, "check".into(), async move {
                // Workshop items are asked of Steam from here; web pages need the desktop app's browser.
                let mut list = all;
                if list.iter().any(|m| m.workshop_id.is_some()) {
                    let body = json!({ "game": game.id() });
                    list = client
                        .send_as("POST", "/api/truck-mod-list/check-workshop", Some(&body))
                        .await
                        .map_err(|e| e.message())?;
                }
                let bad = list
                    .iter()
                    .filter(|m| m.check.as_ref().is_some_and(|c| PROBLEM.contains(&c.status.as_str())))
                    .count();
                mods.set(Some(list));
                line.set(if bad > 0 {
                    format!("Checked the links: {bad} need fixing")
                } else {
                    "Checked the links: they all work".into()
                });
                Ok(())
            }));
        }
    };

    let Some(all) = mods.read().clone() else {
        return rsx! { p { class: "muted small", "Loading…" } };
    };
    let working = busy.read().clone();
    let f = *filter.read();
    let active = all.iter().filter(|m| !m.retired).count();
    let retired = all.len() - active;
    let problems = all.iter().filter(|m| is_problem(m)).count();
    let shown: Vec<TrackedTruckMod> = all
        .iter()
        .filter(|m| match f {
            "retired" => m.retired,
            "problems" => is_problem(m),
            _ => !m.retired,
        })
        .cloned()
        .collect();
    let filters = [
        ("all", format!("All ({active})")),
        ("problems", format!("Need attention ({problems})")),
        ("retired", format!("Retired ({retired})")),
    ];
    rsx! {
        p { class: "muted small",
            "Every mod you use, where to get it and whether its page still works. Open LootDen's desktop app to check the links and read this PC's mod folder; Workshop items are checked from here."
        }
        div { class: "inline wrap",
            button { class: "ghost small", onclick: move |_| pasting.toggle(), "Paste from a spreadsheet…" }
            if !all.is_empty() {
                button { class: "ghost small", disabled: working.is_some(), onclick: check_all,
                    if working.as_deref() == Some("check") { "Checking…" } else { "Check links" }
                }
            }
        }
        if *pasting.read() {
            div { class: "truck-paste",
                textarea {
                    rows: 6,
                    value: "{paste}",
                    placeholder: "Copy the rows from your sheet and paste them here:\nName ⇥ Link ⇥ Game version ⇥ Mod version ⇥ Category ⇥ …",
                    oninput: move |e| paste.set(e.value()),
                }
                div { class: "inline",
                    button { class: "small", disabled: working.is_some() || paste.read().trim().is_empty(), onclick: import_paste, "Add to the list" }
                    span { class: "muted small", "Mods already on the list are matched by name and filled in." }
                }
            }
        }
        if !all.is_empty() {
            div { class: "segmented", role: "radiogroup", aria_label: "Show",
                for (v, label) in filters {
                    button { key: "{v}", role: "radio", aria_checked: f == v, class: if f == v { "active" }, onclick: move |_| filter.set(v), "{label}" }
                }
            }
        } else {
            p { class: "muted small", "No mods on the list yet. Add the ones on this PC, or paste your spreadsheet." }
        }
        ul { class: "pkg-list truck-mod-list",
            for m in shown {
                if *editing.read() == Some(m.id) {
                    EditRow {
                        key: "{m.id}",
                        m: m.clone(),
                        on_cancel: move |_| editing.set(None),
                        on_save: move |(id, body): (i64, Value)| patch.call((id, Some(body), true)),
                    }
                } else {
                    ModRow {
                        key: "{m.id}",
                        busy: working.as_deref() == Some(format!("m{}", m.id).as_str()),
                        m: m.clone(),
                        on_edit: move |id| editing.set(Some(id)),
                        on_patch: move |(id, body): (i64, Value)| patch.call((id, Some(body), false)),
                        on_delete: move |id| patch.call((id, None, false)),
                    }
                }
            }
        }
    }
}

#[component]
fn ModRow(
    m: TrackedTruckMod,
    busy: bool,
    on_edit: EventHandler<i64>,
    on_patch: EventHandler<(i64, Value)>,
    on_delete: EventHandler<i64>,
) -> Element {
    let id = m.id;
    let c = m.check.clone();
    let status = match (&c, &m.source_url) {
        (Some(c), _) => Some(link_badge(&c.status)),
        (None, Some(_)) => Some(link_badge("unchecked")),
        _ => None,
    };
    let note = c.as_ref().and_then(|c| c.note.clone());
    let new_link = c
        .as_ref()
        .filter(|c| c.status == "moved" || c.status == "renamed")
        .and_then(|c| c.final_url.clone());
    let rename = c
        .as_ref()
        .filter(|c| c.status == "renamed")
        .and_then(|c| c.page_title.as_deref().map(page_name));
    let shown_note = c.as_ref().filter(|c| c.status != "live").and_then(|c| c.note.clone());
    let retired = m.retired;
    rsx! {
        li { class: if retired { "truck-retired" },
            div { class: "pkg-title",
                strong { "{m.name}" }
                if let Some(cat) = &m.category {
                    span { class: "muted small", "{cat}" }
                }
                if let Some((label, class)) = status {
                    span { class, title: note, "{label}" }
                }
                if m.workshop_id.is_some() {
                    span { class: "badge badge-muted", "Workshop" }
                }
            }
            div { class: "inline wrap small",
                span { class: "muted", "{meta_line(&m)}" }
                match &m.source_url {
                    Some(u) => rsx! {
                        a { class: "button ghost small", href: "{u}", target: "_blank", rel: "noreferrer", title: "{u}",
                            {
                                let h = host(u);
                                if h.is_empty() { "Mod page".to_string() } else { h }
                            }
                        }
                    },
                    None => rsx! { span { class: "muted", "No link yet" } },
                }
                if let Some(u) = new_link {
                    button {
                        class: "small",
                        disabled: busy,
                        title: "{u}",
                        onclick: move |_| on_patch.call((id, json!({ "sourceUrl": u }))),
                        "Use the new link"
                    }
                }
                if let Some(n) = rename {
                    button { class: "ghost small", disabled: busy, onclick: move |_| on_patch.call((id, json!({ "name": n }))), "Rename to match" }
                }
                button { class: "ghost small", disabled: busy, onclick: move |_| on_edit.call(id), "Edit" }
                button { class: "ghost small", disabled: busy, onclick: move |_| on_patch.call((id, json!({ "retired": !retired }))),
                    if retired { "Bring back" } else { "Retire" }
                }
                ConfirmButton {
                    label: "Remove",
                    class: "ghost small",
                    disabled: busy,
                    question: "Take {m.name} off the list? Its files stay where they are.",
                    onconfirm: move |_| on_delete.call(id),
                }
            }
            if let Some(n) = shown_note {
                p { class: "muted small", "{n}" }
            }
            if let Some(n) = &m.notes {
                p { class: "muted small", "{n}" }
            }
        }
    }
}

#[component]
fn EditRow(m: TrackedTruckMod, on_save: EventHandler<(i64, Value)>, on_cancel: EventHandler<()>) -> Element {
    let or_empty = |v: &Option<String>| v.clone().unwrap_or_default();
    let mut v = use_signal(|| {
        [
            ("name", m.name.clone()),
            ("sourceUrl", or_empty(&m.source_url)),
            ("category", or_empty(&m.category)),
            ("gameVersion", or_empty(&m.game_version)),
            ("modVersion", or_empty(&m.mod_version)),
            ("notes", or_empty(&m.notes)),
        ]
    });
    let fields = [
        (0usize, "Name", true),
        (1, "Link", true),
        (2, "Category", false),
        (3, "Game version", false),
        (4, "Mod version", false),
        (5, "Notes", true),
    ];
    let id = m.id;
    rsx! {
        li { class: "truck-edit",
            for (i, label, wide) in fields {
                label { key: "{i}", class: if wide { "small truck-edit-wide" } else { "small" },
                    "{label}"
                    input { value: "{v.read()[i].1}", oninput: move |e| v.write()[i].1 = e.value() }
                }
            }
            div { class: "inline",
                button {
                    class: "small",
                    onclick: move |_| {
                        let mut body = serde_json::Map::new();
                        for (k, val) in v.read().iter() {
                            body.insert(k.to_string(), json!(val));
                        }
                        if v.read()[1].1.is_empty() {
                            body.insert("sourceUrl".into(), Value::Null);
                        }
                        on_save.call((id, Value::Object(body)));
                    },
                    "Save"
                }
                button { class: "ghost small", onclick: move |_| on_cancel.call(()), "Cancel" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_truck_games() {
        assert_eq!(truck_game_for(Some("270880"), "x"), Some(TruckGame::Ats));
        assert_eq!(
            truck_game_for(None, "Euro Truck Simulator 2 (v1.53)"),
            Some(TruckGame::Ets2)
        );
        assert_eq!(truck_game_for(Some("620"), "Portal 2"), None);
        assert_eq!(for_list(&["1.53.*".into(), "1.54".into()]), "1.53, 1.54");
    }

    #[test]
    fn reads_a_pasted_sheet() {
        let rows = parse_mod_sheet(
            "Name\tLink\tGame\nCoast to Coast\thttps://example.com/c2c?fbclid=x\t1.53\tv2.4\tMaps\tnote\t\nJust a name, with a comma\n\nSound, https://steamcommunity.com/sharedfiles/filedetails/?id=12345,1.54",
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["name"], "Coast to Coast");
        assert_eq!(rows[0]["sourceUrl"], "https://example.com/c2c");
        assert_eq!(rows[0]["gameVersion"], "1.53");
        assert_eq!(rows[0]["modVersion"], "2.4");
        assert_eq!(rows[0]["category"], "Maps");
        assert_eq!(rows[0]["extra"], json!(["note"]));
        assert_eq!(rows[1]["name"], "Just a name, with a comma");
        assert_eq!(rows[1]["sourceUrl"], Value::Null);
        assert_eq!(rows[2]["workshopId"], "12345");
        assert_eq!(rows[2]["gameVersion"], "1.54");
    }

    #[test]
    fn mod_row_words() {
        assert_eq!(host("https://www.TruckyMods.io/x/y?z"), "truckymods.io");
        assert_eq!(host("nope"), "");
        assert_eq!(ver("2.4"), "v2.4");
        assert_eq!(ver("beta"), "beta");
        assert_eq!(page_name("Coast to Coast | Trucky Mods - x"), "Coast to Coast");
        assert_eq!(page_name("Real-ish Trucks — SCS Software"), "Real-ish Trucks");
        assert_eq!(page_name("Plain"), "Plain");
        assert!(looks_like_version("v1.2.3a"));
        assert!(!looks_like_version("1"));
    }
}
