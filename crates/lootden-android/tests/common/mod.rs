//! Shared by the Android app's server tests: a real server on a socket, files.
#![allow(dead_code)]

use std::path::Path;

use lootden_server::{AppState, Config, app, db};

pub async fn serve(games: &Path, data: &Path) -> String {
    let config = Config {
        games_dir: games.to_path_buf(),
        data_dir: data.to_path_buf(),
        api_token: "t0ken".into(),
        metadata_auto: false,
        ..Config::from_lookup(|_| None)
    };
    let state = AppState::new(db::open_in_memory().unwrap(), &config).unwrap();
    state.rescan().await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app(state, None);
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    format!("http://{addr}")
}

pub fn write(p: impl AsRef<Path>, content: impl AsRef<[u8]>) {
    let p = p.as_ref();
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// Makes the first admin and answers a personal token for them (routes that need a person).
pub async fn admin_token(url: &str) -> String {
    let anon = lootden_client::Client::new(url);
    anon.setup("dad", "password1").await.unwrap();
    anon.login("dad", "password1", "test", None).await.unwrap().token
}
