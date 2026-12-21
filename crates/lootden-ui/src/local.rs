//! Games on this PC, for the desktop app: installs, the download queue, playing and the rest
//! of what the TS desktop app's bridge (desktop.ts, DesktopInstall.tsx) does. The UI only
//! describes what it wants ([`LocalCommand`]) and shows what it is told ([`LocalUpdate`]); the
//! desktop app does the work with `lootden-client::engine` and hands both channels over with
//! [`set_local_bridge`] before launching. The web build never sets one, so none of this shows
//! there.

use std::sync::Mutex;
use std::sync::OnceLock;

use dioxus::prelude::*;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender};
use futures_util::StreamExt;
use lootden_shared::GameDetail;
use lootden_shared::packages::PackageKind;

use crate::Route;
use crate::components::format_bytes;

/// A game installed on this PC, as the desktop app found it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LocalGame {
    pub game_id: String,
    pub title: String,
    pub dir: String,
    pub platform: String,
    pub version: Option<String>,
    /// Downloaded, but still an installer or disc image that has to be run once.
    pub needs_setup: bool,
    pub executable: Option<String>,
    /// Linux: what starts this Windows game ("wine" or a Proton build), when chosen.
    pub runner: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Install,
    Update,
    Verify,
    Setup,
    Uninstall,
}

#[derive(Debug, Clone, PartialEq)]
pub enum JobState {
    Queued,
    /// Held back by the download window ("Waits for 01:00").
    Waiting(String),
    Running,
    Paused,
    Done,
    Failed(String),
    Cancelled,
}

/// One piece of work on a game, with how far it has got.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub game_id: String,
    pub title: String,
    pub kind: JobKind,
    pub state: JobState,
    /// What it's doing now: "Downloading Portal2.zip", "Unpacking", "Checking files".
    pub step: String,
    pub done: u64,
    pub total: u64,
    /// Bytes a second, while downloading.
    pub speed: Option<u64>,
}

impl Job {
    pub fn active(&self) -> bool {
        matches!(
            self.state,
            JobState::Queued | JobState::Waiting(_) | JobState::Running | JobState::Paused
        )
    }

    pub fn percent(&self) -> Option<f64> {
        (self.total > 0).then(|| (self.done as f64 / self.total as f64 * 100.0).min(100.0))
    }
}

/// What the UI asks the desktop app to do.
#[derive(Debug, Clone, PartialEq)]
pub enum LocalCommand {
    /// Look at the install folders again.
    Refresh,
    Install {
        game_id: String,
        title: String,
    },
    Pause(String),
    Resume(String),
    Cancel(String),
    /// Move a queued download to the front.
    First(String),
    Play(String),
    /// Close the running game.
    Stop(String),
    Uninstall(String),
    Verify {
        game_id: String,
        repair: bool,
    },
    /// Run a downloaded installer or disc image once.
    RunSetup(String),
    /// Apply an update or DLC (its own id) to the installed game it belongs to.
    Apply(String),
    OpenFolder(String),
    /// Forget a finished or failed job's line.
    Dismiss(String),
    /// Start the app when this person signs in to Windows (or not).
    StartWithWindows(bool),
    /// Look on the server for a newer build of the app now.
    CheckForUpdate,
    /// Put the downloaded build in place and start it.
    RestartToUpdate,
    /// Full screen with big controls (a TV or a handheld PC); the app restarts.
    SetHandheld(bool),
    /// Linux: start this Windows game with Wine or a Proton build.
    SetRunner {
        game_id: String,
        runner: String,
    },
    /// Linux: download the newest Proton-GE build.
    GetProton,
    /// Start a store game through its launcher's link (steam://, heroic://...).
    LaunchStore(String),
    /// Look for other stores' games again.
    ScanStores,
    /// Make this PC's Stardew Valley Mods folder match the household's shared mods.
    SyncStardewMods,
    /// The household's truck mods (ATS, ETS2) and which are in this PC's mod folders.
    ListTruckMods,
    InstallTruckMod {
        game: String,
        id: i64,
    },
    RemoveTruckMod {
        game: String,
        id: i64,
    },
}

/// What the desktop app tells the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum LocalUpdate {
    Installed(Vec<LocalGame>),
    Jobs(Vec<Job>),
    /// The game being played, if any.
    Running(Option<String>),
    /// Where new games go, and its drive's free space.
    InstallDir {
        dir: String,
        free: Option<u64>,
    },
    /// A message for the person: play time warnings, results of a check, problems.
    Notice {
        game_id: Option<String>,
        text: String,
        error: bool,
    },
    /// The app itself: its version, how it was installed, start-up, and a newer build.
    App(AppState),
    /// Games other stores' launchers installed on this PC.
    StoreGames(Vec<StoreGame>),
    /// The household's truck mods, and whether each is in this PC's mod folder.
    TruckMods(Vec<TruckModRow>),
}

/// One of the household's truck mods.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TruckModRow {
    /// "ats" or "ets2".
    pub game: String,
    pub id: i64,
    pub title: String,
    pub installed: bool,
}

/// A game another store's launcher installed on this PC.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StoreGame {
    pub store: String,
    pub title: String,
    pub install_dir: String,
    /// The launcher's link that starts it, when there is one.
    pub launch_url: Option<String>,
}

/// The desktop app's own state, for Settings, This PC.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AppState {
    pub version: String,
    /// Installed with the setup program (start-up and updates work), rather than run from a
    /// copied or built exe.
    pub installed: bool,
    pub start_with_windows: bool,
    /// Full screen with big controls.
    pub handheld: bool,
    /// Linux: Windows games need Wine or Proton; the Proton builds installed for LootDen.
    pub linux: bool,
    pub runners: Vec<String>,
    /// A newer build: its version, and whether it's downloaded and ready.
    pub update: Option<(String, bool)>,
    /// What the last update check said.
    pub update_note: Option<String>,
}

struct Bridge {
    commands: UnboundedSender<LocalCommand>,
    updates: Mutex<Option<UnboundedReceiver<LocalUpdate>>>,
}

static BRIDGE: OnceLock<Bridge> = OnceLock::new();

/// Hands the UI the desktop app's channels (before launching). Without it the game page keeps
/// the web's "Install on this PC" link.
pub fn set_local_bridge(commands: UnboundedSender<LocalCommand>, updates: UnboundedReceiver<LocalUpdate>) {
    let _ = BRIDGE.set(Bridge {
        commands,
        updates: Mutex::new(Some(updates)),
    });
}

/// A notice shown in the dock.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub key: u64,
    pub game_id: Option<String>,
    pub text: String,
    pub error: bool,
}

/// The desktop app's view of this PC, as signals the pages read.
#[derive(Clone, Copy, PartialEq)]
pub struct Local {
    pub installed: Signal<Vec<LocalGame>>,
    pub jobs: Signal<Vec<Job>>,
    pub running: Signal<Option<String>>,
    pub install_dir: Signal<(String, Option<u64>)>,
    pub notices: Signal<Vec<Notice>>,
    pub app: Signal<AppState>,
    pub store_games: Signal<Vec<StoreGame>>,
    pub truck_mods: Signal<Vec<TruckModRow>>,
}

impl Local {
    pub fn send(&self, c: LocalCommand) {
        if let Some(b) = BRIDGE.get() {
            let _ = b.commands.unbounded_send(c);
        }
    }

    pub fn game(&self, id: &str) -> Option<LocalGame> {
        self.installed.read().iter().find(|g| g.game_id == id).cloned()
    }

    pub fn job(&self, id: &str) -> Option<Job> {
        self.jobs.read().iter().find(|j| j.game_id == id).cloned()
    }

    pub fn dismiss_notice(mut self, key: u64) {
        self.notices.write().retain(|n| n.key != key);
    }
}

/// Sets up [`Local`] for the app when the desktop app handed over its channels (LootDen calls
/// this once); None in a browser.
pub(crate) fn provide_local() -> Option<Local> {
    let local = use_hook(|| {
        BRIDGE.get().map(|_| Local {
            installed: Signal::new(Vec::new()),
            jobs: Signal::new(Vec::new()),
            running: Signal::new(None),
            install_dir: Signal::new((String::new(), None)),
            notices: Signal::new(Vec::new()),
            app: Signal::new(AppState::default()),
            store_games: Signal::new(Vec::new()),
            truck_mods: Signal::new(Vec::new()),
        })
    });
    use_context_provider(|| local);
    use_hook(move || {
        let Some(mut l) = local else { return };
        let Some(mut rx) = BRIDGE.get().and_then(|b| b.updates.lock().ok()?.take()) else {
            return;
        };
        l.send(LocalCommand::Refresh);
        spawn(async move {
            let mut next_key = 0u64;
            while let Some(u) = rx.next().await {
                match u {
                    LocalUpdate::Installed(v) => l.installed.set(v),
                    LocalUpdate::Jobs(v) => l.jobs.set(v),
                    LocalUpdate::Running(r) => l.running.set(r),
                    LocalUpdate::InstallDir { dir, free } => l.install_dir.set((dir, free)),
                    LocalUpdate::App(a) => l.app.set(a),
                    LocalUpdate::StoreGames(g) => l.store_games.set(g),
                    LocalUpdate::TruckMods(m) => l.truck_mods.set(m),
                    LocalUpdate::Notice { game_id, text, error } => {
                        next_key += 1;
                        let mut n = l.notices.write();
                        // One notice per game: the newest replaces the last.
                        n.retain(|x| game_id.is_none() || x.game_id != game_id);
                        // An empty notice only clears the game's last one (a new job started).
                        if text.is_empty() {
                            continue;
                        }
                        n.push(Notice {
                            key: next_key,
                            game_id,
                            text,
                            error,
                        });
                        let len = n.len();
                        if len > 4 {
                            n.drain(..len - 4);
                        }
                    }
                }
            }
        });
    });
    local
}

/// This PC's games, in the desktop app; None in a browser.
pub fn use_local() -> Option<Local> {
    try_use_context::<Option<Local>>().flatten()
}

fn job_line(j: &Job) -> String {
    let what = match &j.state {
        JobState::Queued => "Queued".to_string(),
        JobState::Waiting(why) => why.clone(),
        JobState::Paused => "Paused".to_string(),
        JobState::Running => j.step.clone(),
        JobState::Done => j.step.clone(),
        JobState::Failed(e) => e.clone(),
        JobState::Cancelled => "Cancelled".to_string(),
    };
    let amount = if j.state == JobState::Running && j.total > 0 {
        let speed = j.speed.map(|s| format!(", {}/s", format_bytes(s))).unwrap_or_default();
        format!(" · {} of {}{speed}", format_bytes(j.done), format_bytes(j.total))
    } else {
        String::new()
    };
    format!("{what}{amount}")
}

/// A job's progress bar and its buttons (pause, resume, cancel).
#[component]
pub fn JobProgress(job: Job, #[props(default)] compact: bool) -> Element {
    let Some(local) = use_local() else { return rsx! {} };
    let id = job.game_id.clone();
    let pct = job
        .percent()
        .unwrap_or(if job.state == JobState::Done { 100.0 } else { 0.0 });
    let can_pause = job.kind == JobKind::Install
        && matches!(job.state, JobState::Running | JobState::Queued | JobState::Waiting(_));
    let failed = matches!(job.state, JobState::Failed(_));
    rsx! {
        div { class: if failed { "local-job failed" } else { "local-job" },
            if !compact {
                div { class: "local-job-bar", role: "progressbar", aria_valuenow: "{pct:.0}", aria_valuemin: "0", aria_valuemax: "100",
                    div { class: "local-job-fill", style: "width: {pct:.1}%" }
                }
            }
            div { class: "local-job-line",
                span { class: if failed { "error small" } else { "muted small" }, "{job_line(&job)}" }
                span { class: "local-job-actions",
                    if can_pause {
                        button { class: "ghost small", onclick: { let id = id.clone(); move |_| local.send(LocalCommand::Pause(id.clone())) }, "Pause" }
                    }
                    if job.state == JobState::Paused {
                        button { class: "ghost small", onclick: { let id = id.clone(); move |_| local.send(LocalCommand::Resume(id.clone())) }, "Resume" }
                    }
                    if job.kind == JobKind::Install && matches!(job.state, JobState::Queued | JobState::Waiting(_) | JobState::Paused) {
                        button { class: "ghost small", onclick: { let id = id.clone(); move |_| local.send(LocalCommand::First(id.clone())) }, "Next" }
                    }
                    if job.active() && job.kind == JobKind::Install {
                        button { class: "ghost small", onclick: { let id = id.clone(); move |_| local.send(LocalCommand::Cancel(id.clone())) }, "Cancel" }
                    }
                    if !job.active() {
                        button { class: "ghost small", aria_label: "Dismiss", onclick: { let id = id.clone(); move |_| local.send(LocalCommand::Dismiss(id.clone())) }, "✕" }
                    }
                }
            }
        }
    }
}

/// The game page's panel in the desktop app (DesktopInstall.tsx): Install with progress, or
/// Play / Stop, Uninstall, Check files, Open folder; Run installer for a downloaded installer.
#[component]
pub fn LocalPanel(game: GameDetail) -> Element {
    let Some(local) = use_local() else { return rsx! {} };
    let s = &game.summary;
    let id = s.id.clone();
    let installed = local.game(&id);
    let job = local.job(&id);
    let busy = job.as_ref().is_some_and(|j| j.active());
    let running = local.running.read().as_deref() == Some(id.as_str());
    let other_running = local.running.read().is_some() && !running;
    let mut confirm_uninstall = use_signal(|| false);
    let notice = local
        .notices
        .read()
        .iter()
        .rev()
        .find(|n| n.game_id.as_deref() == Some(id.as_str()))
        .cloned();
    let (dir, free) = local.install_dir.read().clone();
    let send = move |c: LocalCommand| local.send(c);

    if s.kind != PackageKind::Game {
        // An update or DLC: applied over its installed game.
        let base = game.base_game.as_ref();
        let base_installed = base.and_then(|b| local.game(&b.id));
        return rsx! {
            div { class: "install panel local-panel",
                if let Some(b) = base_installed {
                    div { class: "inline",
                        button { class: "primary", disabled: busy || running,
                            onclick: { let id = id.clone(); move |_| send(LocalCommand::Apply(id.clone())) },
                            if busy { "Applying…" } else { "Apply to {b.title}" }
                        }
                    }
                    p { class: "muted small", "Keeps a backup of the files it replaces, so it can be undone." }
                } else if let Some(b) = base {
                    p { class: "muted small", "Install {b.title} first; then this can be applied to it." }
                } else {
                    p { class: "muted small", "Its game isn't on the server, so there's nothing to apply it to." }
                }
                if let Some(j) = job.clone() { JobProgress { job: j } }
                if let Some(n) = notice.clone() { p { class: if n.error { "error small" } else { "muted small" }, "{n.text}" } }
            }
        };
    }

    let Some(g) = installed else {
        // Not on this PC yet.
        let low = free.is_some_and(|f| f < s.size_bytes.saturating_mul(if s.packed { 2 } else { 1 }));
        return rsx! {
            div { class: "install panel local-panel",
                div { class: "inline",
                    button { class: "primary", disabled: busy,
                        onclick: { let id = id.clone(); let title = s.title.clone(); move |_| send(LocalCommand::Install { game_id: id.clone(), title: title.clone() }) },
                        if busy { "Installing…" } else { "Install" }
                    }
                    span { class: "muted small", "{format_bytes(s.size_bytes)}" }
                }
                if let Some(j) = job.clone() { JobProgress { job: j } }
                if !busy && !dir.is_empty() {
                    p { class: if low { "error small" } else { "muted small" },
                        "Installs to {dir}"
                        if let Some(f) = free { " ({format_bytes(f)} free)" }
                        if low { ". There may not be enough space." }
                    }
                }
                if let Some(n) = notice.clone() { p { class: if n.error { "error small" } else { "muted small" }, "{n.text}" } }
            }
        };
    };

    if g.needs_setup {
        return rsx! {
            div { class: "install panel local-panel",
                div { class: "inline",
                    button { class: "primary", disabled: busy,
                        onclick: { let id = id.clone(); move |_| send(LocalCommand::RunSetup(id.clone())) },
                        if busy { "Installing…" } else { "Run installer" }
                    }
                    button { class: "secondary", onclick: { let id = id.clone(); move |_| send(LocalCommand::OpenFolder(id.clone())) }, "Open folder" }
                    button { class: "ghost", disabled: busy, onclick: { let id = id.clone(); move |_| send(LocalCommand::Uninstall(id.clone())) }, "Uninstall" }
                }
                p { class: "muted small",
                    "This download is the game's installer, not the game yet. Run installer sets it up in an Installed folder inside "
                    code { "{g.dir}" }
                    ", then Play starts the game."
                }
                if let Some(j) = job.clone() { JobProgress { job: j } }
                if let Some(n) = notice.clone() { p { class: if n.error { "error small" } else { "muted small" }, "{n.text}" } }
            }
        };
    }

    rsx! {
        div { class: "install panel local-panel",
            div { class: "inline",
                if running {
                    button { class: "primary", onclick: { let id = id.clone(); move |_| send(LocalCommand::Stop(id.clone())) }, "Stop" }
                } else {
                    button { class: "primary", disabled: busy || other_running,
                        onclick: { let id = id.clone(); move |_| send(LocalCommand::Play(id.clone())) },
                        "Play"
                    }
                }
                button { class: "secondary", disabled: busy || running,
                    onclick: { let id = id.clone(); move |_| send(LocalCommand::Verify { game_id: id.clone(), repair: false }) },
                    "Check files"
                }
                button { class: "secondary", onclick: { let id = id.clone(); move |_| send(LocalCommand::OpenFolder(id.clone())) }, "Open folder" }
                if confirm_uninstall() {
                    span { class: "inline small",
                        "Delete {g.title} from this PC? "
                        button { class: "danger small", onclick: { let id = id.clone(); move |_| { confirm_uninstall.set(false); send(LocalCommand::Uninstall(id.clone())) } }, "Yes" }
                        button { class: "ghost small", onclick: move |_| confirm_uninstall.set(false), "No" }
                    }
                } else {
                    button { class: "ghost", disabled: busy || running, onclick: move |_| confirm_uninstall.set(true), "Uninstall" }
                }
            }
            p { class: "muted small",
                "Installed in "
                code { "{g.dir}" }
                if let Some(v) = &g.version { " · v{v}" }
            }
            if local.app.read().linux && g.platform == "pc" {
                RunnerChoice { game: g.clone() }
            }
            if let Some(j) = job.clone() { JobProgress { job: j } }
            if let Some(n) = notice.clone() {
                p { class: if n.error { "error small" } else { "muted small" },
                    "{n.text}"
                    if n.text.contains("Repair") {
                        " "
                        button { class: "secondary small", onclick: { let id = id.clone(); move |_| send(LocalCommand::Verify { game_id: id.clone(), repair: true }) }, "Repair" }
                    }
                }
            }
        }
    }
}

/// The download queue and messages, in a corner of every page (the TS app's downloads panel).
#[component]
pub fn LocalDock() -> Element {
    let Some(local) = use_local() else { return rsx! {} };
    let jobs = local.jobs.read().clone();
    let notices: Vec<Notice> = local
        .notices
        .read()
        .iter()
        .filter(|n| n.game_id.is_none() || n.error || n.text.contains("min of play time"))
        .cloned()
        .collect();
    let running = local.running.read().clone();
    let mut open = use_signal(|| true);
    let update_ready = local.app.read().update.as_ref().is_some_and(|(_, ready)| *ready);
    if jobs.is_empty() && notices.is_empty() && running.is_none() && !update_ready {
        return rsx! {};
    }
    let active = jobs.iter().filter(|j| j.active()).count();
    let playing = running.and_then(|id| local.game(&id)).map(|g| g.title);
    rsx! {
        aside { class: "local-dock panel", aria_label: "Downloads on this PC",
            div { class: "local-dock-head",
                strong {
                    if let Some(t) = &playing { "Playing {t}" } else if active > 0 { "Downloads ({active})" } else { "Downloads" }
                }
                button { class: "ghost small", onclick: move |_| open.toggle(), if open() { "Hide" } else { "Show" } }
            }
            if open() {
                AppUpdateLine {}
                for n in notices.iter().cloned() {
                    div { key: "n{n.key}", class: "local-notice",
                        span { class: if n.error { "error small" } else { "small" }, "{n.text}" }
                        button { class: "ghost small", aria_label: "Dismiss", onclick: move |_| local.dismiss_notice(n.key), "✕" }
                    }
                }
                for j in jobs.iter().cloned() {
                    div { key: "{j.game_id}", class: "local-dock-job",
                        Link { to: Route::game(&j.game_id), class: "small", "{j.title}" }
                        JobProgress { job: j.clone() }
                    }
                }
            }
        }
    }
}

static DEVICE_SETTINGS: OnceLock<fn() -> Element> = OnceLock::new();

/// The Android app's own cards for Settings, This PC (install folder, emulators, BIOS, server),
/// shown in place of the desktop's. Call once, before launching.
pub fn set_device_settings(cards: fn() -> Element) {
    let _ = DEVICE_SETTINGS.set(cards);
}

static HANDHELD_PAGE: OnceLock<fn() -> Element> = OnceLock::new();

/// The Android app's On this handheld page (`/handheld`): its games and apps. Call once,
/// before launching; the Library's menu shows the page from then on.
pub fn set_handheld_page(page: fn() -> Element) {
    let _ = HANDHELD_PAGE.set(page);
}

/// The Android app's On this handheld page, when this is the Android app.
pub fn handheld_page() -> Option<fn() -> Element> {
    HANDHELD_PAGE.get().copied()
}

/// Settings, You, This PC (the desktop app): where games go, start-up and app updates.
#[component]
pub fn ThisPcSettings() -> Element {
    if let Some(cards) = DEVICE_SETTINGS.get() {
        return cards();
    }
    let Some(local) = use_local() else {
        return rsx! { p { class: "muted", "This section is for the LootDen desktop app." } };
    };
    let app = local.app.read().clone();
    let (dir, free) = local.install_dir.read().clone();
    let installed = local.installed.read().len();
    rsx! {
        crate::settings_ui::Card { title: "Games on this PC",
            p {
                "New games install to "
                code { "{dir}" }
                if let Some(f) = free { " ({format_bytes(f)} free)" }
                "."
            }
            p { class: "muted small", "{installed} installed. The folder is the installDir of the lootden command line's settings (lootden config set installDir <folder>)." }
        }
        crate::settings_ui::Card { title: "Handheld mode",
            crate::settings_ui::Toggle {
                checked: app.handheld,
                onchange: move |on| local.send(LocalCommand::SetHandheld(on)),
                label: "Full screen with big controls",
                hint: "For a TV or a handheld PC (ROG Ally, Steam Deck), played with a controller. LootDen restarts to switch.".to_string(),
            }
        }
        crate::settings_ui::Card { title: "Stardew Valley mods",
            p { class: "muted small", "Puts the household's shared mods (Discover, Stardew mods) in this PC's Mods folder and switches off the ones switched off there. Mods you added yourself are left alone, and their settings are kept." }
            button { class: "secondary", onclick: move |_| local.send(LocalCommand::SyncStardewMods), "Sync Stardew mods now" }
        }
        TruckModsOnPc {}
        crate::settings_ui::Card { title: "Start-up",
            if app.installed {
                crate::settings_ui::Toggle {
                    checked: app.start_with_windows,
                    onchange: move |on| local.send(LocalCommand::StartWithWindows(on)),
                    label: "Start LootDen when I sign in to this PC",
                }
            } else {
                p { class: "muted small", "Install LootDen with its setup program to start it with this PC and keep it up to date." }
            }
        }
        crate::settings_ui::Card { title: "App updates",
            p { "LootDen {app.version}" }
            match &app.update {
                Some((v, true)) => rsx! {
                    p { "LootDen {v} is downloaded." }
                    button { class: "primary", onclick: move |_| local.send(LocalCommand::RestartToUpdate), "Restart to update" }
                },
                Some((v, false)) => rsx! { p { class: "muted", "Downloading LootDen {v}…" } },
                None => rsx! {
                    button { class: "secondary", disabled: !app.installed, onclick: move |_| local.send(LocalCommand::CheckForUpdate), "Check for app updates" }
                },
            }
            if let Some(n) = &app.update_note { p { class: "muted small", "{n}" } }
        }
    }
}

/// The dock's line for a downloaded app update.
#[component]
fn AppUpdateLine() -> Element {
    let Some(local) = use_local() else { return rsx! {} };
    let Some((v, true)) = local.app.read().update.clone() else {
        return rsx! {};
    };
    rsx! {
        div { class: "local-notice",
            span { class: "small", "LootDen {v} is ready." }
            button { class: "secondary small", onclick: move |_| local.send(LocalCommand::RestartToUpdate), "Restart to update" }
        }
    }
}

/// Linux: what starts a Windows game (TS LinuxSteam.tsx `GameRunner`): Wine, or a Proton build
/// LootDen downloaded (Proton-GE), each game in its own prefix.
#[component]
fn RunnerChoice(game: LocalGame) -> Element {
    let Some(local) = use_local() else { return rsx! {} };
    let runners = local.app.read().runners.clone();
    let chosen = game
        .runner
        .clone()
        .or_else(|| runners.first().cloned())
        .unwrap_or_else(|| "wine".into());
    let options: Vec<(String, String)> = runners
        .iter()
        .map(|r| (r.clone(), r.clone()))
        .chain(std::iter::once(("wine".to_string(), "Wine".to_string())))
        .collect();
    let id = game.game_id.clone();
    rsx! {
        div { class: "inline small",
            "Runs with "
            crate::Select {
                aria_label: "Runs with",
                value: chosen,
                options,
                onchange: move |runner: String| local.send(LocalCommand::SetRunner { game_id: id.clone(), runner }),
            }
            if runners.is_empty() {
                button { class: "secondary small", onclick: move |_| local.send(LocalCommand::GetProton), "Get Proton-GE" }
            }
        }
    }
}

/// The Library's My installs tab in the desktop app: games other stores' launchers installed on
/// this PC (TS InstalledGames' store rows), each started through its launcher.
#[component]
pub fn StoreGamesOnPc() -> Element {
    let Some(local) = use_local() else { return rsx! {} };
    use_hook(move || local.send(LocalCommand::ScanStores));
    let games = local.store_games.read().clone();
    if games.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "row store-games-on-pc",
            div { class: "row-head",
                h2 { "From other stores on this PC" }
                button { class: "ghost small", onclick: move |_| local.send(LocalCommand::ScanStores), "Look again" }
            }
            ul { class: "pkg-list",
                for g in games {
                    li { key: "{g.store}:{g.install_dir}",
                        div { class: "pkg-title",
                            strong { "{g.title}" }
                            span { class: "badge badge-muted", "{g.store}" }
                        }
                        if let Some(url) = g.launch_url.clone() {
                            button { class: "primary small", onclick: move |_| local.send(LocalCommand::LaunchStore(url.clone())), "Play" }
                        }
                    }
                }
            }
        }
    }
}

/// Settings, This PC: the household's truck mods (TS TruckMods page's "On this PC" part), put
/// in or taken out of this PC's ATS and ETS2 mod folders.
#[component]
pub fn TruckModsOnPc() -> Element {
    let Some(local) = use_local() else { return rsx! {} };
    use_hook(move || local.send(LocalCommand::ListTruckMods));
    let mods = local.truck_mods.read().clone();
    rsx! {
        crate::settings_ui::Card { title: "Truck mods",
            p { class: "muted small", "The household's mods for American Truck Simulator and Euro Truck Simulator 2 (Discover, Truck mods), in this PC's mod folders. Mods you put there yourself are left alone." }
            if mods.is_empty() {
                p { class: "muted small", "No truck mods shared yet." }
            }
            ul { class: "pkg-list",
                for m in mods {
                    li { key: "{m.game}:{m.id}",
                        div { class: "pkg-title",
                            strong { "{m.title}" }
                            span { class: "badge badge-muted", {m.game.to_uppercase()} }
                        }
                        if m.installed {
                            button { class: "ghost small", onclick: { let (g, id) = (m.game.clone(), m.id); move |_| local.send(LocalCommand::RemoveTruckMod { game: g.clone(), id }) }, "Remove from this PC" }
                        } else {
                            button { class: "secondary small", onclick: { let (g, id) = (m.game.clone(), m.id); move |_| local.send(LocalCommand::InstallTruckMod { game: g.clone(), id }) }, "Put on this PC" }
                        }
                    }
                }
            }
        }
    }
}
