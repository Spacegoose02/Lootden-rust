//! Shared by the client's server tests: a real server on a socket, 7-Zip, files.
#![allow(dead_code)]

use std::path::Path;

use lootden_client::engine::extractor::{SevenZip, find_seven_zip};
use lootden_server::{AppState, Config, app, db};

pub struct Server {
    pub url: String,
    _data: tempfile::TempDir,
}

pub async fn serve(games: &Path) -> Server {
    let data = tempfile::tempdir().unwrap();
    let config = Config {
        games_dir: games.to_path_buf(),
        data_dir: data.path().to_path_buf(),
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
    Server {
        url: format!("http://{addr}"),
        _data: data,
    }
}

pub fn seven_zip() -> Option<SevenZip> {
    let s = find_seven_zip("").unwrap();
    if s.is_none() {
        eprintln!("7-Zip is not installed; skipping");
    }
    s
}

pub fn write(p: impl AsRef<Path>, content: impl AsRef<[u8]>) {
    let p = p.as_ref();
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// `7z a <args...>`, quietly.
pub fn seven(s: &SevenZip, args: &[&std::ffi::OsStr]) {
    let ok = std::process::Command::new(&s.path)
        .arg("a")
        .args(args)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(ok, "7-Zip failed");
}

/// Makes the first admin and answers a personal token for them (routes that need a person).
pub async fn admin_token(url: &str) -> String {
    let anon = lootden_client::Client::new(url);
    anon.setup("dad", "password1").await.unwrap();
    anon.login("dad", "password1", "test", None).await.unwrap().token
}
