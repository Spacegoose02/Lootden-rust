//! Stardew Valley's shared mod set (components/StardewMods.tsx), as the browser sees it: one
//! list of SMAPI mods for the whole household, switched on or off by an admin, what the mods
//! need that the set lacks, and how every PC compares. This PC's Mods folder and syncing it are
//! the desktop app's; the web downloads a mod's zip instead.

use dioxus::prelude::*;
use lootden_client::Client;
use lootden_shared::stardewmods::{
    STARDEW_NEXUS_URL, StardewMod, StardewModDiff, StardewModSet, StardewProblem, stardew_nexus_url,
};
use serde_json::json;

use crate::components::format_bytes;
use crate::pages::settings::ConfirmButton;

/// One difference between a PC and the set, in words.
pub fn diff_line(d: &StardewModDiff) -> String {
    let v = |x: &Option<String>| x.clone().unwrap_or_default();
    match d.state.as_str() {
        "missing" => format!("{} {} isn't on", d.name, v(&d.set_version)),
        "extra" => format!("{} {} is on but isn't in the set", d.name, v(&d.pc_version)),
        _ => format!("{} is {} (the set has {})", d.name, v(&d.pc_version), v(&d.set_version)),
    }
}

/// Something a switched-on mod needs, in words.
pub fn problem_line(p: &StardewProblem) -> String {
    let what = p.needs_name.clone().unwrap_or_else(|| p.needs.clone());
    match p.kind.as_str() {
        "off" => format!("{} needs {what}, which is switched off.", p.mod_name),
        "too-old" => format!(
            "{} needs {what} {} or newer; the set has {}.",
            p.mod_name,
            p.minimum_version.clone().unwrap_or_default(),
            p.have_version.clone().unwrap_or_default()
        ),
        _ => format!(
            "{} needs {what}{}, which isn't in the set.",
            p.mod_name,
            p.minimum_version
                .as_ref()
                .map(|m| format!(" ({m} or newer)"))
                .unwrap_or_default()
        ),
    }
}

#[component]
pub fn StardewModsPanel(admin: bool) -> Element {
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let mut error = use_signal(String::new);
    let mut line = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let set = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            async move {
                match client.send_as::<StardewModSet>("GET", "/api/stardew-mods", None).await {
                    Ok(s) => s,
                    Err(e) => {
                        error.set(e.message());
                        StardewModSet {
                            mods: vec![],
                            problems: vec![],
                            pcs: vec![],
                        }
                    }
                }
            }
        }
    });
    // Every change reloads the set.
    let run = use_callback({
        let client = client.clone();
        move |(method, path, body): (&'static str, String, Option<serde_json::Value>)| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                if let Err(e) = client.send_json(method, &path, body.as_ref()).await {
                    error.set(e.message());
                }
                busy.set(false);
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
                let Some(f) = files.into_iter().next() else { return };
                busy.set(true);
                error.set(String::new());
                let name = f.name();
                let path = lootden_client::with_query("/api/stardew-mods", &[("name", &name)]);
                let r = match f.read_bytes().await {
                    Ok(bytes) => client
                        .send_bytes::<StardewMod>("POST", &path, bytes.to_vec(), "application/octet-stream")
                        .await
                        .map_err(|e| e.message()),
                    Err(e) => Err(e.to_string()),
                };
                match r {
                    Ok(m) => line.set(format!("{} is in the shared set", m.title)),
                    Err(e) => error.set(e),
                }
                busy.set(false);
                reload += 1;
            });
        }
    };
    let s = set.read().clone();
    let b = *busy.read();
    let on = s
        .as_ref()
        .map(|s| s.mods.iter().filter(|m| m.enabled).count())
        .unwrap_or(0);
    rsx! {
        section { class: "row truck-mods stardew-mods",
            div { class: "inline wrap", style: "justify-content: space-between",
                h2 { "Shared Stardew mods" }
                span { class: "inline wrap",
                    a { class: "button small", href: STARDEW_NEXUS_URL, target: "_blank", rel: "noreferrer", "Get mods on Nexus" }
                    label { class: "button ghost small", aria_disabled: b,
                        if b { "Adding…" } else { "Add a mod zip…" }
                        input { r#type: "file", accept: ".zip", hidden: true, disabled: b, onchange: upload }
                    }
                }
            }
            p { class: "muted small",
                "One mod set for every PC, so co-op always has matching mods. Each PC's Mods folder is made to match it before Stardew starts (or with Sync this PC now): mods are added and updated, and mods switched off are renamed with a dot so SMAPI skips them; nothing is deleted. "
                if admin { "You can switch mods on and off." } else { "An admin switches mods on and off; ones you add wait for them." }
            }
            if !line.read().is_empty() {
                p { class: "muted small truck-line", "{line}" }
            }
            if !error.read().is_empty() {
                p { class: "error small", "{error}" }
            }
            if let Some(s) = s.clone().filter(|s| !s.problems.is_empty()) {
                div { class: "notice warning small",
                    strong { "Some mods that are on won't load:" }
                    ul {
                        for p in s.problems.iter() {
                            li { key: "{p.mod_id}-{p.mod_name}-{p.needs}", "{problem_line(p)}" }
                        }
                    }
                }
            }
            h3 { class: "small",
                "The set"
                if let Some(s) = &s {
                    " ({on} on of {s.mods.len()})"
                }
            }
            if s.as_ref().is_some_and(|s| s.mods.is_empty()) {
                p { class: "muted small", "No mods yet. Add a mod's zip, or download one from Nexus in LootDen's browser." }
            }
            if let Some(s) = s.clone().filter(|s| !s.mods.is_empty()) {
                ul { class: "pkg-list truck-mod-list",
                    for m in s.mods.iter().cloned() {
                        {
                            let page = m.source_url.clone().or_else(|| stardew_nexus_url(&m.mods.iter().flat_map(|x| x.update_keys.clone()).collect::<Vec<_>>()));
                            let id = m.id;
                            let enabled = m.enabled;
                            let title = m.title.clone();
                            let day = m.updated_at.get(..10).unwrap_or_default().to_string();
                            let added = m.added_by.as_ref().map(|a| format!(" · added by {a}")).unwrap_or_default();
                            rsx! {
                                li { key: "{id}", class: if enabled { "" } else { "muted" },
                                    div { class: "pkg-title",
                                        if admin {
                                            label {
                                                class: "inline",
                                                title: if enabled { "On for every PC; untick to switch it off" } else { "Off; tick to switch it on for every PC" },
                                                input {
                                                    r#type: "checkbox",
                                                    checked: enabled,
                                                    disabled: b,
                                                    onchange: move |_| run.call(("PATCH", format!("/api/stardew-mods/{id}"), Some(json!({ "enabled": !enabled })))),
                                                }
                                                strong { "{title}" }
                                            }
                                        } else {
                                            strong { "{title}" }
                                            span { class: if enabled { "badge badge-muted" } else { "badge truck-fit-newer" }, if enabled { "On" } else { "Off" } }
                                        }
                                    }
                                    div { class: "small",
                                        for x in m.mods.iter() {
                                            div { key: "{x.unique_id}", class: "muted",
                                                "{x.name} {x.version}"
                                                if let Some(a) = &x.author { " · by {a}" }
                                                if let Some(c) = &x.content_pack_for { " · content pack for {c.unique_id}" }
                                            }
                                        }
                                    }
                                    div { class: "inline wrap small",
                                        span { class: "muted", "{format_bytes(m.size_bytes.max(0) as u64)} · Mods/{m.folder}{added} · {day}" }
                                        if let Some(p) = page {
                                            a { href: "{p}", target: "_blank", rel: "noreferrer", "Mod page" }
                                        }
                                        a { class: "button ghost small", href: client.url(&format!("/api/stardew-mods/{id}/file")), "Download" }
                                        if m.can_manage {
                                            ConfirmButton {
                                                label: "Delete",
                                                class: "ghost small",
                                                disabled: b,
                                                question: "Delete {title} from the shared set? Each PC switches it off at its next sync.",
                                                onconfirm: move |_| run.call(("DELETE", format!("/api/stardew-mods/{id}"), None)),
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(s) = s.clone().filter(|s| !s.pcs.is_empty()) {
                h3 { class: "small", "PCs" }
                ul { class: "pkg-list truck-mod-list",
                    for pc in s.pcs.iter().cloned() {
                        {
                            let device = pc.device.clone();
                            let at = pc.reported_at.get(..16).unwrap_or_default().replace('T', " ");
                            rsx! {
                                li { key: "{device}",
                                    div { class: "pkg-title",
                                        strong { "{pc.device}" }
                                        if let Some(u) = &pc.user {
                                            span { class: "muted small", "{u}" }
                                        }
                                        if pc.differences.is_empty() {
                                            span { class: "badge badge-muted", "Matches the set" }
                                        } else {
                                            span { class: "badge truck-fit-outdated", "{pc.differences.len()} different" }
                                        }
                                    }
                                    div { class: "muted small",
                                        "{pc.mods.len()} mods on · last checked {at}"
                                        if admin {
                                            " "
                                            button {
                                                class: "ghost small",
                                                onclick: move |_| run.call(("DELETE", format!("/api/stardew-mods/pcs/{}", lootden_client::encode_component(&device)), None)),
                                                "Forget"
                                            }
                                        }
                                    }
                                    if !pc.differences.is_empty() {
                                        ul { class: "small",
                                            for d in pc.differences.iter() {
                                                li { key: "{d.unique_id}", "{diff_line(d)}" }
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
    fn says_what_differs_and_what_is_missing() {
        let d = StardewModDiff {
            unique_id: "a".into(),
            name: "CP".into(),
            state: "outdated".into(),
            set_version: Some("2.0".into()),
            pc_version: Some("1.0".into()),
        };
        assert_eq!(diff_line(&d), "CP is 1.0 (the set has 2.0)");
        let d = StardewModDiff {
            state: "missing".into(),
            ..d
        };
        assert_eq!(diff_line(&d), "CP 2.0 isn't on");
        let p = StardewProblem {
            mod_id: 1,
            mod_name: "Pack".into(),
            needs: "Pathoschild.ContentPatcher".into(),
            kind: "missing".into(),
            needs_name: Some("Content Patcher".into()),
            minimum_version: Some("2.0".into()),
            have_version: None,
        };
        assert_eq!(
            problem_line(&p),
            "Pack needs Content Patcher (2.0 or newer), which isn't in the set."
        );
    }
}
