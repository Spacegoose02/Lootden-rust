//! Play time limits, bonus time, achievements and levels, celebrations, shelves and the weekly
//! recap: ported from the TS server's test/family.test.ts. Not ported here: "keeps games in the
//! browser to play time too" (the in-browser player is another workstream's route; it calls
//! `family::play_block`, tested below) and the play-together tags (already in tests/api.rs).

mod family_support;

use family_support::{SVC, make_app};
use lootden_server::family;
use lootden_shared::Role;
use lootden_shared::family::{Bedtime, ZonedParts, clean_limits, compute_allowance, level_for, seconds_left};
use lootden_shared::raccoon::{RaccoonParts, locked_part, parse_raccoon_seed, raccoon_seed};
use serde_json::{Value, json};

fn at(iso: &str, tz: &str) -> ZonedParts {
    family::zoned_parts(family::parse_ms(iso).unwrap(), tz)
}

#[test]
fn works_out_whats_left_today_from_the_daily_limit_bonus_time_and_bedtime() {
    let limits = clean_limits(
        &json!({ "weekdayMinutes": 60, "weekendMinutes": "120", "bedtime": { "from": "21:00", "to": "7:00" }, "hardStop": true, "junk": 1 }),
    );
    assert_eq!(
        serde_json::to_value(&limits).unwrap(),
        json!({ "weekdayMinutes": 60, "weekendMinutes": 120, "bedtime": { "from": "21:00", "to": "07:00" }, "hardStop": true })
    );
    assert_eq!(
        clean_limits(&json!({ "bedtime": { "from": "25:00", "to": "07:00" } })).bedtime,
        None,
        "nonsense times are dropped"
    );

    // Wednesday 2026-10-28, 18:30 UTC.
    let wed = at("2026-10-28T18:30:00Z", "UTC");
    let a = compute_allowance(&limits, 50 * 60, 0, &wed, "UTC", 0);
    assert_eq!(a.date, "2026-10-28");
    assert_eq!(a.remaining_seconds, Some(10 * 60));
    assert!(a.can_play);
    assert_eq!(a.bedtime_in_seconds, Some(150 * 60));
    assert_eq!(
        seconds_left(&a),
        Some(10 * 60),
        "the daily time runs out before bedtime"
    );
    let over = compute_allowance(&limits, 61 * 60, 0, &wed, "UTC", 0);
    assert!(!over.can_play);
    assert!(over.reason.unwrap().contains("all the play time"));
    assert_eq!(
        compute_allowance(&limits, 61 * 60, 15 * 60, &wed, "UTC", 0).remaining_seconds,
        Some(14 * 60),
        "bonus time adds to today"
    );
    // Saturday gets the weekend limit; 22:00 is bedtime, and so is 06:59 the next morning.
    let allowed = |iso: &str| compute_allowance(&limits, 0, 0, &at(iso, "UTC"), "UTC", 0);
    assert_eq!(allowed("2026-10-31T12:00:00Z").allowed_seconds, Some(120 * 60));
    assert!(allowed("2026-10-28T22:00:00Z").bedtime_now);
    assert!(allowed("2026-10-29T06:59:00Z").bedtime_now);
    assert!(!allowed("2026-10-29T07:00:00Z").bedtime_now);
    // Days follow the household's time zone.
    assert_eq!(at("2026-10-29T02:00:00Z", "America/New_York").date, "2026-10-28");
    assert_eq!(
        limits.bedtime,
        Some(Bedtime {
            from: "21:00".into(),
            to: "07:00".into()
        })
    );
}

#[tokio::test]
async fn counts_sessions_lets_kids_ask_for_bonus_time_and_admins_grant_it() {
    let t = make_app(None).await;
    let admin = t.person("mum", Role::Admin, false).await;
    let kid = t.person("sam", Role::User, true).await;
    t.put("/api/family/settings", SVC, json!({ "timeZone": "UTC" })).await;
    let portal = t.game_id("portal").await;
    let limits = format!("/api/users/{}/limits", kid.id);

    assert_eq!(
        t.put(&limits, &kid.h(), json!({ "weekdayMinutes": 30 })).await.code(),
        403
    );
    let set = t
        .put(
            &limits,
            &admin.h(),
            json!({ "weekdayMinutes": 30, "weekendMinutes": 30 }),
        )
        .await;
    assert_eq!(set.json()["limits"]["weekdayMinutes"], 30);

    let played = t
        .post(
            "/api/me/activity",
            &kid.h(),
            json!({ "gameId": portal, "device": "PC", "event": "played", "seconds": 20 * 60 }),
        )
        .await;
    assert_eq!(played.code(), 200);
    let allowance = t.get("/api/me/allowance", &kid.h()).await.json();
    assert_eq!(allowance["usedSeconds"], 20 * 60);
    assert_eq!(allowance["remainingSeconds"], 10 * 60);
    assert_eq!(allowance["separateSaves"], true);
    // A session reported late (the PC was offline) counts on the day it happened.
    let three_days_ago = family::iso(family::now_ms() - 3 * 86_400_000);
    t.post(
        "/api/me/activity",
        &kid.h(),
        json!({ "gameId": portal, "device": "PC", "event": "played", "seconds": 600, "endedAt": three_days_ago }),
    )
    .await;
    assert_eq!(
        t.get("/api/me/allowance", &kid.h()).await.json()["usedSeconds"],
        20 * 60
    );

    let ask = t
        .post(
            "/api/time-requests",
            &kid.h(),
            json!({ "minutes": 15, "note": "one more level" }),
        )
        .await;
    assert_eq!(ask.code(), 200, "{}", ask.text);
    assert_eq!(ask.json()["state"], "pending");
    assert_eq!(
        t.post("/api/time-requests", &kid.h(), json!({ "minutes": 15 }))
            .await
            .code(),
        400,
        "one open ask at a time"
    );
    assert_eq!(
        t.post("/api/time-requests", &admin.h(), json!({ "minutes": 1 }))
            .await
            .code(),
        400,
        "5 minutes at least"
    );
    let alerts = t
        .sql_strings("SELECT title FROM notifications WHERE kind = 'requests'")
        .await;
    assert_eq!(alerts, vec!["Sam asked for 15 more minutes"]);

    let id = ask.json()["id"].as_i64().unwrap();
    assert_eq!(
        t.post_empty(&format!("/api/time-requests/{id}/approve"), &kid.h())
            .await
            .code(),
        403
    );
    let yes = t
        .post(
            &format!("/api/time-requests/{id}/approve"),
            &admin.h(),
            json!({ "minutes": 20 }),
        )
        .await;
    assert_eq!(yes.json()["state"], "approved");
    assert_eq!(yes.json()["minutes"], 20, "admins can grant a different amount");
    assert_eq!(
        t.get("/api/me/allowance", &kid.h()).await.json()["remainingSeconds"],
        30 * 60
    );

    let given = t
        .post(
            &format!("/api/users/{}/bonus", kid.id),
            &admin.h(),
            json!({ "minutes": 10 }),
        )
        .await;
    assert_eq!(given.json()["allowance"]["bonusSeconds"], 30 * 60);
    let party = t.get("/api/me/celebrations", &kid.h()).await.json();
    let mut bonus: Vec<i64> = party["bonus"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["minutes"].as_i64().unwrap())
        .collect();
    bonus.sort();
    assert_eq!(bonus, vec![10, 20]);
    assert_eq!(
        t.get("/api/time-requests", &kid.h())
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        2,
        "kids see their own"
    );
}

#[tokio::test]
async fn keeps_a_paused_kid_out_of_games_in_the_browser_even_with_no_time_limits() {
    // TS #235: in-browser play checked the allowance only when limits were set.
    let t = make_app(None).await;
    let admin = t.person("papa", Role::Admin, false).await;
    let kid = t.person("lea", Role::User, false).await;
    let portal = t.game_id("portal").await;
    let play = format!("/api/games/{portal}/play");
    assert_eq!(
        t.get(&play, &kid.h()).await.code(),
        400,
        "not paused: Portal just isn't a browser game"
    );
    t.put(
        &format!("/api/users/{}/paused", kid.id),
        &admin.h(),
        json!({ "paused": true }),
    )
    .await;
    let blocked = t.get(&play, &kid.h()).await;
    assert_eq!(blocked.code(), 403);
    assert!(blocked.json()["error"].as_str().unwrap().contains("paused"));
}

#[tokio::test]
async fn pausing_and_earned_games_block_play() {
    let t = make_app(None).await;
    let admin = t.person("mum", Role::Admin, false).await;
    let kid = t.person("sam", Role::User, true).await;
    let portal = t.game_id("portal").await;
    let block = |t: &family_support::T, game: String, id: i64| {
        let s = t.state.clone();
        async move {
            s.with_db(move |c, _| Ok(family::play_block(c, id, &game)?))
                .await
                .unwrap()
        }
    };
    assert_eq!(block(&t, portal.clone(), kid.id).await, None);

    let paused = t
        .put(
            &format!("/api/users/{}/paused", kid.id),
            &admin.h(),
            json!({ "paused": true }),
        )
        .await
        .json();
    assert_eq!(paused["paused"], true);
    assert_eq!(paused["allowance"]["canPlay"], false);
    assert_eq!(paused["allowance"]["robloxLock"], Value::Null);
    assert_eq!(t.get("/api/family/paused", &admin.h()).await.json(), json!([kid.id]));
    assert_eq!(
        block(&t, portal.clone(), kid.id).await.as_deref(),
        Some("A grown-up paused games for now.")
    );
    t.put(
        &format!("/api/users/{}/paused", kid.id),
        &admin.h(),
        json!({ "paused": false }),
    )
    .await;

    let earners = t
        .put(
            &format!("/api/games/{portal}/earners"),
            &admin.h(),
            json!({ "userIds": [kid.id, kid.id, 999] }),
        )
        .await;
    assert_eq!(earners.json(), json!({ "userIds": [kid.id] }));
    let lock = t.get(&format!("/api/games/{portal}/lock"), &kid.h()).await.json();
    assert!(lock["reason"].as_str().unwrap().contains("Den Duty"));
    assert!(block(&t, portal.clone(), kid.id).await.is_some());
    let until = t
        .state
        .with_db({
            let (p, k) = (portal.clone(), kid.id);
            move |c, _| Ok(family::unlock_game(c, k, &p, 2.0, Some("chores"))?)
        })
        .await
        .unwrap();
    let lock = t.get(&format!("/api/games/{portal}/lock"), &kid.h()).await.json();
    assert_eq!(lock, json!({ "reason": null, "unlockedUntil": until }));
    assert_eq!(
        t.get(&format!("/api/games/{portal}/lock"), SVC).await.json(),
        json!({ "reason": null, "unlockedUntil": null })
    );
    assert_eq!(
        t.put("/api/games/nope/earners", &admin.h(), json!({})).await.code(),
        404
    );
    assert_eq!(
        t.get(&format!("/api/users/{}/limits", 999), &admin.h()).await.code(),
        404
    );
}

#[tokio::test]
async fn unlocks_badges_from_play_celebrates_them_once_and_gates_raccoon_parts_by_level() {
    let t = make_app(None).await;
    let ana = t.person("ana", Role::User, false).await;
    let portal = t.game_id("portal").await;

    let progress = t.get("/api/me/progress", &ana.h()).await.json();
    assert_eq!(progress["level"]["level"], 1);
    let first_play = |p: &Value| {
        p["achievements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == "first-play")
            .unwrap()["unlockedAt"]
            .clone()
    };
    assert_eq!(first_play(&progress), Value::Null);

    t.post(
        "/api/me/activity",
        &ana.h(),
        json!({ "gameId": portal, "device": "PC", "event": "installed" }),
    )
    .await;
    // Ended yesterday afternoon (UTC, the household's zone here), so the session never starts
    // late at night or early in the morning.
    t.put("/api/family/settings", SVC, json!({ "timeZone": "UTC" })).await;
    let yesterday = lootden_shared::organize::iso_day(family::now_ms() - 86_400_000);
    t.post(
        "/api/me/activity",
        &ana.h(),
        json!({ "gameId": portal, "device": "PC", "event": "played", "seconds": 3 * 3600 + 60, "endedAt": format!("{yesterday}T16:00:00.000Z") }),
    )
    .await;
    for _ in 0..5 {
        t.post_empty("/api/me/roulette", &ana.h()).await;
    }
    let progress = t.get("/api/me/progress", &ana.h()).await.json();
    let unlocked: Vec<&str> = progress["achievements"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| !a["unlockedAt"].is_null())
        .map(|a| a["id"].as_str().unwrap())
        .collect();
    for id in ["first-install", "first-play", "marathon", "lucky"] {
        assert!(unlocked.contains(&id), "{id} unlocked");
    }
    assert_eq!(
        progress["level"]["xp"],
        50 + 50 + 100 + 50 + 3 * 10 + 15,
        "badges, hours and games played add up"
    );
    assert_eq!(progress["level"]["level"], 2);

    let party = t.get("/api/me/celebrations", &ana.h()).await.json();
    let all = party["achievements"].as_array().unwrap().clone();
    assert!(all.len() >= 4);
    // The screen showed only the first badge: the rest still get their moment.
    let first = all[0]["id"].as_str().unwrap().to_string();
    t.post(
        "/api/me/celebrations/seen",
        &ana.h(),
        json!({ "achievements": [first], "wishes": [], "bonus": [] }),
    )
    .await;
    let rest = t.get("/api/me/celebrations", &ana.h()).await.json()["achievements"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(rest.len(), all.len() - 1);
    assert!(!rest.iter().any(|a| a["id"] == first.as_str()));
    t.post_empty("/api/me/celebrations/seen", &ana.h()).await;
    assert_eq!(
        t.get("/api/me/celebrations", &ana.h()).await.json()["achievements"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "celebrated once"
    );

    // Built raccoons: starter parts for anyone, the Flame crown at level 11.
    let starter = raccoon_seed(&RaccoonParts {
        fur: 3,
        palette: 2,
        eyes: 1,
        mouth: 0,
        accessory: 5,
        style: None,
    });
    assert_eq!(
        t.patch("/api/me", &ana.h(), json!({ "avatar": starter })).await.json()["avatar"],
        starter.as_str()
    );
    let crown = raccoon_seed(&RaccoonParts {
        fur: 0,
        palette: 0,
        eyes: 0,
        mouth: 0,
        accessory: 18,
        style: None,
    });
    let no = t.patch("/api/me", &ana.h(), json!({ "avatar": crown })).await;
    assert_eq!(no.code(), 403);
    assert!(
        no.json()["error"]
            .as_str()
            .unwrap()
            .contains("Flame crown unlocks at level 11")
    );
    assert_eq!(
        t.patch("/api/me", &ana.h(), json!({ "avatar": "b-99-0-0-0-0" }))
            .await
            .code(),
        400
    );

    let card = t.get(&format!("/api/users/{}/card", ana.id), &ana.h()).await.json();
    assert_eq!(card["avatar"], starter.as_str());
    assert!(
        card["achievements"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| !a["unlockedAt"].is_null())
    );
}

#[test]
fn levels_and_raccoon_parts() {
    assert_eq!(level_for(0).level, 1);
    assert_eq!(level_for(100).level, 2);
    assert_eq!(level_for(299).level, 2);
    assert_eq!(level_for(300).rank, "Den Explorer");
    assert_eq!(
        parse_raccoon_seed("b-1-2-3-4-5"),
        Some(RaccoonParts {
            fur: 1,
            palette: 2,
            eyes: 3,
            mouth: 4,
            accessory: 5,
            style: None
        })
    );
    assert_eq!(parse_raccoon_seed("b-1-2-3-4-99"), None);
    let neon = RaccoonParts {
        fur: 11,
        palette: 0,
        eyes: 0,
        mouth: 0,
        accessory: 0,
        style: None,
    };
    assert_eq!(locked_part(&neon, 5), Some(("Neon", 12)));
}

#[tokio::test]
async fn celebrates_a_requested_game_once_its_in_the_library_but_not_ones_from_before() {
    let t = make_app(None).await;
    let kid = t.person("sam", Role::User, true).await;
    // A request from an older LootDen: already in the library, so no party.
    t.post("/api/requests", &kid.h(), json!({ "title": "Portal 2" })).await;
    t.sql("UPDATE game_requests SET celebrated_at = 'legacy'").await;
    assert_eq!(
        t.get("/api/me/celebrations", &kid.h()).await.json()["wishes"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    // A new one that's ready: one party.
    t.sql("DELETE FROM game_requests").await;
    t.post("/api/requests", &kid.h(), json!({ "title": "Portal 2" })).await;
    let party = t.get("/api/me/celebrations", &kid.h()).await.json();
    assert_eq!(party["wishes"].as_array().unwrap().len(), 1);
    assert_eq!(party["wishes"][0]["title"], "Portal 2");
    assert!(party["wishes"][0]["gameId"].as_str().is_some_and(|s| !s.is_empty()));
    t.post_empty("/api/me/celebrations/seen", &kid.h()).await;
    assert_eq!(
        t.get("/api/me/celebrations", &kid.h()).await.json()["wishes"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

#[tokio::test]
async fn keeps_personal_shelves_private_household_shelves_for_everyone_and_kid_shelves_kid_safe() {
    let t = make_app(None).await;
    let admin = t.person("mum", Role::Admin, false).await;
    let kid = t.person("sam", Role::User, true).await;
    let portal = t.game_id("portal").await;
    let gta = t.game_id("grand theft").await;
    t.kid_safe(&portal).await;

    assert_eq!(
        t.post("/api/shelves", &kid.h(), json!({ "name": "Family", "household": true }))
            .await
            .code(),
        400,
        "only admins make household shelves"
    );
    let mine = t
        .post("/api/shelves", &kid.h(), json!({ "name": "My faves", "emoji": "🦝" }))
        .await
        .json();
    assert_eq!(mine["emoji"], "🦝");
    let mine_id = mine["id"].as_i64().unwrap();
    assert_eq!(
        t.put(&format!("/api/shelves/{mine_id}/games/{portal}"), &kid.h(), json!(null))
            .await
            .json()["games"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        t.put(&format!("/api/shelves/{mine_id}/games/{gta}"), &kid.h(), json!(null))
            .await
            .code(),
        404,
        "kids can't shelve games they can't see"
    );

    let fam = t
        .post(
            "/api/shelves",
            &admin.h(),
            json!({ "name": "Halloween picks", "household": true, "emoji": "<b>" }),
        )
        .await
        .json();
    assert_eq!(fam["emoji"], Value::Null, "icons are emoji, not markup");
    let fam_id = fam["id"].as_i64().unwrap();
    t.put(
        &format!("/api/shelves/{fam_id}/games/{portal}"),
        &admin.h(),
        json!(null),
    )
    .await;
    t.put(&format!("/api/shelves/{fam_id}/games/{gta}"), &admin.h(), json!(null))
        .await;

    let seen = t.get("/api/shelves", &kid.h()).await.json();
    let names: Vec<&str> = seen
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["Halloween picks", "My faves"]);
    let ids: Vec<&str> = seen[0]["games"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![portal.as_str()], "kids only see kid-safe games on shelves");
    let theirs = t.get("/api/shelves", &admin.h()).await.json();
    let names: Vec<&str> = theirs
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["Halloween picks"], "someone else's shelf is theirs alone");
    assert_eq!(t.delete(&format!("/api/shelves/{fam_id}"), &kid.h()).await.code(), 400);
    assert_eq!(
        t.delete(&format!("/api/shelves/{mine_id}"), &admin.h()).await.code(),
        400
    );
    let mut on = t
        .get(&format!("/api/games/{portal}/shelves"), &kid.h())
        .await
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect::<Vec<_>>();
    on.sort();
    let mut want = vec![mine_id, fam_id];
    want.sort();
    assert_eq!(on, want);

    // A smart shelf fills itself and can't be filled by hand.
    let smart = t
        .post(
            "/api/shelves",
            &admin.h(),
            json!({ "name": "Kid-safe", "rules": { "kidSafe": true, "sort": "title" } }),
        )
        .await
        .json();
    assert_eq!(smart["rules"], json!({ "kidSafe": true, "sort": "title" }));
    let titles: Vec<&str> = smart["games"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["id"].as_str().unwrap())
        .collect();
    assert_eq!(titles, vec![portal.as_str()]);
    let sid = smart["id"].as_i64().unwrap();
    assert_eq!(
        t.put(&format!("/api/shelves/{sid}/games/{gta}"), &admin.h(), json!(null))
            .await
            .code(),
        400
    );
    let renamed = t
        .patch(
            &format!("/api/shelves/{sid}"),
            &admin.h(),
            json!({ "name": "Kids", "rules": null }),
        )
        .await
        .json();
    assert_eq!(renamed["name"], "Kids");
    assert_eq!(renamed["rules"], Value::Null);
}

#[tokio::test]
async fn ranks_the_household_by_this_weeks_play_and_hides_grown_up_games_from_kids() {
    let t = make_app(None).await;
    let admin = t.person("mum", Role::Admin, false).await;
    let kid = t.person("sam", Role::User, true).await;
    t.put("/api/family/settings", SVC, json!({ "timeZone": "UTC" })).await;
    let portal = t.game_id("portal").await;
    let gta = t.game_id("grand theft").await;
    t.kid_safe(&portal).await;
    t.post(
        "/api/me/activity",
        &admin.h(),
        json!({ "gameId": gta, "device": "PC", "event": "played", "seconds": 7200 }),
    )
    .await;
    t.post(
        "/api/me/activity",
        &kid.h(),
        json!({ "gameId": portal, "device": "PC", "event": "played", "seconds": 3600 }),
    )
    .await;

    let recap = t.get("/api/family/recap", &admin.h()).await.json();
    let names: Vec<&str> = recap["players"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["Mum", "Sam"]);
    assert_eq!(recap["totalSeconds"], 10800);
    assert_eq!(recap["topGame"]["id"], gta.as_str());
    assert_eq!(recap["players"][1]["topGame"]["id"], portal.as_str());
    let for_kid = t.get("/api/family/recap", &kid.h()).await.json();
    assert_eq!(for_kid["topGame"]["title"], "A grown-up game");
    assert_eq!(for_kid["players"][0]["topGame"]["title"], "A grown-up game");
    assert_eq!(for_kid["players"][1]["topGame"]["id"], portal.as_str());
    let last = t.get("/api/family/recap?weeksAgo=1", &admin.h()).await.json();
    assert_eq!(last["totalSeconds"], 0);
    assert!(last["to"].as_str().unwrap() < recap["from"].as_str().unwrap());
}

#[tokio::test]
async fn household_settings_check_the_time_zone() {
    let t = make_app(None).await;
    let bad = t
        .put("/api/family/settings", SVC, json!({ "timeZone": "Mars/Base" }))
        .await;
    assert_eq!(bad.code(), 400);
    assert_eq!(
        bad.json()["error"],
        "Mars/Base isn't a time zone, like Europe/London or America/New_York"
    );
    let ok = t
        .put(
            "/api/family/settings",
            SVC,
            json!({ "timeZone": " Europe/London ", "separateSaves": false }),
        )
        .await
        .json();
    assert_eq!(
        ok,
        json!({ "timeZone": "Europe/London", "separateSaves": false, "effectiveTimeZone": "Europe/London" })
    );
}
