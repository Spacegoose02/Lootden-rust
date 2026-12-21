//! The Android side of `lootden_ui::local`: installs, playing and removing console games on
//! this handheld, as the TS Android app's AppCore.kt did for its web page. The UI sends
//! [`LocalCommand`]s; this answers with [`LocalUpdate`]s. Installs run one at a time, like the
//! TS app's.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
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
use crate::saves;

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
}

struct Session {
    game_id: String,
    started: Instant,
    /// LootDen's resume count when the game started: a higher count means the player is back.
    resumes: i32,
    /// RetroArch's saves before playing, to back up the one that changed.
    saves_before: Option<(PathBuf, BTreeMap<PathBuf, u128>)>,
}

#[derive(Clone)]
struct Worker {
    server: String,
    library: Arc<Library>,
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
        android::device(&emulators::all_packages()).unwrap_or_default()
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
        self.send(LocalUpdate::App(AppState {
            version: android::version_name(),
            installed: true,
            ..Default::default()
        }));
        while let Some(c) = rx.next().await {
            match c {
                LocalCommand::Refresh => self.refresh(),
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
                LocalCommand::StartWithWindows(_)
                | LocalCommand::CheckForUpdate
                | LocalCommand::RestartToUpdate
                | LocalCommand::SetHandheld(_) => {}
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
            let result = install::install(&w.client(), &game_id, &dir, &device.name, &signal, &progress).await;
            w.state().cancels.remove(&game_id);
            match result {
                Ok(record) => {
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
        let rom = PathBuf::from(&g.rom);
        if !rom.exists() {
            return self.notice(
                Some(game_id),
                format!("The game's file is missing: {}. Uninstall and install it again.", g.rom),
                true,
            );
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
        let started = emulators::launch_for(&g.platform, &g.rom, choice, &device).and_then(|l| android::launch(&l));
        if let Err(e) = started {
            return self.notice(Some(game_id), e, true);
        }
        let what = choice.map_or("Open with…", |e| e.name);
        self.notice(Some(game_id), format!("Started in {what}"), false);
        let resumes = android::resumes();
        self.state().session = Some(Session {
            game_id: game_id.to_string(),
            started: Instant::now(),
            resumes,
            saves_before,
        });
        self.send(LocalUpdate::Running(Some(game_id.to_string())));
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

    async fn uninstall(&self, game_id: &str) {
        let Some(g) = self.library.get(game_id) else { return };
        if let Err(e) = install::remove_files(&g) {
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
