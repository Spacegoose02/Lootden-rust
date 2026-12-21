//! RetroArch saves between the handheld and the server, against a real server on a socket.

use std::collections::BTreeMap;

use lootden_android::saves::{backup, restore, zip_save};
use lootden_client::Client;
use lootden_client::engine::saves::upload_save;

mod common;
use common::{admin_token, serve, write};

#[tokio::test]
async fn saves_follow_the_player_to_the_handheld_and_back() {
    let work = tempfile::tempdir().unwrap();
    let w = work.path();
    let games = w.join("games");
    write(games.join("Emulation/snes/Zelda.sfc"), "rom");
    std::fs::create_dir_all(w.join("data")).unwrap();
    let url = serve(&games, &w.join("data")).await;
    let client = Client::new(&url).with_token(admin_token(&url).await);
    let id = client.games().await.unwrap()[0].id.clone();

    // The desktop app backed up a save.
    let pc = w.join("pc/Zelda.srm");
    write(&pc, "from the pc");
    upload_save(&client, &id, zip_save(&pc).unwrap(), "Gaming PC", None)
        .await
        .unwrap();

    let sd = w.join("sd");
    let rom = sd.join("ROMs/snes/Zelda/Zelda.sfc");
    write(&rom, "rom");
    let got = restore(&client, &id, &rom, &sd, "Retroid", None).await.unwrap();
    assert!(got.is_some());
    assert_eq!(
        std::fs::read_to_string(rom.with_extension("srm")).unwrap(),
        "from the pc"
    );
    // Once restored, the same backup isn't brought over again.
    assert_eq!(restore(&client, &id, &rom, &sd, "Retroid", got).await.unwrap(), None);

    // Playing changed the save: it goes up as this handheld's backup.
    let before = BTreeMap::new();
    std::fs::write(rom.with_extension("srm"), "played on the handheld").unwrap();
    let b = backup(&client, &id, &rom, &sd, "Retroid", &before)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(b.device.as_deref(), Some("Retroid"));
    // Its own backup isn't restored over it.
    assert_eq!(restore(&client, &id, &rom, &sd, "Retroid", None).await.unwrap(), None);
    // Nothing changed since: nothing to back up.
    let snap = lootden_android::saves::snapshot(&rom, &sd);
    assert!(
        backup(&client, &id, &rom, &sd, "Retroid", &snap)
            .await
            .unwrap()
            .is_none()
    );
}
