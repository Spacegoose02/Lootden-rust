//! Game night (pages/GameNight.tsx): pick who's playing, get games everyone can play together,
//! Surprise us, share the pick to chat, and put a night on the calendar; coming-up and recent nights, the calendar feed.

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use lootden_shared::User;
use serde_json::{Value, json};

use crate::Route;
use crate::components::{now_ms, parse_iso_ms};
use crate::layout::use_me;
use crate::pages::settings::ConfirmButton;

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// "Friday 26 December at 19:00".
pub fn when(date: &str, time: &str) -> String {
    let Some(ms) = parse_iso_ms(&format!("{date}T12:00:00Z")) else {
        return format!("{date} at {time}");
    };
    let days = (ms / 86_400_000.0).floor() as i64;
    let wd = WEEKDAYS[(days + 4).rem_euclid(7) as usize];
    let m: usize = date.get(5..7).and_then(|x| x.parse().ok()).unwrap_or(1);
    let d: u32 = date.get(8..10).and_then(|x| x.parse().ok()).unwrap_or(1);
    format!("{wd} {d} {} at {time}", MONTHS[m.clamp(1, 12) - 1])
}

/// The coming Friday (a week on when today is Friday), as YYYY-MM-DD.
pub fn next_friday(today_ms: f64) -> String {
    let days = (today_ms / 86_400_000.0).floor() as i64;
    let wd = (days + 4).rem_euclid(7);
    let ahead = match (5 - wd + 7) % 7 {
        0 => 7,
        n => n,
    };
    let t = days + ahead;
    let z = t + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let dd = doy - (153 * mp + 2) / 5 + 1;
    let mm = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mm <= 2);
    format!("{y:04}-{mm:02}-{dd:02}")
}

fn avatar(client: &Client, seed: &str) -> String {
    client.url(&format!("/api/avatars/{}.svg", encode_component(seed)))
}

#[component]
pub fn GameNight() -> Element {
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let data = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            async move { client.get_json("/api/game-nights").await.map_err(|e| e.message()) }
        }
    });
    let again = use_callback(move |_| reload += 1);
    let d = match &*data.read() {
        None => return rsx! { p { class: "muted", "Loading…" } },
        Some(Err(e)) => return rsx! { p { class: "error", "{e}" } },
        Some(Ok(d)) => d.clone(),
    };
    let upcoming = d["upcoming"].as_array().cloned().unwrap_or_default();
    let past = d["past"].as_array().cloned().unwrap_or_default();
    let can_plan = d["canPlan"] == true;
    let feed = d["feed"].as_str().map(|f| client.url(f));
    let cancel = {
        let client = client.clone();
        move |id: i64| {
            let client = client.clone();
            spawn(async move {
                let _ = client
                    .send_json("DELETE", &format!("/api/game-nights/{id}"), None)
                    .await;
                again.call(());
            });
        }
    };
    let reset_feed = {
        let client = client.clone();
        move |_| {
            let client = client.clone();
            spawn(async move {
                let _ = client.send_json("POST", "/api/game-nights/feed/reset", None).await;
                again.call(());
            });
        }
    };
    rsx! {
        div { class: "game-night",
            header { class: "page-head",
                h1 { "🎲 Game night" }
                p { class: "muted", "Pick who's playing and LootDen finds games you can all play together." }
            }
            if !upcoming.is_empty() {
                section { class: "row",
                    div { class: "row-head", h2 { "Coming up" } }
                    div { class: "game-night-list",
                        for n in upcoming.iter().cloned() {
                            NightCard { key: "{n[\"id\"]}", night: n.clone(), on_cancel: if can_plan { Some(EventHandler::new({ let cancel = cancel.clone(); let id = n["id"].as_i64().unwrap_or(0); move |_| cancel(id) })) } else { None } }
                        }
                    }
                }
            }
            if can_plan {
                Planner { data: d.clone(), on_planned: again }
            } else if upcoming.is_empty() {
                p { class: "muted", "No game night planned yet. Ask a grown-up to plan one!" }
            }
            if let Some(f) = feed {
                p { class: "muted small",
                    "Calendar feed for Den Duty or any calendar app (Den Duty: Calendars, Subscribe): "
                    code { class: "selectable", "{f}" }
                    " "
                    ConfirmButton {
                        label: "New address",
                        class: "button small ghost",
                        question: "Make a new feed address? Calendars using the old one stop updating.",
                        onconfirm: reset_feed,
                    }
                }
            }
            if !past.is_empty() {
                details {
                    summary { "Recent game nights" }
                    div { class: "game-night-list",
                        for n in past {
                            NightCard { key: "{n[\"id\"]}", night: n }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn NightCard(night: Value, #[props(default)] on_cancel: Option<EventHandler<()>>) -> Element {
    let client = use_context::<Client>();
    let game = night["game"].clone();
    let title = s(&night, "title");
    rsx! {
        article { class: "panel game-night-card",
            if let Some(c) = game["coverUrl"].as_str() {
                img { src: client.url(c), alt: "", class: "now-playing-cover" }
            }
            div {
                h3 { "{title}" }
                p { "{when(&s(&night, \"date\"), &s(&night, \"time\"))}" }
                if !game.is_null() {
                    p {
                        match game["id"].as_str() {
                            Some(id) => rsx! { Link { to: Route::game(id), "{s(&game, \"title\")}" } },
                            None => rsx! { "{s(&game, \"title\")}" },
                        }
                    }
                }
                p { class: "game-night-players",
                    for p in night["players"].as_array().cloned().unwrap_or_default() {
                        img {
                            key: "{p[\"id\"]}",
                            src: avatar(&client, &s(&p, "avatar")),
                            alt: "{s(&p, \"name\")}",
                            title: "{s(&p, \"name\")}",
                            width: 28,
                            height: 28,
                            class: "avatar",
                        }
                    }
                }
                if !night["goal"].is_null() {
                    p { class: "small", "{s(&night[\"goal\"], \"icon\")} Earned in Den Duty: {s(&night[\"goal\"], \"title\")}" }
                }
                if !s(&night, "note").is_empty() {
                    p { class: "muted small", "{s(&night, \"note\")}" }
                }
                if let Some(cancel) = on_cancel {
                    ConfirmButton { label: "Cancel", class: "button small ghost", question: "Cancel {title}?", onconfirm: move |_| cancel.call(()) }
                }
            }
        }
    }
}

#[component]
fn Planner(data: Value, on_planned: Callback<()>) -> Element {
    let client = use_context::<Client>();
    let me = use_me();
    let mut players = use_signal(|| me.user.as_ref().map(|u| vec![u.id]).unwrap_or_default());
    let users = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            async move {
                client
                    .send_as::<Vec<User>>("GET", "/api/users", None)
                    .await
                    .unwrap_or_default()
            }
        }
    });
    let picks = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let who = players.read().clone();
            async move {
                if who.is_empty() {
                    return None;
                }
                client
                    .send_json("POST", "/api/game-nights/suggest", Some(&json!({ "players": who })))
                    .await
                    .ok()
                    .and_then(|v| v.as_array().cloned())
            }
        }
    });
    let goals = data["goals"].as_array().cloned().unwrap_or_default();
    let mut game = use_signal(|| None::<Value>);
    let mut date = use_signal(|| next_friday(now_ms()));
    let mut time = use_signal(|| "19:00".to_string());
    let mut note = use_signal(String::new);
    let mut goal = use_signal(|| goals.first().map(|g| s(g, "id")));
    let mut msg = use_signal(|| None::<(String, bool)>);
    let mut spinning = use_signal(|| false);
    let mut spun = use_signal(|| None::<String>);
    let can_share = data["canShare"] == true;
    let list: Option<Vec<Value>> = picks.read().clone().flatten();
    // A little drum roll, then a random pick from the top suggestions.
    let surprise = {
        let list = list.clone();
        move |_| {
            let Some(top) = list
                .clone()
                .map(|l| l.into_iter().take(6).collect::<Vec<_>>())
                .filter(|t| !t.is_empty())
            else {
                return;
            };
            spinning.set(true);
            spawn(async move {
                for i in 0..15 {
                    game.set(Some(top[i % top.len()].clone()));
                    crate::sleep(110).await;
                }
                let mut b = [0u8; 1];
                pick_random(&mut b);
                let pick = top[b[0] as usize % top.len()].clone();
                spun.set(Some(s(&pick, "id")));
                game.set(Some(pick));
                spinning.set(false);
            });
        }
    };
    let share = {
        let client = client.clone();
        move |_| {
            let client = client.clone();
            let Some(g) = game.read().clone() else { return };
            let body = json!({ "gameId": g["id"], "players": *players.read() });
            spawn(async move {
                match client
                    .send_json("POST", "/api/game-nights/share-pick", Some(&body))
                    .await
                {
                    Ok(_) => msg.set(Some((
                        format!("Shared {} to the family chat 📣", s(&g, "title")),
                        false,
                    ))),
                    Err(e) => msg.set(Some((e.message(), true))),
                }
            });
        }
    };
    let plan = {
        let client = client.clone();
        move |_| {
            let client = client.clone();
            let body = json!({
                "date": *date.read(),
                "time": *time.read(),
                "players": *players.read(),
                "gameId": game.read().as_ref().map(|g| g["id"].clone()).unwrap_or(Value::Null),
                "note": *note.read(),
                "goalId": *goal.read(),
            });
            spawn(async move {
                match client.send_json("POST", "/api/game-nights", Some(&body)).await {
                    Ok(_) => {
                        msg.set(Some(("Game night planned! 🎉".into(), false)));
                        note.set(String::new());
                        on_planned.call(());
                    }
                    Err(e) => msg.set(Some((e.message(), true))),
                }
            });
        }
    };
    let chosen = game.read().as_ref().map(|g| s(g, "id"));
    let chosen_title = game.read().as_ref().map(|g| s(g, "title"));
    let chosen_id = game.read().as_ref().map(|g| s(g, "id"));
    let count = players.read().len();
    rsx! {
        section { class: "panel game-night-planner",
            h2 { "Plan a game night" }
            if !goals.is_empty() {
                div { class: "notice",
                    for g in goals {
                        {
                            let id = s(&g, "id");
                            let reward = g["reward"].as_str().map(|r| format!(" ({r})")).unwrap_or_default();
                            let on = goal.read().as_deref() == Some(id.as_str());
                            rsx! {
                                label { key: "{id}", class: "check",
                                    input { r#type: "radio", name: "goal", checked: on, onchange: move |_| goal.set(Some(id.clone())) }
                                    "{s(&g, \"icon\")} The family reached "
                                    strong { "{s(&g, \"title\")}" }
                                    " in Den Duty{reward}. Celebrate with a game night!"
                                }
                            }
                        }
                    }
                    label { class: "check",
                        input { r#type: "radio", name: "goal", checked: goal.read().is_none(), onchange: move |_| goal.set(None) }
                        "Just because"
                    }
                }
            }
            h3 { "Who's playing?" }
            div { class: "game-night-people",
                for u in users.read().clone().unwrap_or_default() {
                    {
                        let on = players.read().contains(&u.id);
                        rsx! {
                            label { key: "{u.id}", class: if on { "person-chip on" } else { "person-chip" },
                                input {
                                    r#type: "checkbox",
                                    checked: on,
                                    onchange: move |e| {
                                        game.set(None);
                                        let mut p = players.write();
                                        if e.checked() { p.push(u.id) } else { p.retain(|x| *x != u.id) }
                                    },
                                }
                                img { src: avatar(&client, &u.avatar), alt: "", width: 32, height: 32, class: "avatar" }
                                "{u.display_name}"
                            }
                        }
                    }
                }
            }
            if let Some(list) = list {
                {
                    let empty = list.is_empty();
                    rsx! {
                div { class: "row-head",
                    h3 { if count == 1 { "Games for one" } else { "Games for all {count}" } }
                    span { class: "game-night-spin",
                        if can_share && chosen.is_some() && *spun.read() == chosen && !*spinning.read() {
                            button { class: "button small", onclick: share, "📣 Share to chat" }
                        }
                        button { class: "button small", disabled: *spinning.read() || empty, onclick: surprise, "🎰 Surprise us" }
                    }
                }
                if empty {
                    p { class: "muted", "No games to play together for this group yet. Mark co-op games on their page (Play together)." }
                }
                div { class: "game-night-picks",
                    for g in list {
                        {
                            let id = s(&g, "id");
                            let on = chosen.as_deref() == Some(id.as_str());
                            let reasons: Vec<String> = g["together"].as_array().into_iter().flatten().chain(g["reasons"].as_array().into_iter().flatten()).filter_map(|x| x.as_str().map(String::from)).take(3).collect();
                            let gv = g.clone();
                            rsx! {
                                button {
                                    key: "{id}",
                                    class: if on { "game-night-pick panel on" } else { "game-night-pick panel" },
                                    aria_pressed: on,
                                    onclick: move |_| game.set(if on { None } else { Some(gv.clone()) }),
                                    match g["coverUrl"].as_str() {
                                        Some(c) => rsx! { img { src: client.url(c), alt: "", loading: "lazy" } },
                                        None => rsx! { span { class: "now-playing-cover blank", "🎮" } },
                                    }
                                    strong { "{s(&g, \"title\")}" }
                                    small { class: "muted", "{reasons.join(\" · \")}" }
                                }
                            }
                        }
                    }
                }
                    }
                }
            }
            div { class: "inline-form",
                input { r#type: "date", value: "{date}", aria_label: "Day", oninput: move |e| date.set(e.value()) }
                input { r#type: "time", value: "{time}", aria_label: "Time", oninput: move |e| time.set(e.value()) }
                input { value: "{note}", placeholder: "Note (snacks, who picks the pizza…)", maxlength: 300, aria_label: "Note", oninput: move |e| note.set(e.value()) }
                button { class: "button primary", disabled: count == 0, onclick: plan,
                    if let Some(t) = chosen_title { "Plan it: {t}" } else { "Plan it" }
                }
                if let Some(gid) = chosen_id {
                    crate::chat_buttons::ChatButtons { game_id: gid, compact: true }
                }
            }
            if let Some((text, err)) = msg.read().clone() {
                p { class: if err { "error" } else { "notice" }, role: "status", "{text}" }
            }
        }
    }
}

fn pick_random(b: &mut [u8]) {
    #[cfg(feature = "web")]
    if let Some(c) = web_sys::window().and_then(|w| w.crypto().ok())
        && c.get_random_values_with_u8_array(b).is_ok()
    {
        return;
    }
    let t = now_ms() as u64;
    for (i, v) in b.iter_mut().enumerate() {
        *v = (t >> (i % 8 * 8)) as u8 ^ (t as u8).rotate_left(i as u32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_read_like_the_web_app() {
        assert_eq!(when("2026-12-25", "19:00"), "Friday 25 December at 19:00");
        // 2026-12-20 is a Sunday; the next Friday is the 25th. From a Friday, a week on.
        let sunday = parse_iso_ms("2026-12-20T10:00:00Z").unwrap();
        assert_eq!(next_friday(sunday), "2026-12-25");
        let friday = parse_iso_ms("2026-12-25T10:00:00Z").unwrap();
        assert_eq!(next_friday(friday), "2027-01-01");
    }
}
