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
    // A backup chosen under Settings, Backups replaces the database before it opens.
    let restored = match lootden_server::backups::apply_pending_restore(&config.data_dir, &file) {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("The staged restore couldn't be used and was left in place: {e}");
            false
        }
    };
    let conn = db::open(&file)?;
    if restored {
        tracing::warn!("Restored the database from a backup; the one it replaced is kept as .before-restore");
    }
    tracing::info!("database {} at schema {}", file.display(), db::schema_version(&conn)?);
    let demo_mode = std::env::args().any(|a| a == "--demo");
    if demo_mode {
        let made = demo::prepare_folder(&config.games_dir)?;
        tracing::info!("demo: made {made} games in {}", config.games_dir.display());
    }

    let state = AppState::new(conn, &config)?;
    first_admin(&state, &config).await?;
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
    spawn_daily_backups(state.clone());
    // Download Manager games that were mid-download carry on.
    if let Err(e) = state.direct_resume_all().await {
        tracing::warn!("Couldn't resume the Download Manager: {e:?}");
    }
    // Finished downloads are imported every minute.
    let reconciler = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            if let Err(e) = reconciler.reconcile().await {
                tracing::warn!("Download import failed: {e:?}");
            }
        }
    });

    spawn_family_timers(state.clone());
    let chat = state.clone();
    tokio::spawn(async move { chat.chat_restart().await });
    // Store accounts sync 10 minutes after start, then twice a day.
    let addons = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10 * 60)).await;
        loop {
            lootden_server::addons::accounts::sync_all(&addons).await;
            tokio::time::sleep(Duration::from_secs(12 * 3600)).await;
        }
    });

    // Release sources: 2 minutes after start, then every half hour.
    let src = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2 * 60)).await;
        loop {
            src.sources_run().await;
            tokio::time::sleep(Duration::from_secs(30 * 60)).await;
        }
    });

    // Kids running out of time while playing, and game nights starting within the hour.
    let house = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            house.house_watch_tick().await;
        }
    });

    // A newer app release, once an admin has fetched one: 5 minutes after start, then twice a day.
    let clients = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5 * 60)).await;
        loop {
            if let Err(e) = clients.clients.refresh(&clients).await {
                tracing::warn!("Checking for a new app release failed: {e}");
            }
            tokio::time::sleep(Duration::from_secs(12 * 3600)).await;
        }
    });

    // Home Assistant connects at start and gets every sensor again every five minutes.
    let house = state.clone();
    tokio::spawn(async move {
        lootden_server::integrations::homeassistant::restart(&house).await;
        loop {
            tokio::time::sleep(Duration::from_secs(5 * 60)).await;
            lootden_server::integrations::homeassistant::publish_all(&house).await;
        }
    });

    // Wishlist prices 2 minutes after start, then twice a day.
    let prices = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2 * 60)).await;
        loop {
            if let Err(e) = lootden_server::integrations::prices::scheduled(&prices).await {
                tracing::warn!("Price check failed: {e}");
            }
            tokio::time::sleep(Duration::from_secs(12 * 3600)).await;
        }
    });

    // Update checks 10 minutes after start, then daily.
    let versions = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10 * 60)).await;
        loop {
            lootden_server::versions::run(&versions, 24).await;
            tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
        }
    });

    let router = app(state, config.web_dir.as_deref());
    let addr = format!("{}:{}", config.host, config.port);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .with_context(|| format!("listening on {addr}"))?;
    tracing::info!("LootDen listening on http://{addr}");
    // The socket address is how sign-in limits and forward-auth tell clients apart.
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    Ok(())
}

/// Makes the first admin from `LOOTDEN_ADMIN_USERNAME` / `_PASSWORD` while there are no accounts.
async fn first_admin(state: &AppState, config: &Config) -> anyhow::Result<()> {
    let count = state
        .with_db(|c, _| Ok(lootden_server::users::count(c)?))
        .await
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    if count == 0 && !config.admin_username.is_empty() && !config.admin_password.is_empty() {
        let new = lootden_server::users::NewUser {
            username: config.admin_username.clone(),
            role: Some(lootden_shared::Role::Admin),
            ..Default::default()
        };
        state
            .create_user(new, Some(config.admin_password.clone()), true)
            .await
            .map_err(|e| anyhow::anyhow!("making the first admin: {e:?}"))?;
        tracing::info!(
            "Created the first admin from LOOTDEN_ADMIN_USERNAME ({})",
            config.admin_username
        );
    } else if count == 0 {
        tracing::warn!("No accounts yet: open the web UI to create the first admin.");
    }
    // Expired browser sessions, once a start (the TS server prunes them too).
    let _ = state.with_db(|c, _| Ok(lootden_server::auth::prune_sessions(c)?)).await;
    Ok(())
}

/// The wishlist sync (30 s after start, then every 6 hours) and the wanted list's pass
/// (90 s after start, then every 30 minutes), as the TS server schedules them.
fn spawn_family_timers(state: AppState) {
    let s = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        loop {
            s.sync_wishlist(true).await;
            tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
        }
    });
    // Den Duty: polled every minute while the link is set up; first look after 5 seconds.
    let s = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        loop {
            s.denduty_sync().await;
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(90)).await;
        loop {
            if let Err(e) = state.run_wanted().await {
                tracing::warn!("Wanted search failed: {e:?}");
            }
            tokio::time::sleep(Duration::from_secs(30 * 60)).await;
        }
    });
}

/// Database backups: once a day when switched on (Settings, Backups); first check after 5 minutes.
fn spawn_daily_backups(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5 * 60)).await;
        loop {
            let data = state.data_dir.clone();
            if let Err(e) = state
                .with_db(move |c, _| lootden_server::backups::run_daily(c, &data))
                .await
            {
                tracing::warn!("Backup failed: {e:?}");
            }
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    });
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
