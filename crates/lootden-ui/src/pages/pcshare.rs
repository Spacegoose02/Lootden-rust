//! Admin tools on the Updates page that take files from a household PC: newer copies of a game
//! than the library's (components/RefreshFromPc.tsx), and DLC a PC installed outside LootDen
//! (components/DlcFromPc.tsx). Each asks that PC to upload, and shows the jobs.

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use lootden_shared::version_label;
use serde_json::{Value, json};

use crate::Route;
use crate::components::format_bytes;
use crate::pages::settings::ConfirmButton;

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

fn list(v: &Value, k: &str) -> Vec<Value> {
    v[k].as_array().cloned().unwrap_or_default()
}

/// The job still running for a game, if any.
fn running_job(jobs: &[Value], game_id: &str) -> Option<Value> {
    jobs.iter()
        .find(|j| j["gameId"] == game_id && (j["state"] == "waiting" || j["state"] == "uploading"))
        .cloned()
}

/// "Waiting for Den PC…" or "Den PC is uploading…".
pub fn job_status(state: &str, device: &str) -> String {
    if state == "waiting" {
        format!("Waiting for {device}…")
    } else {
        format!("{device} is uploading…")
    }
}

/// The last five finished jobs.
fn finished(jobs: &[Value]) -> Vec<Value> {
    jobs.iter()
        .filter(|j| j["state"] == "done" || j["state"] == "failed")
        .take(5)
        .cloned()
        .collect()
}

/// The question before a refresh: what moves to .replaced.
pub fn refresh_question(c: &Value, device: &str) -> String {
    let cleared: Vec<Value> = list(c, "updates").into_iter().chain(list(c, "oldCopies")).collect();
    let library = c["libraryVersion"]
        .as_str()
        .map(|v| format!(" ({})", version_label(v)))
        .unwrap_or_default();
    let and = match cleared.len() {
        0 => String::new(),
        1 => format!(" and {}", s(&cleared[0], "title")),
        n => format!(" and {n} updates and old copies"),
    };
    format!(
        "Ask {device} to upload its copy of {} as the library copy? The library copy{library}{and} move to .replaced in the games folder once the upload is in. DLC stays.",
        s(c, "title")
    )
}

/// Loads `path` at first and whenever the library changes.
fn use_panel_data(path: &'static str) -> (Signal<Option<Value>>, Callback<()>) {
    let client = use_context::<Client>();
    let mut data = use_signal(|| None::<Value>);
    let load = use_callback(move |_| {
        let client = client.clone();
        spawn(async move {
            if let Ok(v) = client.get_json(path).await {
                data.set(Some(v));
            }
        });
    });
    let live = crate::live::use_live();
    use_effect(move || {
        let _ = live.tick("library");
        load.call(());
    });
    (data, load)
}

/// Asks a PC to upload, then reloads; `kind` is "refresh" or "share-dlc".
fn use_start(
    load: Callback<()>,
    mut busy: Signal<String>,
    mut error: Signal<String>,
    kind: &'static str,
) -> Callback<(String, String)> {
    let client = use_context::<Client>();
    use_callback(move |(game, device): (String, String)| {
        let client = client.clone();
        spawn(async move {
            busy.set(game.clone());
            error.set(String::new());
            let path = format!("/api/games/{}/{kind}", encode_component(&game));
            match client
                .send_json("POST", &path, Some(&json!({ "device": device })))
                .await
            {
                Ok(_) => load.call(()),
                Err(e) => error.set(e.message()),
            }
            busy.set(String::new());
        });
    })
}

/// Admin: games a household PC has a newer copy of than the library.
#[component]
pub fn RefreshFromPc() -> Element {
    let (data, load) = use_panel_data("/api/library/refresh");
    let busy = use_signal(String::new);
    let error = use_signal(String::new);
    let start = use_start(load, busy, error, "refresh");
    let Some(d) = data.read().clone() else {
        return rsx! {};
    };
    let (candidates, jobs) = (list(&d, "candidates"), list(&d, "jobs"));
    if candidates.is_empty() && jobs.is_empty() {
        return rsx! {};
    }
    let recent = finished(&jobs);
    rsx! {
        article { class: "panel pkg-group refresh-panel",
            h2 { "Newer copies on your PCs" }
            p { class: "muted small",
                "These PCs have a newer version than the library. Refresh asks the PC to zip its copy and upload it as the library copy; the old copy and the updates it makes unnecessary move to "
                code { ".replaced" }
                " in the games folder."
            }
            if !error.read().is_empty() {
                p { class: "error small", "{error}" }
            }
            ul { class: "pkg-list",
                for c in candidates {
                    {
                        let game = s(&c, "gameId");
                        let job = running_job(&jobs, &game);
                        let updates = list(&c, "updates");
                        let size = c["sizeBytes"].as_u64().unwrap_or(0)
                            + updates.iter().chain(list(&c, "oldCopies").iter()).map(|u| u["sizeBytes"].as_u64().unwrap_or(0)).sum::<u64>();
                        let library = c["libraryVersion"].as_str().map(version_label).unwrap_or_else(|| "copy".into());
                        let plus = match updates.len() {
                            0 => String::new(),
                            1 => " + 1 update".into(),
                            n => format!(" + {n} updates"),
                        };
                        let pcs = list(&c, "pcs");
                        let best = pcs.first().cloned().unwrap_or_default();
                        let has = format!(
                            "{} has {}{}{}",
                            s(&best, "device"),
                            version_label(&s(&best, "version")),
                            if best["fromExe"] == true { " (updated outside LootDen)" } else { "" },
                            if best["online"] == true { "" } else { " · offline" },
                        );
                        let disabled = *busy.read() == game;
                        rsx! {
                            li { key: "{game}",
                                div { class: "pkg-title",
                                    Link { to: Route::game(&game), "{s(&c, \"title\")}" }
                                    span { class: "muted small", "Library {library}{plus} · {format_bytes(size)}" }
                                    span { class: "small", "{has}" }
                                }
                                div { class: "pkg-actions",
                                    if let Some(j) = job {
                                        span { class: "muted small", "{job_status(&s(&j, \"state\"), &s(&j, \"device\"))}" }
                                    } else {
                                        for p in pcs.iter().take(3) {
                                            {
                                                let device = s(p, "device");
                                                let game = game.clone();
                                                rsx! {
                                                    ConfirmButton {
                                                        key: "{device}",
                                                        class: "small",
                                                        disabled,
                                                        label: format!("Refresh from {device}"),
                                                        question: refresh_question(&c, &device),
                                                        onconfirm: move |_| start.call((game.clone(), device.clone())),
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
            if !recent.is_empty() {
                ul { class: "pkg-list",
                    for j in recent {
                        {
                            let device = s(&j, "device");
                            let done = j["state"] == "done";
                            let line = if done {
                                format!("Refreshed from {device} to {}", version_label(&s(&j, "version")))
                            } else {
                                format!("Couldn't refresh from {device}")
                            };
                            let message = j["message"].as_str().map(|m| format!(": {m}")).unwrap_or_default();
                            let to = j["newGameId"].as_str().filter(|_| done).map(Route::game);
                            rsx! {
                                li { key: "{s(&j, \"ticket\")}",
                                    div { class: "pkg-title",
                                        match to {
                                            Some(to) => rsx! { Link { to, "{s(&j, \"title\")}" } },
                                            None => rsx! { span { "{s(&j, \"title\")}" } },
                                        }
                                        span { class: if done { "muted small" } else { "error small" }, "{line}{message}" }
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

/// Admin: DLC a household PC installed outside LootDen that the server doesn't have.
#[component]
pub fn DlcFromPc() -> Element {
    let (data, load) = use_panel_data("/api/library/dlc");
    let busy = use_signal(String::new);
    let error = use_signal(String::new);
    let start = use_start(load, busy, error, "share-dlc");
    let Some(d) = data.read().clone() else {
        return rsx! {};
    };
    let (candidates, jobs) = (list(&d, "candidates"), list(&d, "jobs"));
    if candidates.is_empty() && jobs.is_empty() {
        return rsx! {};
    }
    let recent = finished(&jobs);
    rsx! {
        article { class: "panel pkg-group refresh-panel",
            h2 { "DLC on your PCs" }
            p { class: "muted small",
                "DLC installed on a PC outside LootDen, such as with GOG's own DLC installer, that the server doesn't have yet. Share asks the PC to upload the files the DLC added; it then shows up here as DLC for the game, and the other PCs with the game add it."
            }
            if !error.read().is_empty() {
                p { class: "error small", "{error}" }
            }
            ul { class: "pkg-list",
                for c in candidates {
                    {
                        let game = s(&c, "gameId");
                        let job = running_job(&jobs, &game);
                        let pcs = list(&c, "pcs");
                        let sharers: Vec<Value> = pcs.iter().filter(|p| p["shareable"] == true).cloned().collect();
                        let names = list(&c, "dlc").iter().map(|x| s(x, "name")).collect::<Vec<_>>().join(", ");
                        let on = pcs
                            .iter()
                            .map(|p| format!("{}{}", s(p, "device"), if p["online"] == true { "" } else { " (offline)" }))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let disabled = *busy.read() == game;
                        rsx! {
                            li { key: "{game}",
                                div { class: "pkg-title",
                                    Link { to: Route::game(&game), "{s(&c, \"title\")}" }
                                    span { class: "small", "{names}" }
                                    span { class: "muted small",
                                        "On {on}"
                                        if sharers.is_empty() {
                                            ". LootDen can't tell which files are the DLC on these PCs (the game was installed before LootDen kept file lists, or by a setup program); use Upload to server on the game's page there to upload the whole copy instead."
                                        }
                                    }
                                }
                                div { class: "pkg-actions",
                                    if let Some(j) = job {
                                        span { class: "muted small", "{job_status(&s(&j, \"state\"), &s(&j, \"device\"))}" }
                                    } else {
                                        for p in sharers.iter().take(3) {
                                            {
                                                let device = s(p, "device");
                                                let game = game.clone();
                                                let title = if p["online"] == true { "" } else { "Starts when that PC comes on (within a day)" };
                                                rsx! {
                                                    button {
                                                        key: "{device}",
                                                        class: "small",
                                                        disabled,
                                                        title,
                                                        onclick: {
                                                            let device = device.clone();
                                                            move |_| start.call((game.clone(), device.clone()))
                                                        },
                                                        "Share from {device}"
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
            if !recent.is_empty() {
                ul { class: "pkg-list",
                    for j in recent {
                        {
                            let device = s(&j, "device");
                            let done = j["state"] == "done";
                            let names = list(&j, "names").iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>().join(", ");
                            let line = if done { format!("Shared from {device}: {names}") } else { format!("Couldn't share from {device}") };
                            let message = j["message"].as_str().map(|m| format!(": {m}")).unwrap_or_default();
                            let to = j["packageId"].as_str().filter(|_| done).map(Route::game);
                            rsx! {
                                li { key: "{s(&j, \"ticket\")}",
                                    div { class: "pkg-title",
                                        match to {
                                            Some(to) => rsx! { Link { to, "{s(&j, \"title\")} DLC" } },
                                            None => rsx! { span { "{s(&j, \"title\")} DLC" } },
                                        }
                                        span { class: if done { "muted small" } else { "error small" }, "{line}{message}" }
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
    fn says_how_a_job_is_going() {
        assert_eq!(job_status("waiting", "Den"), "Waiting for Den…");
        assert_eq!(job_status("uploading", "Den"), "Den is uploading…");
    }

    #[test]
    fn asks_before_a_refresh() {
        let c = json!({ "title": "Celeste", "libraryVersion": null, "updates": [{ "title": "Celeste Update v1.4" }], "oldCopies": [] });
        assert_eq!(
            refresh_question(&c, "Den"),
            "Ask Den to upload its copy of Celeste as the library copy? The library copy and Celeste Update v1.4 move to .replaced in the games folder once the upload is in. DLC stays."
        );
        let c = json!({ "title": "X", "updates": [{ "title": "a" }], "oldCopies": [{ "title": "b" }] });
        assert!(refresh_question(&c, "Den").contains(" and 2 updates and old copies "));
    }
}
