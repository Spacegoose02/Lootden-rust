//! `lootden://` links the app was opened with or handed by a second copy: install a game from
//! the web app's "Install on this PC", start a game for Sunshine (streaming), or open its page.

use std::sync::{Mutex, OnceLock};

use dioxus::prelude::*;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt;
use lootden_ui::Nav;
use lootden_ui::local::{LocalCommand, use_local};

use crate::setup::{Link, names, parse_link};

type Channel = (UnboundedSender<String>, Mutex<Option<UnboundedReceiver<String>>>);

fn channel() -> &'static Channel {
    static C: OnceLock<Channel> = OnceLock::new();
    C.get_or_init(|| {
        let (tx, rx) = unbounded();
        (tx, Mutex::new(Some(rx)))
    })
}

/// Queues a link (or "show") for the app; links that come before the window wait.
pub fn send(message: String) {
    let _ = channel().0.unbounded_send(message);
}

/// Acts on links as they come.
#[component]
pub fn Links() -> Element {
    let nav = use_context::<Nav>();
    let local = use_local();
    use_hook(move || {
        let Some(mut rx) = channel().1.lock().ok().and_then(|mut r| r.take()) else {
            return;
        };
        spawn(async move {
            let schemes = names().schemes;
            while let Some(msg) = rx.next().await {
                let Some(link) = parse_link(&msg, &schemes) else {
                    continue;
                };
                // A finished single sign-on: no page needed (the app isn't signed in yet).
                if let Link::Auth(code) = &link {
                    if let Err(e) = crate::sso::finish(code).await {
                        eprintln!("Sign-in failed: {e}");
                    }
                    continue;
                }
                // A link the app was started with waits for sign-in and the first page.
                while !nav.ready() {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                }
                match link {
                    Link::Install(id) => {
                        nav.open(&format!("/games/{id}"));
                        if let Some(l) = local {
                            l.send(LocalCommand::Install {
                                game_id: id,
                                title: String::new(),
                            });
                        }
                    }
                    Link::Play(id) => {
                        if let Some(l) = local {
                            l.send(LocalCommand::Play(id));
                        }
                    }
                    Link::Game(id) => nav.open(&format!("/games/{id}")),
                    Link::Auth(_) => {}
                }
            }
        });
    });
    rsx! {}
}
