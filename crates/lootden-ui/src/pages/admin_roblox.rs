//! Settings, Roblox (components/AdminRoblox.tsx): paste a Roblox game's link, LootDen fetches its
//! name, icon and details from Roblox, and it shows in the library (under the Roblox store) for
//! the profiles ticked. Play opens it in the Roblox app on that PC, with play time limits applied.

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use lootden_shared::User;
use lootden_shared::roblox::RobloxGame;
use serde_json::{Value, json};

use crate::pages::settings::{ConfirmButton, Say};
use crate::settings_ui::{Card, Pill};

/// Who sees a game: everyone, or these profiles.
type Access = (bool, Vec<i64>);

/// The details line under a game's name.
fn details(g: &RobloxGame) -> String {
    [
        g.creator.as_ref().map(|c| format!("By {c}")),
        g.genre.clone(),
        g.age_rating.clone(),
        Some(format!("Place {}", g.place_id)),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ")
}

/// Who sees a Roblox game: everyone, or the profiles ticked.
#[component]
fn PeoplePicker(
    users: Vec<User>,
    everyone: bool,
    user_ids: Vec<i64>,
    #[props(default)] disabled: bool,
    onchange: EventHandler<Access>,
) -> Element {
    let client = use_context::<Client>();
    let ids = user_ids.clone();
    rsx! {
        div { class: "roblox-people", role: "group", aria_label: "Who sees it",
            label { class: "check",
                input {
                    r#type: "checkbox",
                    checked: everyone,
                    disabled,
                    onchange: move |e| onchange.call((e.checked(), ids.clone())),
                }
                "Everyone"
            }
            for u in users {
                {
                    let ids = user_ids.clone();
                    let id = u.id;
                    rsx! {
                        label { key: "{u.id}", class: "check", title: if everyone { "Shown to everyone" },
                            input {
                                r#type: "checkbox",
                                disabled: disabled || everyone,
                                checked: everyone || ids.contains(&id),
                                onchange: move |e| {
                                    let next: Vec<i64> = if e.checked() {
                                        ids.iter().copied().chain([id]).collect()
                                    } else {
                                        ids.iter().copied().filter(|x| *x != id).collect()
                                    };
                                    onchange.call((everyone, next));
                                },
                            }
                            img { src: client.url(&format!("/api/avatars/{}.svg", encode_component(&u.avatar))), alt: "", width: 22, height: 22, class: "avatar" }
                            "{u.display_name}"
                            if u.kid_mode {
                                Pill { tone: "muted", "Kid" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A Roblox call: busy key, method, path, body, then what to say ("" for the name it returns).
type RobloxCall = (String, &'static str, String, Option<Value>, String);

#[component]
pub fn RobloxSection(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut games = use_signal(|| None::<Vec<RobloxGame>>);
    let mut users = use_signal(Vec::<User>::new);
    let mut input = use_signal(String::new);
    let mut access = use_signal(|| (false, Vec::<i64>::new()));
    let mut busy = use_signal(|| None::<String>);
    let load = use_callback({
        let client = client.clone();
        move |_| {
            let client = client.clone();
            spawn(async move {
                match client.send_as::<Vec<RobloxGame>>("GET", "/api/roblox", None).await {
                    Ok(g) => games.set(Some(g)),
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    use_hook({
        let client = client.clone();
        move || {
            load.call(());
            spawn(async move {
                if let Ok(u) = client.send_as::<Vec<User>>("GET", "/api/users", None).await {
                    users.set(u);
                }
            });
        }
    });
    // Runs an action, says how it went, then reloads the list.
    let run = use_callback({
        let client = client.clone();
        move |(key, method, path, body, done): RobloxCall| {
            let client = client.clone();
            spawn(async move {
                busy.set(Some(key));
                match client.send_json(method, &path, body.as_ref()).await {
                    Ok(r) => {
                        let msg = if done.is_empty() {
                            format!("Added {}", r["name"].as_str().unwrap_or_default())
                        } else {
                            done
                        };
                        say.call((msg, false));
                    }
                    Err(e) => say.call((e.message(), true)),
                }
                load.call(());
                busy.set(None);
            });
        }
    });
    // Ticks save straight away, shown at once.
    let save_access = use_callback({
        let client = client.clone();
        move |(uid, (everyone, ids)): (String, Access)| {
            if let Some(list) = games.write().as_mut()
                && let Some(g) = list.iter_mut().find(|g| g.universe_id == uid)
            {
                g.everyone = everyone;
                g.user_ids = ids.clone();
            }
            let client = client.clone();
            spawn(async move {
                let path = format!("/api/roblox/{}", encode_component(&uid));
                let body = json!({ "everyone": everyone, "userIds": ids });
                if let Err(e) = client.send_json("PUT", &path, Some(&body)).await {
                    say.call((e.message(), true));
                    load.call(());
                }
            });
        }
    });
    let upload = use_callback({
        let client = client.clone();
        move |(uid, name, e): (String, String, FormEvent)| {
            let client = client.clone();
            let files = e.files();
            spawn(async move {
                let Some(f) = files.into_iter().next() else { return };
                busy.set(Some(uid.clone()));
                let kind = f
                    .content_type()
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "image/jpeg".into());
                let path = format!("/api/roblox/{}/cover", encode_component(&uid));
                let res = match f.read_bytes().await {
                    Ok(bytes) => client
                        .send_bytes::<Value>("PUT", &path, bytes.to_vec(), &kind)
                        .await
                        .map_err(|e| e.message()),
                    Err(e) => Err(e.to_string()),
                };
                match res {
                    Ok(_) => say.call((format!("New cover for {name}"), false)),
                    Err(m) => say.call((m, true)),
                }
                load.call(());
                busy.set(None);
            });
        }
    });
    let busy_now = busy.read().clone();
    let any_busy = busy_now.is_some();
    let adding = busy_now.as_deref() == Some("add");
    let people = users.read().clone();
    let (everyone, ids) = access.read().clone();
    let typed = input.read().clone();
    let list = games.read().clone();
    rsx! {
        Card {
            title: "Add a Roblox game",
            description: "Paste the game's address from roblox.com (like roblox.com/games/920587237/Adopt-Me) or its place ID. LootDen gets its name, icon and details from Roblox, and it shows in the Library under Roblox for the people you tick. Play opens it in the Roblox app on that PC, signed in to whichever Roblox account the PC uses, and counts against their play time.",
            form {
                class: "inline wrap",
                onsubmit: move |e| {
                    e.prevent_default();
                    let text = input.read().trim().to_string();
                    if text.is_empty() {
                        return;
                    }
                    let (everyone, ids) = access.read().clone();
                    input.set(String::new());
                    run.call((
                        "add".into(),
                        "POST",
                        "/api/roblox".into(),
                        Some(json!({ "input": text, "everyone": everyone, "userIds": ids })),
                        String::new(),
                    ));
                },
                input {
                    value: "{typed}",
                    placeholder: "https://www.roblox.com/games/…",
                    aria_label: "Roblox game link or place ID",
                    style: "flex: 1; min-width: 16rem",
                    oninput: move |e| input.set(e.value()),
                }
                button { class: "primary", r#type: "submit", disabled: adding || typed.trim().is_empty(),
                    if adding { "Looking it up…" } else { "Add game" }
                }
            }
            p { class: "muted small", "Who sees it:" }
            PeoplePicker {
                users: people.clone(),
                everyone,
                user_ids: ids,
                onchange: move |a: Access| access.set(a),
            }
        }
        Card {
            title: "Roblox games",
            description: "Untick someone to take a game off their library. Kids only see the games ticked for them here, whatever Roblox's age recommendation says.",
            match list {
                None => rsx! { p { class: "muted", "Loading…" } },
                Some(l) if l.is_empty() => rsx! { p { class: "muted", "No Roblox games yet." } },
                Some(l) => rsx! {
                    ul { class: "roblox-admin-list",
                        for g in l {
                            {
                                let uid = g.universe_id.clone();
                                let enc = encode_component(&uid);
                                let version = g.custom_cover.clone().unwrap_or_else(|| g.refreshed_at.clone());
                                let cover = client.url(&format!("/api/store-games/roblox/{enc}/cover?v={}", encode_component(&version)));
                                let name = g.name.clone();
                                let custom = g.custom_cover.is_some();
                                let nobody = !g.everyone && g.user_ids.is_empty();
                                let row_busy = busy_now.as_deref() == Some(uid.as_str());
                                let (u1, u2, u3, u4, u5) = (uid.clone(), uid.clone(), uid.clone(), uid.clone(), uid.clone());
                                let (n1, n2, n3, n4) = (name.clone(), name.clone(), name.clone(), name.clone());
                                let path = format!("/api/roblox/{enc}");
                                let (p1, p2, p3) = (path.clone(), path.clone(), path);
                                rsx! {
                                    li { key: "{uid}", class: "roblox-admin-row",
                                        img {
                                            src: "{cover}",
                                            alt: "{name} cover",
                                            width: 64,
                                            height: 96,
                                            class: "roblox-cover",
                                            title: if custom { "Your own cover" } else { "The cover LootDen makes from Roblox's pictures" },
                                        }
                                        div { class: "roblox-admin-info",
                                            strong { "{name}" }
                                            span { class: "muted small", "{details(&g)}" }
                                            PeoplePicker {
                                                users: people.clone(),
                                                everyone: g.everyone,
                                                user_ids: g.user_ids.clone(),
                                                disabled: row_busy,
                                                onchange: move |a: Access| save_access.call((u1.clone(), a)),
                                            }
                                            if nobody {
                                                span { class: "muted small", "Nobody sees this one yet." }
                                            }
                                        }
                                        div { class: "inline",
                                            a {
                                                class: "button small ghost",
                                                href: "https://www.roblox.com/games/{g.place_id}",
                                                target: "_blank",
                                                rel: "noreferrer",
                                                "Roblox page"
                                            }
                                            button {
                                                class: "small secondary",
                                                disabled: any_busy,
                                                onclick: move |_| run.call((u2.clone(), "POST", format!("{p1}/refresh"), None, format!("Updated {n1} from Roblox"))),
                                                "⟳ Refresh"
                                            }
                                            label {
                                                class: if any_busy { "button small secondary disabled" } else { "button small secondary" },
                                                title: "Your own picture for this game's cover; a tall 2:3 picture fits best",
                                                if custom { "Change cover" } else { "Upload cover" }
                                                input {
                                                    r#type: "file",
                                                    accept: "image/png,image/jpeg,image/webp,image/gif,image/avif",
                                                    hidden: true,
                                                    disabled: any_busy,
                                                    onchange: move |e| upload.call((u3.clone(), n2.clone(), e)),
                                                }
                                            }
                                            if custom {
                                                button {
                                                    class: "small ghost",
                                                    disabled: any_busy,
                                                    onclick: move |_| run.call((u4.clone(), "DELETE", format!("{p2}/cover"), None, format!("{n3} uses LootDen's cover again"))),
                                                    "Use LootDen's cover"
                                                }
                                            }
                                            ConfirmButton {
                                                label: "Remove",
                                                class: "small danger",
                                                disabled: any_busy,
                                                question: "Remove {name} from LootDen? It leaves everyone's library.",
                                                onconfirm: move |_| run.call((u5.clone(), "DELETE", p3.clone(), None, format!("Removed {n4}"))),
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_line() {
        let g: RobloxGame = serde_json::from_value(json!({
            "universeId": "1", "placeId": "920587237", "name": "Adopt Me!", "description": null,
            "creator": "Uplift Games", "iconUrl": null, "thumbnailUrl": null, "ageRating": null,
            "genre": "Roleplay", "maxPlayers": 48, "customCover": null, "everyone": true,
            "userIds": [], "addedAt": "", "refreshedAt": ""
        }))
        .expect("game");
        assert_eq!(details(&g), "By Uplift Games · Roleplay · Place 920587237");
    }
}
