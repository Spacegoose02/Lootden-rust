//! The Android side of `lootden_ui::local`: installs, playing and removing console games on
//! this handheld, as the TS Android app's AppCore.kt did for its web page. The UI sends
//! [`LocalCommand`]s; this answers with [`LocalUpdate`]s. Installs run one at a time, like the
//! TS app's.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt;
use lootden_client::engine::{Abort, Signal, now_iso};
use lootden_client::{Activity, Client};
use lootden_ui::local::{AppState, Job, JobKind, JobState, LocalCommand, LocalGame, LocalUpdate, set_local_bridge};

use crate::android;
use crate::app::{save_settings, with_settings};
use crate::emulators::{self, Device};
use crate::install::{self, Installed, Library, Progress};
use crate::{apk, presence, ps3, saves, update};

/// Moonlight and its forks, for streaming PC games from a PC with Sunshine.
const MOONLIGHT: &[&str] = &[
    "com.limelight",
    "com.limelight.root",
    "com.limelight.unofficial",
    "com.alkaidlab.sdream",
];

static TOKEN: Mutex<Option<String>> = Mutex::new(None);

/// Keeps the current sign-in for the worker's requests (it changes on sign-in and sign-out).
pub fn set_token(token: Option<&str>) {
    *TOKEN.lock().unwrap_or_else(|e| e.into_inner()) = token.map(String::from);
}

/// Hands the UI its channels and starts the worker. Once per process.
pub fn start(rt: &tokio::runtime::Handle, server: String, files: PathBuf) {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let (commands, rx) = unbounded();
        let (tx, updates) = unbounded();
        set_local_bridge(commands, updates);
        let w = Worker {
            server,
            library: Arc::new(Library::new(&files)),
            files,
            tx,
            state: Arc::new(Mutex::new(State::default())),
        };
        rt.spawn(w.run(rx));
    });
}

#[derive(Default)]
struct State {
    jobs: Vec<Job>,
    cancels: HashMap<String, Signal>,
    /// The game started from LootDen.
    session: Option<Session>,
    /// The app's version and update, for Settings, This PC and the dock.
    app: AppState,
    /// A downloaded newer APK of the app.
    update_apk: Option<PathBuf>,
}

/// A RetroArch game's ROM and its save files' times before playing.
type SavesBefore = Option<(PathBuf, BTreeMap<PathBuf, u128>)>;

struct Session {
    game_id: String,
    started: Instant,
    started_at: String,
    /// LootDen's resume count when the game started: a higher count means the player is back.
    resumes: i32,
    /// RetroArch's saves before playing, to back up the one that changed.
    saves_before: SavesBefore,
}

#[derive(Clone)]
struct Worker {
    server: String,
    library: Arc<Library>,
    /// The app's private files folder.
    files: PathBuf,
    tx: UnboundedSender<LocalUpdate>,
    state: Arc<Mutex<State>>,
}

fn local_game(g: &Installed) -> LocalGame {
    LocalGame {
        game_id: g.game_id.clone(),
        title: g.title.clone(),
        dir: g.dir.clone(),
        platform: g.platform.clone(),
        version: g.version.clone(),
        needs_setup: false,
        executable: Some(g.rom.clone()),
        runner: None,
    }
}

impl Worker {
    fn client(&self) -> Client {
        let c = Client::new(self.server.clone());
        match TOKEN.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            Some(t) => c.with_token(t),
            None => c,
        }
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

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn update_job(&self, game_id: &str, f: impl FnOnce(&mut Job)) {
        let jobs = {
            let mut s = self.state();
            if let Some(j) = s.jobs.iter_mut().find(|j| j.game_id == game_id) {
                f(j);
            }
            s.jobs.clone()
        };
        self.send(LocalUpdate::Jobs(jobs));
    }

    /// Where new games go: the folder picked, else `ROMs` on shared storage.
    fn install_dir(&self, device: &Device) -> PathBuf {
        let picked = with_settings(|s| s.install_dir.clone());
        if picked.is_empty() {
            PathBuf::from(&device.sdcard).join("ROMs")
        } else {
            PathBuf::from(picked)
        }
    }

    fn device(&self) -> Device {
        let mut pkgs = emulators::all_packages();
        pkgs.extend_from_slice(MOONLIGHT);
        android::device(&pkgs).unwrap_or_default()
    }

    fn refresh(&self) {
        let games: Vec<LocalGame> = self.library.all().iter().map(local_game).collect();
        self.send(LocalUpdate::Installed(games));
        let dir = self.install_dir(&self.device());
        let free = fs4::available_space(&dir)
            .or_else(|_| fs4::available_space(dir.parent().unwrap_or(&dir)))
            .ok();
        self.send(LocalUpdate::InstallDir {
            dir: dir.to_string_lossy().into_owned(),
            free,
        });
        let running = self.state().session.as_ref().map(|s| s.game_id.clone());
        self.send(LocalUpdate::Running(running));
    }

    async fn run(self, mut rx: UnboundedReceiver<LocalCommand>) {
        self.state().app = AppState {
            version: android::version_name(),
            installed: true,
            ..Default::default()
        };
        self.publish_app();
        // At start-up: a newer APK on the server is downloaded, ready to install.
        let w = self.clone();
        tokio::spawn(async move { w.check_update(false).await });
        // The heartbeat: Playing now, this handheld on the PCs page, messages from parents.
        let w = self.clone();
        tokio::spawn(async move {
            let mut handled = HashSet::new();
            loop {
                let next = w.beat(&mut handled).await;
                tokio::time::sleep(Duration::from_secs(next)).await;
            }
        });
        while let Some(c) = rx.next().await {
            match c {
                LocalCommand::Refresh => {
                    self.forget_removed().await;
                    self.refresh();
                }
                LocalCommand::Install { game_id, title } => self.install(game_id, title),
                LocalCommand::Cancel(id) | LocalCommand::Pause(id) => {
                    if let Some(s) = self.state().cancels.get(&id) {
                        s.abort(Abort::Cancelled);
                    }
                }
                LocalCommand::Resume(_) | LocalCommand::First(_) => {}
                LocalCommand::Play(id) => self.play(&id).await,
                LocalCommand::Stop(id) => self.end_session(Some(&id)).await,
                LocalCommand::Uninstall(id) => self.uninstall(&id).await,
                LocalCommand::OpenFolder(id) => {
                    if let Some(g) = self.library.get(&id) {
                        self.notice(Some(&id), format!("Files are in {}", g.dir), false);
                    }
                }
                LocalCommand::Dismiss(id) => {
                    let jobs = {
                        let mut s = self.state();
                        s.jobs.retain(|j| j.game_id != id || j.active());
                        s.jobs.clone()
                    };
                    self.send(LocalUpdate::Jobs(jobs));
                }
                LocalCommand::Verify { game_id, .. } => {
                    self.notice(Some(&game_id), "Check files isn't in the Android app yet.", false)
                }
                LocalCommand::RunSetup(id) | LocalCommand::Apply(id) => {
                    self.notice(Some(&id), "That's for PC games, on a PC's LootDen app.", true)
                }
                LocalCommand::CheckForUpdate => {
                    let w = self.clone();
                    tokio::spawn(async move { w.check_update(true).await });
                }
                LocalCommand::RestartToUpdate => {
                    let w = self.clone();
                    tokio::spawn(async move { w.install_update().await });
                }
                LocalCommand::StartWithWindows(_)
                | LocalCommand::SetHandheld(_)
                | LocalCommand::SetRunner { .. }
                | LocalCommand::GetProton
                | LocalCommand::LaunchStore(_)
                | LocalCommand::ScanStores
                | LocalCommand::SyncStardewMods
                | LocalCommand::ListTruckMods
                | LocalCommand::InstallTruckMod { .. }
                | LocalCommand::RemoveTruckMod { .. } => {}
            }
        }
    }

    fn install(&self, game_id: String, title: String) {
        if self.state().jobs.iter().any(|j| j.game_id == game_id && j.active()) {
            return;
        }
        if !android::storage_allowed() {
            android::ask_storage();
            self.notice(
                Some(&game_id),
                "Turn on \"Allow access to manage all files\" for LootDen, so your emulators can open the games it downloads. Then press Install again.",
                true,
            );
            return;
        }
        let signal = Signal::new();
        {
            let mut s = self.state();
            s.jobs.retain(|j| j.game_id != game_id);
            s.jobs.push(Job {
                game_id: game_id.clone(),
                title: title.clone(),
                kind: JobKind::Install,
                state: JobState::Queued,
                step: "Waiting".into(),
                done: 0,
                total: 0,
                speed: None,
            });
            s.cancels.insert(game_id.clone(), signal.clone());
        }
        self.notice(Some(&game_id), "", false);
        self.update_job(&game_id, |_| {});
        let w = self.clone();
        tokio::spawn(async move {
            // One install at a time: the handheld's Wi-Fi and SD card are the limit.
            static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            let _turn = ONE.lock().await;
            let device = w.device();
            let dir = w.install_dir(&device);
            let id = game_id.clone();
            let last = Mutex::new((Instant::now(), 0u64));
            let progress = {
                let w = w.clone();
                move |p: Progress| match p {
                    Progress::Start { total, .. } => w.update_job(&id, |j| {
                        j.state = JobState::Running;
                        j.total = total;
                        j.step = "Downloading".into();
                    }),
                    Progress::Download { file, done, total } => {
                        let speed = {
                            let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
                            let secs = l.0.elapsed().as_secs_f64();
                            if secs < 0.5 {
                                return;
                            }
                            let s = (done.saturating_sub(l.1) as f64 / secs) as u64;
                            *l = (Instant::now(), done);
                            s
                        };
                        let name = file.rsplit('/').next().unwrap_or(&file).to_string();
                        w.update_job(&id, |j| {
                            j.done = done;
                            j.total = total;
                            j.speed = Some(speed);
                            j.step = format!("Downloading {name}");
                        })
                    }
                    Progress::Extract { archive } => w.update_job(&id, |j| {
                        j.speed = None;
                        j.step = format!("Unpacking {archive}");
                    }),
                    Progress::Warning(m) => w.notice(Some(&id), m, false),
                }
            };
            let mut result = install::install(&w.client(), &game_id, &dir, &device.name, &signal, &progress).await;
            if let Ok(record) = &result
                && record.platform == apk::PLATFORM
            {
                result = w.finish_apk(record.clone(), &device).await;
            }
            w.state().cancels.remove(&game_id);
            match result {
                Ok(record) => {
                    if record.platform == "ps3" {
                        // Licences (.rap) an admin uploaded: ARMSX3 gets them on the first play.
                        if let Err(e) = ps3::pull(&w.client(), &game_id, Path::new(&record.dir)).await {
                            w.notice(
                                Some(&game_id),
                                format!("Couldn't get the game's licence files: {e}"),
                                false,
                            );
                        }
                        // A package downloaded again goes to ARMSX3's installer again.
                        with_settings(|s| s.ps3_packages_sent.remove(&record.rom));
                        save_settings();
                    }
                    let saved = w.library.put(record);
                    w.update_job(&game_id, |j| {
                        j.state = match &saved {
                            Ok(()) => JobState::Done,
                            Err(e) => JobState::Failed(format!("Couldn't record the install: {e}")),
                        };
                        j.done = j.total;
                        j.speed = None;
                        j.step = "Installed".into();
                    });
                    w.refresh();
                }
                Err(e) if e == "Cancelled" => w.update_job(&game_id, |j| {
                    j.state = JobState::Cancelled;
                    j.speed = None;
                }),
                Err(e) => w.update_job(&game_id, |j| {
                    j.state = JobState::Failed(e);
                    j.speed = None;
                }),
            }
        });
    }

    async fn play(&self, game_id: &str) {
        let Some(g) = self.library.get(game_id) else {
            return self.notice(Some(game_id), "Install the game on this handheld first", true);
        };
        if self.state().session.is_some() {
            self.end_session(None).await;
        }
        // An Android game opens like any app; the rest start in an emulator.
        let started = if g.platform == apk::PLATFORM {
            android::launch_app(g.package.as_deref().unwrap_or_default())
                .map(|()| (format!("Started {}", g.title), None))
        } else {
            self.start_emulator(&g, game_id).await
        };
        let (what, saves_before) = match started {
            Ok(v) => v,
            Err(e) => return self.notice(Some(game_id), e, true),
        };
        self.notice(Some(game_id), what, false);
        let resumes = android::resumes();
        self.state().session = Some(Session {
            game_id: game_id.to_string(),
            started: Instant::now(),
            started_at: now_iso(),
            resumes,
            saves_before,
        });
        self.send(LocalUpdate::Running(Some(game_id.to_string())));
        self.beat_soon();
        // The session ends when the player comes back to LootDen.
        let w = self.clone();
        let id = game_id.to_string();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let since = match &w.state().session {
                    Some(s) if s.game_id == id => s.resumes,
                    _ => return,
                };
                if android::resumes() > since {
                    w.end_session(Some(&id)).await;
                    return;
                }
            }
        });
    }

    /// Starts a console game in its emulator (RetroArch saves restored first): what to tell the
    /// player, and RetroArch's saves before playing.
    async fn start_emulator(&self, g: &Installed, game_id: &str) -> Result<(String, SavesBefore), String> {
        let rom = PathBuf::from(&g.rom);
        if !rom.exists() {
            return Err(format!(
                "The game's file is missing: {}. Uninstall and install it again.",
                g.rom
            ));
        }
        let device = self.device();
        let picked = with_settings(|s| s.emulators.get(&g.platform).cloned());
        let choice = emulators::choice_for(&g.platform, picked.as_deref(), &device);
        // RetroArch saves follow the player: the newest from another device first.
        let sdcard = PathBuf::from(&device.sdcard);
        let retroarch = choice.is_some_and(|e| e.id == "retroarch");
        if retroarch {
            let last = with_settings(|s| s.restored_saves.get(game_id).copied());
            match saves::restore(&self.client(), game_id, &rom, &sdcard, &device.name, last).await {
                Ok(Some(id)) => {
                    with_settings(|s| s.restored_saves.insert(game_id.to_string(), id));
                    save_settings();
                    self.notice(Some(game_id), "Brought over your save from another device", false);
                }
                Ok(None) => {}
                // Offline or a server problem: play with the save that's here.
                Err(e) => self.notice(Some(game_id), format!("Couldn't check for a newer save: {e}"), false),
            }
        }
        let saves_before = retroarch.then(|| (rom.clone(), saves::snapshot(&rom, &sdcard)));
        let mut launch = emulators::launch_for(&g.platform, &g.rom, choice, &device);
        if let (Ok(l), Some(e)) = (&launch, choice)
            && e.id == "armsx3"
            && let Some(pkg) = device.package_of(e)
        {
            // Licences an admin added since the install. Offline, the ones already here still go.
            let _ = ps3::pull(&self.client(), game_id, Path::new(&g.dir)).await;
            let mut sent = with_settings(|s| (s.ps3_packages_sent.clone(), s.ps3_licences_sent.clone()));
            let l = ps3::armsx3(pkg, &rom, Path::new(&g.dir), l.clone(), &mut sent);
            with_settings(|s| (s.ps3_packages_sent, s.ps3_licences_sent) = sent);
            save_settings();
            launch = Ok(l);
        }
        launch.and_then(|l| android::launch(&l))?;
        let what = choice.map_or("Open with…", |e| e.name);
        Ok((format!("Started in {what}"), saves_before))
    }

    /// The game's session is over: its play time goes to the server.
    async fn end_session(&self, game_id: Option<&str>) {
        let Some(session) = self.state().session.take_if(|s| game_id.is_none_or(|g| g == s.game_id)) else {
            return;
        };
        let Session {
            game_id: id,
            started,
            saves_before,
            ..
        } = session;
        self.send(LocalUpdate::Running(None));
        self.beat_soon();
        let seconds = started.elapsed().as_secs();
        // A start that bounced straight back (no emulator, a missing core) isn't play time.
        if seconds < 5 {
            return;
        }
        let device = self.device();
        let sent = self
            .client()
            .report_activity(&Activity {
                game_id: id.clone(),
                device: device.name,
                event: "played".into(),
                install_path: None,
                seconds: Some(seconds),
                ended_at: Some(now_iso()),
                moved: false,
            })
            .await;
        let mins = seconds.div_ceil(60);
        let text = if sent {
            format!("{mins} min of play time recorded")
        } else {
            format!("Played {mins} min; the server didn't take the play time")
        };
        self.notice(Some(&id), text, !sent);
        if let Some((rom, before)) = saves_before {
            let sdcard = PathBuf::from(&self.device().sdcard);
            match saves::backup(&self.client(), &id, &rom, &sdcard, &self.device().name, &before).await {
                Ok(Some(b)) => {
                    with_settings(|s| s.restored_saves.insert(id.clone(), b.id));
                    save_settings();
                }
                Ok(None) => {}
                Err(e) => self.notice(Some(&id), format!("Couldn't back up the save: {e}"), true),
            }
        }
    }

    fn publish_app(&self) {
        let app = self.state().app.clone();
        self.send(LocalUpdate::App(app));
    }

    fn app_note(&self, note: impl Into<String>) {
        self.state().app.update_note = Some(note.into());
        self.publish_app();
    }

    /// Looks on the server for a newer APK of the app and downloads it. `manual`: the player
    /// pressed Check, so "up to date" and problems are worth saying.
    async fn check_update(&self, manual: bool) {
        if self.state().app.update.as_ref().is_some_and(|(_, ready)| *ready) {
            return self.publish_app();
        }
        let client = self.client();
        let current = self.state().app.version.clone();
        match update::check(&client, &current).await {
            Ok(None) => {
                if manual {
                    self.app_note("LootDen is up to date.");
                }
            }
            Ok(Some(a)) => {
                self.state().app.update = Some((a.version.clone(), false));
                self.publish_app();
                match update::download(&client, &a, &self.files).await {
                    Ok(apk) => {
                        {
                            let mut s = self.state();
                            s.app.update = Some((a.version.clone(), true));
                            s.update_apk = Some(apk);
                        }
                        self.app_note(format!("LootDen {} is ready: install it to update.", a.version));
                    }
                    Err(e) => {
                        self.state().app.update = None;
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

    /// Hands the downloaded APK to Android's installer, which asks the player and then
    /// restarts the app as the new version.
    async fn install_update(&self) {
        let Some(apk) = self.state().update_apk.clone() else {
            return;
        };
        if self.state().session.is_some() {
            return self.notice(None, "Close the game first, then install the update.", true);
        }
        if !android::can_install_apks() {
            return self.app_note(
                "Allow LootDen to install apps (\"Install unknown apps\"), then press Install update again.",
            );
        }
        if let Err(e) = android::install_apks(update::APP_ID, &[apk]).await {
            self.app_note(format!("Couldn't update: {e}"));
        }
    }

    /// One heartbeat now, so Playing now follows a game starting or stopping.
    fn beat_soon(&self) {
        let w = self.clone();
        tokio::spawn(async move {
            // Its commands are left for the regular beat, which remembers what it handled.
            let _ = w.send_beat().await;
        });
    }

    async fn send_beat(&self) -> Result<serde_json::Value, String> {
        let device = self.device();
        let playing = self.state().session.as_ref().map(|s| presence::Playing {
            game_id: s.game_id.clone(),
            title: self.library.get(&s.game_id).map(|g| g.title).unwrap_or_default(),
            started_at: s.started_at.clone(),
        });
        let mut disks = Vec::new();
        for dir in [PathBuf::from(&device.sdcard), self.install_dir(&device)] {
            let path = dir.to_string_lossy().into_owned();
            if disks.iter().any(|d: &presence::Disk| path.starts_with(&d.path)) {
                continue;
            }
            if let (Ok(free), Ok(total)) = (fs4::available_space(&dir), fs4::total_space(&dir)) {
                disks.push(presence::Disk {
                    path,
                    free_bytes: free,
                    total_bytes: total,
                });
            }
        }
        let addresses: Vec<String> = if_addrs::get_if_addrs()
            .unwrap_or_default()
            .into_iter()
            .filter(|i| !i.is_loopback())
            .filter_map(|i| match i.ip() {
                std::net::IpAddr::V4(a) => Some(a.to_string()),
                _ => None,
            })
            .collect();
        let moonlight = MOONLIGHT.iter().any(|p| device.packages.contains_key(*p));
        let body = presence::body(
            &device.name,
            &android::version_name(),
            playing.as_ref(),
            &addresses,
            &disks,
            moonlight,
        );
        self.client()
            .send_json("POST", "/api/me/presence", Some(&body))
            .await
            .map_err(|e| e.message())
    }

    /// Sends the heartbeat and acts on what comes back; answers the seconds until the next.
    async fn beat(&self, handled: &mut HashSet<String>) -> u64 {
        let Ok(answer) = self.send_beat().await else { return 60 };
        let (commands, next) = presence::read_answer(&answer);
        for cmd in commands {
            if !handled.insert(cmd.id.clone()) {
                continue;
            }
            match presence::act(&cmd, |id| self.library.get(id).is_some()) {
                Some(presence::Action::Notice(title, text)) => {
                    android::toast(&if text.is_empty() {
                        title.clone()
                    } else {
                        format!("{title}\n{text}")
                    });
                    self.notice(
                        None,
                        if text.is_empty() {
                            title
                        } else {
                            format!("{title}: {text}")
                        },
                        false,
                    );
                }
                Some(presence::Action::Install { game_id, title, from }) => {
                    android::toast(&format!("{from} sent you {title}\nIt's downloading now."));
                    self.notice(None, format!("{from} sent you {title}. It's downloading now."), false);
                    self.install(game_id, title);
                }
                None => {}
            }
        }
        next
    }

    /// An Android game's files are here: its data goes where the game looks for it, and
    /// Android's package installer installs the APKs (the player confirms).
    async fn finish_apk(&self, mut record: Installed, device: &Device) -> Result<Installed, String> {
        let id = record.game_id.clone();
        if !android::can_install_apks() {
            return Err(
                "Allow LootDen to install apps (\"Install unknown apps\"), then press Install again. The download is kept."
                    .into(),
            );
        }
        let apks = apk::apks_in(Path::new(&record.dir));
        let parsed = android::apk_packages(&apks)?;
        let pkg = apk::one_package(&parsed, apks.first().map(PathBuf::as_path))?;
        if let Err(e) = apk::copy_obbs(Path::new(&record.dir), Path::new(&device.sdcard), &pkg) {
            self.notice(Some(&id), e, false);
        }
        self.update_job(&id, |j| {
            j.speed = None;
            j.step = "Installing on this handheld: confirm in Android's installer".into();
        });
        android::install_apks(&pkg, &apks).await?;
        record.package = Some(pkg);
        install::report_installed(&self.client(), &record, &device.name).await;
        Ok(record)
    }

    /// Android games LootDen installed that were uninstalled outside LootDen: no longer here.
    async fn forget_removed(&self) {
        let gone: Vec<Installed> = self
            .library
            .all()
            .into_iter()
            .filter(|g| g.platform == apk::PLATFORM && g.package.as_deref().is_some_and(|p| !android::is_installed(p)))
            .collect();
        for g in gone {
            self.forget(&g).await;
        }
    }

    async fn uninstall(&self, game_id: &str) {
        let Some(g) = self.library.get(game_id) else { return };
        // An Android game: Android asks the player to confirm removing the app itself.
        if let Some(pkg) = g
            .package
            .as_deref()
            .filter(|p| g.platform == apk::PLATFORM && android::is_installed(p))
        {
            android::uninstall_app(pkg);
        }
        self.forget(&g).await;
    }

    /// Removes the game's files and record, and tells the server.
    async fn forget(&self, g: &Installed) {
        let game_id = g.game_id.as_str();
        if let Err(e) = install::remove_files(g) {
            return self.notice(Some(game_id), e, true);
        }
        if let Err(e) = self.library.remove(game_id) {
            return self.notice(Some(game_id), format!("Couldn't update the list of games: {e}"), true);
        }
        let device = self.device();
        self.client()
            .report_activity(&Activity {
                game_id: game_id.to_string(),
                device: device.name,
                event: "uninstalled".into(),
                install_path: None,
                seconds: None,
                ended_at: None,
                moved: false,
            })
            .await;
        self.notice(
            Some(game_id),
            format!("{} was removed from this handheld", g.title),
            false,
        );
        self.refresh();
    }
}
