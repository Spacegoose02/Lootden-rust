use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, anyhow, bail};
use clap::{Parser, Subcommand};
use lootden_client::engine::config::{ClientConfig, add_library_dir, config_path, load_config, save_config_value};
use lootden_client::engine::drives::list_drives;
use lootden_client::engine::extractor::find_seven_zip;
use lootden_client::engine::installed::{InstalledGame, list_installed, uninstall_game};
use lootden_client::engine::installer::{InstallEvent, InstallOptions, install_game, pick_game};
use lootden_client::engine::launcher::{LaunchOptions, Os, find_executable, launch_and_track, save_executable};
use lootden_client::engine::mover::{MoveOptions, MoveProgress, move_game};
use lootden_client::engine::playtime::{PlayEvent, fetch_allowance, watch_play_time};
use lootden_client::engine::rate::format_size;
use lootden_client::engine::saves::{backup_saves, expand_save_path, list_saves, restore_saves};
use lootden_client::engine::updates::{ApplyUpdateOptions, apply_update, undo_update, update_problem};
use lootden_client::engine::verify::{RepairOptions, repair_game, verify_game};
use lootden_client::engine::{Abort, Signal, hostname};
use lootden_client::{Activity, Client};

/// The LootDen client: install, check and remove games from a LootDen server on this PC.
///
/// <game> is an id, a title, or part of a title. Settings come from the config file
/// (`lootden config path`), then LOOTDEN_SERVER, LOOTDEN_TOKEN, LOOTDEN_INSTALL_DIR, LOOTDEN_7Z
/// and LOOTDEN_CONFIG (the older GM_ names still work), then these options.
#[derive(Parser)]
#[command(name = "lootden", version)]
struct Cli {
    /// The server's address (default: serverUrl from the config file).
    #[arg(long, global = true)]
    server: Option<String>,
    /// A personal API token (from `lootden login`) or the server's service token.
    #[arg(long, global = true)]
    token: Option<String>,
    /// Print JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check the server is up.
    Health,
    /// Sign in, save a token for this computer in the config file, and print it.
    Login {
        username: String,
        /// Read from LOOTDEN_PASSWORD when not given.
        #[arg(long, env = "LOOTDEN_PASSWORD", hide_env_values = true)]
        password: String,
        /// The 6-digit code from your authenticator app, for two-step sign-in.
        #[arg(long)]
        code: Option<String>,
        /// What the token is called under Profile, API tokens (default: this computer's name).
        #[arg(long)]
        device: Option<String>,
    },
    /// Show who you are signed in as.
    #[command(alias = "me")]
    Whoami,
    /// List games on the server.
    #[command(alias = "games")]
    List { search: Vec<String> },
    /// Show a game's files.
    #[command(alias = "game")]
    Info { game: Vec<String> },
    /// Download one of a game's files; run it again to resume an interrupted download.
    Download {
        id: String,
        /// The file's index in `lootden info <game>`.
        index: usize,
        /// Where to save it (default: the file's name, here).
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Download, unpack and remove archives.
    Install {
        game: Vec<String>,
        /// Install under this folder (any drive), instead of installDir.
        #[arg(long)]
        dest: Option<PathBuf>,
        /// Keep zip/7z/rar files after unpacking.
        #[arg(long)]
        keep_archives: bool,
    },
    /// Games installed on this computer.
    Installed,
    /// Check an installed game's files, and with --repair fix what's missing or damaged.
    Verify {
        game: Vec<String>,
        #[arg(long)]
        repair: bool,
    },
    /// Launch an installed game and record play time.
    Play {
        game: Vec<String>,
        /// The program to start, relative to the game's folder (remembered for next time).
        #[arg(long)]
        exe: Option<String>,
        /// Also look for installs under this folder.
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// List your save backups on the server.
    Saves { game: Vec<String> },
    /// Upload this PC's saves for an installed game.
    Backup { game: Vec<String> },
    /// Restore your newest (or chosen) save backup.
    Restore {
        game: Vec<String>,
        /// The backup's id from `lootden saves`.
        #[arg(long)]
        id: Option<i64>,
    },
    /// Updates and DLC on the server, and which fit your installs.
    Updates { game: Vec<String> },
    /// Apply an update or DLC to its installed game (keeps a backup).
    Apply {
        update: Vec<String>,
        /// Apply even when the versions don't line up.
        #[arg(long)]
        force: bool,
    },
    /// Undo the most recent update applied to a game.
    UndoUpdate { update: Vec<String> },
    /// Move an installed game to another folder or drive (renamed on the same drive, copied
    /// and then removed across drives).
    Move {
        game: Vec<String>,
        /// The folder to move it into, e.g. D:\Games; the game keeps its folder's name.
        #[arg(long)]
        to: PathBuf,
    },
    /// Delete an installed game from this computer.
    Uninstall { game: Vec<String> },
    /// Drives you can install to, with free space.
    Drives,
    /// Show settings, where they are stored, or change one.
    Config {
        #[command(subcommand)]
        action: Option<ConfigAction>,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Print the settings (the token masked).
    Show,
    /// Print where the settings file is.
    Path,
    /// Keys: serverUrl, apiToken, installDir, sevenZipPath, keepArchives.
    Set { key: String, value: String },
}

#[tokio::main]
async fn main() {
    if let Err(e) = run(Cli::parse()).await {
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
}

fn same_dir(a: &std::path::Path, b: &std::path::Path) -> bool {
    let k = |p: &std::path::Path| {
        std::path::absolute(p)
            .unwrap_or(p.to_path_buf())
            .to_string_lossy()
            .to_lowercase()
    };
    k(a) == k(b)
}

fn size(n: u64) -> String {
    format_size(n as f64)
}

/// An installed game by exact id or title, else a unique partial title (play, verify).
fn find_installed<'a>(installed: &'a [InstalledGame], query: &str, partial: bool) -> Option<&'a InstalledGame> {
    let q = query.to_lowercase();
    installed
        .iter()
        .find(|g| g.game_id == q || g.game_id == query || g.title.to_lowercase() == q)
        .or_else(|| {
            partial
                .then(|| installed.iter().find(|g| g.title.to_lowercase().contains(&q)))
                .flatten()
        })
}

/// Prints install progress: a line per step, and the download's progress in place.
fn progress_printer() -> Arc<dyn Fn(InstallEvent) + Send + Sync> {
    let last = Mutex::new(None::<Instant>);
    Arc::new(move |e| match e {
        InstallEvent::Start { game, game_dir } => {
            println!(
                "Installing {} ({}) to {}",
                game.summary.title,
                size(game.summary.size_bytes),
                game_dir.display()
            )
        }
        InstallEvent::Download {
            file,
            index,
            count,
            received,
            total,
        } => {
            let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
            if l.is_some_and(|t| t.elapsed().as_millis() < 500) && received < total {
                return;
            }
            *l = Some(Instant::now());
            let pct = if total > 0 {
                format!("{:.1}", received as f64 / total as f64 * 100.0)
            } else {
                "100".into()
            };
            let line = format!(
                "[{}/{count}] {file}  {pct}%  {} / {}",
                index + 1,
                size(received),
                size(total)
            );
            eprint!("\r{line:<100}");
        }
        InstallEvent::Downloaded { file, skipped } => {
            eprintln!();
            if skipped {
                println!("Already downloaded: {file}");
            }
        }
        InstallEvent::Extract { archive } => println!("Unpacking {archive}"),
        InstallEvent::Removed { files } => println!("Removed {} archive file(s)", files.len()),
        InstallEvent::Warning { message } => eprintln!("Warning: {message}"),
        InstallEvent::Done { game_dir } => println!("Done: {}", game_dir.display()),
    })
}

/// The game a saves command means: an installed one by id or title, else one on the server.
async fn game_id_for(
    client: &Client,
    config: &ClientConfig,
    query: &str,
) -> anyhow::Result<(String, Option<InstalledGame>)> {
    let installed = list_installed(&config.search_dirs());
    if let Some(g) = find_installed(&installed, query, true) {
        return Ok((g.game_id.clone(), Some(g.clone())));
    }
    let games = client.games().await?;
    Ok((pick_game(&games, query)?.id.clone(), None))
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    let mut config: ClientConfig = load_config()?;
    if let Some(s) = &cli.server {
        config.server_url = s.clone();
    }
    if let Some(t) = &cli.token {
        config.api_token = t.clone();
    }
    let client = Client::new(&config.server_url).with_token(&config.api_token);
    let join = |v: &[String]| v.join(" ");
    match cli.command {
        Command::Health => {
            let h = client.health().await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&h)?);
            } else {
                println!(
                    "{}, version {}, API {}, schema {}",
                    h.status, h.version, h.api_version, h.schema_version
                );
            }
        }
        Command::Login {
            username,
            password,
            code,
            device,
        } => {
            if let Some(s) = &cli.server {
                save_config_value("serverUrl", s)?;
            }
            let device = device.unwrap_or_else(hostname);
            let login = client.login(&username, &password, &device, code.as_deref()).await?;
            save_config_value("apiToken", &login.token)?;
            if cli.json {
                let out = serde_json::json!({ "token": login.token, "user": login.user });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                eprintln!(
                    "Signed in as {} ({}). Token saved to {}",
                    login.user.display_name,
                    login.user.role.as_str(),
                    config_path().display()
                );
                println!("{}", login.token);
            }
        }
        Command::Whoami => {
            let me = client.me().await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&me)?);
            } else {
                match &me.user {
                    Some(u) => println!(
                        "{} ({}, {}{})",
                        u.display_name,
                        u.username,
                        me.role.as_str(),
                        if u.kid_mode { ", kid profile" } else { "" }
                    ),
                    None => println!("Service token ({})", me.role.as_str()),
                }
            }
        }
        Command::List { search } => {
            let q = join(&search).to_lowercase();
            let games: Vec<_> = client
                .games()
                .await?
                .into_iter()
                .filter(|g| q.is_empty() || g.title.to_lowercase().contains(&q))
                .collect();
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&games)?);
            } else {
                for g in &games {
                    let packed = if g.packed { "packed" } else { "      " };
                    println!("{}  {:>9}  {packed}  {}", g.id, size(g.size_bytes), g.title);
                }
                println!("{} game(s)", games.len());
            }
        }
        Command::Info { game } => {
            let games = client.games().await?;
            let id = pick_game(&games, &join(&game))?.id.clone();
            let g = client.game(&id).await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&g)?);
            } else {
                let s = &g.summary;
                println!(
                    "{}  [{}]  {}, {} file(s)",
                    s.title,
                    s.id,
                    size(s.size_bytes),
                    s.file_count
                );
                for f in &g.files {
                    let kind = f
                        .archive
                        .map(|a| {
                            format!(
                                "[{}] ",
                                serde_json::to_value(a)
                                    .ok()
                                    .and_then(|v| v.as_str().map(String::from))
                                    .unwrap_or_default()
                            )
                        })
                        .unwrap_or_default();
                    println!("  {:>9}  {kind}{}", size(f.size), f.path);
                }
            }
        }
        Command::Download { id, index, out } => {
            let game = client.game(&id).await?;
            let file = game
                .files
                .iter()
                .find(|f| f.index == index)
                .ok_or_else(|| anyhow!("{} has no file {index}", game.summary.title))?;
            let dest = out.unwrap_or_else(|| file.path.rsplit('/').next().unwrap_or(&file.path).into());
            let mut last = 0;
            let n = client
                .download_file(&id, index, &dest, |done, total| {
                    let pct = total.filter(|t| *t > 0).map(|t| done * 100 / t).unwrap_or(0);
                    if pct != last || done == 0 {
                        last = pct;
                        eprint!("\r{} {pct}% ({done} bytes)", dest.display());
                    }
                })
                .await?;
            eprintln!();
            println!("{} ({n} bytes)", dest.display());
        }
        Command::Install {
            game,
            dest,
            keep_archives,
        } => {
            if game.is_empty() {
                bail!("Which game? Usage: lootden install <game>");
            }
            let games = client.games().await?;
            let id = pick_game(&games, &join(&game))?.id.clone();
            let dir = dest.unwrap_or_else(|| PathBuf::from(&config.install_dir));
            let mut opts = InstallOptions::new(std::path::absolute(&dir).unwrap_or(dir));
            opts.keep_archives = keep_archives || config.keep_archives;
            opts.seven_zip_path = config.seven_zip_path.clone();
            opts.on_event = Some(progress_printer());
            install_game(&client, &id, &opts).await?;
        }
        Command::Installed => {
            let games = list_installed(&config.search_dirs());
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&games)?);
            } else {
                for g in &games {
                    println!("{}  {}  {}", g.game_id, g.title, g.dir.display());
                }
                println!("{} installed under {}", games.len(), config.install_dir);
            }
        }
        Command::Verify { game, repair } => {
            let installed = list_installed(&config.search_dirs());
            let g = find_installed(&installed, &join(&game), true)
                .ok_or_else(|| anyhow!("\"{}\" is not installed under {}", join(&game), config.install_dir))?;
            let r = verify_game(Some(&client), &g.game_id, &g.dir, &mut |_, _| {}).await?;
            if cli.json && !repair {
                println!("{}", serde_json::to_string_pretty(&r)?);
                return Ok(());
            }
            let broken: Vec<String> = r.missing.iter().chain(&r.changed).cloned().collect();
            println!("Checked {} file(s) of {}", r.checked, g.title);
            for m in &r.missing {
                println!("  missing  {m}");
            }
            for c in &r.changed {
                println!("  changed  {c}");
            }
            if broken.is_empty() {
                println!("All files are fine");
            } else if repair {
                let opts = RepairOptions {
                    seven_zip_path: config.seven_zip_path.clone(),
                    ..Default::default()
                };
                let n = repair_game(
                    &client,
                    &g.game_id,
                    &g.dir,
                    &broken,
                    &opts,
                    &mut |step, r, t| match (r, t) {
                        (Some(r), Some(t)) if t > 0 => eprint!("\r{step}  {}%   ", r * 100 / t),
                        _ => eprintln!("{step}"),
                    },
                )
                .await?;
                eprintln!();
                println!("Repaired {n} file(s)");
            } else {
                println!("Run `lootden verify {} --repair` to fix them", join(&game));
                std::process::exit(2);
            }
        }
        Command::Play { game, exe, dir } => {
            let mut roots = config.search_dirs();
            roots.extend(dir);
            let installed = list_installed(&roots);
            let g = find_installed(&installed, &join(&game), true)
                .ok_or_else(|| anyhow!("\"{}\" is not installed under {}", join(&game), config.install_dir))?;
            if g.platform != "pc" {
                bail!(
                    "{} is a {} game; emulated games can't be played from the Rust client yet",
                    g.title,
                    g.platform
                );
            }
            let exe = match exe.or_else(|| g.executable.clone()) {
                Some(e) => e,
                None => find_executable(&g.dir, &g.title, Os::current())
                    .ok_or_else(|| anyhow!("No executable found in {}; pass --exe <relative path>", g.dir.display()))?,
            };
            if g.executable.as_deref() != Some(exe.as_str()) {
                save_executable(&g.dir, &exe)?;
            }
            // Play time limits: refuse when time's up, warn, and close the game at a hard stop.
            let allowance = fetch_allowance(&client).await.filter(|a| a.limited);
            if let Some(a) = &allowance
                && !a.can_play
            {
                bail!(
                    "{}",
                    a.reason.clone().unwrap_or_else(|| "No play time left today".into())
                );
            }
            println!("Starting {} ({exe})", g.title);
            let stop = Signal::new();
            let watcher = allowance.map(|a| {
                let c = client.clone();
                let s = stop.clone();
                watch_play_time(
                    a,
                    Arc::new(move || {
                        let c = c.clone();
                        Box::pin(async move { fetch_allowance(&c).await })
                    }),
                    Arc::new(move |e| match e {
                        PlayEvent::Warn(m) => eprintln!("{m} min of play time left"),
                        PlayEvent::TimeUp(Some(g)) => eprintln!("Play time is up. The game closes in {g} s; save now!"),
                        PlayEvent::TimeUp(None) => eprintln!("Play time is up."),
                        PlayEvent::Stop => s.abort(Abort::Stopped),
                    }),
                )
            });
            let seconds = launch_and_track(&g.dir, &exe, Some(&stop), &LaunchOptions::default()).await?;
            if let Some(w) = watcher {
                w.abort();
            }
            client
                .report_activity(&Activity {
                    game_id: g.game_id.clone(),
                    device: hostname(),
                    event: "played".into(),
                    install_path: None,
                    seconds: Some(seconds),
                    ended_at: None,
                    moved: false,
                })
                .await;
            println!("Played for {} min", (seconds as f64 / 60.0).round());
        }
        Command::Saves { game } => {
            let id = game_id_for(&client, &config, &join(&game)).await?.0;
            let saves = list_saves(&client, &id).await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&saves)?);
            } else {
                for b in saves {
                    println!(
                        "{:>5}  {}  {:>9}  {}",
                        b.id,
                        b.created_at,
                        size(b.size),
                        b.device.unwrap_or_default()
                    );
                }
            }
        }
        Command::Backup { game } => {
            let (id, local) = game_id_for(&client, &config, &join(&game)).await?;
            let local =
                local.ok_or_else(|| anyhow!("\"{}\" is not installed under {}", join(&game), config.install_dir))?;
            let detail = client.game(&id).await?;
            let template = detail.save_path.ok_or_else(|| {
                anyhow!(
                    "No save location is set for {}; an admin can set it on the game's page",
                    detail.summary.title
                )
            })?;
            let dir = expand_save_path(&template, &local.dir)?;
            let seven =
                find_seven_zip(&config.seven_zip_path)?.ok_or_else(|| anyhow!("7-Zip is needed for save backups"))?;
            let b = backup_saves(&client, &seven, &id, &dir, &hostname()).await?;
            println!("Uploaded {} of saves from {}", size(b.size), dir.display());
        }
        Command::Restore { game, id: save_id } => {
            let (id, local) = game_id_for(&client, &config, &join(&game)).await?;
            let local =
                local.ok_or_else(|| anyhow!("\"{}\" is not installed under {}", join(&game), config.install_dir))?;
            let detail = client.game(&id).await?;
            let template = detail.save_path.ok_or_else(|| {
                anyhow!(
                    "No save location is set for {}; an admin can set it on the game's page",
                    detail.summary.title
                )
            })?;
            let dir = expand_save_path(&template, &local.dir)?;
            let seven =
                find_seven_zip(&config.seven_zip_path)?.ok_or_else(|| anyhow!("7-Zip is needed for save backups"))?;
            let backups = list_saves(&client, &id).await?;
            let chosen = match save_id {
                Some(n) => backups.iter().find(|b| b.id == n),
                None => backups.first(),
            }
            .ok_or_else(|| anyhow!("No save backups for {}", detail.summary.title))?;
            let previous = restore_saves(&client, &seven, &id, chosen.id, &dir).await?;
            let kept = previous
                .map(|p| format!("; your old saves are in {}", p.display()))
                .unwrap_or_default();
            println!("Restored the {} backup to {}{kept}", chosen.created_at, dir.display());
        }
        Command::Updates { game } => {
            let addons = client.games_where(&[("kind", "addon")]).await?;
            let installed = list_installed(&config.search_dirs());
            let q = join(&game).to_lowercase();
            let titles: std::collections::HashMap<String, String> =
                client.games().await?.into_iter().map(|g| (g.id, g.title)).collect();
            let base_title =
                |a: &lootden_shared::GameSummary| a.base_game_id.as_ref().and_then(|b| titles.get(b)).cloned();
            let shown: Vec<_> = addons
                .iter()
                .filter(|a| {
                    q.is_empty()
                        || a.title.to_lowercase().contains(&q)
                        || base_title(a).is_some_and(|t| t.to_lowercase().contains(&q))
                })
                .collect();
            if cli.json {
                // TS #238: each update with its game's title and whether it fits this PC's install.
                let mut out = Vec::new();
                for a in &shown {
                    let local = installed.iter().find(|g| Some(&g.game_id) == a.base_game_id.as_ref());
                    let problem = match (&a.base_game_id, local) {
                        (Some(_), Some(l)) => update_problem(&client.game(&a.id).await?, l),
                        _ => None,
                    };
                    let mut v = serde_json::to_value(a)?;
                    v["gameTitle"] = base_title(a).into();
                    v["installedVersion"] = local.and_then(|l| l.version.clone()).into();
                    v["installed"] = local.is_some().into();
                    v["ready"] = (local.is_some() && problem.is_none()).into();
                    v["problem"] = problem.into();
                    out.push(v);
                }
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            for a in &shown {
                let local = installed.iter().find(|g| Some(&g.game_id) == a.base_game_id.as_ref());
                let versions = match (&a.from_version, &a.version) {
                    (Some(f), Some(v)) => format!("  v{f} -> v{v}"),
                    (None, Some(v)) => format!("  v{v}"),
                    _ => String::new(),
                };
                let state = if a.base_game_id.is_none() {
                    "update only: its game isn't on the server".to_string()
                } else if let Some(l) = local {
                    let detail = client.game(&a.id).await?;
                    update_problem(&detail, l).unwrap_or_else(|| {
                        format!(
                            "ready to apply (installed v{})",
                            l.version.clone().unwrap_or_else(|| "?".into())
                        )
                    })
                } else {
                    "game not installed here".into()
                };
                let kind = serde_json::to_value(a.kind)?.as_str().unwrap_or("").to_string();
                println!(
                    "{}  {kind:<6} {:>9}  {}{versions}\n      for {}: {state}",
                    a.id,
                    size(a.size_bytes),
                    a.title,
                    base_title(a).unwrap_or_else(|| "?".into())
                );
            }
            println!("{} update(s) and DLC", shown.len());
        }
        Command::Apply { update, force } => {
            if update.is_empty() {
                bail!("Which update? Usage: lootden apply <update>");
            }
            let addons = client.games_where(&[("kind", "addon")]).await?;
            let u = pick_game(&addons, &join(&update))?;
            let Some(base) = &u.base_game_id else {
                bail!(
                    "{}'s game isn't on the server, so there's nothing to apply it to",
                    u.title
                );
            };
            let local = list_installed(&config.search_dirs())
                .into_iter()
                .find(|g| &g.game_id == base)
                .ok_or_else(|| anyhow!("Install the game first: lootden install {base}"))?;
            let mut opts = ApplyUpdateOptions::new(std::env::temp_dir().join("lootden-updates"));
            opts.seven_zip_path = config.seven_zip_path.clone();
            opts.force = force;
            opts.on_event = Some(progress_printer());
            opts.on_apply = Some(Arc::new(|mode, target| {
                if mode == "installer" {
                    println!("Running the update's setup program for {}", target.display())
                } else {
                    println!("Copying into {}", target.display())
                }
            }));
            opts.run_installer = Some(Arc::new(|setup, target, args| {
                Box::pin(async move {
                    println!(
                        "Starting {}; point it at {} if it asks",
                        setup.file_name().unwrap_or_default().to_string_lossy(),
                        target.display()
                    );
                    let dir = setup.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                    tokio::process::Command::new(&setup)
                        .args(&args)
                        .current_dir(dir)
                        .status()
                        .await?;
                    Ok(())
                })
            }));
            let r = apply_update(&client, &u.id, &local, &opts).await?;
            if r.mode == "files" {
                let v = r.version.map(|v| format!("; now v{v}")).unwrap_or_default();
                println!(
                    "Applied {}: {} file(s) replaced (backed up), {} added{v}",
                    r.title, r.replaced, r.added
                );
            } else {
                let v = r.version.map(|v| format!("; recorded v{v}")).unwrap_or_default();
                println!("Ran {}{v}", r.title);
            }
        }
        Command::UndoUpdate { update } => {
            let q = join(&update).to_lowercase();
            let installed = list_installed(&config.search_dirs());
            let (g, u) = installed
                .iter()
                .flat_map(|g| g.updates.iter().map(move |u| (g, u)))
                .find(|(_, u)| u.id == q || u.title.to_lowercase() == q || u.title.to_lowercase().contains(&q))
                .ok_or_else(|| anyhow!("No applied update matches \"{}\"", join(&update)))?;
            let r = undo_update(g, &u.id).await?;
            let v = r
                .previous_version
                .map(|v| format!("; back to v{v}"))
                .unwrap_or_default();
            println!("Undid {} on {}{v}", r.title, g.title);
        }
        Command::Uninstall { game } => {
            let installed = list_installed(&config.search_dirs());
            let g = find_installed(&installed, &join(&game), false).ok_or_else(|| {
                anyhow!(
                    "\"{}\" is not installed under {} (use the exact title or id)",
                    join(&game),
                    config.install_dir
                )
            })?;
            uninstall_game(&g.dir, None).await?;
            client
                .report_activity(&Activity {
                    game_id: g.game_id.clone(),
                    device: hostname(),
                    event: "uninstalled".into(),
                    install_path: None,
                    seconds: None,
                    ended_at: None,
                    moved: false,
                })
                .await;
            println!("Removed {}", g.dir.display());
        }
        Command::Move { game, to } => {
            let installed = list_installed(&config.search_dirs());
            let g = find_installed(&installed, &join(&game), false).ok_or_else(|| {
                anyhow!(
                    "\"{}\" is not installed on this computer (use the exact title or id)",
                    join(&game)
                )
            })?;
            println!("Moving {} from {} to {}", g.title, g.dir.display(), to.display());
            let last = Mutex::new(None::<Instant>);
            let opts = MoveOptions {
                on_progress: Some(Arc::new(move |p: MoveProgress| {
                    let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
                    if l.is_some_and(|t| t.elapsed().as_millis() < 500) && p.done < p.total {
                        return;
                    }
                    *l = Some(Instant::now());
                    let pct = (p.done * 100).checked_div(p.total).unwrap_or(100);
                    eprint!(
                        "\rCopying {pct}%  {} of {}, {} of {} files   ",
                        size(p.done),
                        size(p.total),
                        p.files,
                        p.total_files
                    );
                })),
                signal: None,
            };
            let moved = move_game(&g.dir, &to, opts).await?;
            // Found again next time: remembered unless it's already a folder the app searches.
            let parent = moved.dir.parent().map(PathBuf::from).unwrap_or_else(|| to.clone());
            if !config.search_dirs().iter().any(|d| same_dir(d, &parent)) {
                add_library_dir(&parent)?;
            }
            client
                .report_activity(&Activity {
                    game_id: moved.game_id.clone(),
                    device: hostname(),
                    event: "installed".into(),
                    install_path: Some(moved.dir.to_string_lossy().into_owned()),
                    seconds: None,
                    ended_at: None,
                    moved: true,
                })
                .await;
            eprintln!();
            println!("Moved {} to {}", moved.title, moved.dir.display());
        }
        Command::Drives => {
            let drives = list_drives();
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&drives)?);
            } else {
                for d in drives {
                    println!(
                        "{:<16} {:>9} free of {}",
                        d.label,
                        size(d.free_bytes),
                        size(d.total_bytes)
                    );
                }
            }
        }
        Command::Config { action } => match action {
            Some(ConfigAction::Set { key, value }) => {
                save_config_value(&key, &value)?;
                println!("Saved {key} to {}", config_path().display());
            }
            Some(ConfigAction::Path) => println!("{}", config_path().display()),
            Some(ConfigAction::Show) | None => {
                let mut shown = serde_json::to_value(&config).context("settings")?;
                if !config.api_token.is_empty() {
                    shown["apiToken"] = "********".into();
                }
                println!("{}", serde_json::to_string_pretty(&shown)?);
            }
        },
    }
    Ok(())
}
