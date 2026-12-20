//! Launch options: running a game's steps and tracking it (TS `launchactions.ts`).

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use lootden_shared::launch::{LaunchAction, LaunchStep, split_args};

use super::launcher::{BoxFuture, Killer, Lister, Os, kill_pid, processes_in, real_lister};
use super::{Error, Result, Signal};

/// Options for starting one process.
#[derive(Debug, Clone, Default)]
pub struct SpawnOpts {
    pub cwd: String,
    pub hidden: bool,
    pub detached: bool,
}

/// A started process: its id, and its exit (an error when it couldn't start).
pub struct Spawned {
    pub pid: Option<u32>,
    pub exited: BoxFuture<std::result::Result<Option<i32>, String>>,
}

/// Starts a process; tests pass a fake.
pub type Spawner = Arc<dyn Fn(&str, &[String], &SpawnOpts) -> Spawned + Send + Sync>;
pub type Sleeper = Arc<dyn Fn(Duration) -> BoxFuture<()> + Send + Sync>;
/// Called with each step as it starts.
pub type OnStep = Arc<dyn Fn(&LaunchStep, usize) + Send + Sync>;

fn real_spawner() -> Spawner {
    Arc::new(|cmd, args, o| {
        let mut c = if o.hidden {
            super::extractor::command(cmd)
        } else {
            tokio::process::Command::new(cmd)
        };
        c.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if !o.cwd.is_empty() {
            c.current_dir(&o.cwd);
        }
        match c.spawn() {
            Ok(mut child) => {
                let pid = child.id();
                Spawned {
                    pid,
                    exited: Box::pin(async move { child.wait().await.map(|s| s.code()).map_err(|e| e.to_string()) }),
                }
            }
            Err(e) => {
                let msg = e.to_string();
                Spawned {
                    pid: None,
                    exited: Box::pin(async move { Err(msg) }),
                }
            }
        }
    })
}

fn real_sleeper() -> Sleeper {
    Arc::new(|d| Box::pin(tokio::time::sleep(d)))
}

/// What the steps run against.
#[derive(Clone)]
pub struct StepContext {
    /// The game's folder: relative paths and `{game}` point here.
    pub game_dir: String,
    pub os: Os,
    pub spawn: Spawner,
    pub sleep: Sleeper,
    /// Stops between steps (the person cancelled, or play time ran out).
    pub signal: Option<Signal>,
    /// Each step as it starts, for the game page.
    pub on_step: Option<OnStep>,
}

impl StepContext {
    pub fn new(game_dir: impl Into<String>) -> Self {
        Self {
            game_dir: game_dir.into(),
            os: Os::current(),
            spawn: real_spawner(),
            sleep: real_sleeper(),
            signal: None,
            on_step: None,
        }
    }
}

/// A link such as steam://rungameid/271590 rather than a file.
pub fn is_launch_url(p: &str) -> bool {
    let Some((scheme, _)) = p.split_once("://") else {
        return false;
    };
    (2..=31).contains(&scheme.len())
        && scheme.as_bytes()[0].is_ascii_alphabetic()
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
        && !scheme.eq_ignore_ascii_case("file")
}

/// `{game}` everywhere, any case.
fn fill_game(p: &str, game_dir: &str) -> String {
    let mut out = String::new();
    let mut rest = p;
    while let Some(i) = rest.to_ascii_lowercase().find("{game}") {
        out.push_str(&rest[..i]);
        out.push_str(game_dir);
        rest = &rest[i + 6..];
    }
    out.push_str(rest);
    out
}

/// Where a step's program is: `{game}` filled in, relative paths inside the game's folder.
pub fn step_target(p: &str, game_dir: &str, os: Os) -> String {
    let filled = fill_game(p, game_dir);
    if is_launch_url(&filled) {
        return filled;
    }
    let b = filled.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    if os.is_absolute(&filled) || drive {
        filled
    } else {
        os.resolve(game_dir, &filled)
    }
}

fn ext_of(target: &str) -> String {
    let base = target.rsplit(['\\', '/']).next().unwrap_or(target);
    match base.rfind('.') {
        Some(i) if i > 0 => base[i..].to_lowercase(),
        _ => String::new(),
    }
}

/// How to start a file on this system: scripts through their shell, Windows programs through
/// Wine elsewhere, links through the system.
pub fn command_for(target: &str, args: &[String], os: Os) -> (String, Vec<String>) {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let with = |head: Vec<String>| head.into_iter().chain(args.iter().cloned()).collect::<Vec<_>>();
    if is_launch_url(target) {
        return match os {
            Os::Windows => ("cmd.exe".into(), s(&["/d", "/c", "start", "\"\"", target])),
            Os::Mac => ("open".into(), s(&[target])),
            Os::Linux => ("xdg-open".into(), s(&[target])),
        };
    }
    let ext = ext_of(target);
    if os == Os::Windows {
        return match ext.as_str() {
            ".bat" | ".cmd" => ("cmd.exe".into(), with(s(&["/d", "/c", target]))),
            ".ps1" => (
                "powershell.exe".into(),
                with(s(&["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", target])),
            ),
            ".exe" | ".com" => (target.into(), args.to_vec()),
            // Shortcuts, .url files and anything else open the way Explorer would.
            _ => ("cmd.exe".into(), with(s(&["/d", "/c", "start", "\"\"", target]))),
        };
    }
    match ext.as_str() {
        ".exe" | ".bat" => ("wine".into(), with(s(&[target]))),
        ".sh" => ("sh".into(), with(s(&[target]))),
        _ => (target.into(), args.to_vec()),
    }
}

/// Folders that never count as "the game is still running" (Windows itself, shells).
fn system_dir(dir: &str) -> bool {
    let d = dir.to_lowercase();
    let b = d.as_bytes();
    (b.len() >= 11 && b[0].is_ascii_alphabetic() && d[1..].starts_with(":\\windows\\"))
        || ["/bin/", "/sbin/", "/usr/bin/", "/usr/sbin/", "/usr/lib/"]
            .iter()
            .any(|p| d.starts_with(p))
}

/// Closes every process with this file name.
async fn close_by_name(name: &str, os: Os, run: &Spawner) {
    let (cmd, args): (&str, Vec<String>) = if os == Os::Windows {
        ("taskkill", vec!["/IM".into(), name.into(), "/T".into(), "/F".into()])
    } else {
        ("pkill", vec!["-x".into(), name.into()])
    };
    let _ = (run(
        cmd,
        &args,
        &SpawnOpts {
            hidden: true,
            ..Default::default()
        },
    )
    .exited)
        .await;
}

fn base(target: &str) -> &str {
    target.rsplit(['\\', '/']).next().unwrap_or(target)
}

/// Runs steps in order: starts programs (waiting for ones marked so), waits, closes programs.
/// Answers the folders the started programs live in, so play tracking can follow them.
pub async fn run_launch_steps(steps: &[LaunchStep], ctx: &StepContext) -> Result<Vec<String>> {
    let os = ctx.os;
    let mut dirs: Vec<String> = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        if ctx.signal.as_ref().is_some_and(Signal::is_aborted) {
            return Err(Error::failed("Cancelled"));
        }
        if let Some(f) = &ctx.on_step {
            f(step, i);
        }
        match step {
            LaunchStep::Wait { seconds } => (ctx.sleep)(Duration::from_secs(u64::from(*seconds))).await,
            LaunchStep::Close { name } => close_by_name(name, os, &ctx.spawn).await,
            LaunchStep::Run {
                path,
                args,
                cwd,
                wait_for_exit,
                hidden,
            } => {
                let target = step_target(path, &ctx.game_dir, os);
                let (cmd, cmd_args) = command_for(&target, &split_args(args.as_deref().unwrap_or("")), os);
                let url = is_launch_url(&target);
                let cwd = match cwd {
                    Some(c) => step_target(c, &ctx.game_dir, os),
                    None if url => ctx.game_dir.clone(),
                    None => os.dirname(&target),
                };
                let opts = SpawnOpts {
                    cwd,
                    hidden: *hidden,
                    detached: !*wait_for_exit && os != Os::Windows,
                };
                let child = (ctx.spawn)(&cmd, &cmd_args, &opts);
                if !url {
                    let dir = os.dirname(&target);
                    let with_sep = if dir.ends_with(os.sep()) {
                        dir.clone()
                    } else {
                        format!("{dir}{}", os.sep())
                    };
                    if !system_dir(&with_sep) && !dirs.contains(&dir) {
                        dirs.push(dir);
                    }
                }
                let couldnt = |e: String| Error::failed(format!("Couldn't start {}: {e}", base(&target)));
                if *wait_for_exit {
                    child.exited.await.map_err(couldnt)?;
                } else {
                    // A program that can't start at all fails within a moment; one that runs keeps running.
                    let mut exited = child.exited;
                    tokio::select! {
                        r = &mut exited => { r.map_err(couldnt)?; }
                        _ = (ctx.sleep)(Duration::from_millis(300)) => {}
                    }
                    tokio::spawn(async move {
                        let _ = exited.await;
                    });
                }
            }
        }
    }
    Ok(dirs)
}

/// Options for [`launch_action_and_track`].
#[derive(Clone)]
pub struct ActionTrackOptions {
    pub ctx: StepContext,
    /// More folders whose processes count as the game (another store's install folder).
    pub watch_dirs: Vec<String>,
    pub poll: Duration,
    /// How long to wait for the game to show up after the steps, for slow launchers.
    pub grace: Duration,
    pub list: Lister,
    pub kill: Killer,
    /// Milliseconds since some start (tests).
    pub now: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl ActionTrackOptions {
    pub fn new(ctx: StepContext) -> Self {
        let start = std::time::Instant::now();
        Self {
            ctx,
            watch_dirs: vec![],
            poll: Duration::from_secs(5),
            grace: Duration::from_secs(60),
            list: real_lister(),
            kill: Arc::new(kill_pid),
            now: Arc::new(move || start.elapsed().as_millis() as u64),
        }
    }
}

/// Starts the game with one of its launch actions and answers how many seconds it ran. The
/// game counts as running while anything runs from its folder, the started programs' folders or
/// `watch_dirs`. Aborting the signal closes all of it (play time limits).
pub async fn launch_action_and_track(action: &LaunchAction, o: &ActionTrackOptions) -> Result<u64> {
    let started = (o.now)();
    let dirs = run_launch_steps(&action.steps, &o.ctx).await?;
    let mut watch = vec![o.ctx.game_dir.clone()];
    for d in dirs.into_iter().chain(o.watch_dirs.iter().cloned()) {
        if !watch.contains(&d) {
            watch.push(d);
        }
    }
    let steps_done = (o.now)();
    let mut seen = false;
    let aborted = || o.ctx.signal.as_ref().is_some_and(Signal::is_aborted);
    loop {
        let left = processes_in(&(o.list)().await, &watch, o.ctx.os);
        if !left.is_empty() {
            seen = true;
            if aborted() {
                left.iter().for_each(|p| (o.kill)(*p));
            }
        } else if seen || (o.now)() - steps_done >= o.grace.as_millis() as u64 || aborted() {
            break;
        }
        (o.ctx.sleep)(o.poll).await;
    }
    Ok((((o.now)() - started) as f64 / 1000.0).round() as u64)
}

/// Pauses (or resumes) processes, so a game can be suspended from the controller and picked up
/// later. Windows uses NtSuspendProcess; Linux and macOS send SIGSTOP / SIGCONT.
pub async fn suspend_processes(pids: &[u32], resume: bool) {
    if pids.is_empty() {
        return;
    }
    if !cfg!(windows) {
        for pid in pids {
            let _ = tokio::process::Command::new("kill")
                .args([if resume { "-CONT" } else { "-STOP" }, &pid.to_string()])
                .status()
                .await;
        }
        return;
    }
    let f = if resume { "NtResumeProcess" } else { "NtSuspendProcess" };
    let ids: Vec<String> = pids.iter().map(u32::to_string).collect();
    let script = format!(
        "Add-Type -Name P -Namespace L -MemberDefinition '[DllImport(\"ntdll.dll\")] public static extern int {f}(System.IntPtr h); [DllImport(\"kernel32.dll\")] public static extern System.IntPtr OpenProcess(int a, bool i, int p); [DllImport(\"kernel32.dll\")] public static extern bool CloseHandle(System.IntPtr h);'; foreach ($id in @({})) {{ $h = [L.P]::OpenProcess(0x0800, $false, $id); if ($h -ne [System.IntPtr]::Zero) {{ [void][L.P]::{f}($h); [void][L.P]::CloseHandle($h) }} }}",
        ids.join(",")
    );
    let _ = super::extractor::command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::launcher::RunningProcess;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    type Calls = Arc<Mutex<Vec<Vec<String>>>>;

    /// A spawner that records calls; each process "runs" for a moment.
    fn fake_spawn(fail: bool) -> (Calls, Spawner) {
        let calls: Calls = Default::default();
        let c = calls.clone();
        let spawner: Spawner = Arc::new(move |cmd, args, _| {
            let mut all = vec![cmd.to_string()];
            all.extend(args.iter().cloned());
            c.lock().unwrap().push(all);
            let n = c.lock().unwrap().len() as u32;
            Spawned {
                pid: Some(n),
                exited: if fail {
                    Box::pin(async { Err("ENOENT".to_string()) })
                } else {
                    Box::pin(async { Ok(Some(0)) })
                },
            }
        });
        (calls, spawner)
    }

    fn ctx(dir: &str, spawn: Spawner, clock: Arc<AtomicU64>, waits: Arc<Mutex<Vec<u64>>>) -> StepContext {
        let mut c = StepContext::new(dir);
        c.os = Os::Linux;
        c.spawn = spawn;
        c.sleep = Arc::new(move |d| {
            let ms = d.as_millis() as u64;
            waits.lock().unwrap().push(ms);
            clock.fetch_add(ms, Ordering::SeqCst);
            Box::pin(async {})
        });
        c
    }

    #[test]
    fn starts_scripts_through_their_shell_and_links_through_the_system() {
        let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            command_for("C:\\g\\x.bat", &v(&["1"]), Os::Windows),
            ("cmd.exe".into(), v(&["/d", "/c", "C:\\g\\x.bat", "1"]))
        );
        assert_eq!(command_for("C:\\g\\x.ps1", &[], Os::Windows).0, "powershell.exe");
        assert_eq!(
            command_for("C:\\g\\GTA5.exe", &v(&["-x"]), Os::Windows),
            ("C:\\g\\GTA5.exe".into(), v(&["-x"]))
        );
        assert_eq!(
            command_for("steam://rungameid/271590", &[], Os::Linux),
            ("xdg-open".into(), v(&["steam://rungameid/271590"]))
        );
        assert_eq!(
            command_for("/g/game.exe", &[], Os::Linux),
            ("wine".into(), v(&["/g/game.exe"]))
        );
        assert_eq!(
            step_target("{game}/mods/run.sh", "/games/x", Os::Linux),
            "/games/x/mods/run.sh"
        );
        assert_eq!(step_target("bin/run", "/games/x", Os::Linux), "/games/x/bin/run");
        assert!(!is_launch_url("file:///x"));
    }

    #[tokio::test]
    async fn runs_steps_in_order_with_waits_between_them() {
        let (calls, spawner) = fake_spawn(false);
        let waits = Arc::new(Mutex::new(Vec::new()));
        let c = ctx("/games/gta", spawner, Default::default(), waits.clone());
        let steps = vec![
            LaunchStep::run("PlayGTAV.exe"),
            LaunchStep::Wait { seconds: 45 },
            LaunchStep::Run {
                path: "/games/gta/RAGEPluginHook.exe".into(),
                args: Some("-x".into()),
                cwd: None,
                wait_for_exit: true,
                hidden: false,
            },
            LaunchStep::Close {
                name: "Launcher.exe".into(),
            },
        ];
        let dirs = run_launch_steps(&steps, &c).await.unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                vec!["wine".to_string(), "/games/gta/PlayGTAV.exe".into()],
                vec!["wine".into(), "/games/gta/RAGEPluginHook.exe".into(), "-x".into()],
                vec!["pkill".into(), "-x".into(), "Launcher.exe".into()],
            ]
        );
        assert!(waits.lock().unwrap().contains(&45_000));
        assert_eq!(dirs, ["/games/gta"]);
    }

    #[tokio::test]
    async fn says_which_program_couldnt_start() {
        let (_, spawner) = fake_spawn(true);
        let c = ctx("/g", spawner, Default::default(), Default::default());
        let step = LaunchStep::Run {
            path: "nope.exe".into(),
            args: None,
            cwd: None,
            wait_for_exit: true,
            hidden: false,
        };
        let err = run_launch_steps(&[step], &c).await.unwrap_err();
        assert!(err.to_string().contains("Couldn't start nope.exe"), "{err}");
    }

    #[tokio::test]
    async fn tracks_the_game_while_anything_runs_from_its_folders_waiting_for_slow_launchers() {
        let (_, spawner) = fake_spawn(false);
        let t = Arc::new(AtomicU64::new(0));
        let polls = Arc::new(AtomicUsize::new(0));
        let mut o = ActionTrackOptions::new(ctx("/games/stardew", spawner, t.clone(), Default::default()));
        o.poll = Duration::from_secs(10);
        let tc = t.clone();
        o.now = Arc::new(move || tc.load(Ordering::SeqCst));
        let p = polls.clone();
        // Nothing for two polls (the launcher is slow), then the game for three, then gone.
        o.list = Arc::new(move || {
            let n = p.fetch_add(1, Ordering::SeqCst) + 1;
            Box::pin(async move {
                if n > 2 && n <= 5 {
                    vec![RunningProcess {
                        pid: 99,
                        path: "/mods/smapi/StardewModdingAPI".into(),
                    }]
                } else {
                    vec![]
                }
            })
        });
        let action = LaunchAction {
            id: "a".into(),
            name: "SMAPI".into(),
            steps: vec![LaunchStep::run("/mods/smapi/StardewModdingAPI")],
        };
        let secs = launch_action_and_track(&action, &o).await.unwrap();
        assert_eq!(polls.load(Ordering::SeqCst), 6);
        assert_eq!(secs, 50);
    }

    #[tokio::test]
    async fn gives_up_when_nothing_shows_up_in_time() {
        let (_, spawner) = fake_spawn(false);
        let t = Arc::new(AtomicU64::new(0));
        let mut o = ActionTrackOptions::new(ctx("/g", spawner, t.clone(), Default::default()));
        o.poll = Duration::from_secs(5);
        o.grace = Duration::from_secs(20);
        let tc = t.clone();
        o.now = Arc::new(move || tc.load(Ordering::SeqCst));
        o.list = Arc::new(|| Box::pin(async { vec![] }));
        let action = LaunchAction {
            id: "a".into(),
            name: "x".into(),
            steps: vec![LaunchStep::run("steam://rungameid/1")],
        };
        assert_eq!(launch_action_and_track(&action, &o).await.unwrap(), 20);
    }
}
