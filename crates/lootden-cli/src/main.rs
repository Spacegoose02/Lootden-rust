use clap::{Parser, Subcommand};
use lootden_client::Client;

/// Command line tool for a LootDen server.
#[derive(Parser)]
#[command(name = "lootden", version)]
struct Cli {
    /// The server's address.
    #[arg(long, env = "LOOTDEN_SERVER", default_value = "http://localhost:8080", global = true)]
    server: String,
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
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let client = Client::new(&cli.server);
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
    }
    Ok(())
}
