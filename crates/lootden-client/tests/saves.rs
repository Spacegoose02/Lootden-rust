//! Save backups against a real server on a socket: ports saves.test.ts's backup and restore.

use lootden_client::Client;
use lootden_client::engine::saves::{backup_saves, list_saves, restore_saves};

mod common;
use common::{admin_token, serve, seven_zip, write};

#[tokio::test]
async fn backs_up_then_restores_while_keeping_the_old_saves() {
    let Some(sz) = seven_zip() else { return };
    let work = tempfile::tempdir().unwrap();
    let w = work.path();
    write(w.join("games/Hades/Hades.exe"), "x");
    let server = serve(&w.join("games")).await;
    let api = Client::new(&server.url).with_token(admin_token(&server.url).await);
    let game_id = api.games().await.unwrap().remove(0).id;

    let save_dir = w.join("saves/Hades");
    write(save_dir.join("Profile1/slot.sav"), "level 12");
    let backup = backup_saves(&api, &sz, &game_id, &save_dir, "desktop").await.unwrap();
    assert_eq!(backup.device.as_deref(), Some("desktop"));
    assert_eq!(list_saves(&api, &game_id).await.unwrap().len(), 1);

    std::fs::write(save_dir.join("Profile1/slot.sav"), "level 1 on the laptop").unwrap();
    let previous = restore_saves(&api, &sz, &game_id, backup.id, &save_dir)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(save_dir.join("Profile1/slot.sav")).unwrap(),
        "level 12"
    );
    assert_eq!(
        std::fs::read_to_string(previous.join("Profile1/slot.sav")).unwrap(),
        "level 1 on the laptop"
    );
    let names: Vec<String> = std::fs::read_dir(w.join("saves"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.iter().any(|n| n.starts_with("Hades.gm-backup-")), "{names:?}");
}
