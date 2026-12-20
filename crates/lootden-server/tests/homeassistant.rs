//! Home Assistant over MQTT, ported from the TS server's test/integrations.test.ts. A small fake
//! broker on 127.0.0.1 records what LootDen publishes and subscribes to.

mod harness;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use harness::{Options, TestApp, make_library};
use lootden_server::AppState;
use lootden_server::integrations::homeassistant::{self, House, HousePc, HousePerson, HousePlaying, HouseState};
use lootden_server::integrations::mqtt::{Mqtt, MqttOptions, publish_packet};
use lootden_server::metadata::http::BoxFuture;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

#[derive(Default)]
struct Broker {
    published: Mutex<Vec<(String, String, bool)>>,
    subscribed: Mutex<Vec<String>>,
    connects: Mutex<usize>,
}

/// A broker that answers CONNECT with `rc` (0 accepts); returns its port, what it saw, and a
/// way to send packets to the client.
async fn broker(rc: u8) -> (u16, Arc<Broker>, mpsc::UnboundedSender<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Broker::default());
    let (to_client, mut to_client_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (s, ack) = (seen.clone(), to_client.clone());
    tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let (mut r, mut w) = sock.into_split();
        tokio::spawn(async move {
            while let Some(b) = to_client_rx.recv().await {
                if w.write_all(&b).await.is_err() {
                    break;
                }
            }
        });
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match r.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
            while buf.len() >= 2 {
                let (mut len, mut mul, mut i) = (0usize, 1usize, 1usize);
                while i < buf.len() {
                    len += usize::from(buf[i] & 0x7f) * mul;
                    mul *= 128;
                    if buf[i] & 0x80 == 0 {
                        break;
                    }
                    i += 1;
                }
                let start = i + 1;
                if buf.len() < start + len {
                    break;
                }
                let kind = buf[0];
                let body = buf[start..start + len].to_vec();
                buf.drain(..start + len);
                if kind == 0x10 {
                    *s.connects.lock().unwrap() += 1;
                    let _ = ack.send(vec![0x20, 2, 0, rc]);
                } else if kind & 0xf0 == 0x30 {
                    let tl = usize::from(u16::from_be_bytes([body[0], body[1]]));
                    s.published.lock().unwrap().push((
                        String::from_utf8_lossy(&body[2..2 + tl]).into_owned(),
                        String::from_utf8_lossy(&body[2 + tl..]).into_owned(),
                        kind & 1 == 1,
                    ));
                } else if kind == 0x82 {
                    let mut at = 2;
                    while at < body.len() {
                        let tl = usize::from(u16::from_be_bytes([body[at], body[at + 1]]));
                        s.subscribed
                            .lock()
                            .unwrap()
                            .push(String::from_utf8_lossy(&body[at + 2..at + 2 + tl]).into_owned());
                        at += 3 + tl;
                    }
                }
            }
        }
    });
    (port, seen, to_client)
}

struct FakeHouse {
    state: HouseState,
    calls: Arc<Mutex<Vec<String>>>,
}

impl House for FakeHouse {
    fn state<'a>(&'a self, _: &'a AppState) -> BoxFuture<'a, HouseState> {
        let s = self.state.clone();
        Box::pin(async move { s })
    }
    fn pause(&self, _: &AppState, id: i64, on: bool) {
        self.calls.lock().unwrap().push(format!("pause {id} {on}"));
    }
    fn bonus(&self, _: &AppState, id: i64, m: i64) {
        self.calls.lock().unwrap().push(format!("bonus {id} {m}"));
    }
    fn wake(&self, _: &AppState, pc: &str) {
        self.calls.lock().unwrap().push(format!("wake {pc}"));
    }
    fn stop(&self, _: &AppState, pc: &str) {
        self.calls.lock().unwrap().push(format!("stop {pc}"));
    }
    fn power(&self, _: &AppState, pc: &str, w: f64) {
        self.calls.lock().unwrap().push(format!("power {pc} {w}"));
    }
}

async fn app_with(state: HouseState) -> (TestApp, Arc<Mutex<Vec<String>>>, tempfile::TempDir) {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(
        root.path(),
        Options {
            configure: Some(Box::new(|c| c.public_url = "http://lootden.lan".into())),
            ..Default::default()
        },
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    app.state.home_assistant.set_house(Arc::new(FakeHouse {
        state,
        calls: calls.clone(),
    }));
    (app, calls, root)
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(150)).await;
}

fn find<'a>(got: &'a [(String, String, bool)], topic: &str) -> Option<&'a (String, String, bool)> {
    got.iter().find(|g| g.0 == topic)
}

#[tokio::test]
async fn publishes_discovery_and_whos_playing_to_a_broker() {
    let (port, seen, _) = broker(0).await;
    let kid = HousePerson {
        id: 5,
        name: "Kiddo".into(),
        kid: true,
        paused: false,
        playing: Some(HousePlaying {
            title: "Stardew Valley".into(),
            device: "DEN-PC".into(),
            started_at: "2026-11-01T10:00:00Z".into(),
            remaining_minutes: Some(30),
            picture: None,
        }),
    };
    let (app, _, _root) = app_with(HouseState {
        people: vec![kid],
        games: 12,
        pcs_online: 1,
        downloads: 0,
        pcs: vec![],
    })
    .await;
    let bad = homeassistant::save(&app.state, &json!({ "enabled": true, "url": "http://nope" })).await;
    assert!(bad.is_err());
    let view = homeassistant::save(
        &app.state,
        &json!({ "enabled": true, "url": format!("mqtt://127.0.0.1:{port}"), "username": "ha", "password": "secret" }),
    )
    .await
    .unwrap();
    assert_eq!(view["password"], "********");
    assert_eq!(view["connected"], true);
    settle().await;
    assert_eq!(*seen.connects.lock().unwrap(), 1);
    let got = seen.published.lock().unwrap().clone();
    assert!(got.iter().any(|g| g.0 == "lootden/status" && g.1 == "online" && g.2));
    let disc = find(&got, "homeassistant/sensor/lootden/player_5/config").expect("discovery config for the person");
    let disc: Value = serde_json::from_str(&disc.1).unwrap();
    assert_eq!(disc["state_topic"], "lootden/people/5/state");
    assert_eq!(disc["device"]["configuration_url"], "http://lootden.lan");
    assert_eq!(find(&got, "lootden/people/5/state").unwrap().1, "Stardew Valley");
    assert_eq!(find(&got, "lootden/games").unwrap().1, "12");
    let attrs: Value = serde_json::from_str(&find(&got, "lootden/people/5/attributes").unwrap().1).unwrap();
    assert_eq!(attrs["minutes_left_today"], 30);
    homeassistant::stop(&app.state).await;
    settle().await;
    assert_eq!(seen.published.lock().unwrap().last().unwrap().1, "offline");
}

#[tokio::test]
async fn takes_home_assistants_buttons_and_switches_and_a_smart_plugs_watts() {
    let (port, seen, to_client) = broker(0).await;
    let person = |id, name: &str, kid| HousePerson {
        id,
        name: name.into(),
        kid,
        paused: false,
        playing: None,
    };
    let state = HouseState {
        people: vec![person(7, "Kit", true), person(1, "Mom", false)],
        games: 1,
        pcs_online: 1,
        downloads: 0,
        pcs: vec![HousePc {
            name: "Den PC".into(),
            online: true,
            watts: Some(250.0),
            kwh_today: Some(1.25),
        }],
    };
    let (app, calls, _root) = app_with(state).await;
    homeassistant::save(
        &app.state,
        &json!({ "enabled": true, "url": format!("mqtt://127.0.0.1:{port}"), "power": { "Den PC": { "topic": "zigbee2mqtt/den-plug", "field": "power" } } }),
    )
    .await
    .unwrap();
    settle().await;
    let mut subscribed = seen.subscribed.lock().unwrap().clone();
    subscribed.sort();
    assert_eq!(subscribed, ["lootden/cmd/#", "zigbee2mqtt/den-plug"]);
    let got = seen.published.lock().unwrap().clone();
    assert!(
        find(&got, "homeassistant/switch/lootden/games_allowed_7/config").is_some(),
        "a switch for the kid"
    );
    assert!(
        find(&got, "homeassistant/switch/lootden/games_allowed_1/config").is_none(),
        "none for grown-ups"
    );
    assert!(find(&got, "homeassistant/button/lootden/wake_Den_PC/config").is_some());
    let energy: Value = serde_json::from_str(
        &find(&got, "homeassistant/sensor/lootden/energy_Den_PC/config")
            .unwrap()
            .1,
    )
    .unwrap();
    assert_eq!(energy["device_class"], "energy");
    assert_eq!(find(&got, "lootden/pcs/Den_PC/power").unwrap().1, "250");
    assert_eq!(find(&got, "lootden/pcs/Den_PC/energy").unwrap().1, "1.25");

    let send = |topic: &str, payload: &str| to_client.send(publish_packet(topic, payload, false)).unwrap();
    send("lootden/cmd/kid/7/games", "OFF");
    send("lootden/cmd/kid/7/bonus", "PRESS");
    send("lootden/cmd/kid/1/games", "OFF");
    send("lootden/cmd/pc/Den_PC/wake", "PRESS");
    send("lootden/cmd/pc/Den_PC/stop", "PRESS");
    send(
        "zigbee2mqtt/den-plug",
        &json!({ "power": 182.5, "state": "ON" }).to_string(),
    );
    settle().await;
    assert_eq!(
        *calls.lock().unwrap(),
        [
            "pause 7 true",
            "bonus 7 30",
            "wake Den PC",
            "stop Den PC",
            "power Den PC 182.5"
        ]
    );
    homeassistant::stop(&app.state).await;
}

#[tokio::test]
async fn says_when_the_broker_refuses_the_password() {
    let (port, _, _) = broker(4).await;
    let err = Mqtt::connect(&MqttOptions {
        url: format!("mqtt://127.0.0.1:{port}"),
        client_id: "x".into(),
        ..Default::default()
    })
    .await
    .err()
    .unwrap();
    assert!(err.contains("wrong user name or password"), "{err}");
}
