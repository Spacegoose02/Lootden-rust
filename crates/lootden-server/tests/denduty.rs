//! The Den Duty link: ported from the TS server's test/denduty.test.ts.

mod family_support;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use family_support::{Fake, SVC, json_resp, make_app};
use lootden_server::family;
use lootden_server::metadata::http::Resp;
use lootden_shared::Role;
use serde_json::{Value, json};

fn status(code: u16) -> Option<Resp> {
    Some(Resp {
        status: code,
        headers: vec![],
        body: b"{}".to_vec(),
    })
}

/// A stand-in for Den Duty's /api/v1 gaming endpoints.
fn fake_den_duty() -> (Arc<Mutex<Value>>, Arc<Fake>) {
    let in_an_hour = family::iso(family::now_ms() + 3_600_000);
    let state = Arc::new(Mutex::new(json!({
        "today": "2026-11-01",
        "kids": [
            { "id": "kid-ava", "name": "Ava", "chores": { "due": 3, "done": 1, "left": 2 }, "locks": [], "gameTime": [{ "orderId": "o1", "title": "30 min game time", "icon": "🎮", "minutes": 30, "boughtAt": "2026-11-01T09:00:00Z" }] },
            { "id": "kid-ben", "name": "Ben", "chores": { "due": 1, "done": 1, "left": 0 }, "locks": [{ "id": "t1", "what": "No Roblox", "games": "roblox", "endsAt": in_an_hour }], "gameTime": [] },
        ],
        "familyGoalsReached": [{ "id": "g1", "title": "Trip to the zoo", "icon": "🦁", "reward": "Game night", "reachedAt": "2026-10-31T18:00:00Z", "done": false }],
    })));
    let claimed = Arc::new(Mutex::new(HashSet::<String>::new()));
    let st = state.clone();
    let fake = Fake::new(move |u, req| {
        let url = u.as_str();
        if !url.starts_with("http://den.local:8081/") {
            return None;
        }
        let auth = req
            .headers
            .iter()
            .find(|(k, _)| k == "authorization")
            .map(|(_, v)| v.as_str());
        if auth != Some("Bearer dnk_good") {
            return status(403);
        }
        if url.ends_with("/api/v1/homes/home1/gaming") {
            return json_resp(st.lock().unwrap().clone());
        }
        let path = u.path();
        if let Some(order) = path
            .strip_suffix("/claim")
            .and_then(|p| p.rsplit_once("/gaming/orders/"))
            .map(|(_, o)| o.to_string())
        {
            let already = !claimed.lock().unwrap().insert(order.clone());
            let mut s = st.lock().unwrap();
            for k in s["kids"].as_array_mut().unwrap() {
                let left: Vec<Value> = k["gameTime"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|g| g["orderId"] != json!(order))
                    .cloned()
                    .collect();
                k["gameTime"] = json!(left);
            }
            return json_resp(json!({ "ok": true, "already": already }));
        }
        status(404)
    });
    (state, fake)
}

fn calls(fake: &Fake) -> Vec<String> {
    fake.calls.lock().unwrap().clone()
}

#[tokio::test]
async fn locks_games_during_time_outs_keeps_them_closed_until_chores_are_done_and_hands_out_game_time() {
    let (den, fake) = fake_den_duty();
    let t = make_app(Some(fake.clone())).await;
    let admin = t.person("mom", Role::Admin, false).await;
    let ava = t.person("ava", Role::User, true).await;
    let ben = t.person("ben", Role::User, true).await;
    t.put("/api/family/settings", SVC, json!({ "timeZone": "UTC" })).await;
    let now = family::iso(family::now_ms());
    // Ava plays while the link is set up, so her game time comes with a note on her PC.
    let playing = json!({ "device": "DEN", "playing": [{ "gameId": "store:steam:1", "title": "Celeste", "source": "store", "startedAt": now }] });
    t.post("/api/me/presence", &ava.h(), playing).await;

    assert_eq!(t.put("/api/denduty", &ava.h(), json!({})).await.code(), 403);
    let bad = t
        .put(
            "/api/denduty",
            &admin.h(),
            json!({ "url": "http://den.local:8081/homes/home1/settings", "homeId": "https://den.local/homes/home1", "token": "dnk_bad" }),
        )
        .await;
    assert_eq!(bad.code(), 200, "{}", bad.text);
    let bad = bad.json();
    assert_eq!(
        bad["url"], "http://den.local:8081",
        "a pasted page address keeps the server part"
    );
    assert_eq!(bad["homeId"], "home1");
    assert!(bad["error"].as_str().unwrap().contains("refused the token"));
    assert_eq!(bad["connected"], false);

    let kids = json!({ ava.id.to_string(): "kid-ava", ben.id.to_string(): "kid-ben", "999": "kid-ghost" });
    let saved = t
        .put(
            "/api/denduty",
            &admin.h(),
            json!({ "token": "dnk_good", "kids": kids, "choresFirst": true }),
        )
        .await;
    let view = saved.json();
    assert_eq!(view["connected"], true, "{}", saved.text);
    assert_eq!(view["hasToken"], true);
    assert!(view.get("token").is_none(), "the token never comes back");
    assert_eq!(
        view["kids"],
        json!({ ava.id.to_string(): "kid-ava", ben.id.to_string(): "kid-ben" }),
        "profiles that don't exist are dropped"
    );
    let names: Vec<&Value> = view["denKids"].as_array().unwrap().iter().map(|k| &k["name"]).collect();
    assert_eq!(names, [&json!("Ava"), &json!("Ben")]);
    assert_eq!(view["goals"][0]["title"], "Trip to the zoo");
    assert!(view["goals"][0].get("done").is_none());

    // Ava bought 30 minutes in Den Duty's shop: claimed there, given here, once.
    t.state.denduty_sync().await;
    let allowance = |id: i64| {
        let state = t.state.clone();
        async move { state.with_db(move |c, _| Ok(family::allowance(c, id)?)).await.unwrap() }
    };
    assert_eq!(allowance(ava.id).await.bonus_seconds, 30 * 60);
    let claims = calls(&fake).iter().filter(|c| c.ends_with("/claim")).count();
    assert_eq!(claims, 1);
    let beat = t
        .post("/api/me/presence", &ava.h(), json!({ "device": "DEN", "playing": [] }))
        .await
        .json();
    assert!(
        beat["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["kind"] == "message" && c["text"].as_str().unwrap().contains("30 minutes of game time")),
        "{beat}"
    );

    // Chores first: Ava has two left, so no games yet. Ben's Roblox is locked, the rest isn't.
    let a = t.get("/api/me/allowance", &ava.h()).await.json();
    assert_eq!(a["canPlay"], false);
    assert!(a["reason"].as_str().unwrap().contains("2 chores left"), "{a}");
    let b = t.get("/api/me/allowance", &ben.h()).await.json();
    assert_eq!(b["canPlay"], true);
    assert!(b["robloxLock"].as_str().unwrap().contains("No Roblox"), "{b}");

    // Ben starts Roblox anyway (an older app): the next sync closes it, once.
    let roblox = json!({ "device": "KIDS", "playing": [{ "gameId": "roblox:9", "title": "Roblox", "source": "roblox", "startedAt": family::iso(family::now_ms()) }] });
    t.post("/api/me/presence", &ben.h(), roblox).await;
    t.state.denduty_sync().await;
    t.state.denduty_sync().await;
    let close = t
        .post("/api/me/presence", &ben.h(), json!({ "device": "KIDS", "playing": [] }))
        .await
        .json();
    let kinds: Vec<&Value> = close["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| &c["kind"])
        .collect();
    assert_eq!(kinds, [&json!("close")]);

    // Chores done, time-out over: games are back.
    den.lock().unwrap()["kids"][0]["chores"] = json!({ "due": 3, "done": 3, "left": 0 });
    den.lock().unwrap()["kids"][1]["locks"] = json!([]);
    t.state.denduty_sync().await;
    assert!(allowance(ava.id).await.can_play);
    assert_eq!(allowance(ben.id).await.roblox_lock, None);
    assert!(
        t.get("/api/me/allowance", &ben.h())
            .await
            .json()
            .get("robloxLock")
            .is_none()
    );

    // Switching chores first off, or unlinking, lifts it right away.
    den.lock().unwrap()["kids"][0]["chores"] = json!({ "due": 3, "done": 0, "left": 3 });
    t.state.denduty_sync().await;
    assert!(!allowance(ava.id).await.can_play);
    t.put("/api/denduty", &admin.h(), json!({ "choresFirst": false })).await;
    assert!(allowance(ava.id).await.can_play);

    // The report Den Duty gets: each linked kid's play time today.
    let report = t.state.denduty_report_body().await.unwrap();
    assert_eq!(report["kids"].as_array().unwrap().len(), 2);
    assert!(calls(&fake).iter().any(|c| c.ends_with("/gaming/report")));
}
