//! LAN copies between PCs: ports peer.test.ts. The server's presence and peer-source routes
//! come with the family/social workstream, so the ticket is signed here with the PC's key.

use std::sync::{Arc, Mutex};

use base64::Engine;
use lootden_client::Client;
use lootden_client::engine::installed::MANIFEST_NAME;
use lootden_client::engine::installer::{InstallOptions, install_game, pick_game};
use lootden_client::engine::peer::{
    PeerInstallOptions, PeerShare, PeerShareOptions, PeerSource, install_from_peer, sign_ticket,
};
use lootden_client::engine::verify::verify_game;

mod common;
use common::{serve, seven, seven_zip, write};

#[tokio::test]
async fn copies_an_installed_game_from_another_pc_with_a_ticket_for_that_game_only() {
    let Some(sz) = seven_zip() else { return };
    let work = tempfile::tempdir().unwrap();
    let w = work.path();
    let games = w.join("games");
    let staging = w.join("staging/Big Game");
    write(staging.join("Big.exe"), "b".repeat(250_000));
    write(staging.join("Data/world.pak"), "w".repeat(80_000));
    std::fs::create_dir_all(&games).unwrap();
    seven(
        &sz,
        &[
            "-tzip".as_ref(),
            games.join("Big Game.zip").as_os_str(),
            staging.as_os_str(),
        ],
    );
    let server = serve(&games).await;
    let api = Client::new(&server.url).with_token("t0ken");
    let game = pick_game(&api.games().await.unwrap(), "Big Game").unwrap().clone();
    let mut o = InstallOptions::new(w.join("A"));
    o.device = Some("Den-PC".into());
    let on_a = install_game(&api, &game.id, &o).await.unwrap();

    let key = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([42u8; 32]);
    let k = key.clone();
    let (gid, dir) = (game.id.clone(), on_a.clone());
    let mut share = PeerShare::new(PeerShareOptions {
        key: Arc::new(move || Some(k.clone())),
        game_dir: Arc::new(move |id| {
            let found = (id == gid).then(|| dir.clone());
            Box::pin(async move { found })
        }),
        port: 0,
        limiter: None,
    });
    let port = share.start().await.unwrap();
    let url = format!("http://127.0.0.1:{port}");
    let exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    let source = PeerSource {
        device: "Den-PC".into(),
        urls: vec![url.clone()],
        ticket: sign_ticket(&key, &game.id, exp),
        version: None,
    };

    let refused = reqwest::get(format!("{url}/lootden-peer/v1/games/{}/files?t=nope", game.id))
        .await
        .unwrap();
    assert_eq!(refused.status(), 403);
    let other = sign_ticket(&key, "another-game", exp);
    let refused = reqwest::get(format!("{url}/lootden-peer/v1/games/{}/files?t={other}", game.id))
        .await
        .unwrap();
    assert_eq!(refused.status(), 403, "a ticket for another game");

    let peers = Arc::new(Mutex::new(Vec::new()));
    let p = peers.clone();
    let mut po = PeerInstallOptions::new(w.join("B"));
    po.device = Some("Kid-PC".into());
    po.on_peer = Some(Arc::new(move |d| p.lock().unwrap().push(d.to_string())));
    let dir = install_from_peer(&api, &game.id, &source, &po).await.unwrap();
    assert_eq!(*peers.lock().unwrap(), ["Den-PC"]);
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort();
    assert_eq!(names, ["Big.exe", "Data"], "unpacked, nothing to extract");
    assert_eq!(
        std::fs::read_to_string(dir.join("Big.exe")).unwrap(),
        "b".repeat(250_000)
    );
    let m: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join(MANIFEST_NAME)).unwrap()).unwrap();
    assert_eq!(m["gameId"], game.id.as_str());
    let v = verify_game(Some(&api), &game.id, &dir, &mut |_, _| {}).await.unwrap();
    assert_eq!((v.basis, v.missing.len(), v.changed.len()), ("install", 0, 0));
    assert_eq!(share.busy(), 0);
    share.stop();

    // Unreachable: an error (so the app downloads from the server), and no half copy.
    let gone = PeerSource {
        device: "Gone-PC".into(),
        urls: vec!["http://127.0.0.1:1".into()],
        ticket: "x.y".into(),
        version: None,
    };
    let target = w.join("C");
    let err = install_from_peer(&api, &game.id, &gone, &PeerInstallOptions::new(&target))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Couldn't reach Gone-PC"), "{err}");
    assert!(!target.join("Big Game").exists());
}
