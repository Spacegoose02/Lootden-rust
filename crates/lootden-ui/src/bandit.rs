//! Bandit, the AI gaming helper (TS `components/Bandit.tsx`, `AdminHelper.tsx`, `helperGame.ts`):
//! a button in the corner opens a chat that knows which game page you're on; Profile has the
//! person's own switch; Settings, Family, Bandit has the AI key, model, budget and who may use him.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dioxus::prelude::*;
use lootden_client::Client;
use lootden_shared::helper::{
    HELPER_AVATAR, HELPER_AVATAR_THINKING, HELPER_EFFORTS, HELPER_MAX_MESSAGE, HELPER_MAX_SEARCHES_LIMIT,
    HELPER_MODELS, HELPER_NAME, HELPER_SEARCH_PRICE, HelperSettings, HelperSettingsView, HelperStatus,
    HelperUsagePerson, HelperUsageReport, KID_HELPER_SITES, helper_answer_tokens, helper_model, helper_suggestions,
};
use serde_json::{Value, json};

use crate::layout::use_me;
use crate::pages::settings::Say;
use crate::settings_ui::{Card, Field, Pill, Toggle};

// ---- The game on screen ----------------------------------------------------------------------

/// The game on screen, for Bandit: game pages say which one they show, and stop saying when they close.
#[derive(Debug, Clone, PartialEq)]
pub struct HelperGame {
    /// What the chat request sends: `{gameId}` or `{store: {addon, id, title}}`.
    pub game_ref: Value,
    pub title: String,
    /// Tells chats apart: one conversation per game.
    pub key: String,
}

impl HelperGame {
    pub fn library(id: &str, title: &str) -> Self {
        Self {
            game_ref: json!({ "gameId": id }),
            title: title.to_string(),
            key: format!("game:{id}"),
        }
    }

    pub fn store(addon: &str, id: &str, title: &str) -> Self {
        Self {
            game_ref: json!({ "store": { "addon": addon, "id": id, "title": title } }),
            title: title.to_string(),
            key: format!("store:{addon}:{id}"),
        }
    }
}

static CURRENT: GlobalSignal<Option<HelperGame>> = Signal::global(|| None);
/// Bumped when the person's status may have changed (their switch, a question asked, settings saved).
static CHANGED: GlobalSignal<u32> = Signal::global(|| 0);
/// One chat per game, kept while the app is open.
static CHATS: GlobalSignal<HashMap<String, Vec<Line>>> = Signal::global(HashMap::new);

fn status_changed() {
    *CHANGED.write() += 1;
}

/// On a game's page: tells Bandit which game it is (None while it's still loading).
pub fn use_helper_game(game: Option<HelperGame>) {
    // Plain memory, not a signal: it's read while the page is being taken down.
    let mine = use_hook(|| Rc::new(RefCell::new(None::<String>)));
    let set_mine = mine.clone();
    use_effect(use_reactive!(|game| {
        if let Some(g) = game {
            *set_mine.borrow_mut() = Some(g.key.clone());
            if CURRENT.peek().as_ref() != Some(&g) {
                *CURRENT.write() = Some(g);
            }
        }
    }));
    use_drop(move || {
        let key = mine.borrow().clone();
        if key.is_some() && CURRENT.peek().as_ref().map(|g| g.key.clone()) == key {
            *CURRENT.write() = None;
        }
    });
}

use crate::layout::avatar_url;

// ---- The corner button and the chat ----------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct Line {
    /// "user" or "assistant".
    role: &'static str,
    content: String,
    error: bool,
}

impl Line {
    fn new(role: &'static str, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            error: false,
        }
    }
}

fn greeting(name: &str, title: Option<&str>, kid: bool) -> Line {
    let text = match (title, kid) {
        (Some(t), true) => format!("Hi {name}! I'm {HELPER_NAME} 🦝 Need help with {t}? Ask me anything!"),
        (Some(t), false) => format!("Hey {name}, {HELPER_NAME} here. Stuck in {t}, or want some tips? Ask away."),
        (None, true) => format!("Hi {name}! I'm {HELPER_NAME} 🦝 your gaming buddy. What are we playing?"),
        (None, false) => format!("Hey {name}, {HELPER_NAME} here, your gaming helper. Which game can I help with?"),
    };
    Line::new("assistant", text)
}

/// Bandit: the corner button, hidden when the server has no AI set up, when a parent hasn't
/// switched him on for a kid, or when the person switched him off.
#[component]
pub fn Bandit() -> Element {
    let me = use_me();
    let client = use_context::<Client>();
    let mut status = use_signal(|| None::<HelperStatus>);
    let mut open = use_signal(|| false);
    let user_id = me.user.as_ref().map(|u| u.id);
    let changed = CHANGED();
    let load_client = client.clone();
    use_effect(use_reactive!(|user_id, changed| {
        let _ = changed;
        let client = load_client.clone();
        spawn(async move {
            if user_id.is_none() {
                status.set(None);
                return;
            }
            let st = client
                .get_json("/api/me/helper")
                .await
                .ok()
                .and_then(|v| serde_json::from_value::<HelperStatus>(v).ok());
            status.set(st);
        });
    }));
    let Some(user) = me.user.clone() else { return rsx! {} };
    let Some(st) = status.read().clone().filter(|s| s.available) else {
        return rsx! {};
    };
    let game = CURRENT();
    let label = match &game {
        Some(g) => format!("Help with {}", g.title),
        None => format!("Ask {HELPER_NAME}"),
    };
    let avatar = client.url(&avatar_url(HELPER_AVATAR));
    rsx! {
        if open() {
            BanditChat { name: user.display_name.clone(), status: st, on_close: move |_| open.set(false) }
        } else {
            button {
                class: "bandit-fab",
                aria_label: "Ask {HELPER_NAME}, your gaming helper",
                title: "Ask {HELPER_NAME}",
                onclick: move |_| open.set(true),
                span { class: "bandit-box",
                    img { src: "{avatar}", alt: "", width: 44, height: 44 }
                }
                span { class: "bandit-fab-label", "{label}" }
            }
        }
    }
}

const BIG_KEY: &str = "lootden.bandit.big";

#[component]
fn BanditChat(name: String, status: HelperStatus, on_close: EventHandler<()>) -> Element {
    let client = use_context::<Client>();
    let game = CURRENT();
    let key = game.as_ref().map_or_else(|| "general".to_string(), |g| g.key.clone());
    let title = game.as_ref().map(|g| g.title.clone());
    let kid = status.kid;
    // Read when it's needed, so it greets for the game on screen then.
    let fresh_chat = {
        let name = name.clone();
        move || {
            let title = CURRENT.peek().as_ref().map(|g| g.title.clone());
            vec![greeting(&name, title.as_deref(), kid)]
        }
    };
    let mut lines = use_signal({
        let (key, fresh_chat) = (key.clone(), fresh_chat.clone());
        move || CHATS.peek().get(&key).cloned().unwrap_or_else(fresh_chat)
    });
    let mut shown = use_signal(|| key.clone());
    let mut text = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut big = use_signal(|| crate::prefs::get(BIG_KEY).as_deref() == Some("1"));
    let mut task = use_signal(|| None::<dioxus::core::Task>);
    let mut end = use_signal(|| None::<std::rc::Rc<MountedData>>);

    // A different game's page: its own chat, and the answer in progress stops.
    let switch_chat = fresh_chat.clone();
    use_effect(use_reactive!(|key| {
        if *shown.peek() != key {
            if let Some(t) = task.write().take() {
                t.cancel();
            }
            busy.set(false);
            shown.set(key.clone());
            lines.set(CHATS.peek().get(&key).cloned().unwrap_or_else(&switch_chat));
        }
    }));
    // Keep each game's chat, and show the newest words.
    use_effect(move || {
        let l = lines();
        CHATS.write().insert(shown.peek().clone(), l);
        if let Some(e) = end.peek().clone() {
            spawn(async move {
                let _ = e.scroll_to(ScrollBehavior::Instant).await;
            });
        }
    });

    let ask_client = client.clone();
    let send = use_callback(move |question: String| {
        let q = question.trim().to_string();
        if q.is_empty() || *busy.peek() {
            return;
        }
        let history: Vec<Value> = lines
            .peek()
            .iter()
            .filter(|l| !l.error)
            .map(|l| json!({ "role": l.role, "content": l.content }))
            .chain([json!({ "role": "user", "content": q })])
            .collect();
        lines.write().push(Line::new("user", q));
        lines.write().push(Line::new("assistant", ""));
        text.set(String::new());
        busy.set(true);
        let game_ref = CURRENT.peek().as_ref().map_or(Value::Null, |g| g.game_ref.clone());
        let client = ask_client.clone();
        let t = spawn(async move {
            let body = json!({ "messages": history, "game": game_ref });
            let r = client
                .ask_helper(&body, |piece| {
                    if let Some(last) = lines.write().last_mut() {
                        last.content.push_str(&piece);
                    }
                })
                .await;
            if let Err(e) = r
                && let Some(last) = lines.write().last_mut()
            {
                *last = Line {
                    role: "assistant",
                    content: e.message(),
                    error: true,
                };
            }
            busy.set(false);
            status_changed();
        });
        task.set(Some(t));
    });

    let thinking = busy();
    let all = lines();
    let fresh = all.len() <= 1;
    let left = status.remaining;
    let blocked = status.paused || left == Some(0);
    let avatar = client.url(&avatar_url(if thinking {
        HELPER_AVATAR_THINKING
    } else {
        HELPER_AVATAR
    }));
    let subtitle = if thinking {
        "Thinking…".to_string()
    } else {
        title
            .as_ref()
            .map_or_else(|| "Your gaming helper".to_string(), |t| format!("Helping with {t}"))
    };
    let placeholder = if status.paused {
        format!("{HELPER_NAME} is resting until next month")
    } else if left == Some(0) {
        "No questions left today".to_string()
    } else {
        format!("Ask {HELPER_NAME}…")
    };
    let count = all.len();
    rsx! {
        div {
            class: if big() { "bandit-panel big" } else { "bandit-panel" },
            role: "dialog",
            aria_modal: "false",
            aria_label: "{HELPER_NAME}, your gaming helper",
            onkeydown: move |e| {
                if e.key() == Key::Escape {
                    on_close.call(());
                }
            },
            header { class: "bandit-head",
                span { class: if thinking { "bandit-box thinking" } else { "bandit-box" },
                    img { src: "{avatar}", alt: "", width: 56, height: 56 }
                }
                div { class: "bandit-title",
                    strong { "{HELPER_NAME}" }
                    small { class: "muted", "{subtitle}" }
                }
                if let Some(n) = left {
                    span { class: "pill muted", title: "Questions left today", "{n} left" }
                }
                if !fresh {
                    button {
                        class: "ghost small",
                        disabled: thinking,
                        onclick: {
                            let fresh_chat = fresh_chat.clone();
                            move |_| lines.set(fresh_chat())
                        },
                        "New chat"
                    }
                }
                button {
                    class: "ghost small",
                    aria_pressed: big(),
                    title: if big() { "Make the chat smaller" } else { "Make the chat bigger" },
                    aria_label: if big() { "Make the chat smaller" } else { "Make the chat bigger" },
                    onclick: move |_| {
                        let b = !big();
                        big.set(b);
                        crate::prefs::set(BIG_KEY, if b { "1" } else { "0" });
                    },
                    if big() { "⤡" } else { "⤢" }
                }
                button { class: "ghost small bandit-close", aria_label: "Close {HELPER_NAME}", onclick: move |_| on_close.call(()), "✕" }
            }
            div { class: "bandit-log", aria_live: "polite",
                for (i , l) in all.into_iter().enumerate() {
                    div {
                        key: "{i}",
                        class: if l.error { "bandit-msg {l.role} error" } else { "bandit-msg {l.role}" },
                        if l.role == "assistant" && l.content.is_empty() && thinking && i + 1 == count {
                            span { class: "bandit-dots", aria_label: "Thinking",
                                i {}
                                i {}
                                i {}
                            }
                        } else {
                            BanditLine { line: l.clone(), streaming: thinking && i + 1 == count }
                        }
                    }
                }
                div { onmounted: move |e| end.set(Some(e.data())) }
            }
            if fresh {
                div { class: "bandit-suggestions", "data-nav-zone": "",
                    for s in helper_suggestions(title.as_deref(), kid) {
                        button {
                            key: "{s}",
                            class: "chip",
                            disabled: thinking,
                            onclick: {
                                let s = s.clone();
                                move |_| send.call(s.clone())
                            },
                            "{s}"
                        }
                    }
                }
            }
            form {
                class: "bandit-form",
                onsubmit: move |e| {
                    e.prevent_default();
                    // Copied out first: a `peek()` in the call's argument stays borrowed for the
                    // whole call, and `send` empties `text` (a panic, then a page reload).
                    let q = text.peek().clone();
                    send.call(q);
                },
                textarea {
                    rows: 2,
                    autofocus: true,
                    value: "{text}",
                    maxlength: HELPER_MAX_MESSAGE as i64,
                    placeholder: "{placeholder}",
                    aria_label: "Ask {HELPER_NAME}",
                    disabled: blocked,
                    oninput: move |e| text.set(e.value()),
                    onkeydown: move |e| {
                        if e.key() == Key::Enter && !e.modifiers().shift() {
                            e.prevent_default();
                            let q = text.peek().clone();
                    send.call(q);
                        }
                    },
                }
                button { class: "primary", disabled: thinking || text.read().trim().is_empty() || blocked, "Send" }
            }
            p { class: "bandit-note muted small",
                if kid {
                    "{HELPER_NAME} is an AI and can get things wrong. Ask a grown-up if you're not sure."
                } else {
                    "{HELPER_NAME} is an AI and can make mistakes."
                }
            }
        }
    }
}

/// Takes the `[[action {...}]]` line off the end of an answer. While it's still arriving, it's hidden.
fn split_action(text: &str) -> (String, Option<Value>) {
    const MARK: &str = "[[action";
    let Some(at) = text.rfind(MARK) else {
        // The start of the marker, still arriving.
        let cut = (1..MARK.len())
            .rev()
            .find(|n| text.ends_with(&MARK[..*n]))
            .map_or(text.len(), |n| text.len() - n);
        return (text[..cut].to_string(), None);
    };
    let rest = text[at + MARK.len()..].trim_start();
    let action = rest
        .starts_with('{')
        .then(|| rest.rfind("]]"))
        .flatten()
        .map(|close| rest[..close].trim_end())
        .filter(|j| j.ends_with('}'))
        .and_then(|j| serde_json::from_str::<Value>(j).ok())
        .filter(|a| matches!(a["type"].as_str(), Some("install" | "wake" | "shelf")));
    (text[..at].trim_end().to_string(), action)
}

#[component]
fn BanditLine(line: Line, streaming: bool) -> Element {
    if line.role != "assistant" || line.error {
        return rsx! { Answer { text: line.content } };
    }
    let (text, action) = split_action(&line.content);
    rsx! {
        Answer { text }
        if let Some(a) = action.filter(|_| !streaming) {
            ActionCard { action: a }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum ActionState {
    Ask,
    Busy,
    No,
    Done {
        text: String,
        link: Option<String>,
        error: bool,
    },
}

/// Something Bandit offers to do; it only happens when the person presses the button.
#[component]
fn ActionCard(action: Value) -> Element {
    let client = use_context::<Client>();
    let mut title = use_signal(|| None::<String>);
    let mut state = use_signal(|| ActionState::Ask);
    let kind = action["type"].as_str().unwrap_or_default().to_string();
    let game_id = action["gameId"].as_str().unwrap_or_default().to_string();
    use_hook({
        let client = client.clone();
        let (kind, game_id) = (kind.clone(), game_id.clone());
        move || {
            if kind == "install" {
                spawn(async move {
                    if let Ok(g) = client.game(&game_id).await {
                        title.set(Some(g.summary.title));
                    }
                });
            }
        }
    });
    let pc = action["pc"].as_str().unwrap_or_default();
    let what = match kind.as_str() {
        "install" => format!(
            "📥 Install {} on {pc}",
            title.read().clone().unwrap_or_else(|| "the game".into())
        ),
        "wake" => format!("⚡ Switch on {pc}"),
        _ => {
            let n = action["gameIds"].as_array().map_or(0, Vec::len);
            format!(
                "{} Make the {}shelf \"{}\"{}",
                action["emoji"].as_str().unwrap_or("📚"),
                if action["rules"].is_object() { "smart " } else { "" },
                action["name"].as_str().unwrap_or_default(),
                if n > 0 {
                    format!(" with {n} game{}", if n == 1 { "" } else { "s" })
                } else {
                    String::new()
                }
            )
        }
    };
    let go = move |_| {
        let client = client.clone();
        let action = action.clone();
        state.set(ActionState::Busy);
        spawn(async move {
            let r = client
                .send_json("POST", "/api/helper/action", Some(&json!({ "action": action })))
                .await;
            state.set(match r {
                Ok(v) => ActionState::Done {
                    text: v["text"].as_str().unwrap_or_default().to_string(),
                    link: v["link"].as_str().map(String::from),
                    error: false,
                },
                Err(e) => ActionState::Done {
                    text: e.message(),
                    link: None,
                    error: true,
                },
            });
        });
    };
    let st = state();
    rsx! {
        div { class: "bandit-action",
            strong { "{what}" }
            match st {
                ActionState::Ask | ActionState::Busy => rsx! {
                    div { class: "row",
                        button { class: "primary small", disabled: st == ActionState::Busy, onclick: go, "Yes, do it" }
                        button { class: "ghost small", disabled: st == ActionState::Busy, onclick: move |_| state.set(ActionState::No), "No thanks" }
                    }
                },
                ActionState::No => rsx! { p { class: "muted small", "Okay, nothing changed." } },
                ActionState::Done { text, link, error } => rsx! {
                    p { class: if error { "error small" } else { "notice small" },
                        "{text} "
                        if let Some(l) = link.filter(|_| !error) {
                            Link { to: crate::router::Route::from_path(&l), "Open" }
                        }
                    }
                },
            }
        }
    }
}

/// A piece of a line: plain text, **bold**, or a link.
#[derive(Debug, Clone, PartialEq)]
enum Inline {
    Text(String),
    Bold(String),
    Link { text: String, url: String },
}

fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.strip_prefix("www.").unwrap_or(host).to_string()
}

/// **Bold**, [links](https://…) and bare https:// addresses. Only http(s) links become links.
fn inline(s: &str) -> Vec<Inline> {
    let mut out = Vec::new();
    let mut plain = String::new();
    let mut i = 0;
    let url_end = |from: usize, stop: &[char]| {
        s[from..]
            .find(|c: char| c.is_whitespace() || stop.contains(&c))
            .map_or(s.len(), |n| from + n)
    };
    while i < s.len() {
        let rest = &s[i..];
        let mut found: Option<(Inline, usize)> = None;
        if let Some(body) = rest.strip_prefix("**")
            && let Some(end) = body.find("**").filter(|e| *e > 0)
        {
            found = Some((Inline::Bold(body[..end].to_string()), end + 4));
        } else if rest.starts_with('[')
            && let Some(close) = rest.find("](")
            && close > 1
            && !rest[1..close].contains(']')
        {
            let start = i + close + 2;
            if s[start..].starts_with("http://") || s[start..].starts_with("https://") {
                let end = url_end(start, &[')']);
                if s[end..].starts_with(')') {
                    found = Some((
                        Inline::Link {
                            text: rest[1..close].to_string(),
                            url: s[start..end].to_string(),
                        },
                        end + 1 - i,
                    ));
                }
            }
        } else if rest.starts_with("http://") || rest.starts_with("https://") {
            let end = url_end(i, &[')', ']']);
            let url = s[i..end].to_string();
            found = Some((
                Inline::Link {
                    text: host_of(&url),
                    url,
                },
                end - i,
            ));
        }
        match found {
            Some((piece, len)) => {
                if !plain.is_empty() {
                    out.push(Inline::Text(std::mem::take(&mut plain)));
                }
                out.push(piece);
                i += len;
            }
            None => {
                let ch = rest.chars().next().unwrap_or(' ');
                plain.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    if !plain.is_empty() {
        out.push(Inline::Text(plain));
    }
    out
}

/// Paragraphs and bullet lists.
#[derive(Debug, Clone, PartialEq)]
enum Block {
    Para(Vec<Inline>),
    List(Vec<Vec<Inline>>),
}

fn bullet(line: &str) -> Option<&str> {
    let t = line.trim_start();
    for mark in ["- ", "* ", "• "] {
        if let Some(r) = t.strip_prefix(mark) {
            return Some(r);
        }
    }
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        let r = &t[digits..];
        if let Some(r) = r.strip_prefix(". ").or_else(|| r.strip_prefix(") ")) {
            return Some(r);
        }
    }
    None
}

fn blocks(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut items: Vec<Vec<Inline>> = Vec::new();
    for raw in text.split('\n') {
        let line = raw.trim_end();
        if let Some(item) = bullet(line) {
            items.push(inline(item.trim_start()));
            continue;
        }
        if !items.is_empty() {
            out.push(Block::List(std::mem::take(&mut items)));
        }
        if !line.trim().is_empty() {
            out.push(Block::Para(inline(line.trim_start_matches('#').trim_start())));
        }
    }
    if !items.is_empty() {
        out.push(Block::List(items));
    }
    out
}

#[component]
fn Inlines(parts: Vec<Inline>) -> Element {
    rsx! {
        for p in parts {
            match p {
                Inline::Text(t) => rsx! { "{t}" },
                Inline::Bold(t) => rsx! { strong { "{t}" } },
                Inline::Link { text, url } => rsx! {
                    a { href: "{url}", target: "_blank", rel: "noreferrer noopener", "{text}" }
                },
            }
        }
    }
}

/// Bandit's words with a little formatting: paragraphs, bullet points, **bold** and links.
#[component]
fn Answer(text: String) -> Element {
    rsx! {
        for b in blocks(&text) {
            match b {
                Block::Para(parts) => rsx! { p { Inlines { parts } } },
                Block::List(items) => rsx! {
                    ul {
                        for parts in items {
                            li { Inlines { parts } }
                        }
                    }
                },
            }
        }
    }
}

// ---- Profile ---------------------------------------------------------------------------------

/// Profile: the person's own on/off switch for Bandit, and why he might not be there.
#[component]
pub fn BanditProfileCard() -> Element {
    let client = use_context::<Client>();
    let mut status = use_signal(|| None::<HelperStatus>);
    let mut error = use_signal(String::new);
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                if let Ok(v) = client.get_json("/api/me/helper").await {
                    status.set(serde_json::from_value(v).ok());
                }
            });
        }
    });
    let Some(st) = status.read().clone() else {
        return rsx! {};
    };
    let why = if !st.configured {
        Some(format!(
            "{HELPER_NAME} isn't set up on this server yet. An admin can add an AI key in Settings, {HELPER_NAME} (AI helper)."
        ))
    } else if !st.allowed {
        Some(if st.kid {
            format!("Ask a grown-up to switch {HELPER_NAME} on for you.")
        } else {
            format!("An admin has switched {HELPER_NAME} off for you.")
        })
    } else if st.paused {
        Some(format!("{HELPER_NAME} is resting until next month."))
    } else {
        None
    };
    let hint = why.or_else(|| st.remaining.map(|n| format!("{n} questions left today")));
    let avatar = client.url(&avatar_url(HELPER_AVATAR));
    let flip = move |on: bool| {
        let client = client.clone();
        spawn(async move {
            match client
                .send_json("PUT", "/api/me/helper", Some(&json!({ "enabled": on })))
                .await
            {
                Ok(v) => {
                    status.set(serde_json::from_value(v).ok());
                    error.set(String::new());
                    status_changed();
                }
                Err(e) => error.set(e.message()),
            }
        });
    };
    rsx! {
        section { class: "panel bandit-card",
            h2 { "{HELPER_NAME}, your gaming helper" }
            div { class: "inline",
                span { class: "bandit-box",
                    img { src: "{avatar}", alt: "", width: 64, height: 64 }
                }
                p { class: "muted", style: "margin: 0",
                    "An AI raccoon who helps with the game you're playing: tips, getting unstuck, and what to play next. Open him with the button in the corner."
                }
            }
            Toggle {
                checked: st.enabled,
                disabled: !st.configured || !st.allowed,
                onchange: flip,
                label: format!("Show {HELPER_NAME}"),
                hint,
            }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
        }
    }
}

// ---- Settings, Bandit (admin) ----------------------------------------------------------------

fn money(n: f64) -> String {
    if n > 0.0 && n < 0.01 {
        "<$0.01".into()
    } else {
        format!("${n:.2}")
    }
}

fn tokens(n: i64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1000 {
        format!("{}k", (n as f64 / 1000.0).round())
    } else {
        n.to_string()
    }
}

/// 16000 as "16,000", like toLocaleString.
fn thousands(n: i64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn effort_label(e: &str) -> &'static str {
    match e {
        "medium" => "Balanced",
        "high" => "Deep",
        _ => "Quick",
    }
}

fn month_name(month: &str) -> String {
    const NAMES: [&str; 12] = [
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
    let (y, m) = month.split_once('-').unwrap_or((month, ""));
    match m.parse::<usize>().ok().and_then(|m| NAMES.get(m.wrapping_sub(1))) {
        Some(name) => format!("{name} {y}"),
        None => month.to_string(),
    }
}

fn number(v: &str) -> f64 {
    v.trim().parse().unwrap_or(0.0)
}

/// Settings, Bandit: the AI provider, its model and costs, the household's limits and budget,
/// and who may use him.
#[component]
pub fn HelperSection(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut view = use_signal(|| None::<HelperSettingsView>);
    let mut draft = use_signal(|| None::<HelperSettings>);
    let mut usage = use_signal(|| None::<HelperUsageReport>);
    let mut busy = use_signal(|| false);
    let load_usage = use_callback({
        let client = client.clone();
        move |_: ()| {
            let client = client.clone();
            spawn(async move {
                match client.get_json("/api/helper/usage").await {
                    Ok(v) => usage.set(serde_json::from_value(v).ok()),
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                match client.get_json("/api/helper/settings").await {
                    Ok(v) => {
                        if let Ok(v) = serde_json::from_value::<HelperSettingsView>(v) {
                            draft.set(Some(v.settings.clone()));
                            view.set(Some(v));
                        }
                    }
                    Err(e) => say.call((e.message(), true)),
                }
            });
            load_usage.call(());
        }
    });
    let (Some(v), Some(d)) = (view.read().clone(), draft.read().clone()) else {
        return rsx! { p { class: "muted", "Loading…" } };
    };
    let mut set = move |f: &dyn Fn(&mut HelperSettings)| {
        if let Some(d) = draft.write().as_mut() {
            f(d);
        }
    };
    let save = {
        let client = client.clone();
        move |_| {
            let client = client.clone();
            let Some(d) = draft.peek().clone() else { return };
            spawn(async move {
                busy.set(true);
                let body = serde_json::to_value(&d).unwrap_or(Value::Null);
                match client.send_json("PUT", "/api/helper/settings", Some(&body)).await {
                    Ok(v) => {
                        if let Ok(v) = serde_json::from_value::<HelperSettingsView>(v) {
                            draft.set(Some(v.settings.clone()));
                            view.set(Some(v));
                        }
                        say.call(("Saved".into(), false));
                        load_usage.call(());
                        status_changed();
                    }
                    Err(e) => say.call((e.message(), true)),
                }
                busy.set(false);
            });
        }
    };
    let model = helper_model(&d.model).unwrap_or(&HELPER_MODELS[0]);
    // A typical question: about 3,000 tokens in (instructions and the chat so far) and a few hundred out.
    let out = match d.effort.as_str() {
        "high" => 1500.0,
        "medium" => 800.0,
        _ => 400.0,
    };
    let per_question = (model.price.input * 3000.0 + model.price.output * out) / 1_000_000.0;
    // A question that searches: one search and the results it reads (about 10,000 tokens).
    let per_search = HELPER_SEARCH_PRICE + model.price.input * 10_000.0 / 1_000_000.0;
    let status = if v.paused {
        rsx! { Pill { tone: "bad", "Paused: budget used up" } }
    } else if v.ready {
        rsx! { Pill { tone: "good", "On" } }
    } else {
        let t = if !v.settings.api_key.is_empty() || v.key_from_environment {
            "Off"
        } else {
            "Needs a key"
        };
        rsx! { Pill { tone: "muted", "{t}" } }
    };
    let key_hint = format!(
        "{}Get a key at console.anthropic.com, and set a spend limit on it there too, as a backstop.",
        if v.key_from_environment {
            "Set by ANTHROPIC_API_KEY on the server; a key here wins. "
        } else {
            "Kept encrypted on the server and never sent back. "
        }
    );
    let budget_hint = format!(
        "{HELPER_NAME} pauses for everyone once this month's estimated cost reaches it, and comes back on the 1st. 0 for no budget. A typical question costs about {} with these settings{}.",
        money(per_question),
        if d.web_search {
            format!(", or about {} when it searches", money(per_question + per_search))
        } else {
            String::new()
        }
    );
    let length_tokens = thousands(helper_answer_tokens(&d.answer_length).unwrap_or(6000));
    let avatar = client.url(&avatar_url(HELPER_AVATAR));
    rsx! {
        Card {
            title: format!("{HELPER_NAME}, the AI gaming helper"),
            description: "A raccoon in the corner of every page who helps with the game you're on. Each person can switch him off in their Profile; kid profiles only get him when you switch him on below.".to_string(),
            status,
            actions: rsx! {
                button { class: "primary", disabled: busy(), onclick: save, "Save" }
            },
            div { class: "inline",
                span { class: "bandit-box",
                    img { src: "{avatar}", alt: "", width: 56, height: 56 }
                }
                div { class: "toggle-list", style: "flex: 1",
                    Toggle {
                        checked: d.enabled,
                        onchange: move |x| set(&|d| d.enabled = x),
                        label: format!("{HELPER_NAME} is on"),
                        hint: "Off hides him for everyone, without losing these settings.".to_string(),
                    }
                }
            }
            div { class: "field-grid",
                Field { label: "Anthropic API key", hint: key_hint,
                    input {
                        r#type: "password",
                        autocomplete: "off",
                        value: "{d.api_key}",
                        placeholder: if v.key_from_environment { "From the environment" } else { "sk-ant-…" },
                        oninput: move |e| {
                            let k = e.value();
                            set(&|d| d.api_key = k.clone());
                        },
                    }
                }
                Field {
                    label: "Model",
                    hint: format!("{}. ${} per million tokens in, ${} out.", model.note, model.price.input, model.price.output),
                    select {
                        value: "{d.model}",
                        onchange: move |e| {
                            let m = e.value();
                            set(&|d| d.model = m.clone());
                        },
                        for m in HELPER_MODELS.iter() {
                            option { key: "{m.id}", value: "{m.id}", selected: d.model == m.id, "{m.name}: {m.note}" }
                        }
                    }
                }
                Field { label: "Thinking", hint: "How hard the model thinks before answering. Deeper is smarter on tricky questions, slower and costs more.".to_string(),
                    div { class: "segmented", role: "radiogroup", aria_label: "Thinking",
                        for e in HELPER_EFFORTS {
                            button {
                                key: "{e}",
                                r#type: "button",
                                role: "radio",
                                aria_checked: d.effort == e,
                                class: if d.effort == e { "active" } else { "" },
                                onclick: move |_| set(&|d| d.effort = e.to_string()),
                                "{effort_label(e)}"
                            }
                        }
                    }
                }
                Field {
                    label: "Longest answer",
                    hint: format!("At most {length_tokens} tokens per answer, thinking included. Caps what one answer can cost."),
                    div { class: "segmented", role: "radiogroup", aria_label: "Longest answer",
                        for (l , name) in [("short", "Short"), ("medium", "Medium"), ("long", "Long")] {
                            button {
                                key: "{l}",
                                r#type: "button",
                                role: "radio",
                                aria_checked: d.answer_length == l,
                                class: if d.answer_length == l { "active" } else { "" },
                                onclick: move |_| set(&|d| d.answer_length = l.to_string()),
                                "{name}"
                            }
                        }
                    }
                }
                Field { label: "Questions a day, grown-ups", hint: "Per person. 0 for no limit.".to_string(),
                    input {
                        r#type: "number",
                        min: 0,
                        max: 10000,
                        value: "{d.daily_limit}",
                        oninput: move |e| {
                            let n = number(&e.value()) as i64;
                            set(&|d| d.daily_limit = n);
                        },
                    }
                }
                Field { label: "Questions a day, kids", hint: "Per kid profile. 0 for no limit.".to_string(),
                    input {
                        r#type: "number",
                        min: 0,
                        max: 10000,
                        value: "{d.kid_daily_limit}",
                        oninput: move |e| {
                            let n = number(&e.value()) as i64;
                            set(&|d| d.kid_daily_limit = n);
                        },
                    }
                }
                Field { label: "Monthly budget (US dollars)", hint: budget_hint,
                    input {
                        r#type: "number",
                        min: 0,
                        step: 0.5,
                        value: "{d.monthly_budget}",
                        oninput: move |e| {
                            let n = number(&e.value());
                            set(&|d| d.monthly_budget = n);
                        },
                    }
                }
                Field {
                    label: "Web searches per question",
                    hint: format!(
                        "Up to this many searches for one question; each costs about {}, plus the reading. Pages come from search results, pasted links and the game's store page.",
                        money(HELPER_SEARCH_PRICE)
                    ),
                    input {
                        r#type: "number",
                        min: 1,
                        max: HELPER_MAX_SEARCHES_LIMIT,
                        value: "{d.max_searches}",
                        disabled: !d.web_search,
                        oninput: move |e| {
                            let n = number(&e.value()) as i64;
                            set(&|d| d.max_searches = n);
                        },
                    }
                }
            }
            div { class: "toggle-list",
                Toggle {
                    checked: d.web_search,
                    onchange: move |x| set(&|d| d.web_search = x),
                    label: "Search the web and read links",
                    hint: format!(
                        "So {HELPER_NAME} knows about new games, DLC and patches, and can open links people paste, instead of only what the AI learned in training. He shows his sources."
                    ),
                }
                Toggle {
                    checked: d.kids_web_search,
                    disabled: !d.web_search,
                    onchange: move |x| set(&|d| d.kids_web_search = x),
                    label: "Let kids' questions search too",
                    hint: format!(
                        "Only on game sites made safe for kids: {} and a few more. Kids don't see links.",
                        KID_HELPER_SITES[..6].join(", ")
                    ),
                }
            }
        }
        if let Some(u) = usage.read().clone() {
            HelperUsage { usage: u, say, reload: load_usage }
        }
    }
}

#[component]
fn HelperUsage(usage: HelperUsageReport, say: Say, reload: Callback<()>) -> Element {
    let share = if usage.budget > 0.0 {
        (usage.spent / usage.budget).min(1.0)
    } else {
        0.0
    };
    let day_max = usage.days.iter().map(|d| d.cost).fold(0.0001_f64, f64::max);
    let plural = |n: i64, one: &str, many: &str| if n == 1 { one.to_string() } else { many.to_string() };
    let summary = format!(
        " · {} {} · {} {}",
        usage.messages,
        plural(usage.messages, "question", "questions"),
        usage.searches,
        plural(usage.searches, "web search", "web searches")
    );
    rsx! {
        Card {
            title: format!("Usage and cost, {}", month_name(&usage.month)),
            description: "Estimated from the tokens the API reports and Anthropic's list prices. Your Anthropic bill is the final word.".to_string(),
            p { style: "margin: 0",
                strong { style: "font-size: 1.4rem", "{money(usage.spent)}" }
                if usage.budget > 0.0 {
                    span { class: "muted", " of {money(usage.budget)} budget" }
                } else {
                    span { class: "muted", " (no monthly budget)" }
                }
                "{summary}"
            }
            if usage.budget > 0.0 {
                div {
                    class: if usage.paused { "helper-budget over" } else { "helper-budget" },
                    role: "progressbar",
                    aria_valuemin: 0,
                    aria_valuemax: 100,
                    aria_valuenow: (share * 100.0).round(),
                    aria_label: "Budget used",
                    span { style: "width: {share * 100.0}%" }
                }
            }
            if !usage.days.is_empty() {
                div { class: "helper-days", aria_label: "Cost per day this month",
                    for d in usage.days.iter() {
                        span {
                            key: "{d.day}",
                            style: "height: {(d.cost / day_max * 100.0).max(4.0)}%",
                            title: "{d.day}: {d.messages} questions, {money(d.cost)}",
                        }
                    }
                }
            }
            div { style: "overflow-x: auto",
                table { class: "helper-people",
                    thead {
                        tr {
                            th { "Person" }
                            th { "Allowed" }
                            th { "Questions a day" }
                            th { "Today" }
                            th { "This month" }
                            th { "Tokens in / out" }
                            th { "Searches" }
                            th { "Cost" }
                        }
                    }
                    tbody {
                        for p in usage.people.iter() {
                            PersonRow { key: "{p.user_id}", person: p.clone(), say, reload }
                        }
                    }
                }
            }
            p { class: "muted small", "Blank questions a day uses the grown-up or kid default above; 0 means no limit for that person." }
        }
    }
}

#[component]
fn PersonRow(person: HelperUsagePerson, say: Say, reload: Callback<()>) -> Element {
    let client = use_context::<Client>();
    let p = person;
    let mut limit = use_signal({
        let l = p.daily_limit;
        move || l.map(|n| n.to_string()).unwrap_or_default()
    });
    let save = use_callback({
        let client = client.clone();
        let id = p.user_id;
        move |body: Value| {
            let client = client.clone();
            spawn(async move {
                match client
                    .send_json("PUT", &format!("/api/users/{id}/helper"), Some(&body))
                    .await
                {
                    Ok(_) => {
                        say.call(("Saved".into(), false));
                        reload.call(());
                        status_changed();
                    }
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    let avatar = client.url(&avatar_url(&p.avatar));
    let default_title = if p.is_default {
        if p.kid {
            "Kids start switched off"
        } else {
            "Grown-ups start switched on"
        }
    } else {
        ""
    };
    let placeholder = if p.effective_limit > 0 {
        p.effective_limit.to_string()
    } else {
        "No limit".to_string()
    };
    rsx! {
        tr {
            td {
                span { class: "inline",
                    img { src: "{avatar}", alt: "", width: 28, height: 28, class: "avatar" }
                    "{p.name}"
                    if p.kid {
                        Pill { tone: "muted", "Kid" }
                    }
                }
            }
            td {
                label { class: "switch", title: "{default_title}",
                    input {
                        r#type: "checkbox",
                        role: "switch",
                        aria_label: "{p.name} can use {HELPER_NAME}",
                        checked: p.allowed,
                        onchange: move |e| save.call(json!({ "allowed": e.checked() })),
                    }
                    span { aria_hidden: "true" }
                }
            }
            td {
                form {
                    class: "inline",
                    onsubmit: move |e| {
                        e.prevent_default();
                        let v = limit.peek().trim().to_string();
                        let n = if v.is_empty() { Value::Null } else { json!(number(&v)) };
                        save.call(json!({ "dailyLimit": n }));
                    },
                    input {
                        r#type: "number",
                        min: 0,
                        max: 10000,
                        aria_label: "{p.name}'s questions a day",
                        placeholder: "{placeholder}",
                        title: "Blank uses the default",
                        value: "{limit}",
                        oninput: move |e| limit.set(e.value()),
                    }
                    button { class: "ghost small", "Set" }
                }
            }
            td {
                "{p.today}"
                if p.effective_limit > 0 {
                    span { class: "muted", " / {p.effective_limit}" }
                }
            }
            td { "{p.messages}" }
            td { class: "muted", "{tokens(p.input_tokens)} / {tokens(p.output_tokens)}" }
            td { "{p.searches}" }
            td { "{money(p.cost)}" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_action_line_off_and_hides_it_while_it_arrives() {
        let (t, a) = split_action("Sure! Want me to?\n[[action {\"type\":\"wake\",\"pc\":\"DEN\"}]]");
        assert_eq!(t, "Sure! Want me to?");
        assert_eq!(a.unwrap()["pc"], "DEN");
        assert_eq!(split_action("Sure!\n[[act").0, "Sure!\n");
        assert_eq!(split_action("Sure!\n[[action {\"type\":\"wa").1, None);
        assert_eq!(split_action("[[action {\"type\":\"launch\"}]]").1, None);
        assert_eq!(split_action("no marker").0, "no marker");
    }

    #[test]
    fn formats_answers_like_bandit_tsx() {
        let b = blocks(
            "## Tips\n- **Jump** early\n- See [the wiki](https://example.com/x)\nMore at https://www.ign.com/a.",
        );
        assert_eq!(b[0], Block::Para(vec![Inline::Text("Tips".into())]));
        let Block::List(items) = &b[1] else { panic!("a list") };
        assert_eq!(items[0][0], Inline::Bold("Jump".into()));
        assert_eq!(
            items[1][1],
            Inline::Link {
                text: "the wiki".into(),
                url: "https://example.com/x".into()
            }
        );
        let Block::Para(last) = &b[2] else {
            panic!("a paragraph")
        };
        assert_eq!(
            last[1],
            Inline::Link {
                text: "ign.com".into(),
                url: "https://www.ign.com/a.".into()
            }
        );
        // Only http(s) links become links.
        assert_eq!(
            inline("[x](javascript:alert(1))"),
            vec![Inline::Text("[x](javascript:alert(1))".into())]
        );
    }

    #[test]
    fn money_and_months_read_like_the_ts_app() {
        assert_eq!(money(0.004), "<$0.01");
        assert_eq!(money(1.5), "$1.50");
        assert_eq!(tokens(1500), "2k");
        assert_eq!(tokens(2_500_000), "2.5M");
        assert_eq!(month_name("2026-12"), "December 2026");
    }
}
