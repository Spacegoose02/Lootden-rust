//! Panels a game's page shares with a store game's page (components/GameExtras.tsx): the
//! player's journal (status, stars, notes, dated entries, time to beat) and NexusMods'
//! trending mods.

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use serde_json::{Value, json};

use crate::pages::views::BACKLOG;

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

fn hrs(h: &Value) -> String {
    match h.as_f64() {
        Some(n) => format!("{n} h"),
        None => "–".into(),
    }
}

/// The player's own backlog status, rating, notes and dated journal, plus Time to Beat.
/// `game_id` is a library game's id, or `store:<addon>:<id>` for a store game.
#[component]
pub fn JournalPanel(game_id: String) -> Element {
    let client = use_context::<Client>();
    let mut journal = use_signal(|| None::<Value>);
    let mut notes = use_signal(String::new);
    let mut entry = use_signal(String::new);
    let mut error = use_signal(String::new);
    let path = format!("/api/games/{}/journal", encode_component(&game_id));
    let gid = game_id.clone();
    let ttb = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let gid = gid.clone();
            async move {
                // Time to beat is looked up for library games; a store game's key answers 404.
                if gid.starts_with("store:") {
                    return None;
                }
                client
                    .get_json(&format!("/api/games/{}/time-to-beat", encode_component(&gid)))
                    .await
                    .ok()
            }
        }
    });
    use_hook({
        let (client, path) = (client.clone(), path.clone());
        move || {
            spawn(async move {
                if let Ok(j) = client.get_json(&path).await {
                    notes.set(s(&j, "notes"));
                    journal.set(Some(j));
                }
            });
        }
    });
    // Every change answers the whole journal.
    let save = use_callback({
        let client = client.clone();
        move |(method, path, body): (&'static str, String, Value)| {
            let client = client.clone();
            spawn(async move {
                error.set(String::new());
                match client.send_json(method, &path, Some(&body)).await {
                    Ok(j) => journal.set(Some(j)),
                    Err(e) => error.set(e.message()),
                }
            });
        }
    });
    let Some(j) = journal.read().clone() else {
        return rsx! {};
    };
    let status = s(&j, "status");
    let rating = j["rating"].as_i64();
    let t = ttb.read().clone().flatten().unwrap_or(Value::Null);
    let has_ttb = ["main", "normally", "completely"]
        .iter()
        .any(|k| t[*k].as_f64().is_some_and(|n| n > 0.0));
    let ttb_title = if t["source"] == "hltb" {
        format!("From {} HowLongToBeat players", t["count"])
    } else {
        format!("From {} IGDB players", t["count"])
    };
    let (p1, p2, p3) = (path.clone(), path.clone(), path.clone());
    let delete_entry = {
        let client = client.clone();
        move |id: i64| {
            let (client, path) = (client.clone(), path.clone());
            spawn(async move {
                let _ = client
                    .send_json("DELETE", &format!("/api/journal/entries/{id}"), None)
                    .await;
                if let Ok(j) = client.get_json(&path).await {
                    journal.set(Some(j));
                }
            });
        }
    };
    rsx! {
        section { class: "panel journal",
            div { class: "journal-head",
                h2 { "My journal" }
                if has_ttb {
                    div { class: "ttb", title: "{ttb_title}",
                        span {
                            small { class: "muted", "Main story" }
                            strong { "{hrs(&t[\"main\"])}" }
                        }
                        span {
                            small { class: "muted", "Main + extras" }
                            strong { "{hrs(&t[\"normally\"])}" }
                        }
                        span {
                            small { class: "muted", "Completionist" }
                            strong { "{hrs(&t[\"completely\"])}" }
                        }
                        if t["source"] == "hltb" {
                            if let Some(u) = t["url"].as_str() {
                                a { class: "small muted", href: "{u}", target: "_blank", rel: "noreferrer", "HowLongToBeat" }
                            }
                        }
                    }
                }
            }
            div { class: "segmented wrap", role: "radiogroup", aria_label: "Status",
                for (st , label) in BACKLOG {
                    {
                        let on = status == st;
                        let p = p1.clone();
                        rsx! {
                            button {
                                key: "{st}",
                                role: "radio",
                                aria_checked: on,
                                class: if on { "active" },
                                onclick: move |_| save.call(("PUT", p.clone(), json!({ "status": if on { Value::Null } else { json!(st) } }))),
                                "{label}"
                            }
                        }
                    }
                }
            }
            div { class: "stars", role: "radiogroup", aria_label: "My rating",
                for n in 1..=5i64 {
                    {
                        let p = p2.clone();
                        rsx! {
                            button {
                                key: "{n}",
                                role: "radio",
                                aria_checked: rating == Some(n),
                                aria_label: if n > 1 { "{n} stars" } else { "1 star" },
                                class: if rating.is_some_and(|r| n <= r) { "on" },
                                onclick: move |_| save.call(("PUT", p.clone(), json!({ "rating": if rating == Some(n) { Value::Null } else { json!(n) } }))),
                                "★"
                            }
                        }
                    }
                }
            }
            label { class: "field wide",
                span { class: "field-label", "Notes" }
                textarea {
                    rows: 3,
                    value: "{notes}",
                    placeholder: "Where you are, what to try next, codes…",
                    oninput: move |e| notes.set(e.value()),
                    onblur: {
                        let saved = s(&j, "notes");
                        move |_| {
                            let n = notes.read().clone();
                            if n != saved {
                                save.call(("PUT", p3.clone(), json!({ "notes": n })));
                            }
                        }
                    },
                }
            }
            form {
                class: "inline",
                onsubmit: {
                    let p = format!("{}/entries", p1);
                    move |e: FormEvent| {
                        e.prevent_default();
                        let text = entry.read().trim().to_string();
                        if text.is_empty() {
                            return;
                        }
                        entry.set(String::new());
                        save.call(("POST", p.clone(), json!({ "text": text })));
                    }
                },
                input {
                    placeholder: "Add a dated entry: what happened this session",
                    value: "{entry}",
                    style: "flex: 1",
                    oninput: move |e| entry.set(e.value()),
                }
                button { r#type: "submit", disabled: entry.read().trim().is_empty(), "Add" }
            }
            if !error.read().is_empty() {
                p { class: "error small", "{error}" }
            }
            if j["entries"].as_array().is_some_and(|a| !a.is_empty()) {
                ul { class: "journal-entries",
                    for e in j["entries"].as_array().cloned().unwrap_or_default() {
                        {
                            let id = e["id"].as_i64().unwrap_or(0);
                            let at = s(&e, "createdAt");
                            let day = format!("{} {}", crate::components::day_month(&at), at.get(..4).unwrap_or_default());
                            let del = delete_entry.clone();
                            rsx! {
                                li { key: "{id}",
                                    small { class: "muted", "{day}" }
                                    p { "{s(&e, \"text\")}" }
                                    button { class: "ghost small", aria_label: "Delete entry", onclick: move |_| del(id), "✕" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Trending NexusMods mods for a library game, once a NexusMods key is saved in Settings.
#[component]
pub fn ModsPanel(game_id: String, title: String) -> Element {
    let client = use_context::<Client>();
    let gid = game_id.clone();
    let data = use_resource(use_reactive!(|gid| {
        let client = client.clone();
        async move {
            client
                .get_json(&format!("/api/games/{}/mods", encode_component(&gid)))
                .await
                .map_err(|e| e.message())
        }
    }));
    let (d, error) = match &*data.read() {
        None => return rsx! {},
        Some(Ok(d)) => (d.clone(), None),
        Some(Err(e)) => (Value::Null, Some(e.clone())),
    };
    // With a key saved the section always shows, so a title NexusMods doesn't know (or a rejected key) says so instead of vanishing.
    if error.is_none() && d["configured"] != true {
        return rsx! {};
    }
    let domain = d["domain"].as_str().map(String::from);
    let search = format!("https://www.nexusmods.com/games?keyword={}", encode_component(&title));
    let mods = d["mods"].as_array().cloned().unwrap_or_default();
    rsx! {
        section { class: "row mods",
            div { class: "inline", style: "justify-content: space-between",
                h2 { "Trending mods" }
                match &domain {
                    Some(dm) => rsx! { a { class: "small", href: "https://www.nexusmods.com/{dm}/mods/trending", target: "_blank", rel: "noreferrer", "More on NexusMods" } },
                    None => rsx! { a { class: "small", href: "{search}", target: "_blank", rel: "noreferrer", "Search NexusMods" } },
                }
            }
            if let Some(e) = error {
                p { class: "muted small", "Couldn't load mods: {e}" }
            } else if domain.is_none() {
                p { class: "muted small", "NexusMods has no game matching this title, or it isn't a game NexusMods hosts mods for." }
            } else if mods.is_empty() {
                p { class: "muted small", "No trending mods for this game right now." }
            } else {
                div { class: "row-track mod-track",
                    for m in mods {
                        a { key: "{m[\"id\"]}", class: "mod-card", href: "{s(&m, \"url\")}", target: "_blank", rel: "noreferrer",
                            match m["picture"].as_str() {
                                Some(p) => rsx! { img { src: "{p}", alt: "", loading: "lazy", referrerpolicy: "no-referrer" } },
                                None => rsx! { span { class: "mod-blank" } },
                            }
                            strong { "{s(&m, \"name\")}" }
                            small { class: "muted", "by {s(&m, \"author\")} · {m[\"endorsements\"]} endorsements" }
                            small { "{s(&m, \"summary\")}" }
                        }
                    }
                }
            }
        }
    }
}

fn source_name(s: &str) -> &str {
    match s {
        "steam" => "Steam",
        "retroachievements" => "RetroAchievements",
        "xbox" => "Xbox",
        other => other,
    }
}

/// Whole percent unlocked, rounded down (shared `achievementPercent`).
pub fn achievement_percent(unlocked: i64, total: i64) -> i64 {
    if total == 0 { 0 } else { unlocked * 100 / total }
}

/// A game's real achievements (Steam, RetroAchievements or Xbox) for the person signed in:
/// progress, then every achievement, unlocked first. `journal_id` offers "Completed 100%".
/// `path` is `/api/games/<id>/achievements` or `/api/store-games/<addon>/<id>/achievements`.
#[component]
pub fn AchievementsPanel(path: String, #[props(default)] journal_id: Option<String>) -> Element {
    let client = use_context::<Client>();
    let mut answer = use_signal(|| None::<Value>);
    let mut busy = use_signal(|| false);
    let mut show_all = use_signal(|| false);
    let mut marked = use_signal(|| false);
    let run = use_callback({
        let (client, path) = (client.clone(), path.clone());
        move |refresh: bool| {
            let client = client.clone();
            let p = if refresh {
                format!("{path}?refresh=1")
            } else {
                path.clone()
            };
            spawn(async move {
                busy.set(true);
                answer.set(client.get_json(&p).await.ok());
                busy.set(false);
            });
        }
    });
    let p2 = path.clone();
    use_effect(use_reactive!(|p2| {
        let _ = p2;
        answer.set(None);
        show_all.set(false);
        run.call(false);
    }));
    let Some(a) = answer.read().clone() else { return rsx! {} };
    let g = a["achievements"].clone();
    let error = a["error"].as_str().map(String::from);
    if g.is_null() && error.is_none() {
        let Some(wants) = a["wants"].as_str() else {
            return rsx! {};
        };
        return rsx! {
            section { class: "panel achievements",
                h2 { "Achievements" }
                p { class: "muted small",
                    "Connect {source_name(wants)} under "
                    Link { to: crate::Route::from_path("/profile#libraries"), "Profile, Game libraries" }
                    " to see your achievements for this game."
                }
            }
        };
    }
    let total = g["total"].as_i64().unwrap_or(0);
    if total == 0 {
        return match error {
            Some(e) => rsx! {
                section { class: "panel achievements",
                    h2 { "Achievements" }
                    p { class: "error small", "{e}" }
                }
            },
            None => rsx! {},
        };
    }
    let unlocked = g["unlocked"].as_i64().unwrap_or(0);
    let items = g["items"].as_array().cloned().unwrap_or_default();
    let count = items.len();
    let shown: Vec<Value> = if *show_all.read() {
        items
    } else {
        items.into_iter().take(24).collect()
    };
    let perfect = unlocked == total;
    let src = source_name(g["source"].as_str().unwrap_or_default()).to_string();
    let at = s(&g, "fetchedAt");
    let updated = format!(
        "{} {}",
        crate::components::day_month(&at),
        at.get(11..16).unwrap_or_default()
    );
    let b = *busy.read();
    let mark = {
        let client = client.clone();
        let jid = journal_id.clone();
        move |_| {
            let Some(jid) = jid.clone() else { return };
            let client = client.clone();
            spawn(async move {
                let path = format!("/api/games/{}/journal", encode_component(&jid));
                if client
                    .send_json("PUT", &path, Some(&json!({ "status": "completed" })))
                    .await
                    .is_ok()
                {
                    marked.set(true);
                }
            });
        }
    };
    rsx! {
        section { class: "panel achievements",
            div { class: "achievements-head",
                h2 { "Achievements" }
                span { class: "muted small", "{src} · updated {updated}" }
                button { class: "ghost small", disabled: b, onclick: move |_| run.call(true), if b { "Checking…" } else { "Refresh" } }
                if let Some(u) = g["url"].as_str() {
                    a { class: "small muted", href: "{u}", target: "_blank", rel: "noreferrer", "On {src}" }
                }
            }
            div {
                class: "achievement-progress",
                role: "progressbar",
                aria_valuemin: "0",
                aria_valuemax: "{total}",
                aria_valuenow: "{unlocked}",
                aria_label: "Achievements unlocked",
                span { style: format!("width: {}%", unlocked as f64 / total as f64 * 100.0) }
            }
            p { class: "small",
                strong { "{unlocked} of {total}" }
                " unlocked ({achievement_percent(unlocked, total)}%)"
                if perfect { " 🏆 Perfect!" }
                if perfect && journal_id.is_some() && !*marked.read() {
                    " "
                    button { class: "small", onclick: mark, "Mark as Completed 100%" }
                }
                if *marked.read() {
                    span { class: "muted", " Marked Completed 100%." }
                }
            }
            if let Some(e) = error {
                p { class: "error small", "Couldn't refresh: {e}" }
            }
            ul { class: "achievement-list",
                for i in shown.iter().cloned() {
                    {
                        let got = i["unlockedAt"].as_str().map(|d| format!("Unlocked {} {}", crate::components::day_month(d), d.get(..4).unwrap_or_default()));
                        let extra = [
                            i["rarity"].as_f64().map(|r| format!(" · {r}% of players")),
                            i["points"].as_i64().filter(|p| *p > 0).map(|p| format!(" · {p} points")),
                        ]
                        .into_iter()
                        .flatten()
                        .collect::<String>();
                        rsx! {
                            li { key: "{i[\"id\"]}", class: if got.is_some() { "unlocked" } else { "locked" }, title: "{s(&i, \"description\")}",
                                match i["iconUrl"].as_str() {
                                    Some(u) => rsx! { img { src: "{u}", alt: "", loading: "lazy", referrerpolicy: "no-referrer" } },
                                    None => rsx! { span { class: "achievement-icon", "🏅" } },
                                }
                                span { class: "achievement-text",
                                    strong { "{s(&i, \"name\")}" }
                                    small { class: "muted", "{s(&i, \"description\")}" }
                                    small { class: "muted", "{got.clone().unwrap_or_else(|| \"Locked\".into())}{extra}" }
                                }
                            }
                        }
                    }
                }
            }
            if count > shown.len() {
                button { class: "ghost small", onclick: move |_| show_all.set(true), "Show all {count}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rounds_achievement_percent_down() {
        assert_eq!(super::achievement_percent(2, 3), 66);
        assert_eq!(super::achievement_percent(0, 0), 0);
        assert_eq!(super::achievement_percent(5, 5), 100);
    }
}

/// A store game's save backups (components/Integrations.tsx `StoreSavesPanel`). Finding and
/// backing up saves on a PC is the desktop app's; the web lists the backups, uploads a zip,
/// downloads and deletes. Hidden while there are none, as on the TS web app.
#[component]
pub fn StoreSavesPanel(addon: String, id: String, title: String) -> Element {
    let client = use_context::<Client>();
    let base = format!(
        "/api/store-games/{}/{}/saves",
        encode_component(&addon),
        encode_component(&id)
    );
    let mut reload = use_signal(|| 0u32);
    let saves = use_resource({
        let (client, base) = (client.clone(), base.clone());
        move || {
            let (client, base) = (client.clone(), base.clone());
            let _ = reload();
            async move {
                client
                    .get_json(&base)
                    .await
                    .ok()
                    .and_then(|v| v.as_array().cloned())
                    .unwrap_or_default()
            }
        }
    });
    let mut busy = use_signal(|| false);
    let mut msg = use_signal(|| None::<(String, bool)>);
    let upload = {
        let (client, base) = (client.clone(), base.clone());
        move |e: FormEvent| {
            let (client, base) = (client.clone(), base.clone());
            let files = e.files();
            spawn(async move {
                let Some(f) = files.into_iter().next() else { return };
                busy.set(true);
                msg.set(None);
                let path = format!("{base}?device={}", encode_component("Web upload"));
                let r = match f.read_bytes().await {
                    Ok(bytes) => client
                        .send_bytes::<Value>("POST", &path, bytes.to_vec(), "application/octet-stream")
                        .await
                        .map_err(|e| e.message()),
                    Err(e) => Err(e.to_string()),
                };
                msg.set(Some(match r {
                    Ok(_) => ("Uploaded.".into(), false),
                    Err(e) => (e, true),
                }));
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
                if let Err(e) = client.send_json("DELETE", &format!("{base}/{save_id}"), None).await {
                    msg.set(Some((e.message(), true)));
                }
                reload += 1;
            });
        }
    });
    let list = saves.read().clone().unwrap_or_default();
    if list.is_empty() {
        return rsx! {};
    }
    let b = *busy.read();
    rsx! {
        section { class: "panel saves",
            h2 { "Saves" }
            p { class: "muted small", "The LootDen app finds this game's saves through Ludusavi's list and backs them up; backups are private to you, the last 10 kept." }
            if let Some((t, err)) = msg.read().clone() {
                p { class: if err { "error" } else { "notice" }, "{t}" }
            }
            div { class: "inline",
                label { class: "button", aria_disabled: b,
                    "Upload a zip"
                    input { r#type: "file", accept: ".zip,application/zip", hidden: true, disabled: b, onchange: upload }
                }
            }
            table { class: "table",
                tbody {
                    for sv in list {
                        {
                            let sid = sv["id"].as_i64().unwrap_or(0);
                            let at = s(&sv, "createdAt").get(..16).unwrap_or_default().replace('T', " ");
                            let href = client.url(&lootden_client::with_query(&format!("{base}/{sid}"), &[("title", &title)]));
                            rsx! {
                                tr { key: "{sid}",
                                    td { "{at}" }
                                    td { class: "muted", "{s(&sv, \"device\")}" }
                                    td { class: "num", "{crate::components::format_bytes(sv[\"size\"].as_u64().unwrap_or(0))}" }
                                    td { class: "actions",
                                        a { class: "button", href: "{href}", download: "", "Download" }
                                        crate::pages::settings::ConfirmButton {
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
        }
    }
}

/// Steam Workshop items (components/GameExtras.tsx `WorkshopPanel`) for a library PC game
/// (`base` = `/api/games/<id>/workshop`, admins set its app id and mods folder) or a game bought
/// on Steam (`/api/store-games/steam/<app>/workshop`, `on_steam`). Adding items to a game on a
/// PC is the desktop app's; the web browses, searches and looks up links.
#[component]
pub fn WorkshopPanel(base: String, #[props(default)] on_steam: bool, #[props(default)] admin: bool) -> Element {
    let client = use_context::<Client>();
    let mut settings = use_signal(|| None::<Value>);
    let mut items = use_signal(|| None::<Vec<Value>>);
    let mut total = use_signal(|| 0u64);
    let mut page = use_signal(|| 1u64);
    let mut q = use_signal(String::new);
    let mut links = use_signal(String::new);
    let mut error = use_signal(String::new);
    let mut editing = use_signal(|| false);
    let mut app_id = use_signal(String::new);
    let mut mods_path = use_signal(String::new);
    // A page of items (search, or the popular ones); a later page adds to what's shown.
    let load = use_callback({
        let (client, base) = (client.clone(), base.clone());
        move |(query, p, ids): (String, u64, String)| {
            let client = client.clone();
            let path = if ids.is_empty() {
                lootden_client::with_query(&format!("{base}/items"), &[("q", &query), ("page", &p.to_string())])
            } else {
                lootden_client::with_query(&format!("{base}/items"), &[("ids", &ids)])
            };
            spawn(async move {
                error.set(String::new());
                match client.get_json(&path).await {
                    Ok(r) => {
                        let new = r["items"].as_array().cloned().unwrap_or_default();
                        if p == 1 {
                            items.set(Some(new));
                        } else if let Some(all) = items.write().as_mut() {
                            all.extend(new);
                        }
                        total.set(r["total"].as_u64().unwrap_or(0));
                        page.set(p);
                    }
                    Err(e) => error.set(e.message()),
                }
            });
        }
    });
    let b2 = base.clone();
    let first = client.clone();
    use_effect(use_reactive!(|b2| {
        let client = first.clone();
        settings.set(None);
        items.set(None);
        spawn(async move {
            if let Ok(w) = client.get_json(&b2).await {
                app_id.set(w["appId"].as_str().unwrap_or_default().to_string());
                mods_path.set(w["modsPath"].as_str().unwrap_or_default().to_string());
                if !w["appId"].is_null() && w["canBrowse"] == true {
                    load.call((String::new(), 1, String::new()));
                }
                settings.set(Some(w));
            }
        });
    }));
    let Some(w) = settings.read().clone() else {
        return rsx! {};
    };
    let app = w["appId"].as_str().map(String::from);
    if app.is_none() && !admin {
        return rsx! {};
    }
    let can_browse = w["canBrowse"] == true;
    let save = {
        let (client, base) = (client.clone(), base.clone());
        move |e: FormEvent| {
            e.prevent_default();
            let (client, base) = (client.clone(), base.clone());
            let a = app_id.read().trim().to_string();
            let body = json!({ "appId": if a.is_empty() { Value::Null } else { Value::String(a) }, "modsPath": *mods_path.read() });
            spawn(async move {
                match client.send_json("PUT", &base, Some(&body)).await {
                    Ok(w) => {
                        if !w["appId"].is_null() && w["canBrowse"] == true {
                            load.call((String::new(), 1, String::new()));
                        }
                        settings.set(Some(w));
                        editing.set(false);
                    }
                    Err(e) => error.set(e.message()),
                }
            });
        }
    };
    let shown = items.read().clone();
    rsx! {
        section { class: "row workshop",
            div { class: "inline", style: "justify-content: space-between",
                h2 { "Steam Workshop" }
                span { class: "inline",
                    if let Some(a) = &app {
                        a { class: "small", href: "https://steamcommunity.com/app/{a}/workshop/", target: "_blank", rel: "noreferrer", "Open on Steam" }
                        if on_steam {
                            a { class: "button ghost small", href: "steam://url/SteamWorkshopPage/{a}", "Open in Steam" }
                        }
                    }
                    if admin && !on_steam {
                        button { class: "ghost small", onclick: move |_| editing.toggle(), if *editing.read() { "Cancel" } else { "Set up" } }
                    }
                }
            }
            if *editing.read() {
                form { class: "inline wrap workshop-setup", onsubmit: save,
                    label { class: "field",
                        span { class: "field-label", "Steam app id" }
                        input { inputmode: "numeric", placeholder: "620", value: "{app_id}", oninput: move |e| app_id.set(e.value()) }
                    }
                    label { class: "field", style: "flex: 1",
                        span { class: "field-label", "Mods folder, inside the game's folder" }
                        input { placeholder: "Mods", value: "{mods_path}", oninput: move |e| mods_path.set(e.value()) }
                    }
                    button { r#type: "submit", "Save" }
                }
            }
            if app.is_none() {
                p { class: "muted small", "Add this game's Steam app id to browse its Workshop." }
            } else {
                div { class: "inline wrap",
                    if can_browse {
                        form {
                            class: "inline",
                            style: "flex: 2",
                            onsubmit: move |e| {
                                e.prevent_default();
                                load.call((q.read().trim().to_string(), 1, String::new()));
                            },
                            input { r#type: "search", placeholder: "Search the Workshop", value: "{q}", style: "flex: 1", oninput: move |e| q.set(e.value()) }
                            button { class: "ghost", r#type: "submit", "Search" }
                        }
                    }
                    form {
                        class: "inline",
                        style: "flex: 2",
                        onsubmit: move |e| {
                            e.prevent_default();
                            let l = links.read().trim().to_string();
                            if !l.is_empty() {
                                load.call((String::new(), 1, l));
                            }
                        },
                        input { placeholder: "Paste Workshop links or ids", value: "{links}", style: "flex: 1", oninput: move |e| links.set(e.value()) }
                        button { class: "ghost", r#type: "submit", disabled: links.read().trim().is_empty(), "Look up" }
                    }
                }
                if !can_browse {
                    p { class: "muted small", "Paste links to items, or save a Steam Web API key under Integrations to browse and search here." }
                }
                if on_steam {
                    p { class: "muted small", "Subscribe to an item and Steam downloads it into the game, and keeps it up to date." }
                } else {
                    p { class: "muted small", "The LootDen app adds Workshop items to games installed on your PC." }
                }
                if !error.read().is_empty() {
                    p { class: "error small", "{error}" }
                }
                if shown.as_ref().is_some_and(|l| l.is_empty()) {
                    p { class: "muted small", "Nothing found." }
                }
                if let Some(list) = shown.clone().filter(|l| !l.is_empty()) {
                    div { class: "row-track mod-track",
                        for m in list {
                            {
                                let size = m["sizeBytes"].as_u64().filter(|n| *n > 0).map(|n| format!("{} · ", crate::components::format_bytes(n))).unwrap_or_default();
                                rsx! {
                                    div { key: "{s(&m, \"id\")}", class: "mod-card workshop-card",
                                        match m["previewUrl"].as_str() {
                                            Some(p) => rsx! { img { src: "{p}", alt: "", loading: "lazy", referrerpolicy: "no-referrer" } },
                                            None => rsx! { span { class: "mod-blank" } },
                                        }
                                        strong { "{s(&m, \"title\")}" }
                                        small { class: "muted", "{size}{m[\"subscriptions\"]} subscribers" }
                                        span { class: "inline",
                                            if on_steam {
                                                a { class: "button small", href: "steam://url/CommunityFilePage/{s(&m, \"id\")}", "Subscribe in Steam" }
                                            }
                                            a { class: "small", href: "{s(&m, \"url\")}", target: "_blank", rel: "noreferrer", "Steam page" }
                                        }
                                        small { "{s(&m, \"summary\")}" }
                                    }
                                }
                            }
                        }
                    }
                }
                if shown.as_ref().is_some_and(|l| (l.len() as u64) < *total.read()) {
                    button { class: "ghost small", onclick: move |_| load.call((q.read().trim().to_string(), *page.read() + 1, String::new())), "Show more" }
                }
            }
        }
    }
}

/// ProtonDB and Steam Deck ratings for a game with a Steam app id (Integrations.tsx
/// `CompatBadges`); nothing while neither is known.
#[component]
pub fn CompatBadges(steam_app_id: String) -> Element {
    let client = use_context::<Client>();
    let id = steam_app_id.clone();
    let c = use_resource(use_reactive!(|id| {
        let client = client.clone();
        async move {
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            client.get_json(&format!("/api/compat/steam/{id}")).await.ok()
        }
    }));
    let Some(c) = c.read().clone().flatten() else {
        return rsx! {};
    };
    let proton = c["protondb"].clone();
    let deck = c["deck"].as_str().filter(|d| *d != "unknown").map(String::from);
    if proton.is_null() && deck.is_none() {
        return rsx! {};
    }
    let label = |t: &str| match t {
        "platinum" => "Platinum",
        "gold" => "Gold",
        "silver" => "Silver",
        "bronze" => "Bronze",
        "borked" => "Borked",
        _ => "Pending",
    };
    let tier = s(&proton, "tier");
    let reports = proton["reports"].as_i64().unwrap_or(0);
    let trending = s(&proton, "trending");
    let title = format!(
        "ProtonDB: how it runs on Linux and the Steam Deck, from {reports} report{}{}",
        if reports == 1 { "" } else { "s" },
        if !trending.is_empty() && trending != tier {
            format!("; lately {}", label(&trending))
        } else {
            String::new()
        }
    );
    rsx! {
        p { class: "compat-badges",
            if !proton.is_null() {
                a { class: "badge proton-{tier}", href: "https://www.protondb.com/app/{steam_app_id}", target: "_blank", rel: "noreferrer", title: "{title}",
                    "ProtonDB {label(&tier)}"
                }
            }
            if let Some(d) = deck {
                a { class: "badge deck-{d}", href: "https://store.steampowered.com/app/{steam_app_id}", target: "_blank", rel: "noreferrer", title: "Valve's Steam Deck rating",
                    match d.as_str() {
                        "verified" => "✔ Deck Verified",
                        "playable" => "ⓘ Deck Playable",
                        _ => "⊘ Deck Unsupported",
                    }
                }
            }
        }
    }
}

/// A game's manuals (GameManuals.tsx): PDFs in its files or one an admin uploaded, read full
/// screen in the browser's own viewer. Esc closes it.
#[component]
pub fn ManualsPanel(game_id: String, title: String) -> Element {
    let client = use_context::<Client>();
    let gid = game_id.clone();
    let manuals = use_resource(use_reactive!(|gid| {
        let client = client.clone();
        async move {
            client
                .get_json(&format!("/api/games/{}/manuals", encode_component(&gid)))
                .await
                .ok()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default()
        }
    }));
    let mut open = use_signal(|| None::<Value>);
    let client = use_context::<Client>();
    let list = manuals.read().clone().unwrap_or_default();
    if list.is_empty() {
        return rsx! {};
    }
    let one = list.len() == 1;
    rsx! {
        section { class: "panel manuals",
            h2 { {crate::t("Manual")} }
            div { class: "manual-list",
                for m in list {
                    {
                        let mm = m.clone();
                        rsx! {
                            button { key: "{s(&m, \"url\")}", class: "secondary", onclick: move |_| open.set(Some(mm.clone())),
                                if one { "📖 " {crate::t("Read the manual")} } else { "📖 {s(&m, \"name\")}" }
                            }
                        }
                    }
                }
            }
            if let Some(m) = open.read().clone() {
                div {
                    class: "manual-viewer",
                    role: "dialog",
                    aria_label: "{title}: {s(&m, \"name\")}",
                    onkeydown: move |e| {
                        if e.key() == Key::Escape {
                            open.set(None);
                        }
                    },
                    div { class: "manual-bar",
                        strong { "{title} · {s(&m, \"name\")}" }
                        a { class: "button ghost", href: client.url(&s(&m, "url")), target: "_blank", rel: "noreferrer", {crate::t("Open in a new tab")} }
                        button { class: "secondary", autofocus: true, onclick: move |_| open.set(None), {crate::t("Close")} }
                    }
                    iframe { src: client.url(&s(&m, "url")), title: "{s(&m, \"name\")}" }
                }
            }
        }
    }
}

/// Admin: upload or remove a manual, e.g. a scan for an emulated game.
#[component]
pub fn ManualAdmin(game_id: String) -> Element {
    let client = use_context::<Client>();
    let mut busy = use_signal(|| false);
    let mut note = use_signal(String::new);
    let path = format!("/api/games/{}/manual", encode_component(&game_id));
    let upload = {
        let (client, path) = (client.clone(), path.clone());
        move |e: FormEvent| {
            let (client, path) = (client.clone(), path.clone());
            let files = e.files();
            spawn(async move {
                let Some(f) = files.into_iter().next() else { return };
                busy.set(true);
                note.set(String::new());
                let r = match f.read_bytes().await {
                    Ok(b) => client
                        .send_bytes::<Value>("PUT", &path, b.to_vec(), "application/pdf")
                        .await
                        .map_err(|e| e.message()),
                    Err(e) => Err(e.to_string()),
                };
                note.set(match r {
                    Ok(_) => crate::t("Manual saved."),
                    Err(e) => e,
                });
                busy.set(false);
            });
        }
    };
    let remove = move |_| {
        let (client, path) = (client.clone(), path.clone());
        spawn(async move {
            note.set(match client.send_json("DELETE", &path, None).await {
                Ok(_) => crate::t("Uploaded manual removed."),
                Err(e) => e.message(),
            });
        });
    };
    let b = *busy.read();
    rsx! {
        section { class: "panel",
            h2 { {crate::t("Manual")} }
            p { class: "muted small", {crate::t("PDFs in the game's own files show up by themselves. Upload one here for games that don't come with it.")} }
            div { class: "row-actions",
                label { class: "button secondary",
                    if b { {crate::t("Uploading…")} } else { {crate::t("Upload a PDF")} }
                    input { r#type: "file", accept: "application/pdf,.pdf", hidden: true, disabled: b, onchange: upload }
                }
                button { class: "ghost", disabled: b, onclick: remove, {crate::t("Remove the uploaded one")} }
            }
            if !note.read().is_empty() {
                p { class: "muted small", "{note}" }
            }
        }
    }
}
