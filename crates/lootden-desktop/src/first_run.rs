//! The first start of a fresh install that wasn't given a server: ask for the LootDen server's
//! address, check it answers, remember it, and start the app again with it (the TS desktop
//! app's setup page).

use dioxus::prelude::*;

/// The same look as the sign-in page, in the default theme, without the whole stylesheet.
const CSS: &str = r#"
html, body { margin: 0; background: #0d0820; }
#main { padding: 0; margin: 0; max-width: none; }
.first-run { min-height: 100vh; display: flex; align-items: center; justify-content: center;
  background: #0d0820; color: #ece6ff; font: 15px/1.5 "Segoe UI", system-ui, sans-serif; }
.first-run form, .first-run .panel { width: 420px; padding: 2rem; border-radius: 18px;
  background: rgba(36, 22, 74, 0.72); border: 1px solid rgba(160, 120, 255, 0.22);
  display: flex; flex-direction: column; gap: 0.8rem; }
.first-run h1 { margin: 0; font-size: 1.6rem; }
.first-run p { margin: 0; color: #b3a6d9; }
.first-run input { font: inherit; color: #ece6ff; background: #160d33; padding: 0.6em 0.8em;
  border-radius: 10px; border: 1px solid rgba(160, 120, 255, 0.35); }
.first-run button { font: inherit; font-weight: 700; padding: 0.6em 1.2em; border-radius: 999px;
  border: 0; color: #0d0820; background: #ff4fd8; }
.first-run .error { color: #ff7a90; }
"#;

/// "lootden.home:8080" becomes "http://lootden.home:8080"; a trailing slash goes.
pub fn normalize(input: &str) -> Option<String> {
    let s = input.trim().trim_end_matches('/');
    if s.is_empty() || s.contains(char::is_whitespace) {
        return None;
    }
    Some(if s.starts_with("http://") || s.starts_with("https://") {
        s.to_string()
    } else {
        format!("http://{s}")
    })
}

#[component]
pub fn FirstRun() -> Element {
    let mut address = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let connect = move |_| {
        let Some(url) = normalize(&address.read()) else {
            error.set(Some("Type the server's address, like lootden.home:8080".into()));
            return;
        };
        busy.set(true);
        error.set(None);
        spawn(async move {
            let ok = reqwest::Client::new()
                .get(format!("{url}/api/health"))
                .timeout(std::time::Duration::from_secs(8))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success());
            if !ok {
                busy.set(false);
                error.set(Some(format!("No LootDen server answered at {url}")));
                return;
            }
            let mut v = crate::settings_json();
            v["server"] = url.clone().into();
            crate::write_settings(&v);
            // Start again with the server, so everything else starts as usual.
            if let Ok(me) = std::env::current_exe() {
                let _ = std::process::Command::new(me).arg(&url).spawn();
            }
            std::process::exit(0);
        });
    };
    rsx! {
        style { {CSS} }
        div { class: "first-run",
            div { class: "panel",
                h1 { "Welcome to LootDen" }
                p { "Which LootDen server should this PC use? It's the address you open LootDen at in a browser." }
                input {
                    value: "{address}",
                    placeholder: "lootden.home:8080",
                    autofocus: true,
                    oninput: move |e| address.set(e.value()),
                }
                if let Some(e) = error() { p { class: "error", "{e}" } }
                button { disabled: busy(), onclick: connect, if busy() { "Checking…" } else { "Connect" } }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_get_a_scheme() {
        assert_eq!(
            normalize(" lootden.home:8080/ ").as_deref(),
            Some("http://lootden.home:8080")
        );
        assert_eq!(
            normalize("https://games.example").as_deref(),
            Some("https://games.example")
        );
        assert_eq!(normalize(""), None);
        assert_eq!(normalize("two words"), None);
    }
}
