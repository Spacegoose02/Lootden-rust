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
    if std::env::args().any(|a| a == "--demo") {
        let added = demo::seed(&conn)?;
        tracing::info!("demo: added {added} games");
    }

    let router = app(AppState::new(conn), config.web_dir.as_deref());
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
