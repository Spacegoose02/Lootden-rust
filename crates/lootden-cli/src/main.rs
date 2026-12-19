use clap::{Parser, Subcommand};
use lootden_client::Client;

/// Command line tool for a LootDen server.
#[derive(Parser)]
#[command(name = "lootden", version)]
struct Cli {
    /// The server's address.
    #[arg(long, env = "LOOTDEN_SERVER", default_value = "http://localhost:8080", global = true)]
    server: String,
    /// A personal API token (from `lootden login`) or the server's service token.
    #[arg(long, env = "LOOTDEN_TOKEN", global = true, hide_env_values = true)]
    token: Option<String>,
    /// Print JSON instead of a table.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check the server is up.
    Health,
    /// List the library's games.
    Games,
    /// Show one game.
    Game { id: String },
    /// Sign in and print a personal API token for this device (set it as LOOTDEN_TOKEN).
    Login {
        username: String,
        /// Read from LOOTDEN_PASSWORD when not given.
        #[arg(long, env = "LOOTDEN_PASSWORD", hide_env_values = true)]
        password: String,
        /// The 6-digit code from your authenticator app, for two-step sign-in.
        #[arg(long)]
        code: Option<String>,
        /// What the token is called under Profile, API tokens.
        #[arg(long, default_value = "LootDen CLI")]
        device: String,
    },
    /// Show who the token signs in as.
    Me,
    /// Download one of a game's files; run it again to resume an interrupted download.
    Download {
        id: String,
        /// The file's index in `lootden game <id>`.
        index: usize,
        /// Where to save it (default: the file's name, here).
        #[arg(long)]
        out: Option<std::path::PathBuf>,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let mut client = Client::new(&cli.server);
    if let Some(t) = &cli.token {
        client = client.with_token(t);
    }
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
        Command::Games => {
            let games = client.games().await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&games)?);
            } else {
                for g in &games {
                    let year = g.release_year.map(|y| y.to_string()).unwrap_or_default();
                    println!("{:<24} {:<40} {:<6} {}", g.id, g.title, g.platform, year);
                }
                println!("{} games", games.len());
            }
        }
        Command::Game { id } => {
            let g = client.game(&id).await?;
            println!("{}", serde_json::to_string_pretty(&g)?);
        }
        Command::Login {
            username,
            password,
            code,
            device,
        } => {
            let login = client.login(&username, &password, &device, code.as_deref()).await?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({ "token": login.token, "user": login.user }))?
                );
            } else {
                eprintln!(
                    "Signed in as {} ({}).",
                    login.user.display_name,
                    login.user.role.as_str()
                );
                println!("{}", login.token);
            }
        }
        Command::Download { id, index, out } => {
            let game = client.game(&id).await?;
            let file = game
                .files
                .iter()
                .find(|f| f.index == index)
                .ok_or_else(|| anyhow::anyhow!("{} has no file {index}", game.summary.title))?;
            let dest = out.unwrap_or_else(|| file.path.rsplit('/').next().unwrap_or(&file.path).into());
            let mut last = 0;
            let size = client
                .download_file(&id, index, &dest, |done, total| {
                    let pct = total.filter(|t| *t > 0).map(|t| done * 100 / t).unwrap_or(0);
                    if pct != last || done == 0 {
                        last = pct;
                        eprint!("\r{} {pct}% ({done} bytes)", dest.display());
                    }
                })
                .await?;
            eprintln!();
            println!("{} ({size} bytes)", dest.display());
        }
        Command::Me => {
            println!("{}", serde_json::to_string_pretty(&client.me().await?)?);
        }
    }
    Ok(())
}
