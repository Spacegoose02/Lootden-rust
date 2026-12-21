//! The editors under a profile in Settings, Profiles (pages/Settings.tsx `BrowserRules`,
//! `SsoEditor`, `MergeEditor`): the desktop app's web browser rules, the TinyAuth account that
//! signs in as this person, and folding a second profile of the same person into this one.

use dioxus::prelude::*;
use lootden_client::Client;
use lootden_shared::User;
use lootden_shared::browser::KID_SITES;
use serde_json::{Value, json};

use crate::Select;
use crate::pages::settings::{ConfirmButton, Say};

/// Sites typed one per line (or comma separated).
fn site_lines(t: &str) -> Vec<String> {
    t.split([',', '\n'])
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(String::from)
        .collect()
}

fn joined(v: &Value) -> String {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n")
}

/// One person's web browser in the desktop app: kid-safe (only sites for kids, plus the ones
/// added here) or open, and sites they can never open. Kid profiles start kid-safe.
#[component]
pub fn BrowserRules(user_id: i64, name: String, say: Say) -> Element {
    let client = use_context::<Client>();
    let mut p = use_signal(|| None::<Value>);
    let mut allowed = use_signal(String::new);
    let mut blocked = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut show = move |x: Value| {
        allowed.set(joined(&x["allowed"]));
        blocked.set(joined(&x["blocked"]));
        p.set(Some(x));
    };
    let path = format!("/api/users/{user_id}/browser");
    use_hook({
        let (client, path) = (client.clone(), path.clone());
        move || {
            spawn(async move {
                match client.get_json(&path).await {
                    Ok(x) => show(x),
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    let save = use_callback(move |patch: Value| {
        let (client, path) = (client.clone(), path.clone());
        spawn(async move {
            busy.set(true);
            match client.send_json("PUT", &path, Some(&patch)).await {
                Ok(x) => {
                    show(x);
                    say.call(("Saved".into(), false));
                }
                Err(e) => say.call((e.message(), true)),
            }
            busy.set(false);
        });
    });
    let Some(policy) = p.read().clone() else {
        return rsx! { p { class: "muted small browser-rules", "Loading…" } };
    };
    let b = *busy.read();
    let mode = policy["mode"].as_str().unwrap_or("open").to_string();
    let kids = mode == "kids";
    let about = if kids {
        format!(
            "Only sites made for kids open ({} and more), searching uses Kiddle, and launchers and sign-ins stay apart from the grown-ups'.",
            KID_SITES[1..5].join(", ")
        )
    } else {
        "Every site opens except the blocked ones.".to_string()
    };
    rsx! {
        form {
            class: "browser-rules",
            onsubmit: move |e| {
                e.prevent_default();
                let body = json!({ "allowed": site_lines(&allowed.read()), "blocked": site_lines(&blocked.read()) });
                save.call(body);
            },
            div { class: "segmented", role: "radiogroup", aria_label: "{name}'s browser",
                for (m , label) in [("kids", "Kid-safe"), ("open", "Open")] {
                    button {
                        key: "{m}",
                        r#type: "button",
                        role: "radio",
                        aria_checked: mode == m,
                        class: if mode == m { "active" },
                        disabled: b,
                        onclick: move |_| save.call(json!({ "mode": m })),
                        "{label}"
                    }
                }
            }
            p { class: "muted small", "{about}" }
            div { class: "inline wrap",
                if kids {
                    label { class: "field", style: "flex: 1; min-width: 220px",
                        span { class: "field-label", "Also allow, one site per line" }
                        textarea { rows: 4, placeholder: "minecraft.net", value: "{allowed}", oninput: move |e| allowed.set(e.value()) }
                    }
                }
                label { class: "field", style: "flex: 1; min-width: 220px",
                    span { class: "field-label", "Block, one site per line" }
                    textarea { rows: 4, placeholder: "youtube.com", value: "{blocked}", oninput: move |e| blocked.set(e.value()) }
                }
            }
            button { r#type: "submit", disabled: b, "Save sites" }
        }
    }
}

/// Admin: which TinyAuth account signs in as this person. `done` reloads the profiles.
#[component]
pub fn SsoEditor(user: User, say: Say, done: EventHandler<()>) -> Element {
    let client = use_context::<Client>();
    let sso_name = user.sso.as_ref().and_then(|s| s.username.clone());
    let oidc = user.sso.as_ref().is_some_and(|s| s.oidc);
    let mut name = use_signal(|| sso_name.clone().unwrap_or_default());
    let mut busy = use_signal(|| false);
    let (id, username) = (user.id, user.username.clone());
    let link = use_callback(move |(value, msg): (Value, String)| {
        let client = client.clone();
        spawn(async move {
            busy.set(true);
            match client
                .send_json(
                    "PATCH",
                    &format!("/api/users/{id}"),
                    Some(&json!({ "ssoUsername": value })),
                )
                .await
            {
                Ok(_) => {
                    say.call((msg, false));
                    done.call(());
                }
                Err(e) => say.call((e.message(), true)),
            }
            busy.set(false);
        });
    });
    let b = *busy.read();
    let linked = sso_name.is_some() || oidc;
    rsx! {
        form {
            class: "inline wrap",
            onsubmit: move |e| {
                e.prevent_default();
                let n = name.read().trim().to_string();
                if n.is_empty() {
                    link.call((Value::Null, "Unlinked".into()));
                } else {
                    link.call((json!(n), format!("{username} linked to TinyAuth account {n}")));
                }
            },
            input {
                placeholder: "TinyAuth username or email",
                aria_label: "TinyAuth username",
                value: "{name}",
                oninput: move |e| name.set(e.value()),
            }
            button { r#type: "submit", disabled: b, "Link" }
            if linked {
                ConfirmButton {
                    label: "Unlink",
                    class: "ghost",
                    disabled: b,
                    question: "Unlink TinyAuth from {user.username}?",
                    onconfirm: move |_| link.call((Value::Null, "Unlinked".into())),
                }
            }
            small { class: "muted",
                if oidc && sso_name.is_none() { "Linked through single sign-on. " }
                "When this TinyAuth user signs in, they get this profile instead of a new one."
            }
        }
    }
}

/// "3 play sessions, 1 saves": what a merge moves (Settings.tsx `mergeList`).
fn merge_list(rows: &Value) -> String {
    let label = |t: &str| match t {
        "play_sessions" => "play sessions".to_string(),
        "user_games" => "installs and game states".to_string(),
        "saves" => "saves".to_string(),
        "achievements" => "achievements".to_string(),
        "sessions" => "signed-in browsers".to_string(),
        "api_tokens" => "signed-in apps".to_string(),
        "shelves" => "shelves".to_string(),
        "game_requests" => "game requests".to_string(),
        "user_mfa" => "two-step sign-in".to_string(),
        "passkeys" => "passkeys".to_string(),
        "screenshots" => "screenshots".to_string(),
        other => other.replace('_', " "),
    };
    let s = rows
        .as_object()
        .into_iter()
        .flatten()
        .map(|(t, n)| format!("{n} {}", label(t)))
        .collect::<Vec<_>>()
        .join(", ");
    if s.is_empty() { "nothing".into() } else { s }
}

/// Admin: the same person has two profiles (say a TinyAuth sign-in made a new one); fold the
/// other one into this one. `done` closes the editor and reloads the profiles.
#[component]
pub fn MergeEditor(keep: User, users: Vec<User>, say: Say, done: EventHandler<()>) -> Element {
    let client = use_context::<Client>();
    let mut from = use_signal(|| None::<i64>);
    let mut preview = use_signal(|| None::<Value>);
    let mut busy = use_signal(|| false);
    let keep_id = keep.id;
    let pick = use_callback({
        let client = client.clone();
        move |v: String| {
            preview.set(None);
            let id = v.parse::<i64>().ok();
            from.set(id);
            let Some(id) = id else { return };
            let client = client.clone();
            spawn(async move {
                match client.get_json(&format!("/api/users/{keep_id}/merge?from={id}")).await {
                    // A slower answer for an earlier pick is dropped.
                    Ok(p) if *from.peek() == Some(id) => preview.set(Some(p)),
                    Ok(_) => {}
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    let others: Vec<User> = users
        .into_iter()
        .filter(|o| o.id != keep.id && o.kid_mode == keep.kid_mode)
        .collect();
    let drop = others.iter().find(|o| Some(o.id) == *from.read()).cloned();
    let mut options = vec![(String::new(), "pick a profile…".to_string())];
    options.extend(
        others
            .iter()
            .map(|o| (o.id.to_string(), format!("{} (@{})", o.display_name, o.username))),
    );
    let b = *busy.read();
    let summary = match (preview.read().as_ref(), drop.as_ref()) {
        (Some(p), Some(d)) => {
            let mut s = format!("Moves {}.", merge_list(&p["moved"]));
            if p["dropped"].as_object().is_some_and(|o| !o.is_empty()) {
                s += &format!(
                    " Keeps {}'s own copy instead of {}.",
                    keep.username,
                    merge_list(&p["dropped"])
                );
            }
            let sso = d.sso.as_ref();
            if sso.is_some_and(|x| x.username.is_some() || x.oidc) {
                let who = sso
                    .and_then(|x| x.username.as_ref())
                    .map(|u| format!(" ({u})"))
                    .unwrap_or_default();
                s += &format!(" {} takes over its TinyAuth link{who}.", keep.username);
            }
            s += &format!(" Then @{} is deleted.", d.username);
            Some(s)
        }
        _ => None,
    };
    rsx! {
        div { class: "inline wrap",
            label {
                "Move everything from "
                Select {
                    aria_label: "Profile to merge in",
                    value: (*from.read()).map(|i| i.to_string()).unwrap_or_default(),
                    options,
                    onchange: move |v: String| pick.call(v),
                }
                " into @{keep.username}"
            }
            if let (Some(text), Some(d)) = (summary, drop) {
                small { class: "muted", "{text}" }
                ConfirmButton {
                    label: "Merge and delete @{d.username}",
                    class: "danger",
                    disabled: b,
                    question: "Move everything from {d.username} into {keep.username}, then delete {d.username}? This can't be undone.",
                    onconfirm: {
                        let (keep_name, drop_name, drop_id) = (keep.username.clone(), d.username.clone(), d.id);
                        move |_| {
                            let (client, keep_name, drop_name) = (client.clone(), keep_name.clone(), drop_name.clone());
                            spawn(async move {
                                busy.set(true);
                                let body = json!({ "from": drop_id });
                                match client.send_json("POST", &format!("/api/users/{keep_id}/merge"), Some(&body)).await {
                                    Ok(r) => {
                                        say.call((format!("Merged {drop_name} into {keep_name}: moved {}", merge_list(&r["moved"])), false));
                                        done.call(());
                                    }
                                    Err(e) => say.call((e.message(), true)),
                                }
                                busy.set(false);
                            });
                        }
                    },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_and_merge_lists() {
        assert_eq!(site_lines(" a.com\n\nb.org, c.net "), ["a.com", "b.org", "c.net"]);
        assert_eq!(joined(&json!(["a.com", "b.org"])), "a.com\nb.org");
        assert_eq!(merge_list(&json!({})), "nothing");
        // Key order depends on serde_json's preserve_order, which the workspace may switch on.
        let list = merge_list(&json!({ "play_sessions": 3, "odd_table": 1 }));
        let mut parts: Vec<&str> = list.split(", ").collect();
        parts.sort();
        assert_eq!(parts, ["1 odd table", "3 play sessions"]);
    }
}
