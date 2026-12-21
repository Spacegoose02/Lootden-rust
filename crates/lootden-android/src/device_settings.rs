//! Settings, This PC on the handheld: where games go, which emulator plays each system, BIOS
//! files from the server, and the server itself. The TS Android app showed these on the web
//! page's This handheld panel (androidEmulators, biosFromServer, chooseFolder, changeServer).

use dioxus::prelude::*;
use lootden_ui::local::{LocalCommand, use_local};
use lootden_ui::settings_ui::Card;

use crate::android;
use crate::app::{save_settings, with_settings};
use crate::bios::{self, Pulled};
use crate::emulators;

/// The default install folder when none was picked.
fn install_dir(device: &emulators::Device) -> String {
    let picked = with_settings(|s| s.install_dir.clone());
    if picked.is_empty() {
        format!("{}/ROMs", device.sdcard)
    } else {
        picked
    }
}

#[component]
pub fn DeviceSettings() -> Element {
    rsx! {
        GamesCard {}
        EmulatorsCard {}
        BiosCard {}
        UpdatesCard {}
        ServerCard {}
    }
}

#[component]
fn GamesCard() -> Element {
    let local = use_local();
    let mut dir = use_signal(|| install_dir(&android::device(&[]).unwrap_or_default()));
    let mut busy = use_signal(|| false);
    let installed = local.map(|l| l.installed.read().len()).unwrap_or(0);
    let pick = move |_| {
        if busy() {
            return;
        }
        busy.set(true);
        spawn(async move {
            if let Some(path) = android::pick_folder().await {
                with_settings(|s| s.install_dir = path.clone());
                save_settings();
                dir.set(path);
                if let Some(l) = local {
                    l.send(LocalCommand::Refresh);
                }
            }
            busy.set(false);
        });
    };
    rsx! {
        Card {
            title: "Games on this handheld",
            description: "Games go to <folder>/<system>/<game>, so RetroArch and frontends like ES-DE find them too.",
            actions: rsx! {
                button { class: "secondary", disabled: busy(), onclick: pick, if busy() { "Picking…" } else { "Change folder" } }
            },
            p { "New games install to " code { "{dir}" } "." }
            p { class: "muted small", "{installed} installed on this handheld." }
        }
    }
}

#[component]
fn EmulatorsCard() -> Element {
    // Asked again each time the card shows, so an emulator installed meanwhile appears.
    let mut bump = use_signal(|| 0u32);
    let device = use_memo(move || {
        let _ = bump();
        android::device(&emulators::all_packages()).unwrap_or_default()
    });
    let picks = with_settings(|s| s.emulators.clone());
    let rows = emulators::overview(&picks, &device.read());
    rsx! {
        Card {
            title: "Emulators on this handheld",
            description: "What plays each system. Best installed picks the emulator that plays it best of the ones you have.",
            actions: rsx! {
                button { class: "ghost", onclick: move |_| bump += 1, "Look again" }
            },
            for row in rows {
                div { key: "{row.platform}", class: "field",
                    span { class: "field-label", "{row.name}" }
                    lootden_ui::Select {
                        aria_label: format!("Emulator for {}", row.name),
                        value: row.picked.clone().unwrap_or_default(),
                        options: {
                            let mut o = vec![(String::new(), match row.using {
                                Some(u) => format!("Best installed ({u})"),
                                None => "Best installed (none yet)".to_string(),
                            })];
                            for e in &row.options {
                                o.push((e.id.to_string(), if e.installed { e.name.to_string() } else { format!("{} (not installed)", e.name) }));
                            }
                            o.push(("ask".into(), "Ask each time (Open with…)".into()));
                            o
                        },
                        onchange: {
                            let platform = row.platform;
                            move |v: String| {
                                with_settings(|s| {
                                    if v.is_empty() {
                                        s.emulators.remove(platform);
                                    } else {
                                        s.emulators.insert(platform.to_string(), v.clone());
                                    }
                                });
                                save_settings();
                                bump += 1;
                            }
                        },
                    }
                    if row.using.is_none() {
                        if let Some(e) = row.options.iter().find(|e| e.store.is_some()) {
                            small { class: "muted",
                                "Nothing installed plays this yet. "
                                button {
                                    class: "ghost small",
                                    onclick: {
                                        let store = e.store.unwrap_or_default();
                                        move |_| android::open_store(store)
                                    },
                                    "Get {e.name}"
                                }
                            }
                        }
                    } else if let Some(core) = row.core {
                        small { class: "muted", "RetroArch core: {core}" }
                    }
                }
            }
        }
    }
}

#[component]
fn BiosCard() -> Element {
    let mut busy = use_signal(|| false);
    let mut result = use_signal(|| None::<Result<Pulled, String>>);
    let get = move |_| {
        if busy() {
            return;
        }
        if !android::storage_allowed() {
            android::ask_storage();
            result.set(Some(Err(
                "Turn on \"Allow access to manage all files\" for LootDen, then press Get BIOS files again.".into(),
            )));
            return;
        }
        busy.set(true);
        spawn(async move {
            let device = android::device(&emulators::all_packages()).unwrap_or_default();
            let sdcard = std::path::PathBuf::from(&device.sdcard);
            let folder = std::path::PathBuf::from(install_dir(&device)).join("bios");
            let retroarch = emulators::emulator("retroarch").and_then(|e| device.package_of(e));
            let dirs = bios::retroarch_system_dirs(&sdcard, retroarch);
            let r = bios::pull(&crate::app::client(), &folder, &sdcard, &dirs).await;
            result.set(Some(r));
            busy.set(false);
        });
    };
    rsx! {
        Card {
            title: "BIOS and firmware",
            description: "The BIOS files an admin uploaded under Emulation, put in one folder on this handheld for your emulators.",
            actions: rsx! {
                button { class: "secondary", disabled: busy(), onclick: get, if busy() { "Getting…" } else { "Get BIOS files" } }
            },
            match result() {
                None => rsx! {},
                Some(Err(e)) => rsx! { p { class: "error small", "{e}" } },
                Some(Ok(p)) => rsx! {
                    p {
                        if p.added.is_empty() && p.already.is_empty() {
                            "The server has no BIOS files yet."
                        } else {
                            "{p.added.len()} new, {p.already.len()} already here, in "
                            code { "{p.folder}" }
                            "."
                        }
                    }
                    for (name, why) in p.problems.iter() {
                        p { class: "error small", "{name}: {why}" }
                    }
                    for n in p.notes.iter() {
                        p { class: "muted small", "{n}" }
                    }
                },
            }
        }
    }
}

/// The app's version and updates (APKs from the server's Get the app page).
#[component]
fn UpdatesCard() -> Element {
    let Some(local) = use_local() else { return rsx! {} };
    let app = local.app.read().clone();
    rsx! {
        Card { title: "App updates",
            p { "LootDen {app.version}" }
            match &app.update {
                Some((v, true)) => rsx! {
                    p { "LootDen {v} is downloaded." }
                    button { class: "primary", onclick: move |_| local.send(LocalCommand::RestartToUpdate), "Install update" }
                },
                Some((v, false)) => rsx! {
                    p { class: "muted", "Downloading LootDen {v}…" }
                },
                None => rsx! {
                    button { class: "secondary", onclick: move |_| local.send(LocalCommand::CheckForUpdate), "Check for app updates" }
                },
            }
            if let Some(n) = &app.update_note {
                p { class: "muted small", "{n}" }
            }
        }
    }
}

#[component]
fn ServerCard() -> Element {
    let server = with_settings(|s| s.server.clone());
    let mut confirm = use_signal(|| false);
    rsx! {
        Card {
            title: "Server",
            description: "The LootDen server this app uses.",
            actions: rsx! {
                if confirm() {
                    span { class: "inline small",
                        "Connect to another server? The games on this handheld stay. "
                        button {
                            class: "danger small",
                            onclick: move |_| {
                                with_settings(|s| s.server.clear());
                                save_settings();
                                android::restart();
                            },
                            "Change server"
                        }
                        button { class: "ghost small", onclick: move |_| confirm.set(false), "Cancel" }
                    }
                } else {
                    button { class: "secondary", onclick: move |_| confirm.set(true), "Change server" }
                }
            },
            p { code { "{server}" } }
            p { class: "muted small", "LootDen for Android {android::version_name()}" }
        }
    }
}
