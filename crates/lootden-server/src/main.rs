use std::time::Duration;

use anyhow::Context;
use lootden_server::{AppState, Config, app, db, demo};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();

    let config = Config::from_env();
    let file = config.db_file();
    let conn = db::open(&file)?;
    tracing::info!("database {} at schema {}", file.display(), db::schema_version(&conn)?);
    let demo_mode = std::env::args().any(|a| a == "--demo");
    if demo_mode {
        let made = demo::prepare_folder(&config.games_dir)?;
        tracing::info!("demo: made {made} games in {}", config.games_dir.display());
    }

    let state = AppState::new(conn, &config);
    state
        .rescan()
        .await
        .map_err(|e| anyhow::anyhow!("first scan failed: {e:?}"))?;
    if demo_mode {
        let added = state
            .with_db(|c, _| Ok(demo::seed_metadata(c)?))
            .await
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        tracing::info!("demo: added metadata for {added} games");
    }
    tracing::info!(
        "library: {} entries in {}",
        state.library.stats().game_count,
        config.games_dir.display()
    );
    spawn_rescans(state.clone(), &config);

    let router = app(state, config.web_dir.as_deref());
    let addr = format!("{}:{}", config.host, config.port);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .with_context(|| format!("listening on {addr}"))?;
    tracing::info!("LootDen listening on http://{addr}");
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

/// Rescans: a full one every `scan_interval_minutes`, and, with `watch`, one soon after the
/// games folder's top levels change (checked every 15 seconds: cheap, and it works on network
/// shares that don't report changes).
fn spawn_rescans(state: AppState, config: &Config) {
    let full = Duration::from_secs(config.scan_interval_minutes * 60);
    let watch = config.watch;
    tokio::spawn(async move {
        let library = state.library.clone();
        let fingerprint = move || {
            let library = library.clone();
            async move {
                tokio::task::spawn_blocking(move || library.fingerprint())
                    .await
                    .unwrap_or(0)
            }
        };
        let mut seen = fingerprint().await;
        let mut last_full = tokio::time::Instant::now();
        loop {
            tokio::time::sleep(Duration::from_secs(15)).await;
            let due = !full.is_zero() && last_full.elapsed() >= full;
            let changed = watch && {
                let now = fingerprint().await;
                std::mem::replace(&mut seen, now) != now
            };
            if due || changed {
                if let Err(e) = state.rescan().await {
                    tracing::error!("Rescan failed: {e:?}");
                }
                last_full = tokio::time::Instant::now();
            }
        }
    });
}
