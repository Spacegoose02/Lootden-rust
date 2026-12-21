//! The desktop app's side of [`lootden_ui::local`]: installs, the download queue, playing,
//! checking, updating and removing games on this PC with `lootden-client::engine`, as the TS
//! desktop app's main process does (packages/desktop/src/main.ts). The UI sends
//! [`LocalCommand`]s and shows the [`LocalUpdate`]s this sends back.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt;
use lootden_client::engine::config::{ClientConfig, load_config};
use lootden_client::engine::drives::list_drives;
use lootden_client::engine::extractor::find_seven_zip;
use lootden_client::engine::installed::{InstalledGame, list_installed, save_manifest, uninstall_game};
use lootden_client::engine::installer::{InstallEvent, InstallOptions, install_game};
use lootden_client::engine::launcher::{LaunchOptions, Os, find_executable, launch_and_track, save_executable};
use lootden_client::engine::playtime::{PlayEvent, fetch_allowance, watch_play_time};
use lootden_client::engine::prepare::{LocalSetup, installer_args, run_local_setup};
use lootden_client::engine::queue::{DownloadQueue, Move, QueueItem, QueueOptions, QueueState};
use lootden_client::engine::saves::{backup_saves, expand_save_path, list_saves, restore_saves};
use lootden_client::engine::updates::{ApplyUpdateOptions, apply_update};
use lootden_client::engine::verify::{RepairOptions, repair_game, verify_game};
use lootden_client::engine::{Abort, Signal, hostname};
use lootden_client::engine::{runners, stores};
use lootden_client::{Activity, Client};
use lootden_ui::local::{AppState, Job, JobKind, JobState, LocalCommand, LocalGame, LocalUpdate, set_local_bridge};

use crate::{setup, update};

/// The token the app signs in with now (it changes on sign-in and sign-out).
static TOKEN: Mutex<Option<String>> = Mutex::new(None);

/// Keeps the current sign-in for the engine's requests.
pub fn set_token(token: Option<&str>) {
    *TOKEN.lock().unwrap_or_else(|e| e.into_inner()) = token.map(String::from);
}

/// Hands the UI its channels and starts the worker on the Tokio runtime.
pub fn start(rt: &tokio::runtime::Runtime, server: String) {
    let (commands, rx) = unbounded();
    let (tx, updates) = unbounded();
    set_local_bridge(commands, updates);
    let worker = Worker::new(server, tx);
    rt.spawn(worker.run(rx));
}

struct State {
    jobs: Vec<Job>,
    /// When each download last reported, for its speed: (time, bytes).
    last: HashMap<String, (Instant, u64)>,
    running: Option<(String, Signal)>,
    /// The running game's title and when it started, for the family's Now Playing.
    running_info: Option<(String, String)>,
    /// A newer build of the app: its version, and whether it's downloaded.
    app_update: Option<(String, bool)>,
    app_note: Option<String>,
}

#[derive(Clone)]
struct Worker {
    server: String,
    tx: UnboundedSender<LocalUpdate>,
    state: Arc<Mutex<State>>,
    queue: DownloadQueue<PathBuf>,
}

impl Worker {
    fn new(server: String, tx: UnboundedSender<LocalUpdate>) -> Self {
        let state = Arc::new(Mutex::new(State {
            jobs: Vec::new(),
            last: HashMap::new(),
            running: None,
            running_info: None,
            app_update: None,
            app_note: None,
        }));
        // The queue says when downloads start, wait and pause; progress comes from the installs.
        let (qtx, qstate) = (tx.clone(), state.clone());
        let mut opts = QueueOptions::new(|| 1);
        opts.on_change = Some(Box::new(move |items: Vec<QueueItem>| {
            let mut s = qstate.lock().unwrap_or_else(|e| e.into_inner());
            for item in items {
                if let Some(j) = s
                    .jobs
                    .iter_mut()
                    .find(|j| j.game_id == item.id && j.kind == JobKind::Install)
                {
                    j.state = match item.state {
                        QueueState::Queued => JobState::Queued,
                        QueueState::Waiting => JobState::Waiting(item.note.unwrap_or_else(|| "Waiting".into())),
                        QueueState::Running => JobState::Running,
                        QueueState::Paused => JobState::Paused,
                    };
                }
            }
            let _ = qtx.unbounded_send(LocalUpdate::Jobs(s.jobs.clone()));
        }));
        Self {
            server,
            tx,
            state,
            queue: DownloadQueue::new(opts),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn client(&self) -> Client {
        let token = TOKEN.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let c = Client::new(&self.server);
        match token {
            Some(t) => c.with_token(t),
            None => c,
        }
    }

    /// The client config shared with the `lootden` command line (install folder, 7-Zip...).
    fn config(&self) -> ClientConfig {
        load_config().unwrap_or_default()
    }

    fn send(&self, u: LocalUpdate) {
        let _ = self.tx.unbounded_send(u);
    }

    fn notice(&self, game_id: Option<&str>, text: impl Into<String>, error: bool) {
        self.send(LocalUpdate::Notice {
            game_id: game_id.map(String::from),
            text: text.into(),
            error,
        });
    }

    fn publish_jobs(&self) {
        let jobs = self.lock().jobs.clone();
        self.send(LocalUpdate::Jobs(jobs));
    }

    /// Starts (or replaces) a game's job line.
    fn begin(&self, id: &str, title: &str, kind: JobKind, state: JobState, step: &str) {
        // The game's last message no longer applies.
        self.notice(Some(id), "", false);
        {
            let mut s = self.lock();
            s.jobs.retain(|j| j.game_id != id);
            s.last.remove(id);
            s.jobs.push(Job {
                game_id: id.into(),
                title: title.into(),
                kind,
                state,
                step: step.into(),
                done: 0,
                total: 0,
                speed: None,
            });
        }
        self.publish_jobs();
    }

    fn update_job(&self, id: &str, f: impl FnOnce(&mut Job)) {
        {
            let mut s = self.lock();
            if let Some(j) = s.jobs.iter_mut().find(|j| j.game_id == id) {
                f(j);
            }
        }
        self.publish_jobs();
    }

    fn busy(&self, id: &str) -> bool {
        self.lock().jobs.iter().any(|j| j.game_id == id && j.active())
    }

    fn installed(&self) -> Vec<InstalledGame> {
        list_installed(&self.config().search_dirs())
    }

    fn find(&self, id: &str) -> Option<InstalledGame> {
        self.installed().into_iter().find(|g| g.game_id == id)
    }

    fn refresh(&self) {
        self.publish_app();
        let config = self.config();
        let games = list_installed(&config.search_dirs());
        let local = games
            .iter()
            .map(|g| LocalGame {
                game_id: g.game_id.clone(),
                title: g.title.clone(),
                dir: g.dir.to_string_lossy().into_owned(),
                platform: g.platform.clone(),
                version: g.version.clone(),
                needs_setup: g.needs_setup.flatten().is_some() && g.installed_dir.is_none(),
                executable: g.executable.clone(),
                runner: crate::runner_for(&g.game_id),
            })
            .collect();
        self.send(LocalUpdate::Installed(local));
        let dir = std::path::absolute(&config.install_dir).unwrap_or_else(|_| PathBuf::from(&config.install_dir));
        let dir_s = dir.to_string_lossy().to_lowercase();
        let free = list_drives()
            .into_iter()
            .filter(|d| dir_s.starts_with(&d.path.to_lowercase()))
            .max_by_key(|d| d.path.len())
            .map(|d| d.free_bytes);
        self.send(LocalUpdate::InstallDir {
            dir: dir.to_string_lossy().into_owned(),
            free,
        });
    }

    async fn report(&self, game_id: &str, event: &str, seconds: Option<u64>) {
        self.client()
            .report_activity(&Activity {
                game_id: game_id.into(),
                device: hostname(),
                event: event.into(),
                install_path: None,
                seconds,
                ended_at: None,
                moved: false,
            })
            .await;
    }

    async fn run(self, mut rx: UnboundedReceiver<LocalCommand>) {
        // Tells the server this PC is on and what it's playing; picks up Send to PC and
        // parents' messages from the answer.
        let w = self.clone();
        tokio::spawn(async move { w.heartbeat_loop().await });
        // Looks for a newer build of the app a minute after start, then twice a day.
        let w = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            loop {
                w.check_update(false).await;
                tokio::time::sleep(std::time::Duration::from_secs(12 * 3600)).await;
            }
        });
        while let Some(c) = rx.next().await {
            let w = self.clone();
            // Each command runs on its own: a long install mustn't hold up Play or Pause.
            tokio::spawn(async move { w.handle(c).await });
        }
    }

    async fn handle(&self, c: LocalCommand) {
        match c {
            LocalCommand::Refresh => self.refresh(),
            LocalCommand::Install { game_id, title } => self.install(game_id, title).await,
            LocalCommand::Pause(id) => {
                if let Err(e) = self.queue.pause(&id) {
                    self.notice(Some(&id), e.to_string(), true);
                }
            }
            LocalCommand::Resume(id) => {
                if let Err(e) = self.queue.resume(&id) {
                    self.notice(Some(&id), e.to_string(), true);
                }
            }
            LocalCommand::First(id) => {
                let _ = self.queue.move_to(&id, Move::Top);
            }
            LocalCommand::Cancel(id) => self.queue.cancel(&id),
            LocalCommand::Dismiss(id) => {
                self.lock().jobs.retain(|j| j.game_id != id || j.active());
                self.publish_jobs();
            }
            LocalCommand::Play(id) => self.play(id).await,
            LocalCommand::Stop(id) => {
                if let Some((running, stop)) = self.lock().running.clone()
                    && running == id
                {
                    stop.abort(Abort::Stopped);
                }
            }
            LocalCommand::Uninstall(id) => self.uninstall(id).await,
            LocalCommand::Verify { game_id, repair } => self.verify(game_id, repair).await,
            LocalCommand::RunSetup(id) => self.run_setup(id).await,
            LocalCommand::Apply(id) => self.apply(id).await,
            LocalCommand::StartWithWindows(on) => {
                if let Err(e) = setup::set_start_with_windows(&setup::names(), on) {
                    self.notice(None, format!("Couldn't change start-up: {e}"), true);
                }
                self.publish_app();
            }
            LocalCommand::CheckForUpdate => self.check_update(true).await,
            LocalCommand::RestartToUpdate => self.restart_to_update(),
            LocalCommand::SetRunner { game_id, runner } => {
                crate::set_runner(&game_id, &runner);
                self.refresh();
            }
            LocalCommand::GetProton => self.get_proton().await,
            LocalCommand::ScanStores => self.scan_stores().await,
            LocalCommand::SyncStardewMods => self.sync_stardew().await,
            LocalCommand::ListTruckMods => self.list_truck_mods().await,
            LocalCommand::InstallTruckMod { game, id } => self.install_truck_mod(&game, id).await,
            LocalCommand::RemoveTruckMod { game, id } => {
                use lootden_client::engine::truckmods;
                if let Some(g) = lootden_shared::truckmods::TruckGame::parse(&game) {
                    let dir = truckmods::truck_mods_folder(g, None);
                    match truckmods::remove_truck_mod(&dir, &format!("server:{id}")) {
                        Ok(()) => self.notice(None, "Removed the mod from this PC.", false),
                        Err(e) => self.notice(None, e.to_string(), true),
                    }
                }
                self.list_truck_mods().await;
            }
            LocalCommand::LaunchStore(url) => {
                // Only store launchers' own links, so nothing else can be run this way.
                if stores::is_store_launch_url(&url) {
                    crate::open_in_browser(&url);
                } else {
                    self.notice(None, "That isn't a store launcher's link", true);
                }
            }
            LocalCommand::SetHandheld(on) => {
                if self.lock().running.is_some() {
                    return self.notice(None, "Close the game first, then switch handheld mode.", true);
                }
                crate::set_handheld(on);
                // The window is made full screen (or not) when it opens: start again.
                if let Ok(me) = std::env::current_exe() {
                    let _ = std::process::Command::new(me).arg(&self.server).spawn();
                    std::process::exit(0);
                }
            }
            LocalCommand::OpenFolder(id) => match self.find(&id) {
                Some(g) => open_folder(g.installed_dir.as_deref().map(Path::new).unwrap_or(&g.dir)),
                None => self.notice(Some(&id), "It isn't installed on this PC", true),
            },
        }
    }

    /// Reports to `/api/me/presence` every so often (the server says how often): this PC's name
    /// and the game being played, for the family's Now Playing, parents' controls and the PCs
    /// page. The answer carries what others sent this PC: Send to PC installs, parents'
    /// messages and "close the game".
    async fn heartbeat_loop(&self) {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        loop {
            let wait = match self.heartbeat().await {
                Ok(secs) => secs.clamp(10, 600),
                Err(_) => 60,
            };
            tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
        }
    }

    async fn heartbeat(&self) -> Result<u64, String> {
        let client = self.client();
        let Some(token) = client.token() else {
            return Err("signed out".into());
        };
        let now = {
            let st = self.lock();
            st.running.clone().zip(st.running_info.clone())
        };
        let playing = match now {
            Some(((id, _), (title, started))) => {
                serde_json::json!([{ "gameId": id, "title": title, "startedAt": started, "source": "lootden" }])
            }
            None => serde_json::json!([]),
        };
        let free = list_drives()
            .into_iter()
            .map(|d| serde_json::json!({ "path": d.path, "freeBytes": d.free_bytes, "totalBytes": d.total_bytes }))
            .collect::<Vec<_>>();
        let mut body = serde_json::json!({
            "device": hostname(),
            "playing": playing,
            // The TS app's names: Node's platform ("win32", "linux") and the app version.
            "pc": { "disks": free, "platform": if cfg!(windows) { "win32" } else { std::env::consts::OS }, "appVersion": env!("CARGO_PKG_VERSION") },
        });
        if let Some(key) = crate::pc_key() {
            body["pcKey"] = key.into();
        }
        let res = reqwest::Client::new()
            .post(client.url("/api/me/presence"))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(res.status().to_string());
        }
        let v: serde_json::Value = res.json().await.map_err(|e| e.to_string())?;
        if let Some(key) = v["peerKey"].as_str() {
            crate::set_pc_key(key);
        }
        for cmd in v["commands"].as_array().cloned().unwrap_or_default() {
            self.pc_command(&cmd);
        }
        Ok(v["nextInSeconds"].as_u64().unwrap_or(30))
    }

    /// Something another person sent this PC.
    fn pc_command(&self, cmd: &serde_json::Value) {
        let s = |k: &str| cmd[k].as_str().unwrap_or_default().to_string();
        let from = s("from");
        match s("kind").as_str() {
            "message" => self.notice(None, format!("{from}: {}", s("text")), false),
            "close" => {
                let text = s("text");
                let note = if text.is_empty() {
                    String::new()
                } else {
                    format!(" {text}")
                };
                self.notice(
                    None,
                    format!("{from} is closing the game in a minute: save now!{note}"),
                    true,
                );
                let w = self.clone();
                let game = s("gameId");
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                    let running = w.lock().running.clone();
                    if let Some((id, stop)) = running
                        && (game.is_empty() || game == id)
                    {
                        stop.abort(Abort::Stopped);
                    }
                });
            }
            "install" => {
                let (id, title) = (s("gameId"), s("title"));
                if id.is_empty() {
                    return;
                }
                self.notice(None, format!("{from} sent {title} to this PC: installing it."), false);
                let w = self.clone();
                tokio::spawn(async move { w.install(id, title).await });
            }
            other => {
                self.notice(
                    None,
                    format!("{from} sent something this app can't do yet ({other})."),
                    false,
                );
            }
        }
    }

    /// Linux: downloads the newest Proton-GE build (checked against its SHA-512) for Windows games.
    async fn get_proton(&self) {
        self.notice(None, "Getting the newest Proton-GE…", false);
        let tools = tools_dir();
        let result = async {
            let releases = runners::list_runner_releases().await?;
            let newest = releases
                .first()
                .ok_or_else(|| lootden_client::engine::Error::failed("No Proton-GE release found"))?;
            runners::install_runner(&tools, newest).await
        }
        .await;
        match result {
            Ok(name) => self.notice(None, format!("{name} is ready for Windows games."), false),
            Err(e) => self.notice(None, format!("Couldn't get Proton-GE: {e}"), true),
        }
        self.refresh();
    }

    /// Makes Stardew Valley's Mods folder match the household's shared mods, then tells the server
    /// which mods this PC loads (the Stardew mods page compares PCs).
    async fn sync_stardew(&self) {
        use lootden_client::engine::stardew;
        // The game: a LootDen install, else where Steam or GOG put it.
        let dir = self
            .installed()
            .into_iter()
            .filter(|g| g.title.to_lowercase().contains("stardew"))
            .map(|g| g.installed_dir.map(PathBuf::from).unwrap_or(g.dir))
            .chain(stardew::stardew_default_dirs())
            .find_map(|d| stardew::find_stardew_dir(&d));
        let Some(dir) = dir else {
            return self.notice(
                None,
                "Stardew Valley isn't installed on this PC (or not where LootDen looks).",
                true,
            );
        };
        let Some(seven) = find_seven_zip(&self.config().seven_zip_path).ok().flatten() else {
            return self.notice(None, "7-Zip is needed to unpack mods; install it first.", true);
        };
        let client = self.client();
        let set: lootden_shared::stardewmods::StardewModSet = match client.get_json("/api/stardew-mods").await {
            Ok(v) => match serde_json::from_value(v) {
                Ok(s) => s,
                Err(e) => return self.notice(None, format!("Couldn't read the shared mods: {e}"), true),
            },
            Err(e) => return self.notice(None, format!("Couldn't get the shared mods: {}", e.message()), true),
        };
        self.notice(None, "Syncing Stardew mods…", false);
        let mods_dir = dir.join("Mods");
        let (c, s) = (client.clone(), seven.clone());
        let fetch = move |m: lootden_shared::stardewmods::StardewMod, into: PathBuf| {
            let (c, s) = (c.clone(), s.clone());
            async move { stardew::fetch_shared_mod(&c, &s, &m, &into).await }
        };
        match stardew::sync_stardew_mods(&mods_dir, &set.mods, false, fetch).await {
            Ok(r) => {
                let mut parts = Vec::new();
                for (n, what) in [
                    (r.added.len(), "added"),
                    (r.updated.len(), "updated"),
                    (r.switched_on.len(), "switched on"),
                    (r.switched_off.len(), "switched off"),
                ] {
                    if n > 0 {
                        parts.push(format!("{n} {what}"));
                    }
                }
                let summary = if parts.is_empty() {
                    "already up to date".to_string()
                } else {
                    parts.join(", ")
                };
                let failed = r
                    .failed
                    .iter()
                    .map(|(n, e)| format!("{n}: {e}"))
                    .collect::<Vec<_>>()
                    .join("; ");
                if failed.is_empty() {
                    self.notice(None, format!("Stardew mods: {summary}."), false);
                } else {
                    self.notice(None, format!("Stardew mods: {summary}. Failed: {failed}"), true);
                }
            }
            Err(e) => return self.notice(None, format!("Couldn't sync Stardew mods: {e}"), true),
        }
        // What SMAPI will load here, for the Stardew mods page.
        let mods: Vec<serde_json::Value> = stardew::scan_stardew_mods(&mods_dir)
            .into_iter()
            .filter(|m| m.enabled)
            .map(|m| serde_json::json!({ "uniqueId": m.unique_id, "name": m.name, "version": m.version }))
            .collect();
        let _ = client
            .send_json(
                "PUT",
                "/api/stardew-mods/report",
                Some(&serde_json::json!({ "device": hostname(), "mods": mods })),
            )
            .await;
    }

    /// The household's truck mods for both games, marked when they're in this PC's mod folder.
    async fn list_truck_mods(&self) {
        use lootden_client::engine::truckmods;
        use lootden_shared::truckmods::{TruckGame, TruckMod};
        let client = self.client();
        let mut rows = Vec::new();
        for game in [TruckGame::Ats, TruckGame::Ets2] {
            let Ok(v) = client.get_json(&format!("/api/truck-mods?game={}", game.id())).await else {
                continue;
            };
            let mods: Vec<TruckMod> = serde_json::from_value(v).unwrap_or_default();
            let here: Vec<Option<i64>> = truckmods::list_truck_mods(&truckmods::truck_mods_folder(game, None))
                .into_iter()
                .map(|m| m.server_id)
                .collect();
            rows.extend(mods.into_iter().map(|m| lootden_ui::local::TruckModRow {
                game: game.id().into(),
                installed: here.contains(&Some(m.id)),
                id: m.id,
                title: m.title,
            }));
        }
        self.send(LocalUpdate::TruckMods(rows));
    }

    /// Downloads one of the household's truck mods and puts it in the game's mod folder.
    async fn install_truck_mod(&self, game: &str, id: i64) {
        use lootden_client::engine::truckmods;
        use lootden_shared::truckmods::{TruckGame, TruckMod};
        let Some(g) = TruckGame::parse(game) else { return };
        let client = self.client();
        let mods: Vec<TruckMod> = match client.get_json(&format!("/api/truck-mods?game={game}")).await {
            Ok(v) => serde_json::from_value(v).unwrap_or_default(),
            Err(e) => return self.notice(None, e.message(), true),
        };
        let Some(m) = mods.into_iter().find(|m| m.id == id) else {
            return;
        };
        let work = std::env::temp_dir().join(format!("lootden-truck-{id}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&work);
        let file = work.join(m.file_name.replace(['/', '\\'], "_"));
        let result = async {
            let mut req = reqwest::Client::new().get(client.url(&format!("/api/truck-mods/{id}/file")));
            if let Some(t) = client.token() {
                req = req.bearer_auth(t);
            }
            let res = req.send().await.map_err(|e| e.to_string())?;
            if !res.status().is_success() {
                return Err(format!("The server answered {}", res.status()));
            }
            std::fs::write(&file, res.bytes().await.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
            let seven = find_seven_zip(&self.config().seven_zip_path).ok().flatten();
            truckmods::install_truck_mod(
                &file,
                &truckmods::truck_mods_folder(g, None),
                truckmods::TruckModInfo {
                    server_id: Some(m.id),
                    title: &m.title,
                    file_name: &m.file_name,
                    source_url: m.source_url.as_deref(),
                },
                seven.as_ref(),
            )
            .await
            .map_err(|e| e.to_string())
        }
        .await;
        let _ = std::fs::remove_dir_all(&work);
        match result {
            Ok(_) => self.notice(
                None,
                format!("{} is in the {} mod folder.", m.title, game.to_uppercase()),
                false,
            ),
            Err(e) => self.notice(None, format!("Couldn't put {} on this PC: {e}", m.title), true),
        }
        self.list_truck_mods().await;
    }

    /// Looks for other stores' games on this PC (off the UI thread: it reads many files).
    async fn scan_stores(&self) {
        let found = tokio::task::spawn_blocking(|| stores::scan_store_games(&[], &[]))
            .await
            .unwrap_or_default();
        let mut games: Vec<lootden_ui::local::StoreGame> = found
            .into_iter()
            .map(|g| lootden_ui::local::StoreGame {
                store: g.store.unwrap_or(g.addon),
                title: g.title,
                install_dir: g.install_dir,
                launch_url: g.launch_url,
            })
            .collect();
        games.sort_by_key(|g| g.title.to_lowercase());
        self.send(LocalUpdate::StoreGames(games));
    }

    /// The app's own state for Settings, This PC.
    fn publish_app(&self) {
        let names = setup::names();
        let (update, note) = {
            let s = self.lock();
            (s.app_update.clone(), s.app_note.clone())
        };
        self.send(LocalUpdate::App(AppState {
            version: env!("CARGO_PKG_VERSION").into(),
            installed: setup::running_installed(&names) || update::appimage().is_some(),
            start_with_windows: setup::starts_with_windows(&names),
            handheld: crate::handheld(),
            linux: !cfg!(windows),
            runners: if cfg!(windows) {
                Vec::new()
            } else {
                runners::installed_runners(&tools_dir())
            },
            update,
            update_note: note,
        }));
    }

    fn app_note(&self, note: impl Into<String>) {
        self.lock().app_note = Some(note.into());
        self.publish_app();
    }

    /// Looks on the server for a newer build and downloads it beside the program. Only the
    /// installed copy updates itself; `manual` says so when it isn't, and when there's nothing.
    async fn check_update(&self, manual: bool) {
        let names = setup::names();
        let Some(exe) =
            update::appimage().or_else(|| setup::installed_exe(&names).filter(|_| setup::running_installed(&names)))
        else {
            if manual {
                self.app_note("Only a copy installed with the setup program updates itself.");
            }
            return;
        };
        if self.lock().app_update.as_ref().is_some_and(|(_, ready)| *ready) {
            return self.publish_app();
        }
        let client = self.client();
        match update::check(&client).await {
            Ok(None) => {
                if manual {
                    self.app_note("LootDen is up to date.");
                }
            }
            Ok(Some(a)) => {
                self.lock().app_update = Some((a.version.clone(), false));
                self.publish_app();
                match update::download(&client, &a, &exe).await {
                    Ok(_) => {
                        self.lock().app_update = Some((a.version.clone(), true));
                        self.app_note(format!("LootDen {} is ready: restart to update.", a.version));
                    }
                    Err(e) => {
                        self.lock().app_update = None;
                        self.app_note(format!("Couldn't download LootDen {}: {e}", a.version));
                    }
                }
            }
            Err(e) => {
                if manual {
                    self.app_note(format!("Couldn't check for updates: {e}"));
                }
            }
        }
    }

    fn restart_to_update(&self) {
        let names = setup::names();
        let Some(exe) = update::appimage().or_else(|| setup::installed_exe(&names)) else {
            return;
        };
        if self.lock().running.is_some() {
            return self.notice(None, "Close the game first, then restart to update.", true);
        }
        match update::swap_and_restart(&exe, std::slice::from_ref(&self.server)) {
            Ok(()) => std::process::exit(0),
            Err(e) => self.app_note(format!("Couldn't update: {e}")),
        }
    }

    async fn install(&self, id: String, title: String) {
        if self.busy(&id) {
            return;
        }
        // A lootden://install link knows only the id.
        let title = if title.is_empty() {
            match self.client().game(&id).await {
                Ok(g) => g.summary.title,
                Err(e) => return self.notice(Some(&id), e.message(), true),
            }
        } else {
            title
        };
        let config = self.config();
        let dir = PathBuf::from(&config.install_dir);
        let mut opts = InstallOptions::new(std::path::absolute(&dir).unwrap_or(dir));
        opts.keep_archives = config.keep_archives;
        opts.seven_zip_path = config.seven_zip_path.clone();
        let w = self.clone();
        let pid = id.clone();
        opts.on_event = Some(Arc::new(move |e: InstallEvent| w.install_event(&pid, e)));
        self.begin(&id, &title, JobKind::Install, JobState::Queued, "Queued");
        let client = self.client();
        let run_id = id.clone();
        let added = self.queue.add(&id, &title, move |signal| {
            let mut opts = opts.clone();
            opts.signal = Some(signal);
            let client = client.clone();
            let id = run_id.clone();
            async move { install_game(&client, &id, &opts).await }
        });
        let done = match added {
            Ok(f) => f.await,
            Err(e) => Err(e),
        };
        match done {
            Ok(dir) => {
                self.update_job(&id, |j| {
                    j.state = JobState::Done;
                    j.step = format!("Installed in {}", dir.display());
                    j.done = j.total;
                    j.speed = None;
                });
                self.refresh();
            }
            Err(e) if e.abort() == Some(Abort::Cancelled) => {
                self.lock().jobs.retain(|j| j.game_id != id);
                self.publish_jobs();
            }
            Err(e) => self.update_job(&id, |j| {
                j.state = JobState::Failed(e.to_string());
                j.speed = None;
            }),
        }
    }

    fn install_event(&self, id: &str, e: InstallEvent) {
        match e {
            InstallEvent::Start { .. } => self.update_job(id, |j| j.step = "Starting".into()),
            InstallEvent::Download {
                file,
                index,
                count,
                received,
                total,
            } => {
                // At most a few updates a second: each one redraws the page.
                let speed = {
                    let mut s = self.lock();
                    let now = Instant::now();
                    match s.last.get(id).copied() {
                        Some((t, _)) if now.duration_since(t).as_millis() < 250 && received < total => return,
                        Some((t, before)) => {
                            let secs = now.duration_since(t).as_secs_f64().max(0.001);
                            s.last.insert(id.into(), (now, received));
                            Some((received.saturating_sub(before) as f64 / secs) as u64)
                        }
                        None => {
                            s.last.insert(id.into(), (now, received));
                            None
                        }
                    }
                };
                let name = file.rsplit(['/', '\\']).next().unwrap_or(&file).to_string();
                self.update_job(id, |j| {
                    j.state = JobState::Running;
                    j.step = if count > 1 {
                        format!("Downloading {name} ({} of {count})", index + 1)
                    } else {
                        format!("Downloading {name}")
                    };
                    j.done = received;
                    j.total = total;
                    if speed.is_some() {
                        j.speed = speed;
                    }
                });
            }
            InstallEvent::Downloaded { .. } => {}
            InstallEvent::Extract { archive } => self.update_job(id, |j| {
                j.step = format!("Unpacking {archive}");
                j.speed = None;
            }),
            InstallEvent::Removed { .. } => self.update_job(id, |j| j.step = "Tidying up".into()),
            InstallEvent::Warning { message } => self.notice(Some(id), message, false),
            InstallEvent::Done { .. } => {}
        }
    }

    async fn play(&self, id: String) {
        if self.lock().running.is_some() {
            self.notice(Some(&id), "Another game is running", true);
            return;
        }
        let Some(g) = self.find(&id) else {
            return self.notice(Some(&id), "It isn't installed on this PC", true);
        };
        if g.platform != "pc" {
            return self.notice(
                Some(&id),
                format!(
                    "{} is a {} game; emulated games can't be played from this app yet",
                    g.title, g.platform
                ),
                true,
            );
        }
        if g.needs_setup.flatten().is_some() && g.installed_dir.is_none() {
            return self.notice(
                Some(&id),
                format!("{} is still an installer. Use Run installer first.", g.title),
                true,
            );
        }
        let home = g
            .installed_dir
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| g.dir.clone());
        let exe = match g.executable.clone() {
            Some(e) => e,
            None => match find_executable(&home, &g.title, Os::current()) {
                Some(found) => {
                    let rel = relative_to(&g.dir, &home.join(&found));
                    let _ = save_executable(&g.dir, &rel);
                    rel
                }
                None => {
                    return self.notice(
                        Some(&id),
                        format!("No program to start {} was found in its folder", g.title),
                        true,
                    );
                }
            },
        };
        let client = self.client();
        // Play time limits: refuse when time's up, warn as it runs out, close it at a hard stop.
        let allowance = fetch_allowance(&client).await.filter(|a| a.limited);
        if let Some(a) = &allowance
            && !a.can_play
        {
            return self.notice(
                Some(&id),
                a.reason.clone().unwrap_or_else(|| "No play time left today".into()),
                true,
            );
        }
        let stop = Signal::new();
        {
            let mut st = self.lock();
            st.running = Some((id.clone(), stop.clone()));
            st.running_info = Some((g.title.clone(), lootden_client::engine::now_iso()));
        }
        self.send(LocalUpdate::Running(Some(id.clone())));
        let saves = self.restore_newer_saves(&client, &g).await;
        let watcher = allowance.map(|a| {
            let (c, s, w, gid) = (client.clone(), stop.clone(), self.clone(), id.clone());
            watch_play_time(
                a,
                Arc::new(move || {
                    let c = c.clone();
                    Box::pin(async move { fetch_allowance(&c).await })
                }),
                Arc::new(move |e| match e {
                    PlayEvent::Warn(m) => w.notice(None, format!("{m} min of play time left"), false),
                    PlayEvent::TimeUp(Some(g)) => w.notice(
                        None,
                        format!("Play time is up. The game closes in {g} s: save now!"),
                        true,
                    ),
                    PlayEvent::TimeUp(None) => w.notice(None, "Play time is up.", true),
                    PlayEvent::Stop => {
                        let _ = &gid;
                        s.abort(Abort::Stopped);
                    }
                }),
            )
        });
        let mut launch = LaunchOptions::default();
        // Linux: a Windows game starts through the chosen Proton build (else the newest one
        // installed, else Wine), each game in its own prefix.
        if !cfg!(windows) && exe.to_lowercase().ends_with(".exe") {
            let tools = tools_dir();
            let runner = crate::runner_for(&id)
                .or_else(|| runners::installed_runners(&tools).into_iter().next())
                .unwrap_or_else(|| runners::WINE.into());
            let _ = std::fs::create_dir_all(runners::prefix_dir(&tools, &id));
            let gid = id.clone();
            launch.runner = Some(Arc::new(move |full: &str| {
                runners::runner_command(&tools, &runner, &gid, full, steam_dir().as_deref())
                    .unwrap_or_else(|_| ("wine".into(), vec![full.into()], Vec::new()))
            }));
        }
        let result = launch_and_track(&g.dir, &exe, Some(&stop), &launch).await;
        if let Some(w) = watcher {
            w.abort();
        }
        {
            let mut st = self.lock();
            st.running = None;
            st.running_info = None;
        }
        self.send(LocalUpdate::Running(None));
        match result {
            Ok(seconds) => {
                self.report(&id, "played", Some(seconds)).await;
                let mins = (seconds as f64 / 60.0).round();
                let backed = match saves {
                    Some((seven, dir)) => match backup_saves(&client, &seven, &id, &dir, &hostname()).await {
                        Ok(_) => " Saves backed up.",
                        Err(e) => {
                            self.notice(None, format!("Couldn't back up {}'s saves: {e}", g.title), true);
                            ""
                        }
                    },
                    None => "",
                };
                self.notice(Some(&id), format!("Played for {mins} min.{backed}"), false);
            }
            Err(e) => self.notice(Some(&id), format!("Couldn't start {}: {e}", g.title), true),
        }
    }

    /// Before playing: when the newest save backup on the server came from another PC, put it
    /// in place (the old saves are kept beside it). Answers what's needed to back up after
    /// playing, when the game has a save location.
    async fn restore_newer_saves(
        &self,
        client: &Client,
        g: &InstalledGame,
    ) -> Option<(lootden_client::engine::extractor::SevenZip, PathBuf)> {
        let detail = client.game(&g.game_id).await.ok()?;
        let template = detail.save_path?;
        let dir = expand_save_path(&template, &g.dir).ok()?;
        let seven = find_seven_zip(&self.config().seven_zip_path).ok().flatten()?;
        if let Ok(backups) = list_saves(client, &g.game_id).await
            && let Some(newest) = backups.first()
            && newest.device.as_deref().is_some_and(|d| d != hostname())
            && newer_than_folder(&newest.created_at, &dir)
        {
            match restore_saves(client, &seven, &g.game_id, newest.id, &dir).await {
                Ok(_) => self.notice(
                    Some(&g.game_id),
                    format!(
                        "Restored your saves from {}",
                        newest.device.clone().unwrap_or_else(|| "another PC".into())
                    ),
                    false,
                ),
                Err(e) => self.notice(Some(&g.game_id), format!("Couldn't restore saves: {e}"), true),
            }
        }
        Some((seven, dir))
    }

    async fn uninstall(&self, id: String) {
        if self.busy(&id) || self.lock().running.as_ref().is_some_and(|(r, _)| *r == id) {
            return;
        }
        let Some(g) = self.find(&id) else { return };
        self.begin(&id, &g.title, JobKind::Uninstall, JobState::Running, "Removing");
        let w = self.clone();
        let pid = id.clone();
        let progress = Arc::new(move |p: lootden_client::engine::installed::DeleteProgress| {
            w.update_job(&pid, |j| {
                j.done = p.done;
                j.total = p.total;
            })
        });
        match uninstall_game(&g.dir, Some(progress)).await {
            Ok(_) => {
                self.report(&id, "uninstalled", None).await;
                self.lock().jobs.retain(|j| j.game_id != id);
                self.publish_jobs();
                self.notice(Some(&id), format!("Removed {}", g.title), false);
            }
            Err(e) => self.update_job(&id, |j| j.state = JobState::Failed(e.to_string())),
        }
        self.refresh();
    }

    async fn verify(&self, id: String, repair: bool) {
        if self.busy(&id) {
            return;
        }
        let Some(g) = self.find(&id) else { return };
        let client = self.client();
        self.begin(&id, &g.title, JobKind::Verify, JobState::Running, "Checking files");
        let w = self.clone();
        let pid = id.clone();
        let mut last = Instant::now();
        let mut on_progress = move |done: usize, total: usize| {
            if last.elapsed().as_millis() > 250 || done == total {
                last = Instant::now();
                w.update_job(&pid, |j| {
                    j.done = done as u64;
                    j.total = total as u64;
                });
            }
        };
        let r = match verify_game(Some(&client), &id, &g.dir, &mut on_progress).await {
            Ok(r) => r,
            Err(e) => return self.update_job(&id, |j| j.state = JobState::Failed(e.to_string())),
        };
        let broken: Vec<String> = r.missing.iter().chain(&r.changed).cloned().collect();
        if broken.is_empty() {
            self.update_job(&id, |j| {
                j.state = JobState::Done;
                j.step = format!("All {} files are fine", r.checked);
            });
            return;
        }
        if !repair {
            self.lock().jobs.retain(|j| j.game_id != id);
            self.publish_jobs();
            self.notice(
                Some(&id),
                format!(
                    "{} missing and {} changed of {} files. Repair downloads them again.",
                    r.missing.len(),
                    r.changed.len(),
                    r.checked
                ),
                true,
            );
            return;
        }
        let opts = RepairOptions {
            seven_zip_path: self.config().seven_zip_path,
            ..Default::default()
        };
        let w = self.clone();
        let pid = id.clone();
        let mut on_repair = move |step: &str, done: Option<u64>, total: Option<u64>| {
            let step = step.to_string();
            w.update_job(&pid, |j| {
                j.step = step;
                j.done = done.unwrap_or(0);
                j.total = total.unwrap_or(0);
            })
        };
        match repair_game(&client, &id, &g.dir, &broken, &opts, &mut on_repair).await {
            Ok(n) => self.update_job(&id, |j| {
                j.state = JobState::Done;
                j.step = format!("Repaired {n} file(s)");
            }),
            Err(e) => self.update_job(&id, |j| j.state = JobState::Failed(e.to_string())),
        }
    }

    async fn run_setup(&self, id: String) {
        if self.busy(&id) {
            return;
        }
        let Some(g) = self.find(&id) else { return };
        if !cfg!(windows) {
            return self.notice(
                Some(&id),
                "Running installers needs Windows. On Linux, run it with Wine yourself from Open folder.",
                true,
            );
        }
        let Some(seven) = find_seven_zip(&self.config().seven_zip_path).ok().flatten() else {
            return self.notice(Some(&id), "7-Zip is needed to run disc images; install it first", true);
        };
        self.begin(
            &id,
            &g.title,
            JobKind::Setup,
            JobState::Running,
            "Starting the installer",
        );
        let target = g.dir.join("Installed");
        let run: lootden_client::engine::prepare::RunInstaller = Arc::new(|setup, target, args| {
            Box::pin(async move {
                let dir = setup.parent().map(Path::to_path_buf).unwrap_or_default();
                let args = if args.is_empty() {
                    installer_args(&setup, &target)
                } else {
                    args
                };
                tokio::process::Command::new(&setup)
                    .args(&args)
                    .current_dir(dir)
                    .status()
                    .await?;
                Ok(())
            })
        });
        let w = self.clone();
        let pid = id.clone();
        let on_step = move |s: &str| {
            let s = s.to_string();
            w.update_job(&pid, |j| j.step = s)
        };
        let how = run_local_setup(&g.dir, &target, &seven, run, &on_step).await;
        let result = how.and_then(|how| {
            let folder = target.clone();
            let empty = std::fs::read_dir(&folder)
                .map(|mut d| d.next().is_none())
                .unwrap_or(true);
            if empty {
                return Err(lootden_client::engine::Error::failed(format!(
                    "{} is empty; the installer didn't finish (or installed somewhere else)",
                    folder.display()
                )));
            }
            let exe = find_executable(&folder, &g.title, Os::current()).map(|x| relative_to(&g.dir, &folder.join(x)));
            save_manifest(
                &g.dir,
                serde_json::json!({
                    "installedDir": folder.to_string_lossy(),
                    "executable": exe,
                    "exeStamp": null,
                    "setupAt": lootden_client::engine::now_iso(),
                }),
            )?;
            Ok((how, folder))
        });
        match result {
            Ok((how, folder)) => self.update_job(&id, |j| {
                j.state = JobState::Done;
                j.step = match how {
                    LocalSetup::Copied => format!("Copied the game into {}. Press Play to start it.", folder.display()),
                    LocalSetup::Installed => format!("Installed in {}. Press Play to start it.", folder.display()),
                };
            }),
            Err(e) => self.update_job(&id, |j| j.state = JobState::Failed(e.to_string())),
        }
        self.refresh();
    }

    async fn apply(&self, update_id: String) {
        if self.busy(&update_id) {
            return;
        }
        let client = self.client();
        let detail = match client.game(&update_id).await {
            Ok(d) => d,
            Err(e) => return self.notice(Some(&update_id), e.message(), true),
        };
        let Some(base) = detail.summary.base_game_id.clone() else {
            return self.notice(Some(&update_id), "Its game isn't on the server", true);
        };
        let Some(local) = self.find(&base) else {
            return self.notice(Some(&update_id), "Install the game first", true);
        };
        self.begin(
            &update_id,
            &detail.summary.title,
            JobKind::Update,
            JobState::Running,
            "Starting",
        );
        let config = self.config();
        let mut opts = ApplyUpdateOptions::new(std::env::temp_dir().join("lootden-updates"));
        opts.seven_zip_path = config.seven_zip_path.clone();
        let (w, pid) = (self.clone(), update_id.clone());
        opts.on_event = Some(Arc::new(move |e: InstallEvent| w.install_event(&pid, e)));
        opts.run_installer = Some(Arc::new(|setup, _target, args| {
            Box::pin(async move {
                let dir = setup.parent().map(Path::to_path_buf).unwrap_or_default();
                tokio::process::Command::new(&setup)
                    .args(&args)
                    .current_dir(dir)
                    .status()
                    .await?;
                Ok(())
            })
        }));
        match apply_update(&client, &update_id, &local, &opts).await {
            Ok(r) => {
                let v = r.version.map(|v| format!("; now v{v}")).unwrap_or_default();
                let what = if r.mode == "files" {
                    format!("{} file(s) replaced, {} added{v}", r.replaced, r.added)
                } else {
                    format!("ran its setup{v}")
                };
                self.update_job(&update_id, |j| {
                    j.state = JobState::Done;
                    j.step = format!("Applied to {}: {what}", local.title);
                    j.speed = None;
                });
            }
            Err(e) => self.update_job(&update_id, |j| {
                j.state = JobState::Failed(e.to_string());
                j.speed = None;
            }),
        }
        self.refresh();
    }
}

/// Whether a backup made at `iso` is newer than everything in the save folder (or the folder
/// is missing): then it came from playing on another PC since.
fn newer_than_folder(iso: &str, dir: &Path) -> bool {
    let Ok(made) = iso.parse::<jiff::Timestamp>() else {
        return false;
    };
    let mut newest: Option<std::time::SystemTime> = None;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                stack.push(e.path());
            } else if let Ok(t) = m.modified() {
                newest = Some(newest.map_or(t, |n| n.max(t)));
            }
        }
    }
    match newest {
        None => true,
        Some(t) => {
            let ms = t
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            made.as_millisecond() > ms
        }
    }
}

/// `path` relative to `base`, with forward slashes as the manifest keeps it.
fn relative_to(base: &Path, path: &Path) -> String {
    path.strip_prefix(base)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.to_string_lossy().into_owned())
}

fn open_folder(dir: &Path) {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(program).arg(dir).spawn();
}

/// Where the app keeps its tools (Proton builds, game prefixes): beside the `lootden` CLI's
/// settings, as the TS app's tools folder.
fn tools_dir() -> PathBuf {
    lootden_client::engine::config::config_dir().join("tools")
}

/// Steam's folder on Linux, which Proton likes to be told about (any folder works without it).
fn steam_dir() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    [
        ".steam/steam",
        ".local/share/Steam",
        ".var/app/com.valvesoftware.Steam/.local/share/Steam",
    ]
    .iter()
    .map(|p| home.join(p))
    .find(|p| p.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_inside_the_game_folder_are_relative() {
        let base = Path::new("C:/Games/Portal 2");
        assert_eq!(
            relative_to(base, &base.join("Installed").join("portal2.exe")),
            "Installed/portal2.exe"
        );
        assert_eq!(relative_to(base, Path::new("D:/x.exe")), "D:/x.exe");
    }

    #[test]
    fn a_backup_is_newer_than_a_missing_folder() {
        assert!(newer_than_folder(
            "2026-01-01T00:00:00.000Z",
            Path::new("Z:/does/not/exist")
        ));
        assert!(!newer_than_folder("not a time", Path::new("Z:/does/not/exist")));
        let dir = std::env::temp_dir().join(format!("lootden-saves-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("slot1.sav"), b"x").unwrap();
        assert!(!newer_than_folder("2000-01-01T00:00:00.000Z", &dir));
        assert!(newer_than_folder("2999-01-01T00:00:00.000Z", &dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
