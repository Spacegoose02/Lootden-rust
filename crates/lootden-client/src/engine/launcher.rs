//! Finding a game's executable, starting it and timing how long it runs (TS `launcher.ts`).

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use super::installed::save_manifest;
use super::{Error, Result, Signal};

/// The system a path or command is for. Paths are handled as text for that system, so the
/// rules can be tested on any machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    Linux,
    Mac,
}

impl Os {
    pub fn current() -> Self {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Mac
        } else {
            Os::Linux
        }
    }

    pub fn sep(self) -> char {
        if self == Os::Windows { '\\' } else { '/' }
    }

    pub fn is_absolute(self, p: &str) -> bool {
        let b = p.as_bytes();
        match self {
            Os::Windows => {
                (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/'))
                    || p.starts_with("\\\\")
                    || p.starts_with('\\')
                    || p.starts_with('/')
            }
            _ => p.starts_with('/'),
        }
    }

    /// `path.resolve(base, rel)` for this system: `rel` when absolute, else joined to `base`,
    /// with `.` and `..` worked out.
    pub fn resolve(self, base: &str, rel: &str) -> String {
        let joined = if self.is_absolute(rel) {
            rel.to_string()
        } else {
            format!("{base}{}{rel}", self.sep())
        };
        self.normalize(&joined)
    }

    pub fn normalize(self, p: &str) -> String {
        let sep = self.sep();
        let unified: String = if self == Os::Windows {
            p.replace('/', "\\")
        } else {
            p.to_string()
        };
        let (prefix, rest) = match self {
            Os::Windows if unified.len() >= 2 && unified.as_bytes()[1] == b':' => (
                unified[..2].to_string() + "\\",
                unified[2..].trim_start_matches('\\').to_string(),
            ),
            Os::Windows if unified.starts_with("\\\\") => ("\\\\".to_string(), unified[2..].to_string()),
            _ if unified.starts_with(sep) => (sep.to_string(), unified.trim_start_matches(sep).to_string()),
            _ => (String::new(), unified),
        };
        let mut parts: Vec<&str> = Vec::new();
        for part in rest.split(sep) {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                p => parts.push(p),
            }
        }
        format!("{prefix}{}", parts.join(&sep.to_string()))
    }

    /// `path.dirname`.
    pub fn dirname(self, p: &str) -> String {
        let n = self.normalize(p);
        let seps: &[char] = if self == Os::Windows { &['\\', '/'] } else { &['/'] };
        match n.rfind(seps) {
            Some(0) => n[..1].to_string(),
            Some(i) if self == Os::Windows && i == 2 && n.as_bytes()[1] == b':' => n[..3].to_string(),
            Some(i) => n[..i].to_string(),
            None => ".".into(),
        }
    }

    pub fn basename(self, p: &str) -> String {
        let seps: &[char] = if self == Os::Windows { &['\\', '/'] } else { &['/'] };
        p.trim_end_matches(seps).rsplit(seps).next().unwrap_or(p).to_string()
    }
}

/// Installers, redistributables and tools that are never the game itself.
const NOT_THE_GAME_EXACT: [&str; 10] = [
    "setup",
    "install",
    "installer",
    "dxsetup",
    "dxwebsetup",
    "errorreporter",
    "cleanup",
    "config",
    "configuration",
    "settings",
];
const NOT_THE_GAME_PREFIX: [&str; 13] = [
    "vc_redist",
    "directx",
    "dotnet",
    "ue4prereq",
    "uepre",
    "crashreport",
    "crashhandler",
    "unitycrashhandler",
    "easyanticheat",
    "7z",
    "steam_api",
    "steamapi",
    "vcredist",
];

fn not_the_game(stem: &str) -> bool {
    let s = stem.to_lowercase();
    if NOT_THE_GAME_EXACT.contains(&s.as_str()) || s == "unrar" || s == "quicksfv" {
        return true;
    }
    // unins000, unins
    if let Some(rest) = s.strip_prefix("unins")
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    if NOT_THE_GAME_PREFIX.iter().any(|p| s.starts_with(p)) {
        return true;
    }
    // ".*_?be": BattlEye launchers such as Game_BE.exe or GameBE.exe.
    s.ends_with("be")
}

fn skip_folder(name: &str) -> bool {
    let n = name.to_lowercase();
    matches!(
        n.as_str(),
        "redist" | "_redist" | "_commonredist" | "directx" | "support" | "__installer"
    ) || n.contains("prereq")
        || n.starts_with(".lootden")
}

struct Candidate {
    rel: String,
    depth: u32,
    size: u64,
}

fn collect(root: &Path, wanted: &dyn Fn(&str) -> bool, rel: &str, depth: u32, sep: char, out: &mut Vec<Candidate>) {
    if depth > 3 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(root.join(rel)) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}{sep}{name}")
        };
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            if !skip_folder(&name) {
                collect(root, wanted, &r, depth + 1, sep, out);
            }
        } else if wanted(&name) {
            let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&name);
            if !not_the_game(stem) {
                let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                out.push(Candidate { rel: r, depth, size });
            }
        }
    }
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

fn ends_with_ci(name: &str, ext: &str) -> bool {
    name.len() >= ext.len() && name[name.len() - ext.len()..].eq_ignore_ascii_case(ext)
}

/// Guesses the game's main executable: names that share words with the title first, then
/// shallow paths, then bigger files. Answers a path relative to `dir`.
pub fn find_executable(dir: &Path, title: &str, os: Os) -> Option<String> {
    let wanted: Box<dyn Fn(&str) -> bool> = if os == Os::Windows {
        Box::new(|n| ends_with_ci(n, ".exe"))
    } else {
        Box::new(|n| {
            [".sh", ".x86_64", ".x86", ".AppImage", ".exe"]
                .iter()
                .any(|e| ends_with_ci(n, e))
        })
    };
    let sep = if os == Os::Windows { '\\' } else { '/' };
    let mut found = Vec::new();
    collect(dir, &*wanted, "", 0, sep, &mut found);
    let title_words: std::collections::HashSet<String> = words(title).into_iter().collect();
    let score = |c: &Candidate| {
        let base = c.rel.rsplit(sep).next().unwrap_or(&c.rel);
        let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(base);
        let overlap = words(stem).iter().filter(|w| title_words.contains(*w)).count() as f64;
        let native = if os != Os::Windows && !ends_with_ci(&c.rel, ".exe") {
            5.0
        } else {
            0.0
        };
        overlap * 10.0 + native - f64::from(c.depth) * 3.0 + ((c.size + 1) as f64).log10()
    };
    found
        .into_iter()
        .map(|c| (score(&c), c.rel))
        .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(_, rel)| rel)
}

/// Remembers the chosen executable in the install manifest.
pub fn save_executable(dir: &Path, rel: &str) -> Result<()> {
    // A different exe gets a fresh stamp the next time games are listed.
    save_manifest(dir, json!({ "executable": rel, "exeStamp": null }))
}

/// A running process: its id and where it was started from (executable path or command line,
/// parts separated by NUL).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningProcess {
    pub pid: u32,
    pub path: String,
}

/// Every process this user can see, with its executable path. Empty when they can't be listed.
pub async fn list_processes() -> Vec<RunningProcess> {
    if cfg!(windows) {
        let out = super::extractor::command("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-Process | ForEach-Object { \"$($_.Id)`t$($_.Path)\" }",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .await;
        let Ok(out) = out else { return vec![] };
        return String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| {
                let (id, p) = l.split_once('\t')?;
                let p = p.trim();
                let pid = id.trim().parse().ok()?;
                (!p.is_empty()).then(|| RunningProcess {
                    pid,
                    path: p.to_string(),
                })
            })
            .collect();
    }
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir("/proc") else { return out };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(pid) = name.parse::<u32>() else { continue };
        let exe = std::fs::read_link(format!("/proc/{pid}/exe"))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let cmd = String::from_utf8_lossy(&cmd).into_owned();
        let parts: Vec<&str> = std::iter::once(exe.as_str())
            .chain(cmd.split('\0'))
            .filter(|s| !s.is_empty())
            .collect();
        if !parts.is_empty() {
            out.push(RunningProcess {
                pid,
                path: parts.join("\0"),
            });
        }
    }
    out
}

/// The processes running from inside any of these folders (this program never counts).
pub fn processes_in(all: &[RunningProcess], dirs: &[String], os: Os) -> Vec<u32> {
    let norm = |p: &str| {
        if os == Os::Windows {
            p.replace('/', "\\").to_lowercase()
        } else {
            p.to_string()
        }
    };
    let roots: Vec<String> = dirs
        .iter()
        .map(|d| {
            let r = norm(&os.normalize(d));
            format!("{}{}", r.trim_end_matches(['\\', '/']), os.sep())
        })
        .collect();
    let me = std::process::id();
    all.iter()
        .filter(|p| p.pid != me && p.path.split('\0').any(|x| roots.iter().any(|r| norm(x).starts_with(r))))
        .map(|p| p.pid)
        .collect()
}

/// Closes a process, and on Windows everything it started.
pub fn kill_pid(pid: u32) {
    if cfg!(windows) {
        let _ = super::extractor::command("taskkill")
            .args(["/pid", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    } else {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;
pub type Lister = Arc<dyn Fn() -> BoxFuture<Vec<RunningProcess>> + Send + Sync>;
pub type Killer = Arc<dyn Fn(u32) + Send + Sync>;

/// How a Windows `.exe` starts off Windows: (program, args, environment).
pub type Runner = Arc<dyn Fn(&str) -> (String, Vec<String>, Vec<(String, String)>) + Send + Sync>;

#[derive(Clone, Default)]
pub struct LaunchOptions {
    /// Folders whose processes count as the game still running (a launcher that starts the game and exits).
    pub watch_dirs: Vec<String>,
    /// How often to look for them (default 5 s).
    pub poll: Option<Duration>,
    /// Lists running processes (tests).
    pub list: Option<Lister>,
    /// Closes processes by id (tests).
    pub kill: Option<Killer>,
    /// Arguments for the game, after the program.
    pub args: Vec<String>,
    /// Off Windows: how a Windows .exe starts (Proton with the game's prefix, or Wine).
    pub runner: Option<Runner>,
}

pub(crate) fn real_lister() -> Lister {
    Arc::new(|| Box::pin(list_processes()))
}

/// Starts the game and answers how many seconds it ran, for play tracking. Windows .exe files
/// off Windows run through Wine (or the runner). Games that start through a launcher keep
/// counting while anything from the game's folder runs. Aborting `stop` closes the game (play
/// time limits), with everything it started on Windows.
pub async fn launch_and_track(dir: &Path, rel: &str, stop: Option<&Signal>, opts: &LaunchOptions) -> Result<u64> {
    let os = Os::current();
    let dir_s = dir.to_string_lossy().into_owned();
    // Absolute when the installer put the game somewhere else.
    let full = os.resolve(&dir_s, rel);
    let (mut cmd, mut args, mut env) = (full.clone(), Vec::<String>::new(), Vec::new());
    let mut wine = false;
    if os != Os::Windows && ends_with_ci(rel, ".exe") {
        match &opts.runner {
            Some(r) => (cmd, args, env) = r(&full),
            None => {
                (cmd, args) = ("wine".into(), vec![full.clone()]);
                wine = true;
            }
        }
    } else if os != Os::Windows && ends_with_ci(rel, ".sh") {
        (cmd, args) = ("sh".into(), vec![full.clone()]);
    }
    args.extend(opts.args.iter().cloned());
    let mut watch = vec![dir_s.clone(), os.dirname(&full)];
    for d in &opts.watch_dirs {
        if !watch.contains(d) {
            watch.push(d.clone());
        }
    }
    let list = opts.list.clone().unwrap_or_else(real_lister);
    let kill: Killer = opts.kill.clone().unwrap_or_else(|| Arc::new(kill_pid));
    let poll = opts.poll.unwrap_or(Duration::from_secs(5));
    let started = Instant::now();
    let mut child = tokio::process::Command::new(&cmd)
        .args(&args)
        .envs(env)
        .current_dir(os.dirname(&full))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            if wine {
                Error::failed(
                    "This is a Windows game; install Wine, or pick a Proton build for it under Profile, This computer",
                )
            } else {
                Error::failed(format!("Couldn't start {}: {e}", os.basename(&full)))
            }
        })?;
    let pid = child.id();
    tokio::select! {
        _ = child.wait() => {}
        _ = super::aborted(stop) => {
            if let Some(p) = pid { kill(p); }
            let _ = child.wait().await;
        }
    }
    // The started process is gone; the game may still be running from its folder (launchers).
    loop {
        let left = processes_in(&list().await, &watch, os);
        if left.is_empty() {
            break;
        }
        if stop.is_some_and(Signal::is_aborted) {
            left.iter().for_each(|p| kill(*p));
        }
        tokio::select! {
            _ = tokio::time::sleep(poll) => {}
            _ = super::aborted(stop) => {}
        }
    }
    Ok((started.elapsed().as_secs_f64()).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::installed::{MANIFEST_NAME, list_installed};

    fn fake_install(root: &Path, name: &str, files: &[(&str, usize)]) -> std::path::PathBuf {
        let dir = root.join(name);
        for (rel, size) in files {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x".repeat(*size)).unwrap();
        }
        let id: String = name.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
        std::fs::write(
            dir.join(MANIFEST_NAME),
            json!({ "gameId": id, "title": name }).to_string(),
        )
        .unwrap();
        dir
    }

    #[test]
    fn skips_installers_and_redistributables_and_prefers_the_titles_name() {
        let root = tempfile::tempdir().unwrap();
        let dir = fake_install(
            root.path(),
            "Hollow Knight",
            &[
                ("unins000.exe", 5000),
                ("_CommonRedist/vcredist_x64.exe", 90000),
                ("UnityCrashHandler64.exe", 4000),
                ("hollow_knight.exe", 600),
                ("tools/editor.exe", 80000),
            ],
        );
        assert_eq!(
            find_executable(&dir, "Hollow Knight", Os::Windows).as_deref(),
            Some("hollow_knight.exe")
        );
    }

    #[test]
    fn prefers_native_linux_launchers_on_linux() {
        let root = tempfile::tempdir().unwrap();
        let dir = fake_install(
            root.path(),
            "Celeste",
            &[("Celeste.exe", 900), ("Celeste.bin.x86_64", 3), ("start.sh", 9)],
        );
        assert_eq!(
            find_executable(&dir, "Celeste", Os::Linux).as_deref(),
            Some("Celeste.bin.x86_64")
        );
    }

    #[test]
    fn remembers_the_choice_in_the_manifest() {
        let root = tempfile::tempdir().unwrap();
        let dir = fake_install(root.path(), "Hades", &[("x64/Hades.exe", 1)]);
        save_executable(&dir, "x64/Hades.exe").unwrap();
        let g = list_installed(&[root.path()])
            .into_iter()
            .find(|g| g.title == "Hades")
            .unwrap();
        assert_eq!(g.executable.as_deref(), Some("x64/Hades.exe"));
    }

    #[test]
    fn paths_as_text_for_each_system() {
        assert_eq!(Os::Linux.resolve("/games/x", "mods/../bin/run"), "/games/x/bin/run");
        assert_eq!(Os::Linux.resolve("/games/x", "/opt/y"), "/opt/y");
        assert_eq!(Os::Windows.resolve("C:\\g", "bin/x.exe"), "C:\\g\\bin\\x.exe");
        assert_eq!(Os::Windows.resolve("C:\\g", "D:\\y.exe"), "D:\\y.exe");
        assert_eq!(Os::Linux.dirname("/games/x/run.sh"), "/games/x");
        assert_eq!(Os::Windows.dirname("C:\\x.exe"), "C:\\");
        assert_eq!(Os::Linux.dirname("/run.sh"), "/");
    }

    #[test]
    fn finds_processes_running_from_the_games_folders() {
        let all = vec![
            RunningProcess {
                pid: 1,
                path: "C:\\Games\\Hades\\x64\\Hades.exe".into(),
            },
            RunningProcess {
                pid: 2,
                path: "C:\\Games\\Hades2\\Hades2.exe".into(),
            },
            RunningProcess {
                pid: 3,
                path: "/usr/bin/wine\0C:/GAMES/hades/hades.exe".into(),
            },
        ];
        assert_eq!(processes_in(&all, &["C:/Games/Hades/".into()], Os::Windows), [1, 3]);
        let linux = vec![RunningProcess {
            pid: 9,
            path: "/usr/bin/sh\0/games/x/run.sh".into(),
        }];
        assert_eq!(processes_in(&linux, &["/games/x".into()], Os::Linux), [9]);
        assert!(processes_in(&linux, &["/games/xy".into()], Os::Linux).is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn times_how_long_the_game_ran_and_passes_its_arguments() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("Args");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("run.sh"),
            "sleep 1.2\nprintf \"%s|\" \"$@\" > \"$(dirname \"$0\")/got.txt\"\n",
        )
        .unwrap();
        let opts = LaunchOptions {
            args: vec!["-w".into(), "two words".into()],
            poll: Some(Duration::from_millis(100)),
            ..Default::default()
        };
        let secs = launch_and_track(&dir, "run.sh", None, &opts).await.unwrap();
        assert!((1..=3).contains(&secs), "ran {secs}s");
        assert_eq!(std::fs::read_to_string(dir.join("got.txt")).unwrap(), "-w|two words|");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn keeps_timing_a_game_a_launcher_started_and_closes_it_when_play_time_is_up() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("Launched");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("launcher.sh"), "sh \"$(dirname \"$0\")/game.sh\" &\n").unwrap();
        std::fs::write(dir.join("game.sh"), "sleep 2\n").unwrap();
        let opts = LaunchOptions {
            poll: Some(Duration::from_millis(200)),
            ..Default::default()
        };
        let secs = launch_and_track(&dir, "launcher.sh", None, &opts).await.unwrap();
        assert!((2..=4).contains(&secs), "ran {secs}s");

        std::fs::write(dir.join("game.sh"), "sleep 30\n").unwrap();
        let stop = Signal::new();
        let s = stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(600)).await;
            s.abort(crate::engine::Abort::Stopped);
        });
        let secs = launch_and_track(&dir, "launcher.sh", Some(&stop), &opts).await.unwrap();
        assert!(secs < 5, "ran {secs}s");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn times_a_windows_program_until_it_closes() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("Sleepy");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("run.cmd"), "@ping -n 2 127.0.0.1 > nul\r\n").unwrap();
        // .cmd needs cmd.exe; the launcher starts .exe files directly, so run cmd.exe itself.
        let cmd = std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into());
        let opts = LaunchOptions {
            args: vec![
                "/d".into(),
                "/c".into(),
                dir.join("run.cmd").to_string_lossy().into_owned(),
            ],
            poll: Some(Duration::from_millis(100)),
            list: Some(Arc::new(|| Box::pin(async { Vec::new() }))),
            ..Default::default()
        };
        let secs = launch_and_track(&dir, &cmd, None, &opts).await.unwrap();
        assert!(secs <= 3, "ran {secs}s");
    }
}
