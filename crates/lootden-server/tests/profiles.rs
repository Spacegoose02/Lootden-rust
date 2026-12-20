//! A person's web browser rules, merging duplicate profiles and the Yamtrack export: ported from
//! the TS server's test/browser-policy.test.ts and the merge half of test/server.test.ts (the
//! TinyAuth sign-in part of that test is covered by tests/auth.rs).

mod family_support;

use family_support::{SVC, make_app};
use lootden_shared::Role;
use serde_json::json;

#[tokio::test]
async fn makes_kid_profiles_kid_safe_and_lets_admins_block_and_allow_sites_per_person() {
    let t = make_app(None).await;
    let admin = t.person("boss", Role::Admin, false).await;
    let sam = t.person("sam", Role::User, false).await;
    let kid = t.person("kiddo", Role::User, true).await;

    assert_eq!(
        t.get("/api/me/browser", &sam.h()).await.json(),
        json!({ "mode": "open", "allowed": [], "blocked": [] })
    );
    assert_eq!(
        t.get("/api/me/browser", &kid.h()).await.json(),
        json!({ "mode": "kids", "allowed": [], "blocked": [] })
    );

    // Only admins change it.
    assert_eq!(
        t.put(
            &format!("/api/users/{}/browser", sam.id),
            &sam.h(),
            json!({ "blocked": [] })
        )
        .await
        .code(),
        403
    );
    assert_eq!(
        t.get(&format!("/api/users/{}/browser", kid.id), &kid.h()).await.code(),
        403
    );

    let saved = t
        .put(
            &format!("/api/users/{}/browser", sam.id),
            &admin.h(),
            json!({ "blocked": ["https://www.Twitch.tv/somebody", "*.roblox.com", "twitch.tv"] }),
        )
        .await;
    assert_eq!(
        saved.json(),
        json!({ "mode": "open", "allowed": [], "blocked": ["twitch.tv", "roblox.com"] })
    );
    assert_eq!(
        t.get("/api/me/browser", &sam.h()).await.json()["blocked"],
        json!(["twitch.tv", "roblox.com"])
    );

    assert_eq!(
        t.put(
            &format!("/api/users/{}/browser", kid.id),
            &admin.h(),
            json!({ "allowed": ["not a site"] })
        )
        .await
        .code(),
        400
    );
    assert_eq!(
        t.put(
            &format!("/api/users/{}/browser", kid.id),
            &admin.h(),
            json!({ "mode": "anything" })
        )
        .await
        .code(),
        400
    );
    t.put(
        &format!("/api/users/{}/browser", kid.id),
        &admin.h(),
        json!({ "allowed": ["minecraft.net"] }),
    )
    .await;
    assert_eq!(
        t.get("/api/me/browser", &kid.h()).await.json(),
        json!({ "mode": "kids", "allowed": ["minecraft.net"], "blocked": [] })
    );
    t.put(
        &format!("/api/users/{}/browser", kid.id),
        &admin.h(),
        json!({ "mode": "open" }),
    )
    .await;
    assert_eq!(
        t.get(&format!("/api/users/{}/browser", kid.id), &admin.h())
            .await
            .json(),
        json!({ "mode": "open", "allowed": ["minecraft.net"], "blocked": [] })
    );
    assert_eq!(t.get("/api/users/9999/browser", &admin.h()).await.code(), 404);
}

#[tokio::test]
async fn merges_duplicate_profiles_of_one_person() {
    let t = make_app(None).await;
    let owner = t.person("owner", Role::Admin, false).await;
    let dup = t.person("dup", Role::User, false).await;
    let kid = t.person("kiddo", Role::User, true).await;
    let act = |gid: &str, event: &str, path: &str, seconds: i64| json!({ "gameId": gid, "device": "PC", "event": event, "installPath": path, "seconds": seconds });

    // Both have play time and the same game installed on one PC.
    t.post("/api/me/activity", &owner.h(), act("g1", "played", "", 600))
        .await;
    t.post("/api/me/activity", &dup.h(), act("g1", "played", "", 300)).await;
    t.post(
        "/api/me/activity",
        &owner.h(),
        act("g1", "installed", "C:/Games/kept", 0),
    )
    .await;
    t.post("/api/me/activity", &dup.h(), act("g1", "installed", "C:/Games/dup", 0))
        .await;
    t.post("/api/me/activity", &dup.h(), act("g2", "installed", "C:/Games/g2", 0))
        .await;
    let token = t
        .post("/api/me/tokens", &dup.h(), json!({ "name": "desktop" }))
        .await
        .json()["token"]
        .as_str()
        .unwrap()
        .to_string();

    // A kid can't be merged into a grown-up.
    assert_eq!(
        t.get(&format!("/api/users/{}/merge?from={}", owner.id, kid.id), &owner.h())
            .await
            .code(),
        409
    );
    assert_eq!(
        t.get(&format!("/api/users/{}/merge?from={}", owner.id, owner.id), &owner.h())
            .await
            .code(),
        400
    );
    assert_eq!(
        t.get(&format!("/api/users/{}/merge?from={}", owner.id, dup.id), &dup.h())
            .await
            .code(),
        403
    );

    // Preview changes nothing.
    let preview = t
        .get(&format!("/api/users/{}/merge?from={}", owner.id, dup.id), &owner.h())
        .await
        .json();
    assert_eq!(preview["moved"]["play_sessions"], 1, "{preview}");
    assert_eq!(preview["moved"]["user_games"], 1);
    assert_eq!(preview["dropped"]["user_games"], 1);
    assert_eq!(preview["drop"]["username"], "dup");
    assert_eq!(t.get("/api/me", &dup.h()).await.json()["user"]["username"], "dup");

    let merged = t
        .post(
            &format!("/api/users/{}/merge", owner.id),
            &owner.h(),
            json!({ "from": dup.id }),
        )
        .await;
    assert_eq!(merged.code(), 200, "{}", merged.text);
    assert_eq!(merged.json()["user"]["username"], "owner");
    let users = t.get("/api/users", SVC).await.json();
    assert!(!users.as_array().unwrap().iter().any(|u| u["username"] == "dup"));
    let seconds = t
        .sql_strings("SELECT CAST(SUM(seconds) AS TEXT) FROM play_sessions")
        .await;
    assert_eq!(seconds, ["900"]);
    let games = t.get("/api/me/games", &owner.h()).await.json();
    assert!(games.as_array().unwrap().iter().any(|g| g["gameId"] == "g2"));
    // The duplicate's signed-in app now opens the kept profile.
    let bearer = format!("Bearer {token}");
    assert_eq!(
        t.get("/api/me", &[("authorization", bearer.as_str())]).await.json()["user"]["username"],
        "owner"
    );
}

#[tokio::test]
async fn exports_played_and_installed_games_for_yamtrack() {
    let t = make_app(None).await;
    let sam = t.person("sam", Role::User, false).await;
    let id = t.game_id("portal").await;
    t.post(
        "/api/me/activity",
        &sam.h(),
        json!({ "gameId": id, "device": "PC", "event": "played", "seconds": 5400 }),
    )
    .await;
    let csv = t.get("/api/me/export/yamtrack.csv", &sam.h()).await;
    assert_eq!(csv.code(), 200);
    let lines: Vec<&str> = csv.text.lines().collect();
    assert_eq!(
        lines[0],
        "media_id,source,media_type,title,image,season_number,episode_number,score,status,notes,start_date,end_date,progress"
    );
    assert_eq!(lines.len(), 2);
    assert!(lines[1].starts_with(",manual,game,"), "{}", lines[1]);
    // Played, so "In progress", from the first day it was played, with 90 minutes.
    let cells: Vec<&str> = lines[1].split(',').collect();
    assert_eq!(cells[8..10], ["In progress", "Exported from LootDen"]);
    assert_eq!(cells[10].len(), 10, "a start date: {}", lines[1]);
    assert_eq!(cells[12], "90");
}
