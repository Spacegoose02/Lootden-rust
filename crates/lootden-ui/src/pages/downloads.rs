//! Downloads (pages/Downloads.tsx, DownloadResults.tsx), admins only. Two tabs: "Indexers and
//! clients" searches Prowlarr and sends a release to the download client, shows the queue by
//! stage with progress and speed (refreshed every 5 s and on the server's events) and the
//! downloads folder with Import / Skip; "Download Manager" (`?tab=links`, pages/linkdownloads.rs)
//! downloads file-host links on the server. Above both, what the virus scan held for review.

use dioxus::prelude::*;
use lootden_client::{Client, with_query};
use lootden_shared::known_platforms;
use serde_json::{Value, json};

use crate::components::{LoadError, RowSkeletons, format_bytes};
use crate::layout::{is_admin, use_me};
use crate::pages::settings::ConfirmButton;
use crate::{Query, Route, Select};

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

fn n(v: &Value, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(0.0)
}

/// "45s", "12 min", "1.5 h".
pub fn eta(secs: f64) -> String {
    if secs < 60.0 {
        format!("{}s", secs as i64)
    } else if secs < 3600.0 {
        format!("{} min", (secs / 60.0).round())
    } else {
        format!("{:.1} h", secs / 3600.0)
    }
}

/// Where a download is (stage, label, tone), for grouping and its badge (Downloads.tsx `stageOf`).
pub fn stage_of(d: &Value) -> (&'static str, &'static str, &'static str) {
    let status = d["status"].as_str().unwrap_or("");
    match status {
        "failed" => return ("done", "Failed", "bad"),
        "imported" => return ("done", "In library", "ok"),
        "removed" => return ("done", "Removed", "muted"),
        "importing" => return ("active", "Importing", "go"),
        _ => {}
    }
    let live = &d["live"];
    let state = live["state"].as_str();
    if d["error"].as_str().is_some_and(|e| !e.is_empty()) && (live.is_null() || n(live, "progress") >= 1.0) {
        return ("done", "Can't import", "bad");
    }
    match state {
        None => ("queued", "Waiting for client", "wait"),
        Some("paused") => ("queued", "Paused", "wait"),
        Some("queued") => ("queued", "Queued", "wait"),
        Some("checking") => ("active", "Checking", "go"),
        Some("completed" | "seeding") => ("active", "Finishing", "go"),
        Some("failed") => ("done", "Failed", "bad"),
        _ => ("active", "Downloading", "go"),
    }
}

/// FitGirl, DODI and friends ship console games as Windows installers with the emulator inside.
pub fn is_repack(name: &str) -> bool {
    let l = name.to_lowercase();
    ["fitgirl", "dodi", "elamigos", "kaos", "repack"]
        .iter()
        .any(|w| l.contains(w))
}

/// Which system a downloads-folder item is probably for: Switch dumps by name or extension,
/// repacks are PC installers, everything else PC (the TS guess also reads ROM extensions).
pub fn guess_platform(name: &str) -> &'static str {
    let l = name.to_lowercase();
    if is_repack(name) {
        return "pc";
    }
    if l.contains("switch 2") || l.contains("switch2") || l.contains("nsw2") {
        return "switch2";
    }
    let ext = l.rsplit('.').next().unwrap_or("");
    if l.contains("switch") || ["xci", "nsp", "xcz", "nsz"].contains(&ext) {
        return "switch";
    }
    "pc"
}

#[component]
pub fn Downloads(query: crate::Query) -> Element {
    let admin = is_admin(&use_me());
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let live = crate::live::use_live();
    let list = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            let _ = live.tick("downloads");
            async move { client.get_json("/api/downloads").await.map_err(|e| e.message()) }
        }
    });
    // The download clients' progress keeps moving.
    use_future(move || async move {
        loop {
            crate::sleep(5000).await;
            reload += 1;
        }
    });
    let query_tab = query.str("tab").to_string();
    let first = query.str("q").to_string();
    let mut query = use_signal(|| first.clone());
    let mut results = use_signal(|| None::<Vec<Value>>);
    let mut msg = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let act = use_callback({
        let client = client.clone();
        move |(method, path, body, done): (&'static str, String, Option<Value>, String)| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                match client.send_json(method, &path, body.as_ref()).await {
                    Ok(v) => {
                        if path.starts_with("/api/downloads/search") {
                            results.set(Some(v.as_array().cloned().unwrap_or_default()));
                        }
                        if !done.is_empty() {
                            msg.set(done);
                        }
                        reload += 1;
                    }
                    Err(e) => msg.set(e.message()),
                }
                busy.set(false);
            });
        }
    });
    // Arriving from Discover with ?q= runs the search straight away.
    use_hook(move || {
        if !first.trim().is_empty() {
            act.call((
                "GET",
                with_query("/api/downloads/search", &[("q", first.trim())]),
                None,
                String::new(),
            ));
        }
    });
    if !admin {
        return rsx! { p { class: "muted", "Admins only." } };
    }
    let b = *busy.read();
    let search = move |e: FormEvent| {
        e.prevent_default();
        let q = query.read().trim().to_string();
        act.call((
            "GET",
            with_query("/api/downloads/search", &[("q", &q)]),
            None,
            String::new(),
        ));
    };
    let loaded = list.read().clone();
    let links_tab = query_tab == "links";
    rsx! {
        div { class: "downloads",
            div { class: "inline", style: "justify-content: space-between",
                h1 { "Downloads" }
                Link { class: "button secondary", to: Route::Settings { section: "downloads".into() }, "Download settings" }
            }
            div { class: "segmented", role: "radiogroup", aria_label: "Kind of download",
                button {
                    role: "radio",
                    aria_checked: !links_tab,
                    class: if !links_tab { "active" } else { "" },
                    onclick: move |_| {
                        navigator().replace(Route::Downloads { query: Query::default() });
                    },
                    "Indexers and clients"
                }
                button {
                    role: "radio",
                    aria_checked: links_tab,
                    class: if links_tab { "active" } else { "" },
                    onclick: move |_| {
                        navigator().replace(Route::Downloads { query: Query::from_pairs(&[("tab", "links")]) });
                    },
                    "Download Manager"
                }
            }
            if !msg.read().is_empty() {
                p { class: "notice", "{msg}" }
            }
            HeldForReview { say: msg }
            if links_tab {
                super::linkdownloads::LinkDownloads { say: msg }
            } else {
            form { class: "panel inline", onsubmit: search,
                input {
                    r#type: "search",
                    placeholder: "Search your Prowlarr indexers (usenet and torrent)",
                    value: "{query}",
                    style: "flex: 1",
                    oninput: move |e| query.set(e.value()),
                }
                button { class: "primary", r#type: "submit", disabled: b || query.read().trim().is_empty(), "Search" }
            }
            if let Some(r) = results.read().clone() {
                section { class: "panel",
                    h2 { "Results" }
                    DownloadResults { results: r, busy: b, act }
                }
            }
            DownloadsFolder { say: msg }
            match loaded {
                None => rsx! { RowSkeletons { count: 3, label: "Loading downloads" } },
                Some(Err(e)) => rsx! { LoadError { what: "the download queue", message: e, on_retry: move |_| reload += 1 } },
                Some(Ok(v)) => rsx! { Queue { list: v, busy: b, act } },
            }
            }
        }
    }
}

/// What the virus scan flagged and kept out of the library: add it anyway, or delete it.
#[component]
fn HeldForReview(say: Signal<String>) -> Element {
    let client = use_context::<Client>();
    let mut scans = use_signal(Vec::<Value>::new);
    let mut busy = use_signal(|| false);
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                // Nothing shows when the list can't be read, as in the TS app.
                if let Ok(v) = client.get_json("/api/scans").await {
                    scans.set(v.as_array().cloned().unwrap_or_default());
                }
            });
        }
    });
    let decide = use_callback(move |(id, name, action): (i64, String, &'static str)| {
        let client = client.clone();
        spawn(async move {
            busy.set(true);
            match client
                .send_json("POST", &format!("/api/scans/{id}"), Some(&json!({ "action": action })))
                .await
            {
                Ok(v) => {
                    scans.set(v.as_array().cloned().unwrap_or_default());
                    say.set(if action == "release" {
                        format!("{name} is in the library")
                    } else {
                        format!("Deleted {name}")
                    });
                }
                Err(e) => say.set(e.message()),
            }
            busy.set(false);
        });
    });
    let held: Vec<Value> = scans
        .read()
        .iter()
        .filter(|s| s["status"] == "flagged" && s["heldPath"].as_str().is_some_and(|p| !p.is_empty()))
        .cloned()
        .collect();
    if held.is_empty() {
        return rsx! {};
    }
    let b = *busy.read();
    rsx! {
        section { class: "panel held", id: "held",
            h2 { "Held for review" }
            p { class: "muted small", "The virus scan flagged these, so they were kept out of the library." }
            ul { class: "list",
                for sc in held {
                    {
                        let id = sc["id"].as_i64().unwrap_or(0);
                        let name = s(&sc, "name");
                        let (n1, n2) = (name.clone(), name.clone());
                        let scanned = super::gamepanels::local_time(&s(&sc, "scannedAt"), super::gamepanels::DATE_TIME);
                        let findings: Vec<Value> = sc["findings"].as_array().cloned().unwrap_or_default().into_iter().take(6).collect();
                        rsx! {
                            li { key: "{id}", class: "download",
                                div { style: "flex: 1; min-width: 240px",
                                    strong { "{name}" }
                                    br {}
                                    small { class: "muted", "Scanned {scanned}" }
                                    ul { class: "findings",
                                        for (i , f) in findings.iter().enumerate() {
                                            li { key: "{i}",
                                                small { class: "error", "{s(f, \"threat\")}" }
                                                " "
                                                small { class: "muted", "{s(f, \"file\")}" }
                                            }
                                        }
                                    }
                                }
                                span { class: "inline",
                                    button { disabled: b, onclick: move |_| decide.call((id, n1.clone(), "release")), "Add to library anyway" }
                                    ConfirmButton {
                                        label: "Delete",
                                        question: format!("Delete {name} for good?"),
                                        class: "ghost",
                                        disabled: b,
                                        onconfirm: move |_| decide.call((id, n2.clone(), "delete")),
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

type Act = Callback<(&'static str, String, Option<Value>, String)>;

/// Prowlarr results with Get per release, and where the finished download goes.
#[component]
fn DownloadResults(results: Vec<Value>, busy: bool, act: Act) -> Element {
    let mut platform = use_signal(|| "pc".to_string());
    let mut show_blocked = use_signal(|| false);
    if results.is_empty() {
        return rsx! { p { class: "muted", "Nothing found." } };
    }
    let blocked = results.iter().filter(|r| r["allowed"] == json!(false)).count();
    let shown: Vec<Value> = results
        .iter()
        .filter(|r| *show_blocked.read() || r["allowed"] != json!(false))
        .take(100)
        .cloned()
        .collect();
    rsx! {
        label { class: "inline small send-to",
            "Send to"
            Select {
                value: platform.read().clone(),
                options: known_platforms()
                    .iter()
                    .map(|p| (p.id.to_string(), if p.id == "pc" { "PC games".to_string() } else { format!("Emulation: {}", p.name) }))
                    .collect::<Vec<_>>(),
                onchange: move |v| platform.set(v),
            }
        }
        if blocked > 0 {
            label { class: "check small send-to",
                input { r#type: "checkbox", checked: *show_blocked.read(), onchange: move |e| show_blocked.set(e.checked()) }
                "Show {blocked} hidden by your release rules"
            }
        }
        if shown.is_empty() {
            p { class: "muted", "Everything found breaks a release rule." }
        }
        table { class: "table",
            thead {
                tr {
                    th { "Title" }
                    th { "Indexer" }
                    th { class: "num", "Size" }
                    th { class: "num", "Seeds" }
                    th {}
                }
            }
            tbody {
                for r in shown {
                    {
                        let title = s(&r, "title");
                        let torrent = r["protocol"] == "torrent";
                        let class = if r["allowed"] == json!(false) { "blocked" } else if r["best"] == json!(true) { "best" } else { "" };
                        let published = r["publishedAt"].as_str().map(|p| format!(" · {}", p.get(..10).unwrap_or(p))).unwrap_or_default();
                        let body = json!({ "url": r["downloadUrl"], "title": title, "protocol": r["protocol"] });
                        let to = if torrent { "the torrent client" } else { "SABnzbd" };
                        rsx! {
                            tr { key: "{s(&r, \"guid\")}", class: "{class}",
                                td {
                                    match r["infoUrl"].as_str() {
                                        Some(u) => rsx! { a { href: "{u}", target: "_blank", rel: "noreferrer", "{title}" } },
                                        None => rsx! { "{title}" },
                                    }
                                    if r["best"] == json!(true) {
                                        span { class: "badge small best-badge", "Best match" }
                                    }
                                    br {}
                                    small { class: "muted", "{s(&r, \"protocol\")}{published}" }
                                    if r["allowed"] == json!(false) && !s(&r, "reason").is_empty() {
                                        small { class: "error", " · {s(&r, \"reason\")}" }
                                    }
                                }
                                td { "{s(&r, \"indexer\")}" }
                                td { class: "num", "{format_bytes(n(&r, \"sizeBytes\") as u64)}" }
                                td { class: "num",
                                    if torrent { {r["seeders"].as_i64().map(|x| x.to_string()).unwrap_or_else(|| "?".into())} } else { "—" }
                                }
                                td { class: "num",
                                    button {
                                        disabled: busy,
                                        onclick: move |_| {
                                            let mut body = body.clone();
                                            let p = platform.read().clone();
                                            body["platform"] = if p == "pc" { Value::Null } else { Value::String(p) };
                                            let done = format!("Sent \"{}\" to {to}", s(&body, "title"));
                                            act.call(("POST", "/api/downloads".into(), Some(body), done))
                                        },
                                        "Get"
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

/// Sent downloads as cards: active first with progress and speed, then queued, then finished.
#[component]
fn Queue(list: Value, busy: bool, act: Act) -> Element {
    let mut show_done = use_signal(|| 12usize);
    let downloads = list["downloads"].as_array().cloned().unwrap_or_default();
    let other = list["other"].as_array().cloned().unwrap_or_default();
    let staged: Vec<(Value, (&str, &str, &str))> = downloads.iter().map(|d| (d.clone(), stage_of(d))).collect();
    let speed: f64 = staged
        .iter()
        .filter(|(_, st)| st.0 == "active")
        .map(|(d, _)| n(&d["live"], "downloadSpeed"))
        .sum();
    let active = staged.iter().filter(|(_, st)| st.0 == "active").count();
    let queued = staged.iter().filter(|(_, st)| st.0 == "queued").count();
    let groups = [
        ("active", "Active", "Downloading or being imported into the library."),
        ("queued", "Queued", "Waiting in the download client, or paused."),
        (
            "done",
            "Done",
            "Finished downloads are copied or moved into the games folder and show up in the library.",
        ),
    ];
    rsx! {
        section { class: "dl-queue",
            header { class: "dl-summary panel",
                div { span { class: "dl-big", "{active}" } " active" }
                div { span { class: "dl-big", "{queued}" } " queued" }
                div {
                    span { class: "dl-big", if speed > 0.0 { "{format_bytes(speed as u64)}/s" } else { "Idle" } }
                    if speed > 0.0 { " total speed" }
                }
            }
            if downloads.is_empty() {
                div { class: "panel",
                    p { class: "muted", "Nothing sent yet. Search above, or grab a game from Discover or the wishlist." }
                }
            }
            for (stage , title , note) in groups {
                {
                    let mut items: Vec<(Value, (&str, &str, &str))> = staged.iter().filter(|(_, st)| st.0 == stage).cloned().collect();
                    if stage == "done" {
                        // Failures first so they're seen; then newest.
                        items.sort_by(|a, b| (b.1.2 == "bad").cmp(&(a.1.2 == "bad")).then_with(|| s(&b.0, "addedAt").cmp(&s(&a.0, "addedAt"))));
                    }
                    let limit = if stage == "done" { *show_done.read() } else { usize::MAX };
                    let more = items.len().saturating_sub(limit);
                    rsx! {
                        if !items.is_empty() {
                            div { key: "{stage}", class: "dl-group dl-{stage}",
                                h2 { "{title} " span { class: "muted small", "{items.len()}" } }
                                if stage != "active" {
                                    p { class: "muted small", "{note}" }
                                }
                                div { class: "dl-cards",
                                    for (d , st) in items.into_iter().take(limit) {
                                        DownloadCard { key: "{d[\"id\"]}", d, label: st.1, tone: st.2, stage: st.0, busy, act }
                                    }
                                }
                                if more > 0 {
                                    button { class: "ghost small", onclick: move |_| show_done += 24, "Show {more.min(24)} more" }
                                }
                            }
                        }
                    }
                }
            }
            if !other.is_empty() {
                details { class: "dl-group",
                    summary {
                        h2 { "Also in the game category " span { class: "muted small", "{other.len()}" } }
                    }
                    p { class: "muted small", "Added to the download client some other way. LootDen doesn't import these." }
                    div { class: "dl-cards",
                        for o in other {
                            article { key: "{s(&o, \"client\")}{o[\"id\"]}", class: "dl-card",
                                div { class: "dl-card-head",
                                    strong { class: "dl-name", "{s(&o, \"name\")}" }
                                    span { class: "badge badge-muted", "{s(&o, \"state\")}" }
                                }
                                div { class: "meter slim", div { style: "width: {n(&o, \"progress\") * 100.0}%" } }
                                div { class: "dl-facts muted small",
                                    span { "{(n(&o, \"progress\") * 100.0).round()}%" }
                                    span { "{s(&o, \"client\")}" }
                                    if n(&o, "sizeBytes") > 0.0 {
                                        span { "{format_bytes(n(&o, \"sizeBytes\") as u64)}" }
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
fn DownloadCard(
    d: Value,
    label: &'static str,
    tone: &'static str,
    stage: &'static str,
    busy: bool,
    act: Act,
) -> Element {
    let live = d["live"].clone();
    let id = d["id"].as_i64().unwrap_or(0);
    let pct = (!live.is_null()).then(|| (n(&live, "progress") * 1000.0).round() / 10.0);
    let progress = d["progress"].clone();
    let show_bar = stage != "done" && (!progress.is_null() || !live.is_null());
    let size = n(&live, "sizeBytes");
    let mut remove_files = use_signal(|| false);
    let added = s(&d, "addedAt");
    rsx! {
        article { class: "dl-card tone-{tone}",
            div { class: "dl-card-head",
                strong { class: "dl-name", title: "{s(&d, \"name\")}", "{s(&d, \"name\")}" }
                span { class: "badge dl-state tone-{tone}", "{label}" }
            }
            if show_bar {
                if !progress.is_null() {
                    ImportMeter { progress: progress.clone() }
                } else {
                    div { class: if label == "Paused" { "meter paused" } else { "meter" },
                        div { style: "width: {pct.unwrap_or(0.0)}%" }
                        span { {pct.map(|p| format!("{p}%")).unwrap_or_default()} }
                    }
                }
            }
            div { class: "dl-facts muted small",
                if stage == "active" && n(&live, "downloadSpeed") > 0.0 {
                    span { class: "dl-speed", "↓ {format_bytes(n(&live, \"downloadSpeed\") as u64)}/s" }
                }
                if stage == "active" && n(&live, "etaSeconds") > 0.0 {
                    span { "{eta(n(&live, \"etaSeconds\"))} left" }
                }
                if size > 0.0 {
                    span {
                        if stage == "done" { "{format_bytes(size as u64)}" } else { "{format_bytes((size * n(&live, \"progress\")) as u64)} of {format_bytes(size as u64)}" }
                    }
                }
                span { "{s(&d, \"client\")}" }
                span { title: "{added}", "Added {added.get(..10).unwrap_or_default()}" }
            }
            if d["status"] == "imported" && !s(&d, "importedPath").is_empty() {
                p { class: "small dl-path", code { "{s(&d, \"importedPath\")}" } }
            }
            if !s(&d, "error").is_empty() {
                p { class: "error small", "{s(&d, \"error\")}" }
            }
            div { class: "dl-actions",
                if live["state"] == "paused" {
                    button { class: "small", disabled: busy, onclick: move |_| act.call(("POST", format!("/api/downloads/{id}"), Some(json!({ "action": "resume" })), String::new())), "▶ Resume" }
                }
                if live["state"] == "downloading" {
                    button { class: "small", disabled: busy, onclick: move |_| act.call(("POST", format!("/api/downloads/{id}"), Some(json!({ "action": "pause" })), String::new())), "❚❚ Pause" }
                }
                if d["status"] != "imported" {
                    label { class: "check small",
                        input { r#type: "checkbox", checked: *remove_files.read(), onchange: move |e| remove_files.set(e.checked()) }
                        "Also delete the files"
                    }
                }
                button {
                    class: "ghost small",
                    disabled: busy,
                    onclick: move |_| act.call(("POST", format!("/api/downloads/{id}"), Some(json!({ "action": "remove", "deleteFiles": *remove_files.read() })), String::new())),
                    "Remove"
                }
            }
        }
    }
}

/// "Unpacking 42%" with a bar; steps that can't measure themselves show a moving bar.
#[component]
pub(crate) fn ImportMeter(progress: Value) -> Element {
    let stage = match progress["stage"].as_str().unwrap_or("") {
        "copying" => "Copying",
        "unpacking" => "Unpacking",
        "installing" => "Installing",
        "cleaning" => "Cleaning up",
        "zipping" => "Zipping",
        other => other,
    }
    .to_string();
    let pct = progress["percent"].as_f64();
    rsx! {
        div { class: "import-meter",
            small { "{stage}" {pct.map(|p| format!(" {p}%")).unwrap_or_else(|| "…".into())} }
            div { class: if pct.is_none() { "meter slim busy" } else { "meter slim" },
                div { style: "width: {pct.unwrap_or(100.0)}%" }
            }
        }
    }
}

/// Games already in the downloads folder: import them with the usual clean-up, or leave them be.
#[component]
fn DownloadsFolder(say: Signal<String>) -> Element {
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let data = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            async move { client.get_json("/api/downloads/folder").await.map_err(|e| e.message()) }
        }
    });
    let mut choice = use_signal(std::collections::HashMap::<String, String>::new);
    let mut busy = use_signal(|| None::<String>);
    let mut show_done = use_signal(|| false);
    // While an import runs, its progress is read every second.
    use_future(move || async move {
        loop {
            crate::sleep(1000).await;
            let importing = busy.peek().is_some()
                || data.peek().as_ref().and_then(|d| d.as_ref().ok()).is_some_and(|d| {
                    d["items"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|i| i["status"] == "importing")
                });
            if importing {
                reload += 1;
            }
        }
    });
    let run = use_callback({
        let client = client.clone();
        move |(name, path, body, done): (String, &'static str, Value, String)| {
            let client = client.clone();
            spawn(async move {
                busy.set(Some(name));
                match client.send_json("POST", path, Some(&body)).await {
                    Ok(_) => say.set(done),
                    Err(e) => say.set(e.message()),
                }
                busy.set(None);
                reload += 1;
            });
        }
    });
    let Some(Ok(v)) = data.read().clone() else {
        return rsx! {};
    };
    let folder = s(&v, "folder");
    if folder.is_empty() {
        return rsx! {};
    }
    let items: Vec<Value> = v["items"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| *show_done.read() || matches!(i["status"].as_str(), Some("new" | "failed" | "importing")))
        .collect();
    let working = busy.read().clone();
    rsx! {
        section { class: "panel",
            div { class: "inline", style: "justify-content: space-between",
                h2 { "In the downloads folder" }
                label { class: "check small",
                    input { r#type: "checkbox", checked: *show_done.read(), onchange: move |e| show_done.set(e.checked()) }
                    "Show imported and skipped"
                }
            }
            p { class: "muted small",
                code { "{folder}" }
                ". Import unpacks archives, removes junk and stores the game in the library (or a console's folder)."
            }
            if items.is_empty() {
                p { class: "muted", "Nothing new." }
            } else {
                ul { class: "list",
                    for i in items {
                        {
                            let name = s(&i, "name");
                            let status = s(&i, "status");
                            let picked = choice.read().get(&name).cloned().unwrap_or_else(|| guess_platform(&name).to_string());
                            let settling = i["settling"] == json!(true);
                            let mut facts = format!("{} · {}", format_bytes(n(&i, "sizeBytes") as u64), s(&i, "modifiedAt").get(..16).unwrap_or_default().replace('T', " "));
                            if settling { facts.push_str(" · still being written"); }
                            if !s(&i, "incomplete").is_empty() && status != "imported" { facts.push_str(&format!(" · not complete yet: {}", s(&i, "incomplete"))); }
                            if status == "imported" { facts.push_str(&format!(" · imported to {}", s(&i, "target"))); } else if status != "new" { facts.push_str(&format!(" · {status}")); }
                            let (n1, n2, n3) = (name.clone(), name.clone(), name.clone());
                            rsx! {
                                li { key: "{name}", class: "download",
                                    div { style: "flex: 1; min-width: 240px",
                                        strong { "{name}" }
                                        br {}
                                        small { class: "muted", "{facts}" }
                                        if !s(&i, "error").is_empty() {
                                            small { class: "error", " · {s(&i, \"error\")}" }
                                        }
                                        if !i["progress"].is_null() {
                                            ImportMeter { progress: i["progress"].clone() }
                                        }
                                    }
                                    if status != "imported" {
                                        span { class: "inline",
                                            Select {
                                                aria_label: "Send to",
                                                value: picked.to_string(),
                                                options: known_platforms()
                                                    .iter()
                                                    .map(|p| (p.id.to_string(), if p.id == "pc" { "PC games".to_string() } else { format!("Emulation: {}", p.short) }))
                                                    .collect::<Vec<_>>(),
                                                onchange: move |v| { choice.write().insert(n1.clone(), v); },
                                            }
                                            button {
                                                class: "primary",
                                                disabled: working.is_some() || settling,
                                                onclick: {
                                                    let picked = picked.clone();
                                                    move |_| run.call((
                                                        n2.clone(),
                                                        "/api/downloads/folder/import",
                                                        json!({ "name": n2, "platform": if picked == "pc" { Value::Null } else { Value::String(picked.clone()) } }),
                                                        format!("Imported {n2}"),
                                                    ))
                                                },
                                                if working.as_deref() == Some(name.as_str()) { "Importing…" } else { "Import" }
                                            }
                                            if status != "skipped" {
                                                button {
                                                    class: "ghost",
                                                    disabled: working.is_some(),
                                                    onclick: move |_| run.call((n3.clone(), "/api/downloads/folder/skip", json!({ "name": n3 }), format!("Skipping {n3}"))),
                                                    "Skip"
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_like_downloads_tsx() {
        assert_eq!(stage_of(&json!({ "status": "imported" })).1, "In library");
        assert_eq!(
            stage_of(&json!({ "status": "grabbed", "live": null })).1,
            "Waiting for client"
        );
        assert_eq!(
            stage_of(&json!({ "status": "grabbed", "live": { "state": "paused", "progress": 0.2 } })).1,
            "Paused"
        );
        assert_eq!(
            stage_of(&json!({ "status": "grabbed", "live": { "state": "downloading", "progress": 0.2 } })).0,
            "active"
        );
        assert_eq!(
            stage_of(
                &json!({ "status": "grabbed", "error": "No files", "live": { "state": "seeding", "progress": 1.0 } })
            )
            .1,
            "Can't import"
        );
        assert_eq!(eta(30.0), "30s");
        assert_eq!(eta(600.0), "10 min");
        assert_eq!(eta(5400.0), "1.5 h");
    }

    #[test]
    fn guesses_where_a_download_goes() {
        assert_eq!(guess_platform("Mario Kart World [FitGirl Switch 2 Repack]"), "pc");
        assert_eq!(guess_platform("Mario Kart World Switch 2"), "switch2");
        assert_eq!(guess_platform("Zelda TOTK.nsp"), "switch");
        assert_eq!(guess_platform("Hades v1.38"), "pc");
    }
}
