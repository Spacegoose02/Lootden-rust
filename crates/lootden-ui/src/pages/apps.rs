//! Get the app (pages/Apps.tsx): the desktop app, command-line client and Playnite plugin
//! hosted by this server; and its admin side (components/AdminApps.tsx, in Settings, News &
//! apps): upload builds, or fetch the latest GitHub release and follow it.

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use serde_json::{Value, json};

use crate::Route;
use crate::components::format_bytes;
use crate::layout::{is_admin, use_me};
use crate::pages::settings::{ConfirmButton, Say};

const OFFICIAL_REPO: &str = "Spacegoose02/lootden";
const REPO_KEY: &str = "gm-release-repo";

const GROUPS: [(&str, &str, &str); 5] = [
    (
        "windows",
        "Windows",
        "Run the installer, or the portable .exe from any folder. Windows may warn that the app is unsigned: choose More info, then Run anyway.",
    ),
    (
        "linux",
        "Linux and Steam Deck",
        "AppImage: make it executable (chmod +x) and run it. On Debian or Ubuntu you can install the .deb instead. ARM handhelds running Linux, like a Retroid Pocket on Armada OS, take the ARM AppImage.",
    ),
    (
        "android",
        "Android handhelds and phones",
        "For the Retroid Pocket, AYN Odin, Anbernic and other Android handhelds. Open the .apk (allow installs from your browser or file manager when asked), then enter this server's address. Console games install to a ROMs folder and play in RetroArch or a standalone emulator; PC games stream from a PC with Moonlight.",
    ),
    (
        "playnite",
        "Playnite",
        "Drag the .pext onto Playnite, or unzip into Playnite's Extensions folder, then add your server and a personal token in the add-on settings.",
    ),
    ("other", "Other files", ""),
];

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

/// The address players type into the app: this page's origin on the web, the server's in the app.
fn server_address(client: &Client) -> String {
    let u = client.url("/");
    u.trim_end_matches('/').to_string()
}

#[component]
pub fn Apps() -> Element {
    let admin = is_admin(&use_me());
    let client = use_context::<Client>();
    let files = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            async move { client.get_json("/api/clients").await.map_err(|e| e.message()) }
        }
    });
    let address = server_address(&client);
    let list: Option<Vec<Value>> = match &*files.read() {
        Some(Ok(v)) => Some(v.as_array().cloned().unwrap_or_default()),
        _ => None,
    };
    let error = match &*files.read() {
        Some(Err(e)) => Some(e.clone()),
        _ => None,
    };
    rsx! {
        div { class: "apps",
            h1 { "Get the app" }
            p { class: "muted",
                "The LootDen app downloads games to the drive you choose, unpacks zip, 7z and rar files and removes the archives afterwards. When it asks for a server, enter "
                code { "{address}" }
                "."
            }
            if crate::native_renderer() {
                p { class: "notice", "You're already using the app." }
            }
            if let Some(e) = error {
                p { class: "error", "{e}" }
            }
            if list.as_ref().is_some_and(|l| l.is_empty()) {
                p { class: "panel muted",
                    "No downloads are hosted yet. "
                    if admin {
                        "Add them in "
                        Link { to: Route::Settings { section: "content".into() }, "Settings, News & apps" }
                        "."
                    } else {
                        "Ask the server admin to add them."
                    }
                }
            }
            for (platform , title , help) in GROUPS {
                {
                    let group: Vec<Value> = list.iter().flatten().filter(|f| f["platform"] == platform).cloned().collect();
                    if group.is_empty() {
                        rsx! {}
                    } else {
                        rsx! {
                            section { key: "{platform}", class: "panel",
                                h2 { "{title}" }
                                if !help.is_empty() {
                                    p { class: "muted small", "{help}" }
                                }
                                ul { class: "list",
                                    for f in group {
                                        {
                                            let name = s(&f, "name");
                                            let day = s(&f, "modifiedAt").get(..10).unwrap_or_default().to_string();
                                            rsx! {
                                                li { key: "{name}",
                                                    span {
                                                        strong { "{s(&f, \"kind\")}" }
                                                        br {}
                                                        small { class: "muted", "{name} · {format_bytes(f[\"size\"].as_u64().unwrap_or(0))} · {day}" }
                                                    }
                                                    a {
                                                        class: "button primary",
                                                        href: client.url(&format!("/api/clients/{}", encode_component(&name))),
                                                        download: "",
                                                        "Download"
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
            p { class: "muted small",
                "Note: 7-Zip comes with the app for zip and 7z. For RAR archives, install 7-Zip from 7-zip.org (Windows) or "
                code { "7zip" }
                "/"
                code { "p7zip-full" }
                " (Linux)."
            }
        }
    }
}

/// "Fetching v0.38.0: 1 of 2 files (LootDen.apk)…" while a release fetch runs.
pub fn fetch_progress(job: &Value) -> String {
    let total = job["total"].as_u64().unwrap_or(0);
    if total == 0 {
        return "Asking GitHub for the latest release…".into();
    }
    let tag = job["tag"].as_str().unwrap_or("the release");
    let current = job["current"].as_str().map(|c| format!(" ({c})")).unwrap_or_default();
    format!(
        "Fetching {tag}: {} of {total} files{current}…",
        job["done"].as_u64().unwrap_or(0)
    )
}

/// What a finished release fetch says.
pub fn fetch_result(job: &Value) -> Result<String, String> {
    if let Some(e) = job["error"].as_str() {
        return Err(e.to_string());
    }
    let n = job["files"].as_array().map(|a| a.len()).unwrap_or(0);
    let removed = job["removed"].as_array().map(|a| a.len()).unwrap_or(0);
    let old = if removed > 0 {
        format!(
            ", removed {removed} older {}",
            if removed == 1 { "build" } else { "builds" }
        )
    } else {
        String::new()
    };
    Ok(format!("Fetched {n} files from {}{old}", s(job, "tag")))
}

/// Admin side of the Get the app page: upload builds, or pull the latest GitHub release.
#[component]
pub fn AdminApps(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let data = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            async move {
                let files = client
                    .get_json("/api/clients")
                    .await
                    .ok()
                    .and_then(|v| v.as_array().cloned())
                    .unwrap_or_default();
                let source = client.get_json("/api/clients/source").await.unwrap_or(Value::Null);
                (files, source)
            }
        }
    });
    // The project's own releases unless you've pointed it at a fork; the repository was called
    // game-manager before the rename.
    let mut repo = use_signal(|| {
        let r = crate::prefs::get(REPO_KEY).unwrap_or_else(|| OFFICIAL_REPO.into());
        if r.eq_ignore_ascii_case("Spacegoose02/game-manager") {
            OFFICIAL_REPO.into()
        } else {
            r
        }
    });
    let mut busy = use_signal(String::new);
    let mut progress = use_signal(String::new);

    // Follows a release fetch on the server until it's done; the downloads can take many minutes.
    let follow = use_callback({
        let client = client.clone();
        move |first: Value| {
            let client = client.clone();
            spawn(async move {
                busy.set("github".into());
                let mut job = first;
                let mut misses = 0;
                while job["running"] == true {
                    progress.set(fetch_progress(&job));
                    crate::sleep(2000).await;
                    match client.get_json("/api/clients/github").await {
                        Ok(j) => {
                            job = j;
                            misses = 0;
                        }
                        // A blip (or the server restarting) shouldn't end it; give up after about a minute.
                        Err(e) => {
                            misses += 1;
                            if misses > 30 {
                                job = json!({ "error": e.message() });
                                break;
                            }
                        }
                    }
                }
                progress.set(String::new());
                match (job.is_null(), fetch_result(&job)) {
                    (true, _) => say.call(("The server restarted during the fetch. Try again.".into(), true)),
                    (_, Ok(m)) => say.call((m, false)),
                    (_, Err(e)) => say.call((e, true)),
                }
                busy.set(String::new());
                reload += 1;
            });
        }
    });
    // A fetch still running from before (say, the page was reloaded) is picked up again.
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                if let Ok(job) = client.get_json("/api/clients/github").await
                    && job["running"] == true
                {
                    follow.call(job);
                }
            });
        }
    });
    let start = {
        let client = client.clone();
        move |_| {
            let client = client.clone();
            let r = repo.read().trim().to_string();
            crate::prefs::set(REPO_KEY, &r);
            spawn(async move {
                busy.set("github".into());
                match client
                    .send_json("POST", "/api/clients/github", Some(&json!({ "repo": r })))
                    .await
                {
                    Ok(job) => follow.call(job),
                    Err(e) => {
                        say.call((e.message(), true));
                        busy.set(String::new());
                    }
                }
            });
        }
    };
    let upload = {
        let client = client.clone();
        move |e: FormEvent| {
            let client = client.clone();
            let picked = e.files();
            spawn(async move {
                busy.set("upload".into());
                let mut n = 0;
                for f in picked {
                    let name = f.name();
                    let Ok(bytes) = f.read_bytes().await else { continue };
                    let path = format!("/api/clients/{}", encode_component(&name));
                    if let Err(e) = client
                        .send_bytes::<Value>("PUT", &path, bytes.to_vec(), "application/octet-stream")
                        .await
                    {
                        say.call((e.message(), true));
                        busy.set(String::new());
                        reload += 1;
                        return;
                    }
                    n += 1;
                }
                if n > 0 {
                    say.call((format!("Uploaded {n} file{}", if n > 1 { "s" } else { "" }), false));
                }
                busy.set(String::new());
                reload += 1;
            });
        }
    };
    let remove = use_callback({
        let client = client.clone();
        move |name: String| {
            let client = client.clone();
            spawn(async move {
                match client
                    .send_json("DELETE", &format!("/api/clients/{}", encode_component(&name)), None)
                    .await
                {
                    Ok(_) => say.call((format!("Removed {name}"), false)),
                    Err(e) => say.call((e.message(), true)),
                }
                reload += 1;
            });
        }
    });
    let (files, source) = data.read().clone().unwrap_or_default();
    let b = !busy.read().is_empty();
    let source_line = if source.is_null() {
        "Once you get a release from GitHub, newer ones are fetched by themselves, older builds are removed, and the desktop apps update from here.".to_string()
    } else {
        let checked = source["checkedAt"]
            .as_str()
            .or(source["fetchedAt"].as_str())
            .unwrap_or_default()
            .replace('T', " ");
        format!(
            "From {} {}. Newer releases are fetched by themselves and replace the older builds (last checked {}), and the desktop apps update from here.",
            s(&source, "repo"),
            s(&source, "tag"),
            checked.get(..16).unwrap_or(&checked)
        )
    };
    rsx! {
        section { class: "panel", id: "apps",
            h2 { "App downloads" }
            p { class: "muted small",
                "Files here show on the "
                Link { to: Route::from_path("/apps"), "Get the app" }
                " page for everyone. They live in "
                code { "/data/clients" }
                ", so you can also copy them there directly."
            }
            p { class: "muted small", "{source_line}" }
            div { class: "inline",
                input {
                    placeholder: "GitHub repository, e.g. {OFFICIAL_REPO}",
                    value: "{repo}",
                    style: "flex: 1",
                    oninput: move |e| repo.set(e.value()),
                }
                button { disabled: b || repo.read().trim().is_empty(), onclick: start,
                    if *busy.read() == "github" { "Fetching…" } else { "Get latest release" }
                }
                label { class: "button secondary", aria_disabled: b,
                    if *busy.read() == "upload" { "Uploading…" } else { "Upload files" }
                    input { r#type: "file", multiple: true, hidden: true, disabled: b, onchange: upload }
                }
            }
            if !progress.read().is_empty() {
                p { class: "muted small", "{progress}" }
            }
            ul { class: "list",
                for f in files {
                    {
                        let name = s(&f, "name");
                        rsx! {
                            li { key: "{name}",
                                span {
                                    "{name} "
                                    small { class: "muted", "({s(&f, \"kind\")}, {format_bytes(f[\"size\"].as_u64().unwrap_or(0))})" }
                                }
                                ConfirmButton {
                                    label: "Remove",
                                    class: "ghost",
                                    disabled: b,
                                    question: "Remove {name}?",
                                    onconfirm: move |_| remove.call(name.clone()),
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_a_release_fetch_in_words() {
        assert_eq!(
            fetch_progress(&json!({ "total": 0 })),
            "Asking GitHub for the latest release…"
        );
        assert_eq!(
            fetch_progress(&json!({ "tag": "v0.38.0", "total": 2, "done": 1, "current": "LootDen.apk" })),
            "Fetching v0.38.0: 1 of 2 files (LootDen.apk)…"
        );
        assert_eq!(
            fetch_result(&json!({ "tag": "v0.38.0", "files": ["a", "b"], "removed": ["c"] })),
            Ok("Fetched 2 files from v0.38.0, removed 1 older build".into())
        );
        assert_eq!(
            fetch_result(&json!({ "error": "GitHub answered 500" })),
            Err("GitHub answered 500".into())
        );
    }
}
