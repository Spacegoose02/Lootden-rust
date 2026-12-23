//! LootDen's MCP endpoint, ported from the TS server's test/mcp.test.ts (TS #240).

mod family_support;

use family_support::{Person, T, make_app};
use lootden_shared::Role;
use serde_json::{Value, json};

async fn rpc(t: &T, who: &Person, n: i64, method: &str, params: Value) -> Value {
    let res = t
        .post(
            "/api/mcp",
            &who.h(),
            json!({ "jsonrpc": "2.0", "id": n, "method": method, "params": params }),
        )
        .await;
    assert_eq!(res.code(), 200, "{}", res.text);
    res.json()
}

async fn call(t: &T, who: &Person, n: i64, name: &str, args: Value) -> Value {
    rpc(t, who, n, "tools/call", json!({ "name": name, "arguments": args })).await
}

fn text(v: &Value) -> String {
    v["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[tokio::test]
async fn lets_an_ai_app_search_the_library_see_the_pcs_and_send_a_game_to_a_pc_as_the_tokens_person() {
    let t = make_app(None).await;
    let mom = t.person("mom", Role::Admin, false).await;
    let kid = t.person("ava", Role::User, true).await;

    assert_eq!(
        t.post("/api/mcp", &[], json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
            .await
            .code(),
        401,
        "signed in like the rest of the API"
    );

    let init = rpc(
        &t,
        &mom,
        1,
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }),
    )
    .await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "lootden");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert_eq!(
        rpc(&t, &mom, 2, "initialize", json!({ "protocolVersion": "1999-01-01" })).await["result"]["protocolVersion"],
        "2025-11-25",
        "an unknown version gets the newest"
    );

    let note = t
        .post(
            "/api/mcp",
            &mom.h(),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        )
        .await;
    assert_eq!(note.code(), 202);

    let tools = rpc(&t, &mom, 3, "tools/list", json!({})).await["result"]["tools"].clone();
    let names: Vec<&str> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "search_library",
            "game_details",
            "household_status",
            "send_to_pc",
            "wake_pc"
        ]
    );
    assert_eq!(tools[3]["annotations"]["readOnlyHint"], false);

    let portal = t.game_id("portal").await;
    let found = call(&t, &mom, 4, "search_library", json!({ "query": "Portal 2" })).await;
    assert_eq!(found["result"]["isError"], false);
    assert!(
        text(&found).contains(&format!("{portal} | Portal 2")),
        "{}",
        text(&found)
    );

    let details: Value = serde_json::from_str(&text(
        &call(&t, &mom, 5, "game_details", json!({ "gameId": portal })).await,
    ))
    .unwrap();
    assert_eq!(details["title"], "Portal 2");
    let missing = call(&t, &mom, 6, "game_details", json!({ "gameId": "nope" })).await;
    assert_eq!(
        missing["result"]["isError"], true,
        "tool problems are results the model can read"
    );

    // A PC checks in; then the AI can see it and send it a game.
    t.post("/api/me/presence", &mom.h(), json!({ "device": "DEN", "playing": [] }))
        .await;
    let status: Value = serde_json::from_str(&text(&call(&t, &mom, 7, "household_status", json!({})).await)).unwrap();
    assert_eq!(
        status["pcs"],
        json!([{ "name": "DEN", "online": true, "lastUser": status["pcs"][0]["lastUser"], "lastSeenAt": status["pcs"][0]["lastSeenAt"], "playing": [] }])
    );
    let sent = call(&t, &mom, 8, "send_to_pc", json!({ "gameId": portal, "pc": "DEN" })).await;
    assert_eq!(sent["result"]["isError"], false, "{}", text(&sent));
    assert!(text(&sent).contains("on its way to DEN"), "{}", text(&sent));

    // A kid's token only finds kid-safe games, and can't send games to a PC they don't use.
    assert!(text(&call(&t, &kid, 9, "search_library", json!({})).await).contains("No games"));
    assert_eq!(
        call(&t, &kid, 10, "send_to_pc", json!({ "gameId": portal, "pc": "DEN" })).await["result"]["isError"],
        true
    );

    assert_eq!(
        call(&t, &mom, 11, "format_disk", json!({})).await["error"]["code"],
        -32602
    );
    assert_eq!(
        rpc(&t, &mom, 12, "resources/list", json!({})).await["error"]["code"],
        -32601
    );
    assert_eq!(t.get("/api/mcp", &mom.h()).await.code(), 405);
    let cross = t
        .post(
            "/api/mcp",
            &[mom.h()[0], ("origin", "https://evil.example")],
            json!({ "jsonrpc": "2.0", "id": 13, "method": "ping" }),
        )
        .await;
    assert_eq!(cross.code(), 403);
}
