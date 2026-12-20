//! Now Playing, parents' controls on PCs, Send to PC, streaming hosts, PC keys and LAN copies:
//! ported from the TS server's test/presence.test.ts (the pure helpers' test is in
//! lootden-shared and the presence module's unit tests).

mod family_support;

use std::sync::{Arc, Mutex};

use family_support::{Person, SVC, T, make_app};
use lootden_server::http::uri_component;
use lootden_shared::Role;
use serde_json::{Value, json};

fn ago(minutes: i64) -> String {
    lootden_server::family::iso(lootden_server::family::now_ms() - minutes * 60_000)
}

async fn beat(t: &T, who: &Person, body: Value) -> family_support::Res {
    t.post("/api/me/presence", &who.h(), body).await
}

async fn portal(t: &T) -> Value {
    let id = t.game_id("portal").await;
    t.get(&format!("/api/games/{}", uri_component(&id)), SVC).await.json()
}

#[tokio::test]
async fn shows_who_plays_what_on_which_pc_and_drops_games_that_stop() {
    let t = make_app(None).await;
    let admin = t.person("mama", Role::Admin, false).await;
    let kid = t.person("mia", Role::User, false).await;
    let portal = portal(&t).await;
    let started_at = ago(5);
    let res = beat(
        &t,
        &kid,
        json!({
            "device": "DEN-PC",
            "playing": [
                { "gameId": portal["id"], "title": "portal", "source": "lootden", "startedAt": started_at },
                { "gameId": "store:steam:620", "title": "Portal 2", "source": "store", "store": "Steam", "startedAt": started_at },
            ],
            "pc": { "macs": ["1C-69-7A-0B-22-41", "nonsense"], "addresses": ["192.168.1.20"], "disks": [{ "path": "C:\\", "freeBytes": 5e10, "totalBytes": 5e11 }], "sunshine": true },
        }),
    )
    .await;
    assert_eq!(res.code(), 200, "{}", res.text);
    assert_eq!(res.json()["commands"], json!([]));

    let board = t.get("/api/family/now-playing", &admin.h()).await.json();
    let board = board.as_array().unwrap();
    assert_eq!(board.len(), 2);
    let lib = board.iter().find(|b| b["source"] == "lootden").unwrap();
    assert_eq!(lib["title"], portal["title"], "LootDen games use the library's title");
    assert_eq!(lib["name"], "Mia");
    assert_eq!(lib["device"], "DEN-PC");
    assert_eq!(lib["canControl"], true);
    let steam = board.iter().find(|b| b["source"] == "store").unwrap();
    assert_eq!(steam["href"], "/store/steam/620");
    assert_eq!(steam["store"], "Steam");

    // The next heartbeat only has the Steam game: Portal stopped.
    beat(
        &t,
        &kid,
        json!({ "device": "DEN-PC", "playing": [{ "gameId": "store:steam:620", "title": "Portal 2", "source": "store", "startedAt": ago(0) }] }),
    )
    .await;
    let after = t.get("/api/family/now-playing", &admin.h()).await.json();
    let ids: Vec<&Value> = after.as_array().unwrap().iter().map(|b| &b["gameId"]).collect();
    assert_eq!(ids, [&json!("store:steam:620")]);
    assert_eq!(
        after[0]["startedAt"], steam["startedAt"],
        "a game keeps the time it started"
    );

    let pcs = t.get("/api/pcs", &admin.h()).await.json();
    assert_eq!(pcs[0]["name"], "DEN-PC");
    assert_eq!(pcs[0]["online"], true);
    assert_eq!(pcs[0]["macs"], json!(["1c:69:7a:0b:22:41"]));
    assert_eq!(pcs[0]["sunshine"], true);
    assert_eq!(pcs[0]["disks"][0]["freeBytes"], json!(50_000_000_000_i64));
    assert_eq!(pcs[0]["lastUser"], "Mia");
    assert_eq!(t.get("/api/pcs", &kid.h()).await.code(), 403, "kids don't manage PCs");
}

#[tokio::test]
async fn hides_grown_up_games_from_kids_but_not_their_own() {
    let t = make_app(None).await;
    let dad = t.person("dad", Role::Admin, false).await;
    let kid = t.person("leo", Role::User, true).await;
    beat(
        &t,
        &dad,
        json!({ "device": "OFFICE", "playing": [{ "gameId": "store:steam:1", "title": "Grim Shooter", "source": "store", "startedAt": ago(0) }] }),
    )
    .await;
    beat(
        &t,
        &kid,
        json!({ "device": "DEN", "playing": [{ "gameId": "roblox:42", "title": "Roblox", "source": "roblox", "startedAt": ago(0) }] }),
    )
    .await;
    let seen = t.get("/api/family/now-playing", &kid.h()).await.json();
    let seen = seen.as_array().unwrap();
    let dads = seen.iter().find(|s| s["name"] == "Dad").unwrap();
    assert_eq!(dads["title"], "A game");
    assert_eq!(dads["href"], Value::Null);
    assert_eq!(seen.iter().find(|s| s["name"] == "Leo").unwrap()["title"], "Roblox");
    assert!(seen.iter().all(|s| s["canControl"] == false));
}

#[tokio::test]
async fn delivers_a_parents_message_and_close_on_the_pcs_next_heartbeat() {
    let t = make_app(None).await;
    let admin = t.person("boss", Role::Admin, false).await;
    let kid = t.person("ava", Role::User, true).await;
    t.put("/api/family/settings", SVC, json!({ "timeZone": "UTC" })).await;
    let limits = json!({ "weekdayMinutes": 60, "weekendMinutes": 60 });
    t.put(&format!("/api/users/{}/limits", kid.id), &admin.h(), limits)
        .await;
    let playing = || json!({ "device": "KIDS-PC", "playing": [{ "gameId": "roblox:7", "title": "Roblox", "source": "roblox", "startedAt": ago(0) }] });
    beat(&t, &kid, playing()).await;
    let msg = |text: &str| json!({ "text": text });
    assert_eq!(
        t.post("/api/pcs/KIDS-PC/message", &kid.h(), msg("hi")).await.code(),
        403
    );
    let sent = t
        .post("/api/pcs/KIDS-PC/message", &admin.h(), msg("  Dinner   in 5!  "))
        .await;
    assert_eq!(sent.code(), 200);
    let nope = t
        .post("/api/pcs/KIDS-PC/close", &admin.h(), json!({ "gameId": "nope" }))
        .await;
    assert_eq!(nope.code(), 400);
    let closed = json!({ "gameId": "roblox:7", "text": "Bedtime" });
    assert_eq!(t.post("/api/pcs/KIDS-PC/close", &admin.h(), closed).await.code(), 200);
    let bonus = t
        .post(
            &format!("/api/family/now-playing/{}/bonus", kid.id),
            &admin.h(),
            json!({ "minutes": 15 }),
        )
        .await;
    assert_eq!(bonus.code(), 200, "{}", bonus.text);
    assert_eq!(bonus.json()["allowance"]["bonusSeconds"], 15 * 60);

    let got = beat(&t, &kid, playing()).await.json();
    let cmds: Vec<(String, String)> = got["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let k = c["kind"].as_str().unwrap().to_string();
            let v = if k == "message" { &c["text"] } else { &c["gameId"] };
            (k, v.as_str().unwrap().to_string())
        })
        .collect();
    let want = [
        ("message", "Dinner in 5!"),
        ("close", "roblox:7"),
        ("message", "Boss gave you 15 more minutes!"),
    ];
    assert_eq!(cmds, want.map(|(a, b)| (a.to_string(), b.to_string())));
    assert_eq!(got["commands"][1]["from"], "Boss");
    assert_eq!(got["nextInSeconds"], 30);
    assert_eq!(
        beat(&t, &kid, playing()).await.json()["commands"],
        json!([]),
        "each command is delivered once"
    );

    let board = t.get("/api/family/now-playing", &admin.h()).await.json();
    let left = board[0]["remainingSeconds"].as_i64().unwrap();
    assert!(
        left > 74 * 60 && left <= 75 * 60,
        "time left counts the bonus and the game still running: {left}"
    );
    let own = t.get("/api/family/now-playing", &kid.h()).await.json();
    assert!(!own[0]["remainingSeconds"].is_null(), "kids see their own time left");
}

#[tokio::test]
async fn closes_a_paused_kids_games() {
    let t = make_app(None).await;
    let admin = t.person("boss", Role::Admin, false).await;
    let kid = t.person("ava", Role::User, true).await;
    let playing = json!({ "device": "KIDS-PC", "playing": [{ "gameId": "roblox:7", "title": "Roblox", "source": "roblox", "startedAt": ago(0) }] });
    beat(&t, &kid, playing.clone()).await;
    let res = t
        .put(
            &format!("/api/users/{}/paused", kid.id),
            &admin.h(),
            json!({ "paused": true }),
        )
        .await;
    assert_eq!(res.code(), 200);
    let got = beat(&t, &kid, playing).await.json();
    assert_eq!(got["commands"][0]["kind"], "close");
    assert_eq!(got["commands"][0]["text"], "A grown-up paused games for now.");
    assert_eq!(got["commands"][0]["from"], "LootDen");
}

type Sent = Arc<Mutex<Vec<(Vec<u8>, Vec<String>)>>>;

#[tokio::test]
async fn wakes_a_pc_with_the_magic_packet_on_its_network() {
    let t = make_app(None).await;
    let sent: Sent = Arc::default();
    let log = sent.clone();
    t.state.presence.set_wake(Arc::new(move |packet: &[u8], to: &[String]| {
        log.lock().unwrap().push((packet.to_vec(), to.to_vec()));
        Ok(())
    }));
    let admin = t.person("root", Role::Admin, false).await;
    beat(
        &t,
        &admin,
        json!({ "device": "TV-PC", "playing": [], "pc": { "addresses": ["10.0.0.9"] } }),
    )
    .await;
    assert_eq!(
        t.post_empty("/api/pcs/TV-PC/wake", &admin.h()).await.code(),
        400,
        "no MAC known yet"
    );
    assert_eq!(
        t.put("/api/pcs/TV-PC/mac", &admin.h(), json!({ "mac": "zz" }))
            .await
            .code(),
        400
    );
    let mac = t
        .put("/api/pcs/TV-PC/mac", &admin.h(), json!({ "mac": "AA:BB:CC:DD:EE:01" }))
        .await;
    assert_eq!(mac.code(), 200);
    assert_eq!(mac.json()["macs"], json!(["aa:bb:cc:dd:ee:01"]));
    let woke = t.post_empty("/api/pcs/TV-PC/wake", &admin.h()).await;
    assert_eq!(woke.code(), 200);
    assert_eq!(woke.json(), json!({ "sent": 1 }));
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1, ["255.255.255.255", "10.0.0.255"]);
        assert_eq!(sent[0].0.len(), 102);
    }
    assert_eq!(t.delete("/api/pcs/TV-PC", &admin.h()).await.code(), 200);
    assert_eq!(t.delete("/api/pcs/TV-PC", &admin.h()).await.code(), 404);
    assert_eq!(t.get("/api/pcs", &admin.h()).await.json(), json!([]));
}

#[tokio::test]
async fn sends_a_game_to_a_pc_which_installs_it_on_its_next_heartbeat() {
    let t = make_app(None).await;
    let admin = t.person("pops", Role::Admin, false).await;
    let kid = t.person("zoe", Role::User, true).await;
    let other = t.person("sam", Role::User, false).await;
    let portal = portal(&t).await;
    beat(&t, &kid, json!({ "device": "ZOE-PC", "playing": [] })).await;
    let send = |id: &Value| json!({ "gameId": id });
    let res = t.post("/api/pcs/ZOE-PC/install", &other.h(), send(&portal["id"])).await;
    assert_eq!(res.code(), 403, "not someone else's PC");
    assert_eq!(
        t.post("/api/pcs/ZOE-PC/install", &admin.h(), send(&json!("nope")))
            .await
            .code(),
        404
    );
    assert_eq!(
        t.post("/api/pcs/NOWHERE/install", &admin.h(), send(&portal["id"]))
            .await
            .code(),
        400
    );
    assert_eq!(
        t.post("/api/pcs/ZOE-PC/install", &admin.h(), send(&portal["id"]))
            .await
            .code(),
        200
    );
    let targets = t.get("/api/pcs/targets", &kid.h()).await.json();
    let names: Vec<&Value> = targets.as_array().unwrap().iter().map(|t| &t["name"]).collect();
    assert_eq!(names, [&json!("ZOE-PC")], "people see the PCs they use");
    assert_eq!(t.get("/api/pcs/targets", &other.h()).await.json(), json!([]));
    let got = beat(&t, &kid, json!({ "device": "ZOE-PC", "playing": [] }))
        .await
        .json();
    assert_eq!(got["commands"].as_array().unwrap().len(), 1);
    assert_eq!(got["commands"][0]["kind"], "install");
    assert_eq!(got["commands"][0]["title"], portal["title"]);
}

#[tokio::test]
async fn keeps_pc_games_off_android_handhelds_which_only_take_console_games() {
    let t = make_app(None).await;
    let admin = t.person("pops", Role::Admin, false).await;
    let portal = portal(&t).await;
    assert_eq!(portal["platform"], "pc");
    let pc = json!({ "platform": "android", "appVersion": "0.32.0" });
    beat(
        &t,
        &admin,
        json!({ "device": "Retroid Pocket 6", "playing": [], "pc": pc }),
    )
    .await;
    let targets = t.get("/api/pcs/targets", &admin.h()).await.json();
    assert_eq!(targets[0]["name"], "Retroid Pocket 6");
    assert_eq!(targets[0]["platform"], "android");
    assert_eq!(targets[0]["freeBytes"], 0);
    let sent = t
        .post(
            &format!("/api/pcs/{}/install", uri_component("Retroid Pocket 6")),
            &admin.h(),
            json!({ "gameId": portal["id"] }),
        )
        .await;
    assert_eq!(sent.code(), 400);
    assert!(sent.json()["error"].as_str().unwrap().contains("Android handheld"));
}

#[tokio::test]
async fn lists_the_pcs_that_stream_a_game() {
    let t = make_app(None).await;
    let mom = t.person("ma", Role::Admin, false).await;
    let game = t.get("/api/games", SVC).await.json()[0]["id"].clone();
    let pc = json!({ "sunshine": true, "streamGames": [game], "addresses": ["192.168.1.5"] });
    beat(&t, &mom, json!({ "device": "GAMING-PC", "playing": [], "pc": pc })).await;
    beat(
        &t,
        &mom,
        json!({ "device": "TV-PC", "playing": [], "pc": { "moonlight": true } }),
    )
    .await;
    let id = uri_component(game.as_str().unwrap());
    let hosts = t
        .get(&format!("/api/games/{id}/stream-hosts?from=TV-PC"), &mom.h())
        .await
        .json();
    assert_eq!(
        hosts,
        json!([{ "name": "GAMING-PC", "addresses": ["192.168.1.5"], "online": true, "busy": null, "canWake": false }])
    );
    let own = t
        .get(&format!("/api/games/{id}/stream-hosts?from=GAMING-PC"), &mom.h())
        .await
        .json();
    assert_eq!(own, json!([]), "not from the PC itself");
    let pick = t
        .post(
            &format!("/api/games/{id}/stream-pick"),
            &mom.h(),
            json!({ "from": "TV-PC" }),
        )
        .await;
    assert_eq!(pick.json()["host"]["name"], "GAMING-PC");
    assert_eq!(pick.json()["waking"], false);
    let none = t
        .post(
            &format!("/api/games/{id}/stream-pick"),
            &mom.h(),
            json!({ "from": "GAMING-PC" }),
        )
        .await;
    assert_eq!(none.code(), 404);
}

#[tokio::test]
async fn binds_a_pcs_name_to_its_app_once_the_app_sends_its_key_back() {
    let t = make_app(None).await;
    let admin = t.person("boss", Role::Admin, false).await;
    let owner = t.person("owen", Role::User, false).await;
    let other = t.person("otto", Role::User, false).await;
    let body = |extra: Value| {
        let mut b = json!({ "device": "DEN-PC", "playing": [], "pc": { "addresses": ["192.168.1.20"] } });
        for (k, v) in extra.as_object().unwrap() {
            b[k] = v.clone();
        }
        b
    };

    // First heartbeat: the PC gets its key, like before.
    let first = beat(&t, &owner, body(json!({}))).await;
    assert_eq!(first.code(), 200);
    let key = first.json()["peerKey"].as_str().unwrap().to_string();
    assert!(!key.is_empty());
    // Before the app sends it back, anyone can still report as the PC (older apps keep working).
    assert_eq!(beat(&t, &other, body(json!({}))).await.code(), 200);

    // The app sends it back: the name is now held by that app.
    assert_eq!(beat(&t, &owner, body(json!({ "pcKey": key }))).await.code(), 200);
    let portal = portal(&t).await;
    t.post("/api/pcs/DEN-PC/install", &admin.h(), json!({ "gameId": portal["id"] }))
        .await;

    // Another account posing as the PC is turned away, and gets no commands or key.
    let fake_pc = json!({ "addresses": ["10.0.0.66"] });
    for pc_key in [None, Some(""), Some("wrong"), Some(&key[1..])] {
        let extra = match pc_key {
            None => json!({ "pc": fake_pc }),
            Some(k) => json!({ "pcKey": k, "pc": fake_pc }),
        };
        let fake = beat(&t, &other, body(extra)).await;
        assert_eq!(fake.code(), 403, "{pc_key:?}");
        assert!(
            fake.json()["error"]
                .as_str()
                .unwrap()
                .contains("already uses the name DEN-PC")
        );
    }
    let pcs = t.get("/api/pcs", &admin.h()).await.json();
    assert_eq!(pcs[0]["addresses"], json!(["192.168.1.20"]), "its addresses stay");

    // The real app still gets its commands.
    let real = beat(&t, &owner, body(json!({ "pcKey": key }))).await.json();
    assert_eq!(real["commands"].as_array().unwrap().len(), 1);
    assert_eq!(real["commands"][0]["kind"], "install");

    // An admin forgetting the PC frees the name (a reinstalled PC that lost its settings).
    assert_eq!(t.delete("/api/pcs/DEN-PC", &admin.h()).await.code(), 200);
    assert_eq!(beat(&t, &other, body(json!({}))).await.code(), 200);
}

#[tokio::test]
async fn only_copies_games_over_the_lan_from_pcs_an_admin_or_the_asking_person_uses() {
    let t = make_app(None).await;
    let admin = t.person("boss", Role::Admin, false).await;
    let ann = t.person("ann", Role::User, false).await;
    let bob = t.person("bob", Role::User, false).await;
    let portal = portal(&t).await;
    let version = portal["version"].as_str().unwrap_or("1.0").to_string();
    let id = portal["id"].as_str().unwrap().to_string();
    let share = |device: &str| json!({ "device": device, "playing": [], "pc": { "addresses": ["192.168.1.30"], "copies": [{ "gameId": id, "version": version }], "peerPort": 47631 } });
    let url = format!("/api/games/{}/peer-source", uri_component(&id));
    let ask = json!({ "device": "NEW-PC" });

    // Bob's PC says it has the game: Ann's PC doesn't copy from it (it could send anything).
    assert_eq!(beat(&t, &bob, share("BOB-PC")).await.code(), 200);
    assert_eq!(t.post(&url, &ann.h(), ask.clone()).await.code(), 404);
    // Bob's own other PC may.
    let got = t.post(&url, &bob.h(), ask.clone()).await.json();
    assert_eq!(got["device"], "BOB-PC");
    assert_eq!(got["urls"], json!(["http://192.168.1.30:47631"]));
    assert_eq!(got["version"], json!(version));
    assert_eq!(got["ticket"].as_str().unwrap().split('.').count(), 2);
    // A PC an admin uses shares with everyone.
    assert_eq!(beat(&t, &admin, share("DEN-PC")).await.code(), 200);
    assert_eq!(t.post(&url, &ann.h(), ask.clone()).await.json()["device"], "DEN-PC");
    assert_eq!(
        t.post(&url, &ann.h(), json!({})).await.code(),
        400,
        "device is required"
    );
}

#[tokio::test]
async fn closes_a_game_the_kid_has_to_earn_first_once_per_launch() {
    let t = make_app(None).await;
    let admin = t.person("boss", Role::Admin, false).await;
    let kid = t.person("ava", Role::User, true).await;
    let id = t.game_id("portal").await;
    let url = format!("/api/games/{}/earners", uri_component(&id));
    assert_eq!(
        t.put(&url, &admin.h(), json!({ "userIds": [kid.id] })).await.code(),
        200
    );
    let playing = json!({ "device": "KIDS-PC", "playing": [{ "gameId": id, "title": "Portal", "source": "lootden", "startedAt": ago(1) }] });
    let got = beat(&t, &kid, playing.clone()).await.json();
    assert_eq!(got["commands"][0]["kind"], "close");
    assert_eq!(got["commands"][0]["from"], "LootDen");
    assert!(got["commands"][0]["text"].as_str().unwrap().contains("Den Duty"));
    assert_eq!(
        beat(&t, &kid, playing).await.json()["commands"],
        json!([]),
        "once per launch"
    );
}
