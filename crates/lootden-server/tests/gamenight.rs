//! Family game night: ported from the TS server's test/gamenight.test.ts.

mod family_support;

use std::sync::{Arc, Mutex};

use family_support::{Fake, SVC, make_app, make_app_with};
use lootden_server::http::uri_component;
use lootden_server::metadata::http::Resp;
use lootden_shared::Role;
use serde_json::{Value, json};

fn next_week() -> String {
    lootden_server::family::iso(lootden_server::family::now_ms() + 7 * 86_400_000)[..10].to_string()
}

fn names(night: &Value) -> Vec<String> {
    night["players"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn suggests_games_to_play_together_installed_ones_first_kid_safe_when_kids_play() {
    let t = make_app(None).await;
    let mom = t.person("mom", Role::Admin, false).await;
    let kid = t.person("max", Role::User, true).await;
    t.put("/api/family/settings", SVC, json!({ "timeZone": "UTC" })).await;
    let games = t.get("/api/games", SVC).await.json();
    let (a, b) = (games[0]["id"].clone(), games[1]["id"].clone());
    let url = |g: &Value| format!("/api/games/{}", uri_component(g.as_str().unwrap()));
    // Make two games co-op; one installed for both players, one kid-safe.
    let r = t
        .patch(&url(&a), &mom.h(), json!({ "together": ["couch"], "kidSafe": true }))
        .await;
    assert_eq!(r.code(), 200, "{}", r.text);
    t.patch(&url(&b), &mom.h(), json!({ "together": ["online"], "kidSafe": false }))
        .await;
    for who in [&mom, &kid] {
        let r = t
            .post(
                "/api/me/activity",
                &who.h(),
                json!({ "gameId": a, "device": "PC", "event": "installed" }),
            )
            .await;
        assert_eq!(r.code(), 200, "{}", r.text);
    }

    let none = t
        .post("/api/game-nights/suggest", &mom.h(), json!({ "players": [] }))
        .await;
    assert_eq!(none.code(), 400);
    let grown_ups = t
        .post("/api/game-nights/suggest", &mom.h(), json!({ "players": [mom.id] }))
        .await
        .json();
    assert!(grown_ups.as_array().unwrap().len() >= 2, "one player: anything goes");
    let with_kid = t
        .post(
            "/api/game-nights/suggest",
            &mom.h(),
            json!({ "players": [mom.id, kid.id] }),
        )
        .await
        .json();
    let ids: Vec<&Value> = with_kid.as_array().unwrap().iter().map(|g| &g["id"]).collect();
    assert_eq!(ids, [&a], "together games only, kid-safe with a kid playing");
    let reasons = &with_kid[0]["reasons"];
    assert!(
        reasons.as_array().unwrap().contains(&json!("Installed for everyone")),
        "{reasons}"
    );
    assert!(reasons.as_array().unwrap().contains(&json!("Everyone on one screen")));
    assert_eq!(with_kid[0]["together"], json!(["Couch co-op"]));
    assert_eq!(with_kid[0]["installedFor"], 2);
}

#[tokio::test]
async fn plans_nights_and_shares_them_as_a_calendar_feed() {
    let t = make_app(None).await;
    let mom = t.person("mama", Role::Admin, false).await;
    let kid = t.person("lily", Role::User, true).await;
    t.put("/api/family/settings", SVC, json!({ "timeZone": "UTC" })).await;
    let game = t.get("/api/games", SVC).await.json()[0]["id"].clone();
    assert_eq!(t.post("/api/game-nights", &kid.h(), json!({})).await.code(), 403);
    let old = json!({ "date": "2020-01-01", "players": [kid.id] });
    assert_eq!(t.post("/api/game-nights", &mom.h(), old).await.code(), 400);
    let made = t
        .post(
            "/api/game-nights",
            &mom.h(),
            json!({ "date": next_week(), "time": "18:30", "players": [mom.id, kid.id], "gameId": game, "note": "Pizza!" }),
        )
        .await;
    assert_eq!(made.code(), 200, "{}", made.text);
    let night = made.json();
    assert_eq!(night["title"], "🎮 Family game night");
    assert_eq!(names(&night), ["Mama", "Lily"]);
    assert_eq!(night["createdBy"], "Mama");

    let seen = t.get("/api/game-nights", &kid.h()).await.json();
    assert_eq!(seen["upcoming"].as_array().unwrap().len(), 1);
    assert_eq!(seen["feed"], Value::Null);
    assert_eq!(seen["canPlan"], false);
    let admin = t.get("/api/game-nights", &mom.h()).await.json();
    let feed = admin["feed"].as_str().unwrap().to_string();
    let ics = t.get(&feed, &[]).await;
    assert_eq!(ics.code(), 200, "the feed needs no sign-in");
    assert!(ics.text.contains("SUMMARY:🎮 Family game night"));
    let start = format!("DTSTART;TZID=UTC:{}T183000", next_week().replace('-', ""));
    assert!(ics.text.contains(&start), "{}", ics.text);
    assert!(ics.text.contains("Pizza!"));
    assert!(ics.text.ends_with("END:VCALENDAR\r\n"));
    assert_eq!(
        t.get("/api/game-nights/feed/wrong/game-nights.ics", &[]).await.code(),
        404
    );
    let reset = t.post_empty("/api/game-nights/feed/reset", &mom.h()).await.json();
    assert_eq!(t.get(&feed, &[]).await.code(), 404, "an old address stops working");
    assert_eq!(t.get(reset["feed"].as_str().unwrap(), &[]).await.code(), 200);

    // Joining and leaving (Dendrop's RSVPs come in this way, with an admin token).
    let id = night["id"].as_i64().unwrap();
    let seat = |user: i64, going: bool| {
        (
            format!("/api/game-nights/{id}/players/{user}"),
            json!({ "going": going }),
        )
    };
    let (u, b) = seat(mom.id, false);
    assert_eq!(
        t.put(&u, &kid.h(), b).await.code(),
        403,
        "kids only change their own place"
    );
    let (u, b) = seat(kid.id, false);
    assert_eq!(names(&t.put(&u, &kid.h(), b).await.json()), ["Mama"]);
    let (u, b) = seat(mom.id, false);
    assert_eq!(t.put(&u, &mom.h(), b).await.code(), 400, "the last player can't leave");
    let (u, b) = seat(kid.id, true);
    assert_eq!(names(&t.put(&u, &mom.h(), b).await.json()), ["Mama", "Lily"]);
    let tz = t.get("/api/game-nights", &kid.h()).await.json()["timeZone"].clone();
    assert!(!tz.as_str().unwrap().is_empty());

    // The Den Duty wall shows the next night.
    let wall = t.get("/api/family/wall", &kid.h()).await.json();
    assert_eq!(wall["nextGameNight"]["id"], id);
    assert_eq!(wall["nowPlaying"], json!([]));

    assert_eq!(t.delete(&format!("/api/game-nights/{id}"), &mom.h()).await.code(), 200);
    assert_eq!(t.delete(&format!("/api/game-nights/{id}"), &mom.h()).await.code(), 404);
}

#[tokio::test]
async fn shares_a_surprise_us_pick_through_the_chat_webhook() {
    let posts: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let answer = Arc::new(Mutex::new(204_u16));
    let (log, code) = (posts.clone(), answer.clone());
    let fake = Fake::new(move |u, req| {
        let body = serde_json::from_slice(req.body.as_deref().unwrap_or(b"null")).unwrap_or(Value::Null);
        log.lock().unwrap().push((u.to_string(), body));
        Some(Resp {
            status: *code.lock().unwrap(),
            headers: vec![],
            body: vec![],
        })
    });
    let t = make_app_with(Some(fake), |c| c.public_url = "https://games.example.net".into()).await;
    let mom = t.person("mother", Role::Admin, false).await;
    let kid = t.person("theo", Role::User, true).await;
    let game = t.get("/api/games", SVC).await.json()[0].clone();
    let share = |players: Vec<i64>, game: &Value| json!({ "gameId": game["id"], "players": players });

    assert_eq!(t.get("/api/game-nights", &mom.h()).await.json()["canShare"], false);
    let no_hook = t
        .post("/api/game-nights/share-pick", &mom.h(), share(vec![mom.id], &game))
        .await;
    assert_eq!(no_hook.code(), 502, "no webhook yet");
    let bad = json!({ "notify": { "chatWebhook": "chat.example.net/hook" } });
    assert_eq!(t.put("/api/connectors", &mom.h(), bad).await.code(), 400);
    let good = json!({ "notify": { "chatWebhook": "https://chat.example.net/api/hooks/3/abc" } });
    assert_eq!(t.put("/api/connectors", &mom.h(), good).await.code(), 200);
    let masked = t.get("/api/connectors", &mom.h()).await.json();
    assert_ne!(
        masked["notify"]["chatWebhook"], "https://chat.example.net/api/hooks/3/abc",
        "the address is a secret"
    );
    assert_eq!(t.get("/api/game-nights", &mom.h()).await.json()["canShare"], true);

    assert_eq!(
        t.post("/api/game-nights/share-pick", &kid.h(), share(vec![kid.id], &game))
            .await
            .code(),
        403
    );
    let nope = json!({ "gameId": "nope", "players": [] });
    assert_eq!(t.post("/api/game-nights/share-pick", &mom.h(), nope).await.code(), 404);
    let ok = t
        .post(
            "/api/game-nights/share-pick",
            &mom.h(),
            share(vec![mom.id, kid.id], &game),
        )
        .await;
    assert_eq!(ok.code(), 200, "{}", ok.text);
    let title = game["title"].as_str().unwrap();
    let id = uri_component(game["id"].as_str().unwrap());
    assert_eq!(
        *posts.lock().unwrap(),
        [(
            "https://chat.example.net/api/hooks/3/abc".to_string(),
            json!({ "content": format!("🎰 Surprise us picked {title} for Mother and Theo!\nhttps://games.example.net/games/{id}"), "username": "LootDen" })
        )]
    );
    *answer.lock().unwrap() = 404;
    let failed = t
        .post("/api/game-nights/share-pick", &mom.h(), share(vec![], &game))
        .await;
    assert_eq!(failed.code(), 502);
    assert!(failed.text.contains("answered 404"));
}
