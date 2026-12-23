//! Bandit, the AI helper: ported from the TS server's test/helper.test.ts. A fake AI stands in
//! for the provider in the route tests, and a fake Messages API (a local HTTP server) for the
//! last one, so nothing calls the real API.

mod family_support;

use std::sync::{Arc, Mutex};

use axum::{Router, body::Bytes, routing::post};
use family_support::{Person, SVC, T, make_app};
use futures_util::StreamExt;
use lootden_server::bandit::ai::AiStream;
use lootden_server::bandit::{AnthropicAi, HelperAi, HelperPiece, HelperPrompt, HelperWeb};
use lootden_shared::Role;
use lootden_shared::helper::{HelperChatMessage, HelperTokens, KID_HELPER_SITES, WebTools, helper_cost};
use serde_json::{Value, json};

/// A stand-in AI that answers in two pieces and reports some tokens, and remembers what it was asked.
#[derive(Default)]
struct FakeAi {
    asked: Mutex<Vec<HelperPrompt>>,
}

impl HelperAi for FakeAi {
    fn answer(&self, p: HelperPrompt) -> AiStream {
        self.asked.lock().unwrap().push(p.clone());
        let pieces = vec![
            Ok(HelperPiece::Text("Try the ".into())),
            Ok(HelperPiece::Text("left door!".into())),
            Ok(HelperPiece::Usage {
                model: p.model.clone(),
                usage: HelperTokens {
                    input: 1000,
                    output: 200,
                    cache_read: 0,
                    cache_write: 0,
                    searches: 2,
                },
            }),
        ];
        Box::pin(futures_util::stream::iter(pieces))
    }
}

struct Setup {
    t: T,
    ai: Arc<FakeAi>,
    admin: Person,
    sam: Person,
    kid: Person,
}

impl Setup {
    fn asked(&self, i: usize) -> HelperPrompt {
        self.ai.asked.lock().unwrap()[i].clone()
    }

    fn asked_count(&self) -> usize {
        self.ai.asked.lock().unwrap().len()
    }
}

async fn setup() -> Setup {
    let t = make_app(None).await;
    let ai = Arc::new(FakeAi::default());
    t.state.bandit.set_ai(ai.clone());
    let admin = t.person("boss", Role::Admin, false).await;
    let sam = t.person("sam", Role::User, false).await;
    let kid = t.person("kiddo", Role::User, true).await;
    Setup { t, ai, admin, sam, kid }
}

fn ask(text: &str, game: Value) -> Value {
    json!({
        "messages": [{ "role": "assistant", "content": "Hi, I'm Bandit!" }, { "role": "user", "content": text }],
        "game": game,
    })
}

/// A POST as this person, owning what it borrows so it can be made in a closure.
fn post_as<'a>(t: &'a T, uri: &'a str, p: &Person, body: Value) -> impl Future<Output = family_support::Res> + use<'a> {
    let cookie = p.cookie.clone();
    async move { t.post(uri, &[("cookie", cookie.as_str())], body).await }
}

const KEY: &str = "sk-ant-test-0123456789abcdefghij";

#[tokio::test]
async fn needs_an_admin_to_set_it_up_keeps_the_key_secret_and_checks_the_settings() {
    let s = setup().await;
    let t = &s.t;
    assert_eq!(
        t.get("/api/me/helper", &s.sam.h()).await.json(),
        json!({ "configured": false, "allowed": true, "enabled": true, "available": false, "kid": false, "remaining": 50, "paused": false })
    );
    assert_eq!(
        t.post("/api/helper/chat", &s.sam.h(), ask("hi", Value::Null))
            .await
            .code(),
        503
    );
    assert_eq!(t.get("/api/helper/settings", &s.sam.h()).await.code(), 403);

    let saved = t
        .put(
            "/api/helper/settings",
            &s.admin.h(),
            json!({ "apiKey": KEY, "model": "claude-haiku-5-5", "monthlyBudget": 5 }),
        )
        .await;
    assert_eq!(saved.code(), 200, "{}", saved.text);
    let v = saved.json();
    assert_eq!(v["settings"]["apiKey"], "********");
    assert_eq!(v["settings"]["model"], "claude-haiku-5-5");
    assert_eq!(v["settings"]["monthlyBudget"], json!(5));
    assert_eq!(v["ready"], true);
    // The masked key sent back unchanged keeps the key.
    t.put(
        "/api/helper/settings",
        &s.admin.h(),
        json!({ "apiKey": "********", "answerLength": "short" }),
    )
    .await;
    assert_eq!(t.get("/api/helper/settings", &s.admin.h()).await.json()["ready"], true);
    // The key is encrypted at rest.
    let raw = t.sql_strings("SELECT value FROM settings WHERE key = 'helper'").await;
    assert!(raw[0].contains("enc:v1:") && !raw[0].contains("sk-ant-test"));

    for bad in [
        json!({ "model": "gpt-9" }),
        json!({ "effort": "max" }),
        json!({ "answerLength": "huge" }),
        json!({ "dailyLimit": -1 }),
        json!({ "monthlyBudget": "lots" }),
        json!({ "apiKey": "short" }),
    ] {
        assert_eq!(
            t.put("/api/helper/settings", &s.admin.h(), bad.clone()).await.code(),
            400,
            "{bad}"
        );
    }
}

#[tokio::test]
async fn streams_answers_tells_the_ai_about_the_game_and_counts_messages_and_cost() {
    let s = setup().await;
    let t = &s.t;
    t.put(
        "/api/helper/settings",
        &s.admin.h(),
        json!({ "apiKey": KEY, "model": "claude-sonnet-5-5", "effort": "medium", "answerLength": "long" }),
    )
    .await;
    let games = t.get("/api/games", SVC).await.json();
    let game = &games[0];
    let res = t
        .send(
            axum::http::Method::POST,
            "/api/helper/chat",
            &s.sam.h(),
            Some(ask("How do I get past the gate?", json!({ "gameId": game["id"] }))),
        )
        .await;
    assert_eq!(res.code(), 200, "{}", res.text);
    assert_eq!(res.text, "Try the left door!");

    let p = s.asked(0);
    assert_eq!(p.model, "claude-sonnet-5-5");
    assert_eq!(p.effort, "medium");
    assert_eq!(p.max_tokens, 16000);
    assert!(
        p.context
            .contains(&format!("Title: {}", game["title"].as_str().unwrap()))
    );
    assert!(!p.context.contains("kid profile"));
    assert_eq!(p.api_key, KEY);
    // Bandit's greeting came first; the AI only gets the chat from the person's first message.
    assert_eq!(
        p.messages,
        vec![HelperChatMessage {
            role: "user".into(),
            content: "How do I get past the gate?".into()
        }]
    );

    let usage = t.get("/api/helper/usage", &s.admin.h()).await.json();
    assert_eq!(usage["messages"], 1);
    let mine = usage["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["userId"] == s.sam.id)
        .unwrap()
        .clone();
    assert_eq!(mine["messages"], 1);
    assert_eq!(mine["inputTokens"], 1000);
    assert_eq!(mine["outputTokens"], 200);
    assert_eq!(mine["searches"], 2);
    assert_eq!(usage["searches"], 2);
    // Two searches at a cent each, on top of the tokens.
    let cost = helper_cost(
        "claude-sonnet-5-5",
        &HelperTokens {
            input: 1000,
            output: 200,
            cache_read: 0,
            cache_write: 0,
            searches: 2,
        },
    );
    assert!((cost - (1000.0 * 2.0 + 200.0 * 10.0) / 1e6 - 0.02).abs() < 1e-9);
    assert!((mine["cost"].as_f64().unwrap() - cost).abs() < 1e-9);
    assert_eq!(t.get("/api/helper/usage", &s.sam.h()).await.code(), 403);

    // Bad chats are refused before anything reaches the AI.
    for bad in [
        json!({ "messages": "hi" }),
        json!({ "messages": [] }),
        json!({ "messages": [{ "role": "system", "content": "x" }] }),
        json!({ "messages": [{ "role": "user", "content": "x".repeat(2001) }] }),
    ] {
        assert_eq!(t.post("/api/helper/chat", &s.sam.h(), bad).await.code(), 400);
    }
    assert_eq!(s.asked_count(), 1);
}

#[tokio::test]
async fn is_off_for_kids_until_a_parent_switches_it_on_and_uses_kid_safe_instructions() {
    let s = setup().await;
    let t = &s.t;
    t.put("/api/helper/settings", &s.admin.h(), json!({ "apiKey": KEY }))
        .await;
    let me = t.get("/api/me/helper", &s.kid.h()).await.json();
    assert_eq!(me["allowed"], false);
    assert_eq!(me["remaining"], 20);
    assert_eq!(
        t.post("/api/helper/chat", &s.kid.h(), ask("hi", Value::Null))
            .await
            .code(),
        403
    );
    // A kid's own switch doesn't get round the parent's.
    t.put("/api/me/helper", &s.kid.h(), json!({ "enabled": true })).await;
    assert_eq!(
        t.post("/api/helper/chat", &s.kid.h(), ask("hi", Value::Null))
            .await
            .code(),
        403
    );
    let kid_url = format!("/api/users/{}/helper", s.kid.id);
    assert_eq!(
        t.put(&kid_url, &s.kid.h(), json!({ "allowed": true })).await.code(),
        403
    );

    assert_eq!(
        t.put(&kid_url, &s.admin.h(), json!({ "allowed": true })).await.json(),
        json!({ "allowed": true, "isDefault": false, "dailyLimit": null })
    );
    // A game a kid can't open isn't passed on.
    let games = t.get("/api/games", SVC).await.json();
    let res = t
        .post(
            "/api/helper/chat",
            &s.kid.h(),
            ask("help", json!({ "gameId": games[0]["id"] })),
        )
        .await;
    assert_eq!(res.code(), 200, "{}", res.text);
    let p = s.asked(0);
    assert!(p.context.contains("child using a kid profile"));
    assert!(!p.context.contains("Title:"));

    // Back to the default: off again for a kid.
    t.put(&kid_url, &s.admin.h(), json!({ "allowed": null })).await;
    assert_eq!(t.get(&kid_url, &s.admin.h()).await.json()["allowed"], false);
    assert_eq!(
        t.put(&kid_url, &s.admin.h(), json!({ "allowed": "yes" })).await.code(),
        400
    );
    assert_eq!(t.get("/api/users/999/helper", &s.admin.h()).await.code(), 404);
}

#[tokio::test]
async fn stops_at_the_daily_limit_the_persons_own_switch_and_the_monthly_budget() {
    let s = setup().await;
    let t = &s.t;
    t.put(
        "/api/helper/settings",
        &s.admin.h(),
        json!({ "apiKey": KEY, "model": "claude-opus-5-5" }),
    )
    .await;
    t.put(
        &format!("/api/users/{}/helper", s.sam.id),
        &s.admin.h(),
        json!({ "dailyLimit": 2 }),
    )
    .await;
    let chat = |p: &Person| post_as(t, "/api/helper/chat", p, ask("tip?", Value::Null));
    assert_eq!(chat(&s.sam).await.code(), 200);
    assert_eq!(chat(&s.sam).await.code(), 200);
    let third = chat(&s.sam).await;
    assert_eq!(third.code(), 429);
    assert!(third.json()["error"].as_str().unwrap().contains("today"));
    assert_eq!(t.get("/api/me/helper", &s.sam.h()).await.json()["remaining"], 0);

    // Switched off by the person: nothing goes out.
    t.put("/api/me/helper", &s.admin.h(), json!({ "enabled": false })).await;
    assert_eq!(chat(&s.admin).await.code(), 403);
    t.put("/api/me/helper", &s.admin.h(), json!({ "enabled": true })).await;
    assert_eq!(
        t.put("/api/me/helper", &s.admin.h(), json!({ "enabled": "no" }))
            .await
            .code(),
        400
    );

    // Two Opus answers cost about 2 × (1000 × $4 + 200 × $20) / 1M = $0.016; a $0.01 budget is used up.
    t.put("/api/helper/settings", &s.admin.h(), json!({ "monthlyBudget": 0.01 }))
        .await;
    let paused = chat(&s.admin).await;
    assert_eq!(paused.code(), 429);
    assert!(paused.json()["error"].as_str().unwrap().contains("next month"));
    assert_eq!(t.get("/api/helper/usage", &s.admin.h()).await.json()["paused"], true);
    t.put("/api/helper/settings", &s.admin.h(), json!({ "monthlyBudget": 0 }))
        .await;
    assert_eq!(chat(&s.admin).await.code(), 200);
}

#[tokio::test]
async fn searches_the_web_kid_safe_sites_for_kids_basic_tools_for_haiku_off_when_the_admin_says_so() {
    let s = setup().await;
    let t = &s.t;
    t.put(
        "/api/helper/settings",
        &s.admin.h(),
        json!({ "apiKey": KEY, "model": "claude-opus-5-5" }),
    )
    .await;
    t.put(
        &format!("/api/users/{}/helper", s.kid.id),
        &s.admin.h(),
        json!({ "allowed": true }),
    )
    .await;
    let chat = |p: &Person, game: Value| post_as(t, "/api/helper/chat", p, ask("How do the trucks unlock?", game));

    chat(
        &s.sam,
        json!({ "store": { "addon": "steam", "id": "3793200", "title": "American Truck Simulator - Road Trip Ford" } }),
    )
    .await;
    assert_eq!(
        s.asked(0).web,
        Some(HelperWeb {
            tools: WebTools::Dynamic,
            max_searches: 3,
            allowed_domains: None,
            show_sources: true
        })
    );
    assert!(
        s.asked(0)
            .context
            .contains("https://store.steampowered.com/app/3793200/")
    );
    assert!(s.asked(0).context.contains("From their Steam library"));
    let today = &s.asked(0).context;
    assert!(today.starts_with("Today is ") && today.as_bytes()[13] == b'-' && today[19..].starts_with(".\n\n"));
    // Only digits make a Steam link.
    chat(
        &s.sam,
        json!({ "store": { "addon": "steam", "id": "../evil", "title": "X" } }),
    )
    .await;
    assert!(!s.asked(1).context.contains("steampowered"));

    chat(&s.kid, Value::Null).await;
    assert_eq!(
        s.asked(2).web,
        Some(HelperWeb {
            tools: WebTools::Dynamic,
            max_searches: 3,
            allowed_domains: Some(KID_HELPER_SITES.iter().map(|d| d.to_string()).collect()),
            show_sources: false
        })
    );

    t.put(
        "/api/helper/settings",
        &s.admin.h(),
        json!({ "model": "claude-haiku-5-5", "maxSearches": 5, "kidsWebSearch": false }),
    )
    .await;
    chat(&s.sam, Value::Null).await;
    assert_eq!(s.asked(3).web.as_ref().unwrap().tools, WebTools::Basic);
    assert_eq!(s.asked(3).web.as_ref().unwrap().max_searches, 5);
    chat(&s.kid, Value::Null).await;
    assert_eq!(s.asked(4).web, None);

    t.put("/api/helper/settings", &s.admin.h(), json!({ "webSearch": false }))
        .await;
    chat(&s.sam, Value::Null).await;
    assert_eq!(s.asked(5).web, None);
    for bad in [
        json!({ "maxSearches": 0 }),
        json!({ "maxSearches": 11 }),
        json!({ "maxSearches": 2.5 }),
    ] {
        assert_eq!(t.put("/api/helper/settings", &s.admin.h(), bad).await.code(), 400);
    }
}

#[tokio::test]
async fn offers_only_actions_the_person_may_take_and_makes_shelves() {
    let s = setup().await;
    let t = &s.t;
    t.put("/api/helper/settings", &s.admin.h(), json!({ "apiKey": KEY }))
        .await;
    // The library is searched with a tool, not pasted into the prompt (TS #239).
    t.post("/api/helper/chat", &s.sam.h(), ask("hi", Value::Null)).await;
    let portal = t.game_id("portal").await;
    assert!(!s.asked(0).context.contains(&portal), "no game list in the prompt");
    assert!(s.asked(0).context.contains("search_library"));
    let search = s.asked(0).library.expect("the chat can search the library");
    let found = search(json!({ "query": "Portal 2" })).await.unwrap();
    assert!(found.contains(&format!("{portal} | Portal 2")), "{found}");
    assert!(
        search(json!({ "query": "no such game anywhere" }))
            .await
            .unwrap()
            .contains("No games")
    );
    let one = search(json!({ "limit": 1 })).await.unwrap();
    assert!(one.contains("showing 1") || one.contains("1 game matched"), "{one}");
    assert_eq!(
        search(json!({ "together": "yes" })).await.unwrap_err(),
        "together is true or false"
    );
    assert_eq!(
        search(json!("zelda")).await.unwrap_err(),
        "search_library takes an object"
    );
    assert!(
        s.asked(0)
            .context
            .contains("(none yet: the LootDen app hasn't run on any PC)")
    );

    let act = |p: &Person, a: Value| post_as(t, "/api/helper/action", p, json!({ "action": a }));
    let shelf = act(
        &s.sam,
        json!({ "type": "shelf", "name": "Puzzles", "emoji": "🧩", "gameIds": [portal, portal, "nope"] }),
    )
    .await;
    assert_eq!(shelf.code(), 200, "{}", shelf.text);
    assert_eq!(
        shelf.json(),
        json!({ "text": "Made the shelf \"Puzzles\" with 1 game.", "link": "/library" })
    );
    let smart = act(
        &s.sam,
        json!({ "type": "shelf", "name": "Co-op", "rules": { "together": true } }),
    )
    .await;
    assert_eq!(
        smart.json()["text"],
        "Made the smart shelf \"Co-op\". It fills itself as games match."
    );
    let r = act(&s.sam, json!({ "type": "install", "gameId": portal, "pc": "DEN-PC" })).await;
    assert_eq!(r.code(), 400);
    assert_eq!(r.json()["error"], "LootDen doesn't know a PC called DEN-PC");
    assert_eq!(
        act(&s.sam, json!({ "type": "launch" })).await.json()["error"],
        "Bandit can't do that yet"
    );
    assert_eq!(
        act(&s.sam, json!({ "type": "shelf", "name": "x" })).await.json()["error"],
        "The shelf needs games or rules"
    );
    // Switched off for kids by default, so a kid can't press his buttons either.
    assert_eq!(act(&s.kid, json!({ "type": "wake", "pc": "x" })).await.code(), 403);
}

/// The fake Messages API: the first request pauses after a search, the second finishes with a citation.
async fn fake_messages_api(bodies: Arc<Mutex<Vec<Value>>>) -> String {
    fn sse(events: Vec<Value>) -> String {
        events
            .iter()
            .map(|e| format!("event: {}\ndata: {}\n\n", e["type"].as_str().unwrap(), e))
            .collect()
    }
    fn usage(searches: i64) -> Value {
        json!({ "input_tokens": 500, "output_tokens": 50, "cache_read_input_tokens": 100, "cache_creation_input_tokens": 0, "server_tool_use": { "web_search_requests": searches, "web_fetch_requests": 0 } })
    }
    let app = Router::new().route(
        "/v1/messages",
        post(move |body: Bytes| {
            let bodies = bodies.clone();
            async move {
                let body: Value = serde_json::from_slice(&body).unwrap();
                let model = body["model"].clone();
                let n = {
                    let mut b = bodies.lock().unwrap();
                    b.push(body);
                    b.len()
                };
                let message = |content: Vec<Value>, stop: &str, searches: i64| {
                    let mut start_usage = usage(0);
                    start_usage["output_tokens"] = json!(1);
                    let mut all = vec![json!({ "type": "message_start", "message": { "id": "m", "type": "message", "role": "assistant", "model": model, "content": [], "stop_reason": null, "stop_sequence": null, "usage": start_usage } })];
                    all.extend(content);
                    all.push(json!({ "type": "message_delta", "delta": { "stop_reason": stop, "stop_sequence": null }, "usage": usage(searches) }));
                    all.push(json!({ "type": "message_stop" }));
                    sse(all)
                };
                let text = if n == 1 {
                    message(
                        vec![
                            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
                            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Let me check!" } }),
                            json!({ "type": "content_block_stop", "index": 0 }),
                            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {} } }),
                            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "{\"query\":\"road trip ford unlock\"}" } }),
                            json!({ "type": "content_block_stop", "index": 1 }),
                        ],
                        "pause_turn",
                        1,
                    )
                } else {
                    message(
                        vec![
                            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "", "citations": [] } }),
                            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "They unlock at level 5." } }),
                            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "citations_delta", "citation": { "type": "web_search_result_location", "url": "https://example.com/ats", "title": "ATS [wiki]", "cited_text": "x", "encrypted_index": "e" } } }),
                            json!({ "type": "content_block_stop", "index": 0 }),
                        ],
                        "end_turn",
                        1,
                    )
                };
                ([("content-type", "text/event-stream")], text)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

#[tokio::test]
async fn talks_to_the_messages_api_sends_the_web_tools_resumes_a_paused_search_adds_sources_and_counts_searches() {
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let url = fake_messages_api(bodies.clone()).await;
    let ai = AnthropicAi::new(Some(url));
    let prompt = HelperPrompt {
        api_key: KEY.into(),
        model: "claude-sonnet-5-5".into(),
        effort: "low".into(),
        max_tokens: 6000,
        system: "s".into(),
        context: "c".into(),
        messages: vec![HelperChatMessage {
            role: "user".into(),
            content: "How do the trucks unlock?".into(),
        }],
        web: Some(HelperWeb {
            tools: WebTools::Dynamic,
            max_searches: 3,
            allowed_domains: None,
            show_sources: true,
        }),
        user_ref: "lootden-1".into(),
        library: None,
    };
    let pieces: Vec<HelperPiece> = ai.answer(prompt).map(|p| p.expect("no error")).collect().await;

    let text: String = pieces
        .iter()
        .filter_map(|p| match p {
            HelperPiece::Text(t) => Some(t.as_str()),
            HelperPiece::Usage { .. } => None,
        })
        .collect();
    assert_eq!(
        text,
        "Let me check!\n\nThey unlock at level 5.\n\nSources: [ATS wiki](https://example.com/ats)"
    );
    let Some(HelperPiece::Usage { model, usage }) = pieces.last() else {
        panic!("usage comes last");
    };
    assert_eq!(model, "claude-sonnet-5-5");
    assert_eq!(
        *usage,
        HelperTokens {
            input: 1000,
            output: 100,
            cache_read: 200,
            cache_write: 0,
            searches: 2
        }
    );
    let bodies = bodies.lock().unwrap();
    let tools: Vec<(String, i64)> = bodies[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| (t["type"].as_str().unwrap().to_string(), t["max_uses"].as_i64().unwrap()))
        .collect();
    assert_eq!(
        tools,
        vec![("web_search_20260209".into(), 3), ("web_fetch_20260209".into(), 3)]
    );
    assert_eq!(bodies[0]["tools"][1]["max_content_tokens"], 20_000);
    // The request as the TS SDK sends it: effort, fallbacks, top-level caching, the split system prompt.
    assert_eq!(bodies[0]["output_config"], json!({ "effort": "low" }));
    assert_eq!(bodies[0]["fallbacks"], "default");
    assert_eq!(bodies[0]["cache_control"], json!({ "type": "ephemeral" }));
    assert_eq!(
        bodies[0]["system"],
        json!([{ "type": "text", "text": "s" }, { "type": "text", "text": "c" }])
    );
    assert_eq!(bodies[0]["metadata"], json!({ "user_id": "lootden-1" }));
    assert_eq!(bodies[0]["stream"], true);
    // The paused turn goes back as the assistant's message, with no extra user message.
    assert_eq!(bodies.len(), 2);
    let roles: Vec<&str> = bodies[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, vec!["user", "assistant"]);
    assert_eq!(bodies[1]["messages"][1]["content"][1]["type"], "server_tool_use");
    assert_eq!(
        bodies[1]["messages"][1]["content"][1]["input"],
        json!({ "query": "road trip ford unlock" })
    );
}

/// An AI whose key is turned down before any words.
struct RefusingAi;

impl HelperAi for RefusingAi {
    fn answer(&self, _: HelperPrompt) -> AiStream {
        let err = lootden_server::bandit::AiError::new(lootden_server::bandit::AiErrorKind::KeyRefused, "401");
        Box::pin(futures_util::stream::iter(vec![Err(err)]))
    }
}

#[tokio::test]
async fn a_provider_failure_is_a_json_error_and_doesnt_use_up_a_question() {
    let s = setup().await;
    let t = &s.t;
    t.put("/api/helper/settings", &s.admin.h(), json!({ "apiKey": KEY }))
        .await;
    t.state.bandit.set_ai(Arc::new(RefusingAi));
    let r = t.post("/api/helper/chat", &s.sam.h(), ask("hi", Value::Null)).await;
    assert_eq!(r.code(), 502);
    assert_eq!(
        r.json()["error"],
        "The AI key was turned down. An admin can check it in Settings, Bandit (AI helper)."
    );
    assert_eq!(t.get("/api/me/helper", &s.sam.h()).await.json()["remaining"], 50);
}

/// The fake Messages API for the library tool: the first answer asks for two searches (one
/// with bad input), the second answers.
async fn fake_tool_api(bodies: Arc<Mutex<Vec<Value>>>) -> String {
    fn sse(events: Vec<Value>) -> String {
        events
            .iter()
            .map(|e| format!("event: {}\ndata: {}\n\n", e["type"].as_str().unwrap(), e))
            .collect()
    }
    let usage = json!({ "input_tokens": 300, "output_tokens": 20, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0 });
    let app = Router::new().route(
        "/v1/messages",
        post(move |body: Bytes| {
            let (bodies, usage) = (bodies.clone(), usage.clone());
            async move {
                let body: Value = serde_json::from_slice(&body).unwrap();
                let model = body["model"].clone();
                let n = {
                    let mut b = bodies.lock().unwrap();
                    b.push(body);
                    b.len()
                };
                let message = |content: Vec<Value>, stop: &str| {
                    let mut start = usage.clone();
                    start["output_tokens"] = json!(1);
                    let mut all = vec![json!({ "type": "message_start", "message": { "id": "m", "type": "message", "role": "assistant", "model": model, "content": [], "stop_reason": null, "stop_sequence": null, "usage": start } })];
                    all.extend(content);
                    all.push(json!({ "type": "message_delta", "delta": { "stop_reason": stop, "stop_sequence": null }, "usage": usage }));
                    all.push(json!({ "type": "message_stop" }));
                    sse(all)
                };
                let tool_use = |index: i64, id: &str, input: &str| {
                    vec![
                        json!({ "type": "content_block_start", "index": index, "content_block": { "type": "tool_use", "id": id, "name": "search_library", "input": {} } }),
                        json!({ "type": "content_block_delta", "index": index, "delta": { "type": "input_json_delta", "partial_json": input } }),
                        json!({ "type": "content_block_stop", "index": index }),
                    ]
                };
                let text = if n == 1 {
                    let mut blocks = tool_use(0, "toolu_1", r#"{"genre":"Racing","together":true}"#);
                    blocks.extend(tool_use(1, "toolu_2", r#"{"limit":"lots"}"#));
                    message(blocks, "tool_use")
                } else {
                    message(
                        vec![
                            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
                            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Try Kart Party!" } }),
                            json!({ "type": "content_block_stop", "index": 0 }),
                        ],
                        "end_turn",
                    )
                };
                ([("content-type", "text/event-stream")], text)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

#[tokio::test]
async fn searches_the_library_with_a_tool_and_returns_every_result_in_one_message() {
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let url = fake_tool_api(bodies.clone()).await;
    let asked = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen = asked.clone();
    let library: lootden_server::bandit::LibrarySearchFn = Arc::new(move |input: Value| {
        seen.lock().unwrap().push(input.clone());
        Box::pin(async move {
            if input["limit"].is_string() {
                Err("limit is a whole number from 1 to 25".to_string())
            } else {
                Ok("1 game matched:\nkart1 | Kart Party | pc | Racing | 2024 | 80 | split screen | DEN".to_string())
            }
        })
    });
    let prompt = HelperPrompt {
        api_key: KEY.into(),
        model: "claude-sonnet-5-5".into(),
        effort: "low".into(),
        max_tokens: 6000,
        system: "s".into(),
        context: "c".into(),
        messages: vec![HelperChatMessage {
            role: "user".into(),
            content: "Something to race together?".into(),
        }],
        web: None,
        user_ref: "lootden-1".into(),
        library: Some(library),
    };
    let pieces: Vec<HelperPiece> = AnthropicAi::new(Some(url))
        .answer(prompt)
        .map(|p| p.expect("no error"))
        .collect()
        .await;
    let text: String = pieces
        .iter()
        .filter_map(|p| match p {
            HelperPiece::Text(t) => Some(t.as_str()),
            HelperPiece::Usage { .. } => None,
        })
        .collect();
    assert_eq!(text, "Try Kart Party!");
    let bodies = bodies.lock().unwrap();
    let names: Vec<&str> = bodies[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["search_library"]);
    assert_eq!(asked.lock().unwrap()[0], json!({ "genre": "Racing", "together": true }));
    assert_eq!(bodies.len(), 2);
    let results = &bodies[1]["messages"][2];
    assert_eq!(results["role"], "user");
    let summary: Vec<(String, String, bool)> = results["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["type"].as_str().unwrap().to_string(),
                c["tool_use_id"].as_str().unwrap().to_string(),
                c["is_error"].as_bool().unwrap_or(false),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            ("tool_result".into(), "toolu_1".into(), false),
            ("tool_result".into(), "toolu_2".into(), true)
        ],
        "both results, in one message, the bad input marked as an error"
    );
    assert!(
        results["content"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Kart Party")
    );
}
