//! The desktop client's resuming download against a real server socket: the client half of
//! milestone 3 (the TS desktop app resumes the same way, with a `Range` from what it has).

use lootden_client::Client;
use lootden_server::{AppState, Config, app, db};

#[tokio::test]
async fn the_client_resumes_a_download_where_it_stopped() {
    let games = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(games.path().join("Game/Data")).unwrap();
    std::fs::write(games.path().join("Game/Data/big.bin"), "0123456789").unwrap();
    std::fs::write(games.path().join("Game/game.exe"), "exe").unwrap();
    let data = tempfile::tempdir().unwrap();
    let config = Config {
        games_dir: games.path().to_path_buf(),
        data_dir: data.path().to_path_buf(),
        api_token: "svc".into(),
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

    let client = Client::new(format!("http://{addr}")).with_token("svc");
    let game = client.games().await.unwrap().remove(0);
    let detail = client.game(&game.id).await.unwrap();
    let file = detail.files.iter().find(|f| f.path == "Data/big.bin").unwrap();
    let dest = data.path().join("big.bin");

    // Half of it arrived before the connection dropped.
    std::fs::write(&dest, "0123").unwrap();
    let mut seen = Vec::new();
    let size = client
        .download_file(&game.id, file.index, &dest, |done, total| seen.push((done, total)))
        .await
        .unwrap();
    assert_eq!(size, 10);
    assert_eq!(std::fs::read(&dest).unwrap(), b"0123456789");
    assert_eq!(seen.first(), Some(&(4, Some(10))), "picks up at byte 4");
    assert_eq!(seen.last(), Some(&(10, Some(10))));

    // Already complete: nothing to fetch.
    assert_eq!(
        client
            .download_file(&game.id, file.index, &dest, |_, _| {})
            .await
            .unwrap(),
        10
    );
    // Longer than the server's copy (the file changed): starts over.
    std::fs::write(&dest, "0123456789XX").unwrap();
    assert_eq!(
        client
            .download_file(&game.id, file.index, &dest, |_, _| {})
            .await
            .unwrap(),
        10
    );
    assert_eq!(std::fs::read(&dest).unwrap(), b"0123456789");

    // Without a token: the server's 401 comes back as an error.
    let anon = Client::new(format!("http://{addr}"));
    let err = anon
        .download_file(&game.id, file.index, &dest, |_, _| {})
        .await
        .unwrap_err();
    assert!(err.to_string().contains("401"), "{err}");
}
