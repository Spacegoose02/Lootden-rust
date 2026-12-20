//! The Dendrop chat link: ported from the TS server's test/chat.test.ts. Bandit (the helper)
//! isn't in the Rust server yet, so his channel is tested with a stand-in answer.

mod family_support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use family_support::{Fake, T, json_resp, make_app};
use futures_util::FutureExt;
use lootden_server::alerts::AlertMeta;
use lootden_server::chat::{ChatInteraction, ChatUser, SocketEvent};
use lootden_server::metadata::http::Resp;
use lootden_shared::Role;
use serde_json::{Value, json};
use tokio::sync::mpsc;

const DENDROP: &str = "https://chat.test";

type Calls = Arc<Mutex<Vec<(String, String, Value)>>>;
type Sockets = Arc<Mutex<Vec<(String, Vec<(String, String)>, mpsc::UnboundedSender<SocketEvent>)>>>;

/// A stand-in Dendrop: records posts, edits and replies, and knows three text channels.
struct Dendrop {
    t: T,
    calls: Calls,
    sockets: Sockets,
}

impl Dendrop {
    fn posts(&self, channel: i64) -> Vec<Value> {
        let path = format!("/api/bot/v1/channels/{channel}/messages");
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, u, _)| m == "POST" && *u == path)
            .map(|(_, _, b)| b.clone())
            .collect()
    }

    fn emit(&self, e: Value) {
        let s = self.sockets.lock().unwrap();
        s.last().unwrap().2.send(SocketEvent::Message(e.to_string())).unwrap();
    }
}

async fn setup() -> Dendrop {
    let calls: Calls = Arc::default();
    let next_id = Arc::new(Mutex::new(100));
    let (rec, ids) = (calls.clone(), next_id.clone());
    let fake = Fake::new(move |u, req| {
        let url = u.as_str().to_string();
        assert!(url.starts_with(DENDROP), "Unexpected network call in test: {url}");
        let body = req
            .body
            .as_ref()
            .and_then(|b| serde_json::from_slice(b).ok())
            .unwrap_or(Value::Null);
        rec.lock()
            .unwrap()
            .push((req.method.to_string(), url[DENDROP.len()..].to_string(), body));
        let path = u.path();
        if path == "/api/bot/v1/me" {
            return json_resp(json!({ "id": 9 }));
        }
        if path == "/api/bot/v1/servers" {
            return json_resp(json!([{ "id": 1, "name": "Family", "channels": [
                { "id": 11, "kind": "text", "name": "general", "conversationId": 211 },
                { "id": 12, "kind": "text", "name": "grown-ups", "conversationId": 212 },
                { "id": 13, "kind": "text", "name": "game-help", "conversationId": 213 },
                { "id": 14, "kind": "voice", "name": "lounge", "conversationId": 214 },
            ] }]));
        }
        if path == "/api/bot/v1/channels/11/messages" && req.method == "GET" {
            return json_resp(json!([
                { "id": 2, "body": "dinner in 10", "createdAt": "2026-01-01T18:01:00Z", "deletedAt": null, "keyVersion": null, "author": { "id": 4, "username": "mom", "displayName": "Mom" } },
                { "id": 1, "body": "secret", "createdAt": "2026-01-01T18:00:00Z", "deletedAt": null, "keyVersion": 2, "author": { "id": 4, "username": "mom", "displayName": "Mom" } },
            ]));
        }
        if path.starts_with("/api/bot/v1/channels/") && path.ends_with("/messages") && req.method == "POST" {
            let mut n = ids.lock().unwrap();
            *n += 1;
            return json_resp(json!({ "id": *n - 1 }));
        }
        if path.contains("/api/hooks/") {
            return Some(Resp {
                status: 204,
                headers: vec![],
                body: vec![],
            });
        }
        json_resp(json!({ "ok": true }))
    });
    let t = make_app(Some(fake)).await;
    let sockets: Sockets = Arc::default();
    let made = sockets.clone();
    t.state.chat.set_socket(Arc::new(move |url, headers| {
        let (tx, rx) = mpsc::unbounded_channel();
        tx.send(SocketEvent::Open).unwrap();
        made.lock().unwrap().push((url, headers, tx));
        rx
    }));
    Dendrop { t, calls, sockets }
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}

fn click(id: i64, message_id: i64, button: &str, role: &str, user: (i64, &str, &str)) -> ChatInteraction {
    ChatInteraction {
        id,
        message_id,
        channel_id: 0,
        button_id: button.into(),
        role: role.into(),
        user: ChatUser {
            id: user.0,
            username: user.1.into(),
            display_name: user.2.into(),
        },
    }
}

#[tokio::test]
async fn shares_a_game_through_a_webhook_when_theres_no_bot() {
    let d = setup().await;
    let t = &d.t;
    let mom = t.person("mom", Role::Admin, false).await;
    let kit = t.person("kit", Role::User, true).await;
    assert_eq!(t.get("/api/chat/status", &kit.h()).await.json()["ready"], false);
    let bad = t
        .put(
            "/api/chat",
            &mom.h(),
            json!({ "enabled": true, "webhookUrl": "https://nope" }),
        )
        .await;
    assert_eq!(bad.code(), 400);
    let saved = t
        .put(
            "/api/chat",
            &mom.h(),
            json!({ "enabled": true, "webhookUrl": format!("{DENDROP}/api/hooks/3/secret") }),
        )
        .await;
    assert_eq!(saved.code(), 200, "{}", saved.text);
    assert_eq!(
        saved.json()["webhookUrl"],
        "********",
        "the webhook address is a secret"
    );
    assert_eq!(t.get("/api/chat", &kit.h()).await.code(), 403);
    assert_eq!(
        t.get("/api/chat/status", &kit.h()).await.json(),
        json!({ "ready": true, "buttons": false })
    );

    let game = t.game_id("portal").await;
    t.kid_safe(&game).await;
    let share = t.post("/api/chat/share", &kit.h(), json!({ "gameId": game })).await;
    assert_eq!(share.code(), 200, "{}", share.text);
    let calls = d.calls.lock().unwrap().clone();
    let hook = &calls.iter().find(|c| c.1 == "/api/hooks/3/secret").unwrap().2;
    let content = hook["content"].as_str().unwrap();
    assert!(content.contains("Kit shared Portal"), "{content}");
    assert!(content.contains(&format!("/games/{game}")), "{content}");
    assert_eq!(hook["username"], "LootDen");
}

#[tokio::test]
async fn posts_requests_and_time_asks_with_buttons_and_answers_clicks_from_grown_ups_only() {
    let d = setup().await;
    let t = &d.t;
    let mom = t.person("mom", Role::Admin, false).await;
    let kit = t.person("kit", Role::User, true).await;
    let saved = t
        .put(
            "/api/chat",
            &mom.h(),
            json!({ "enabled": true, "url": format!("{DENDROP}/"), "botToken": "bot-token", "familyChannelId": 11, "grownupsChannelId": 12 }),
        )
        .await;
    assert_eq!(saved.code(), 200, "{}", saved.text);
    assert_eq!(saved.json()["botToken"], "********");
    {
        let s = d.sockets.lock().unwrap();
        assert_eq!(s.len(), 1, "the bot connects to the gateway");
        assert_eq!(s[0].0, "wss://chat.test/api/bot/v1/gateway");
        assert_eq!(s[0].1, vec![("authorization".to_string(), "Bot bot-token".to_string())]);
    }
    settle().await;
    assert_eq!(t.get("/api/chat", &mom.h()).await.json()["connected"], true);
    let channels = t.get("/api/chat/channels", &mom.h()).await.json();
    let names: Vec<&str> = channels
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["general", "grown-ups", "game-help"], "text channels only");

    // A kid asks for a game: the grown-ups channel gets Approve / Decline.
    let ask = t
        .post("/api/requests", &kit.h(), json!({ "title": "Hollow Knight" }))
        .await;
    assert_eq!(ask.code(), 200, "{}", ask.text);
    let id = ask.json()["id"].as_i64().unwrap();
    settle().await;
    let posts = d.posts(12);
    let req_post = posts
        .iter()
        .find(|p| p["content"].as_str().unwrap().contains("asked for **Hollow Knight"))
        .expect("posted to the grown-ups channel");
    let ids: Vec<&Value> = req_post["buttons"].as_array().unwrap()[..2]
        .iter()
        .map(|b| &b["id"])
        .collect();
    assert_eq!(
        ids,
        [&json!(format!("req:approve:{id}")), &json!(format!("req:decline:{id}"))]
    );
    assert!(
        !d.posts(11)
            .iter()
            .any(|p| p["content"].as_str().unwrap().contains("Hollow")),
        "not in the family channel"
    );

    // The kid clicking Approve is refused; Mom's click approves it and clears the buttons.
    let no = t
        .state
        .chat_click(&click(
            1,
            100,
            &format!("req:approve:{id}"),
            "member",
            (5, "kit", "Kit"),
        ))
        .await;
    assert!(no.reply.unwrap().contains("Only LootDen admins"));
    d.emit(json!({ "type": "interaction.created", "interaction": { "id": 2, "messageId": 100, "channelId": 12, "buttonId": format!("req:approve:{id}"), "role": "owner", "user": { "id": 4, "username": "mom", "displayName": "Mom" } } }));
    settle().await;
    let list = t.get("/api/requests", &mom.h()).await.json();
    let mine = list.as_array().unwrap().iter().find(|r| r["id"] == id).unwrap().clone();
    assert_eq!(mine["status"], "searching", "approved onto the wanted list");
    let calls = d.calls.lock().unwrap().clone();
    let edit = &calls
        .iter()
        .find(|c| c.0 == "PATCH" && c.1 == "/api/bot/v1/messages/100")
        .unwrap()
        .2;
    assert!(edit["content"].as_str().unwrap().contains("approved by Mom"), "{edit}");
    assert_eq!(edit["buttons"], json!([]));

    // More time: +15, +30 and the asked 20, then Not now.
    let ask = t
        .post(
            "/api/time-requests",
            &kit.h(),
            json!({ "minutes": 20, "note": "boss fight" }),
        )
        .await;
    assert_eq!(ask.code(), 200, "{}", ask.text);
    let tid = ask.json()["id"].as_i64().unwrap();
    settle().await;
    let posts = d.posts(12);
    let time_post = posts
        .iter()
        .find(|p| p["content"].as_str().unwrap().contains("20 more minutes"))
        .unwrap();
    let labels: Vec<&str> = time_post["buttons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["+15 min", "+20 min", "+30 min", "Not now"]);
    let yes = t
        .state
        .chat_click(&click(
            3,
            101,
            &format!("time:yes:{tid}:30"),
            "admin",
            (4, "mom", "Mom"),
        ))
        .await;
    let content = yes.update.unwrap()["content"].as_str().unwrap().to_string();
    assert!(content.contains("Kit got 30 more minutes from Mom"), "{content}");
    let all = t.get("/api/time-requests", &mom.h()).await.json();
    let decided = all.as_array().unwrap().iter().find(|x| x["id"] == tid).unwrap().clone();
    assert_eq!(decided["state"], "approved", "{all}");
    assert_eq!(decided["minutes"], 30);

    // Other alerts go to the grown-ups channel too.
    t.state
        .notify(
            "deals",
            "Hades is 80% off",
            None,
            Some("/wishlist"),
            AlertMeta::default(),
        )
        .await;
    settle().await;
    assert!(
        d.posts(12)
            .iter()
            .any(|p| p["content"].as_str().unwrap().contains("Hades is 80% off"))
    );
}

#[tokio::test]
async fn looks_for_a_group_installs_on_the_clickers_pc_and_lets_bandit_answer_in_his_channel() {
    let d = setup().await;
    let t = &d.t;
    let mom = t.person("mom", Role::Admin, false).await;
    let kit = t.person("kit", Role::User, true).await;
    let asked: Arc<Mutex<Vec<(i64, bool, String)>>> = Arc::default();
    let rec = asked.clone();
    t.state.chat.set_helper(Arc::new(move |_, user, kid_safe, question| {
        rec.lock().unwrap().push((user, kid_safe, question));
        let tip = if kid_safe {
            "Kid-safe tip: jump twice."
        } else {
            "Tip: jump twice."
        };
        async move { tip.to_string() }.boxed()
    }));
    let saved = t
        .put(
            "/api/chat",
            &mom.h(),
            json!({ "enabled": true, "url": DENDROP, "botToken": "bot-token", "familyChannelId": 11, "grownupsChannelId": 12, "helperChannelId": 13, "helperUserId": 1 }),
        )
        .await;
    assert_eq!(saved.code(), 200, "{}", saved.text);
    settle().await;
    let game = t.game_id("portal").await;
    t.kid_safe(&game).await;

    let lfg = t
        .post(
            "/api/chat/lfg",
            &kit.h(),
            json!({ "gameId": game, "note": "after dinner" }),
        )
        .await;
    assert_eq!(lfg.code(), 200, "{}", lfg.text);
    let posts = d.posts(11);
    let post = posts
        .iter()
        .find(|p| p["content"].as_str().unwrap().contains("Kit wants to play **Portal"))
        .unwrap();
    assert!(post["content"].as_str().unwrap().contains("after dinner"));
    let ids: Vec<&str> = post["buttons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["lfg:join".to_string(), format!("install:{game}")]);
    let join = t
        .state
        .chat_click(&click(4, 100, "lfg:join", "member", (4, "mom", "Mom")))
        .await;
    assert!(
        join.update.unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("In: Kit, Mom")
    );

    // Install on my PC: the kid's PC gets the game.
    let st = t.state.clone();
    let kid_id = kit.id;
    t.state
        .with_db(move |c, _| {
            st.presence
                .report(c, kid_id, &json!({ "device": "Kit-PC", "playing": [] }))
        })
        .await
        .unwrap();
    let inst = t
        .state
        .chat_click(&click(5, 100, &format!("install:{game}"), "member", (5, "kit", "Kit")))
        .await;
    let reply = inst.reply.unwrap();
    assert!(
        reply.contains("downloading on Kit-PC") || reply.contains("install when Kit-PC"),
        "{reply}"
    );
    let stranger = t
        .state
        .chat_click(&click(6, 100, &format!("install:{game}"), "member", (7, "zed", "Zed")))
        .await;
    assert!(stranger.reply.unwrap().contains("doesn't match a LootDen profile"));

    // Bandit answers in his channel, kid-safe, and not to his own messages.
    d.emit(json!({ "type": "message.created", "message": { "id": 50, "conversationId": 213, "authorId": 4, "body": "How do I beat the boss?", "keyVersion": null, "webhook": null } }));
    d.emit(json!({ "type": "message.created", "message": { "id": 51, "conversationId": 213, "authorId": 9, "body": "🦝 earlier answer", "keyVersion": null, "webhook": null } }));
    d.emit(json!({ "type": "message.created", "message": { "id": 52, "conversationId": 211, "authorId": 4, "body": "not for Bandit", "keyVersion": null, "webhook": null } }));
    settle().await;
    let answers = d.posts(13);
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert!(
        answers[0]["content"]
            .as_str()
            .unwrap()
            .contains("🦝 Kid-safe tip: jump twice"),
        "kid-safe by default"
    );
    assert_eq!(asked.lock().unwrap()[0].0, 1);
}

#[tokio::test]
async fn shows_family_chat_in_the_in_game_menu_and_lets_grown_ups_reply() {
    let d = setup().await;
    let t = &d.t;
    let mom = t.person("mom", Role::Admin, false).await;
    let kit = t.person("kit", Role::User, true).await;
    t.put(
        "/api/chat",
        &mom.h(),
        json!({ "enabled": true, "url": DENDROP, "botToken": "bot-token", "familyChannelId": 11 }),
    )
    .await;
    settle().await;
    let read = t.get("/api/chat/family", &kit.h()).await;
    assert_eq!(read.code(), 200, "{}", read.text);
    let lines = read.json();
    assert_eq!(lines.as_array().unwrap().len(), 1, "encrypted messages are left out");
    assert!(lines[0]["text"].as_str().unwrap().contains("dinner in 10"));
    assert_eq!(lines[0]["from"], "Mom");
    assert_eq!(
        t.post("/api/chat/family", &kit.h(), json!({ "text": "hi" }))
            .await
            .code(),
        403
    );
    let say = t.post("/api/chat/family", &mom.h(), json!({ "text": "brb" })).await;
    assert_eq!(say.code(), 200, "{}", say.text);
    assert!(d.posts(11).iter().any(|p| p["content"] == "🎮 Mom: brb"));
}
