//! Share to chat and Looking for a group (components/ChatButtons.tsx): post a game to the
//! family's Dendrop chat. Shown only once an admin has linked Dendrop under Settings, Chat.

use std::sync::atomic::{AtomicU8, Ordering};

use dioxus::prelude::*;
use lootden_client::Client;
use serde_json::json;

/// What the server said about the chat link: 0 not asked yet, 1 not ready, 2 ready.
static READY: AtomicU8 = AtomicU8::new(0);

/// Whether Dendrop is linked; asked once per page load, like the TS `useChatReady`.
pub fn use_chat_ready() -> bool {
    let client = use_context::<Client>();
    let mut ready = use_signal(|| READY.load(Ordering::Relaxed) == 2);
    use_hook(move || {
        if READY.load(Ordering::Relaxed) != 0 {
            return;
        }
        spawn(async move {
            let ok = client
                .get_json("/api/chat/status")
                .await
                .is_ok_and(|s| s["ready"] == true);
            READY.store(if ok { 2 } else { 1 }, Ordering::Relaxed);
            ready.set(ok);
        });
    });
    ready()
}

/// "💬 Share to chat" and, with `lfg`, "🙋 Who wants to play?" for a library game.
#[component]
pub fn ChatButtons(game_id: String, #[props(default = true)] lfg: bool, #[props(default)] compact: bool) -> Element {
    let ready = use_chat_ready();
    let client = use_context::<Client>();
    let mut msg = use_signal(|| None::<(String, bool)>);
    let mut busy = use_signal(|| false);
    let run = use_callback(move |what: &'static str| {
        let client = client.clone();
        let body = json!({ "gameId": game_id });
        spawn(async move {
            busy.set(true);
            let res = client
                .send_json("POST", &format!("/api/chat/{what}"), Some(&body))
                .await;
            msg.set(Some(match res {
                Ok(_) if what == "share" => ("Shared to chat.".into(), false),
                Ok(_) => ("Posted! Everyone who's in can click I'm in.".into(), false),
                Err(e) => (e.message(), true),
            }));
            busy.set(false);
        });
    });
    if !ready {
        return rsx! {};
    }
    let class = if compact { "button small" } else { "button" };
    let b = *busy.read();
    rsx! {
        button { class, disabled: b, title: "Post this game to the family chat", onclick: move |_| run.call("share"),
            "💬 Share to chat"
        }
        if lfg {
            button { class, disabled: b, title: "Ask the family chat who wants to play", onclick: move |_| run.call("lfg"),
                "🙋 Who wants to play?"
            }
        }
        if let Some((text, err)) = msg.read().clone() {
            span { class: if err { "error small" } else { "muted small" }, role: "status", "{text}" }
        }
    }
}
