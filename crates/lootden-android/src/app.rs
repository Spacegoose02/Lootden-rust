//! The app: the connect screen until a server answers, then the shared LootDen UI
//! (`lootden-ui`) against it, as the desktop app draws it.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use dioxus::prelude::*;
use lootden_ui::{LootDen, Nav};

use crate::android;
use crate::settings::{Settings, file_in, normalize_address};

/// The settings file, found once at start.
static FILE: OnceLock<PathBuf> = OnceLock::new();
/// The settings as last read or written; every change is written straight away.
static SETTINGS: Mutex<Option<Settings>> = Mutex::new(None);

pub(crate) fn with_settings<R>(f: impl FnOnce(&mut Settings) -> R) -> R {
    let mut guard = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
    let s = guard.get_or_insert_with(|| FILE.get().map(|f| Settings::load(f)).unwrap_or_default());
    f(s)
}

pub(crate) fn save_settings() {
    let Some(file) = FILE.get() else { return };
    with_settings(|s| {
        if let Err(e) = s.save(file) {
            android::toast(&format!("Couldn't save LootDen's settings: {e}"));
        }
    });
}

fn load_pref(key: &str) -> Option<String> {
    with_settings(|s| s.prefs.get(key).cloned())
}

fn save_pref(key: &str, value: &str) {
    with_settings(|s| s.prefs.insert(key.to_string(), value.to_string()));
    save_settings();
}

fn save_token(token: Option<&str>) {
    crate::worker::set_token(token);
    with_settings(|s| {
        let server = s.server.clone();
        match token {
            Some(t) => s.tokens.insert(server, t.to_string()),
            None => s.tokens.remove(&server),
        }
    });
    save_settings();
}

/// The server, signed in as the app is now.
pub(crate) fn client() -> lootden_client::Client {
    let (server, token) = with_settings(|s| (s.server.clone(), s.token().map(String::from)));
    let c = lootden_client::Client::new(server);
    match token {
        Some(t) => c.with_token(t),
        None => c,
    }
}

/// Hands the UI what it takes once, before it draws: the server, the saved sign-in and the
/// store for device choices.
fn configure_ui(server: &str) {
    lootden_ui::set_server(server.to_string());
    let token = with_settings(|s| s.token().map(String::from));
    crate::worker::set_token(token.as_deref());
    if let Some(token) = token {
        lootden_ui::set_token(token);
    }
    lootden_ui::set_token_saver(save_token);
    lootden_ui::set_pref_store(lootden_ui::PrefStore {
        get: load_pref,
        set: save_pref,
    });
    // The UI's own navigation model (route + selected card, driven by keys), as on the
    // desktop: the browser-only paths (web-sys) aren't there outside wasm.
    lootden_ui::set_native_renderer();
    lootden_ui::local::set_device_settings(crate::device_settings::DeviceSettings);
    lootden_ui::local::set_handheld_page(crate::handheld::DeviceApps);
}

pub fn run() {
    match android::files_dir() {
        Ok(dir) => {
            let _ = FILE.set(file_in(&dir));
        }
        Err(e) => eprintln!("LootDen: no files folder ({e}); settings won't be kept"),
    }
    let server = with_settings(|s| s.server.clone());
    if !server.is_empty() {
        configure_ui(&server);
    }
    let files = FILE.get().and_then(|f| f.parent()).map(Path::to_path_buf);
    // reqwest needs a Tokio runtime around the futures Dioxus polls.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let _guard = rt.enter();
    // Installs and playing on this handheld, for the UI (lootden_ui::local).
    if !server.is_empty()
        && let Some(files) = files
    {
        crate::worker::start(rt.handle(), server.clone(), files);
    }
    // The runtime must outlive the UI, which never returns on Android.
    std::mem::forget(rt);
    dioxus::LaunchBuilder::mobile().launch(App);
}

#[component]
fn App() -> Element {
    let mut server = use_signal(|| with_settings(|s| s.server.clone()));
    if server.read().is_empty() {
        return rsx! {
            Connect {
                on_connected: move |base: String| {
                    with_settings(|s| s.server = base.clone());
                    save_settings();
                    configure_ui(&base);
                    if let Some(files) = FILE.get().and_then(|f| f.parent()) {
                        crate::worker::start(&tokio::runtime::Handle::current(), base.clone(), files.to_path_buf());
                    }
                    server.set(base);
                },
            }
        };
    }
    rsx! {
        LootDen {
            WindowWidth {}
        }
    }
}

/// The first screen: where's the server? Checked against `/api/health` as the TS app's
/// connect page does, so a typo or another web page doesn't get kept.
#[component]
fn Connect(on_connected: EventHandler<String>) -> Element {
    let mut address = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let mut submit = move || {
        if *busy.read() {
            return;
        }
        let base = match normalize_address(&address.read()) {
            Ok(b) => b,
            Err(e) => {
                error.set(Some(e.to_string()));
                return;
            }
        };
        busy.set(true);
        error.set(None);
        spawn(async move {
            let client = lootden_client::Client::new(base.clone());
            let result = tokio::time::timeout(std::time::Duration::from_secs(8), client.health()).await;
            busy.set(false);
            match result {
                Ok(Ok(h)) if !h.version.is_empty() => on_connected.call(base),
                Ok(Ok(_)) | Ok(Err(lootden_client::Error::Api { .. })) => {
                    error.set(Some("That address answers, but it isn't a LootDen server".into()))
                }
                Ok(Err(lootden_client::Error::Http(e))) if e.is_decode() => {
                    error.set(Some("That address answers, but it isn't a LootDen server".into()))
                }
                Ok(Err(e)) => error.set(Some(format!("Couldn't reach that address: {e}"))),
                Err(_) => error.set(Some("Couldn't reach that address: it didn't answer".into())),
            }
        });
    };
    rsx! {
        document::Style { {lootden_ui::STYLES} }
        div { class: "ld-root",
            div { class: "login",
                form {
                    class: "panel login-panel",
                    onsubmit: move |e| {
                        e.prevent_default();
                        submit();
                    },
                    lootden_ui::BrandLogo { size: 88 }
                    h1 { "Connect to LootDen" }
                    p { class: "muted",
                        "Enter your LootDen server's address, as you'd type it in a browser on this network."
                    }
                    input {
                        r#type: "url",
                        placeholder: "http://192.168.1.20:8080",
                        autofocus: true,
                        autocapitalize: "off",
                        spellcheck: "false",
                        value: "{address}",
                        oninput: move |e| address.set(e.value()),
                    }
                    if let Some(err) = error() {
                        p { class: "error", "{err}" }
                    }
                    button { class: "primary", r#type: "submit", disabled: busy(),
                        if busy() { "Checking…" } else { "Connect" }
                    }
                    p { class: "muted small", "LootDen for Android {android::version_name()}" }
                }
            }
        }
    }
}

/// Tells [`Nav`] how wide the WebView is, so Up and Down move by the grid's real column count.
#[component]
fn WindowWidth() -> Element {
    let nav = use_context::<Nav>();
    use_hook(move || {
        spawn(async move {
            let mut ev = document::eval(
                "dioxus.send(window.innerWidth);\
                 window.addEventListener('resize', () => dioxus.send(window.innerWidth));\
                 await new Promise(() => {});",
            );
            while let Ok(width) = ev.recv::<f64>().await {
                nav.set_window_width(width);
            }
        });
    });
    rsx! {}
}
