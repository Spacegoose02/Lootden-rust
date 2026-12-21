//! The Downloads page's Download Manager tab (components/LinkDownloads.tsx): paste links from
//! file hosts (MediaFire, Datanodes, Pixeldrain...), and the server finds the real file behind
//! each page, downloads the lot and adds the game to the library. The list refreshes every 2 s
//! and on the server's download events.

use dioxus::prelude::*;
use lootden_client::Client;
use lootden_shared::known_platforms;
use serde_json::{Value, json};

use super::downloads::ImportMeter;
use crate::Select;
use crate::components::format_bytes;
use crate::pages::settings::ConfirmButton;

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

fn n(v: &Value, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(0.0)
}

/// How many links are pasted, as the TS `/https?:\/\/\S+/gi` counts them: each run of
/// non-spaces holding "http://" or "https://" with something after it is one.
pub fn count_links(text: &str) -> usize {
    text.split_whitespace()
        .filter(|w| {
            let l = w.to_lowercase();
            ["http://", "https://"]
                .iter()
                .any(|p| l.find(p).is_some_and(|i| l.len() > i + p.len()))
        })
        .count()
}

/// A package's badge (LinkDownloads.tsx `STATUS`).
pub fn status_of(status: &str) -> (&'static str, &'static str) {
    match status {
        "queued" => ("Queued", "wait"),
        "downloading" => ("Downloading", "go"),
        "paused" => ("Paused", "wait"),
        "importing" => ("Importing", "go"),
        "imported" => ("In library", "ok"),
        _ => ("Failed", "bad"),
    }
}

/// The bar's percent: by bytes when the sizes are known, else by files done.
pub fn package_percent(files: &[Value]) -> (f64, f64, usize) {
    let size: f64 = files.iter().map(|f| n(f, "sizeBytes")).sum();
    let got: f64 = files
        .iter()
        .map(|f| {
            if f["status"] == "done" {
                f["sizeBytes"].as_f64().unwrap_or(n(f, "receivedBytes"))
            } else {
                n(f, "receivedBytes")
            }
        })
        .sum();
    let done = files.iter().filter(|f| f["status"] == "done").count();
    let pct = if size > 0.0 {
        (((got / size) * 1000.0).round() / 10.0).min(100.0)
    } else if files.is_empty() {
        0.0
    } else {
        ((done as f64 / files.len() as f64) * 100.0).round()
    };
    (pct, got, done)
}

fn files_word(n: usize) -> &'static str {
    if n == 1 { "file" } else { "files" }
}

type Act = Callback<(i64, &'static str)>;

#[component]
pub fn LinkDownloads(say: Signal<String>) -> Element {
    let client = use_context::<Client>();
    let mut links = use_signal(String::new);
    let mut name = use_signal(String::new);
    let mut platform = use_signal(|| "pc".to_string());
    let mut checked = use_signal(|| None::<Vec<Value>>);
    let mut busy = use_signal(|| false);
    let mut reload = use_signal(|| 0u32);
    let live = crate::live::use_live();
    let data = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            let _ = live.tick("downloads");
            async move { client.get_json("/api/direct").await }
        }
    });
    use_future(move || async move {
        loop {
            crate::sleep(2000).await;
            reload += 1;
        }
    });
    // A failed load says why above, as the TS page does.
    use_effect(move || {
        if let Some(Err(e)) = &*data.read() {
            let m = e.message();
            say.set(m);
        }
    });
    let check = use_callback({
        let client = client.clone();
        move |_: ()| {
            let client = client.clone();
            let text = links.peek().clone();
            spawn(async move {
                busy.set(true);
                match client
                    .send_json("POST", "/api/direct/check", Some(&json!({ "links": text })))
                    .await
                {
                    Ok(v) => checked.set(Some(v.as_array().cloned().unwrap_or_default())),
                    Err(e) => say.set(e.message()),
                }
                busy.set(false);
            });
        }
    });
    let add = use_callback({
        let client = client.clone();
        move |_: ()| {
            let client = client.clone();
            let text = links.peek().clone();
            let nm = name.peek().trim().to_string();
            let p = platform.peek().clone();
            spawn(async move {
                busy.set(true);
                let mut body = json!({ "links": text, "platform": p });
                if !nm.is_empty() {
                    body["name"] = Value::String(nm);
                }
                match client.send_json("POST", "/api/direct", Some(&body)).await {
                    Ok(pkg) => {
                        links.set(String::new());
                        name.set(String::new());
                        checked.set(None);
                        let files = pkg["files"].as_array().map_or(0, |f| f.len());
                        say.set(format!(
                            "Downloading {} ({files} {}).",
                            s(&pkg, "name"),
                            files_word(files)
                        ));
                        reload += 1;
                    }
                    Err(e) => say.set(e.message()),
                }
                busy.set(false);
            });
        }
    });
    let act: Act = use_callback(move |(id, action): (i64, &'static str)| {
        let client = client.clone();
        spawn(async move {
            busy.set(true);
            if let Err(e) = client
                .send_json("POST", &format!("/api/direct/{id}"), Some(&json!({ "action": action })))
                .await
            {
                say.set(e.message());
            }
            reload += 1;
            busy.set(false);
        });
    });

    let loaded = data.read().as_ref().and_then(|r| r.as_ref().ok()).cloned();
    let hosts: Vec<String> = loaded
        .as_ref()
        .and_then(|v| v["hosts"].as_array())
        .map(|h| h.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let packages = loaded
        .as_ref()
        .and_then(|v| v["packages"].as_array().cloned())
        .unwrap_or_default();
    let b = *busy.read();
    let count = count_links(&links.read());
    let check_list = checked.read().clone();
    let bad = check_list
        .as_ref()
        .map_or(0, |c| c.iter().filter(|x| x["ok"] != true).count());
    let total: f64 = check_list
        .as_ref()
        .map_or(0.0, |c| c.iter().map(|x| n(x, "sizeBytes")).sum());
    let works_with = if hosts.is_empty() {
        "the common file hosts".to_string()
    } else {
        hosts.join(", ")
    };
    rsx! {
        section { class: "panel link-dl",
            h2 { "Download from links" }
            p { class: "muted small",
                "Paste the links for one game, one per line (every part of a split archive). LootDen finds the real file behind each page, downloads them on the server and adds the game to the library. Works with {works_with} and plain file links."
            }
            textarea {
                rows: 5,
                value: "{links}",
                oninput: move |e| {
                    links.set(e.value());
                    checked.set(None);
                },
                placeholder: "https://www.mediafire.com/file/…/Game.part1.rar/file\nhttps://datanodes.to/…/Game.part2.rar",
                aria_label: "Links",
                spellcheck: false,
            }
            div { class: "inline",
                input {
                    value: "{name}",
                    oninput: move |e| name.set(e.value()),
                    placeholder: "Game name (optional, taken from the files)",
                    aria_label: "Game name",
                    style: "flex: 1; min-width: 200px",
                }
                Select {
                    aria_label: "Send to",
                    value: platform.read().clone(),
                    options: known_platforms()
                        .iter()
                        .map(|p| (p.id.to_string(), if p.id == "pc" { "PC games".to_string() } else { format!("Emulation: {}", p.name) }))
                        .collect::<Vec<_>>(),
                    onchange: move |v| platform.set(v),
                }
            }
            div { class: "inline",
                button { disabled: b || count == 0, onclick: move |_| check.call(()), "Check links" }
                button {
                    class: "primary",
                    disabled: b || count == 0,
                    onclick: move |_| add.call(()),
                    if count > 1 { "Download {count} links" } else { "Download " }
                }
                if let Some(c) = &check_list {
                    span { class: if bad > 0 { "error small" } else { "muted small" },
                        if bad > 0 {
                            "{bad} of {c.len()} links won't work"
                        } else if total > 0.0 {
                            "All {c.len()} found, {format_bytes(total as u64)}"
                        } else {
                            "All {c.len()} found"
                        }
                    }
                }
            }
            if let Some(c) = check_list {
                table { class: "table small",
                    tbody {
                        for x in c {
                            tr { key: "{s(&x, \"url\")}", class: if x["ok"] == true { "" } else { "blocked" },
                                td { "{s(&x, \"host\")}" }
                                td { class: "link-dl-name",
                                    if x["ok"] == true {
                                        {x["fileName"].as_str().unwrap_or("File found").to_string()}
                                    } else {
                                        span { class: "error", "{s(&x, \"error\")}" }
                                    }
                                }
                                td { class: "num",
                                    if n(&x, "sizeBytes") > 0.0 { "{format_bytes(n(&x, \"sizeBytes\") as u64)}" }
                                }
                            }
                        }
                    }
                }
            }
        }
        if !packages.is_empty() {
            section { class: "dl-queue",
                div { class: "dl-cards",
                    for p in packages {
                        LinkCard { key: "{p[\"id\"]}", p, busy: b, act }
                    }
                }
            }
        }
    }
}

#[component]
fn LinkCard(p: Value, busy: bool, act: Act) -> Element {
    let id = p["id"].as_i64().unwrap_or(0);
    let status = s(&p, "status");
    let (label, tone) = status_of(&status);
    let files = p["files"].as_array().cloned().unwrap_or_default();
    let size: f64 = files.iter().map(|f| n(f, "sizeBytes")).sum();
    let (pct, got, done) = package_percent(&files);
    let current = files.iter().find(|f| f["status"] == "downloading").cloned();
    let mut hosts: Vec<String> = Vec::new();
    for f in &files {
        let h = s(f, "host");
        if !hosts.contains(&h) {
            hosts.push(h);
        }
    }
    let platform = p["platform"].as_str().map(|id| {
        known_platforms()
            .iter()
            .find(|x| x.id == id)
            .map_or(id.to_string(), |x| x.name.to_string())
    });
    let speed = n(&p, "speed");
    let imported = status == "imported";
    rsx! {
        article { class: "dl-card tone-{tone}",
            div { class: "dl-card-head",
                strong { class: "dl-name", title: "{s(&p, \"name\")}", "{s(&p, \"name\")}" }
                span { class: "badge dl-state tone-{tone}", "{label}" }
            }
            if !p["progress"].is_null() {
                ImportMeter { progress: p["progress"].clone() }
            } else if !imported {
                div { class: if status == "paused" { "meter paused" } else { "meter" },
                    div { style: "width: {pct}%" }
                    span { "{pct}%" }
                }
            }
            div { class: "dl-facts muted small",
                if speed > 0.0 {
                    span { class: "dl-speed", "↓ {format_bytes(speed as u64)}/s" }
                }
                span { "{done} of {files.len()} {files_word(files.len())}" }
                if size > 0.0 {
                    span {
                        if imported { "{format_bytes(size as u64)}" } else { "{format_bytes(got as u64)} of {format_bytes(size as u64)}" }
                    }
                }
                span { "{hosts.join(\", \")}" }
                if let Some(pl) = platform {
                    span { "{pl}" }
                }
            }
            if let Some(c) = current {
                p { class: "small muted dl-path",
                    "Now: "
                    {c["fileName"].as_str().map(String::from).unwrap_or_else(|| s(&c, "url"))}
                }
            }
            if imported && !s(&p, "importedPath").is_empty() {
                p { class: "small dl-path", code { "{s(&p, \"importedPath\")}" } }
            }
            if !s(&p, "error").is_empty() {
                p { class: "error small", "{s(&p, \"error\")}" }
            }
            details { class: "small",
                summary { "Links" }
                ul { class: "link-dl-files",
                    for f in files.iter() {
                        {
                            let fs = s(f, "status");
                            let (mark, class) = match fs.as_str() {
                                "done" => ("✓", ""),
                                "failed" => ("✗", "error"),
                                "downloading" => ("↓", "muted"),
                                _ => ("·", "muted"),
                            };
                            let url = s(f, "url");
                            let shown = f["fileName"].as_str().map(String::from).unwrap_or_else(|| url.clone());
                            rsx! {
                                li { key: "{f[\"id\"]}",
                                    span { class: "{class}", "{mark}" }
                                    " "
                                    a { href: "{url}", target: "_blank", rel: "noreferrer", "{shown}" }
                                    if !s(f, "error").is_empty() {
                                        span { class: "error", " {s(f, \"error\")}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "dl-actions",
                if status == "downloading" || status == "queued" {
                    button { class: "small", disabled: busy, onclick: move |_| act.call((id, "pause")), "❚❚ Pause" }
                }
                if status == "paused" {
                    button { class: "small", disabled: busy, onclick: move |_| act.call((id, "resume")), "▶ Resume" }
                }
                if status == "failed" {
                    button { class: "small", disabled: busy, onclick: move |_| act.call((id, "retry")), "↻ Retry" }
                }
                if imported {
                    button { class: "ghost small", disabled: busy, onclick: move |_| act.call((id, "remove")), "Clear" }
                } else if status != "importing" {
                    ConfirmButton {
                        label: "Remove",
                        question: "Remove this download and delete what's downloaded so far?",
                        class: "ghost small",
                        disabled: busy,
                        onconfirm: move |_| act.call((id, "remove")),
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
    fn counts_links_like_the_ts_regex() {
        assert_eq!(count_links(""), 0);
        assert_eq!(count_links("https://a.com/x\nhttp://b.com/y"), 2);
        assert_eq!(count_links("see HTTPS://a.com and https:// alone"), 1);
        assert_eq!(count_links("junk https://a.com/1"), 1);
    }

    #[test]
    fn package_progress() {
        let files = vec![
            json!({ "status": "done", "sizeBytes": 100.0, "receivedBytes": 0.0 }),
            json!({ "status": "downloading", "sizeBytes": 100.0, "receivedBytes": 50.0 }),
        ];
        assert_eq!(package_percent(&files), (75.0, 150.0, 1));
        let unknown = vec![json!({ "status": "done" }), json!({ "status": "queued" })];
        assert_eq!(package_percent(&unknown).0, 50.0);
        assert_eq!(status_of("imported"), ("In library", "ok"));
    }
}
