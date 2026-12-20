//! Game achievements and play history: ported from the TS server's test/achievements.test.ts
//! (its journal test lives with the journal routes).

mod family_support;

use std::sync::Arc;

use family_support::{Fake, SVC, T, json_resp, make_app};
use lootden_server::achievements::loose_title;
use lootden_server::family;
use lootden_shared::Role;
use serde_json::{Value, json};

fn web() -> Arc<Fake> {
    Fake::new(|u, _| {
        let path = u.path();
        if path.ends_with("/GetSchemaForGame/v2/") {
            return json_resp(
                json!({ "game": { "gameName": "Portal 2", "availableGameStats": { "achievements": [
                { "name": "WAKE_UP", "displayName": "Wake Up Call", "description": "Survive the manual", "icon": "https://i/wake.jpg", "icongray": "https://i/wake-g.jpg" },
                { "name": "SECRET", "displayName": "Secret", "description": "Spoiler", "icon": "https://i/s.jpg", "icongray": "https://i/s-g.jpg", "hidden": 1 },
            ] } } }),
            );
        }
        if path.ends_with("/GetPlayerAchievements/v1/") {
            return json_resp(json!({ "playerstats": { "success": true, "achievements": [
                { "apiname": "WAKE_UP", "achieved": 1, "unlocktime": 1_700_000_000 },
                { "apiname": "SECRET", "achieved": 0, "unlocktime": 0 },
            ] } }));
        }
        if path.ends_with("/GetGlobalAchievementPercentagesForApp/v2/") {
            return json_resp(json!({ "achievementpercentages": { "achievements": [
                { "name": "WAKE_UP", "percent": "91.23" }, { "name": "SECRET", "percent": 3.4 },
            ] } }));
        }
        if path.ends_with("/API_GetUserCompletionProgress.php") {
            return json_resp(
                json!({ "Results": [{ "GameID": 228, "Title": "Super Mario World", "ConsoleName": "SNES" }] }),
            );
        }
        if path.ends_with("/API_GetGameInfoAndUserProgress.php") {
            return json_resp(
                json!({ "Title": "Super Mario World", "NumDistinctPlayers": 200, "Achievements": {
                "1": { "ID": 1, "Title": "Yoshi!", "Description": "Find Yoshi", "Points": 5, "BadgeName": "100", "DateEarned": "2026-10-01 18:20:00", "NumAwarded": 150 },
                "2": { "ID": 2, "Title": "Star Road", "Description": "Find it", "Points": 10, "BadgeName": "101", "NumAwarded": 20 },
            } }),
            );
        }
        panic!("Unexpected network call in test: {u}");
    })
}

/// `ctx.addons.connect`: an account row, sealed with the vault like the registry stores it.
async fn connect(t: &T, user_id: i64, addon: &'static str, config: Value) {
    let sealed = t.state.vault.encrypt(&config.to_string());
    t.state
        .with_db(move |c, _| {
            c.execute(
                "INSERT INTO addon_accounts (user_id, addon, config, connected_at) VALUES (?, ?, ?, '2026-12-20T00:00:00.000Z')",
                rusqlite::params![user_id, addon, sealed],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

#[test]
fn matches_titles_loosely() {
    assert_eq!(
        loose_title("Super Mario World (USA) [!]"),
        loose_title("Super Mario World")
    );
    assert_eq!(loose_title("Legend of Zelda, The"), loose_title("The Legend of Zelda"));
}

#[tokio::test]
async fn shows_steam_achievements_with_rarity_keeps_hidden_ones_secret_and_caches_them() {
    let fake = web();
    let t = make_app(Some(fake.clone())).await;
    let sam = t.person("sam", Role::User, false).await;
    let url = "/api/store-games/steam/620/achievements";
    let before = t.get(url, &sam.h()).await.json();
    assert_eq!(before["achievements"], Value::Null);
    assert_eq!(before["wants"], "steam", "asks for Steam to be connected");

    connect(
        &t,
        sam.id,
        "steam",
        json!({ "steamId": "76561197960287930", "apiKey": "k" }),
    )
    .await;
    let res = t.get(url, &sam.h()).await.json();
    assert_eq!(res["error"], Value::Null, "{res}");
    assert_eq!(res["achievements"]["unlocked"], 1);
    assert_eq!(res["achievements"]["total"], 2);
    let (first, second) = (&res["achievements"]["items"][0], &res["achievements"]["items"][1]);
    assert_eq!(first["name"], "Wake Up Call");
    assert_eq!(first["rarity"], 91.2);
    assert_eq!(first["unlockedAt"], family::iso(1_700_000_000_000));
    assert_eq!(second["description"], "Hidden achievement");
    assert_eq!(second["iconUrl"], "https://i/s-g.jpg");
    assert!(first.get("points").is_none());

    let n = fake.calls.lock().unwrap().len();
    t.get(url, &sam.h()).await;
    assert_eq!(fake.calls.lock().unwrap().len(), n, "kept for a while");
    t.get(&format!("{url}?refresh=1"), &sam.h()).await;
    assert!(fake.calls.lock().unwrap().len() > n, "Refresh asks again");

    let summary = t.get("/api/me/achievements", &sam.h()).await.json();
    assert_eq!(summary["connected"], json!(["steam"]));
    assert_eq!(summary["unlocked"], 1);
    assert_eq!(summary["recent"][0]["name"], "Wake Up Call");
    assert_eq!(summary["games"][0]["link"], "/store/steam/620");
    let board = t.get("/api/family/achievements", &sam.h()).await.json();
    assert_eq!(board[0]["name"], "Sam");
    assert_eq!(board[0]["unlocked"], 1);
}

#[tokio::test]
async fn finds_an_emulated_games_retroachievements_by_title() {
    let t = make_app(Some(web())).await;
    let kim = t.person("kim", Role::User, false).await;
    connect(
        &t,
        kim.id,
        "retroachievements",
        json!({ "username": "kim", "apiKey": "k" }),
    )
    .await;
    let a = t
        .state
        .retro_achievements(kim.id, "Super Mario World (USA)", Some("/games/x"), false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a.source, "retroachievements");
    assert_eq!(a.unlocked, 1);
    let yoshi = a.items.iter().find(|i| i.name == "Yoshi!").unwrap();
    assert_eq!(yoshi.unlocked_at.as_deref(), Some("2026-10-01T18:20:00.000Z"));
    assert_eq!(yoshi.points, Some(Some(5)));
    assert_eq!(yoshi.rarity, Some(75.0));
    let star = a.items.iter().find(|i| i.name == "Star Road").unwrap();
    assert_eq!(
        star.icon_url.as_deref(),
        Some("https://media.retroachievements.org/Badge/101_lock.png")
    );
    let none = t
        .state
        .retro_achievements(kim.id, "Some Other Game", None, false)
        .await
        .unwrap();
    assert!(none.is_none());
}

#[tokio::test]
async fn lists_a_games_sessions_and_the_persons_play_over_time() {
    let t = make_app(None).await;
    let lee = t.person("lee", Role::User, false).await;
    let game = t.get("/api/games", SVC).await.json()[0].clone();
    let id = game["id"].as_str().unwrap().to_string();
    let (uid, gid) = (lee.id, id.clone());
    t.state
        .with_db(move |c, _| {
            family::record_session(c, uid, &gid, "DEN-PC", 3600.0, None)?;
            family::record_session(c, uid, &gid, "ALLY", 1800.0, None)?;
            Ok(())
        })
        .await
        .unwrap();
    let enc = lootden_server::http::uri_component(&id);
    let s = t.get(&format!("/api/games/{enc}/sessions"), &lee.h()).await.json();
    assert_eq!(s["count"], 2, "{s}");
    assert_eq!(s["totalSeconds"], 5400);
    assert_eq!(s["averageSeconds"], 2700);
    assert_eq!(s["longestSeconds"], 3600);
    assert_eq!(s["totalWh"], Value::Null);
    let h = t
        .get("/api/me/play-history?days=7&tz=Europe/London", &lee.h())
        .await
        .json();
    assert_eq!(h["days"], 7);
    assert_eq!(h["perDay"].as_array().unwrap().len(), 7);
    assert_eq!(h["totalSeconds"], 5400);
    let per_day: i64 = h["perDay"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["seconds"].as_i64().unwrap())
        .sum();
    assert_eq!(per_day, 5400);
    let devices: Vec<&Value> = h["devices"].as_array().unwrap().iter().map(|d| &d["name"]).collect();
    assert_eq!(devices, [&json!("DEN-PC"), &json!("ALLY")]);
    assert_eq!(h["games"][0]["title"], game["title"]);
    assert_eq!(h["perWeekday"].as_array().unwrap().len(), 7);
    assert_eq!(h["perHour"].as_array().unwrap().len(), 24);
}
