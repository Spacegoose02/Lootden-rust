//! Notifications on this device (components/PushToggle.tsx and the push half of pwa.ts): the
//! browser's service worker subscribes to push, and the server sends the bell's alerts to it.
//! Web only: the desktop renderer has no service worker, so there it says it can't.
//!
//! The web-sys crate is built without the ServiceWorkerRegistration and PushManager features,
//! so the browser calls go through `js_sys::Reflect`.

use dioxus::prelude::*;
use lootden_client::Client;
#[cfg(feature = "web")]
use serde_json::json;

#[cfg(feature = "web")]
mod web {
    use js_sys::{Function, Object, Promise, Reflect, Uint8Array};
    use wasm_bindgen::JsValue;
    use wasm_bindgen_futures::JsFuture;

    fn get(o: &JsValue, k: &str) -> JsValue {
        Reflect::get(o, &k.into()).unwrap_or(JsValue::UNDEFINED)
    }

    fn has(o: &JsValue, k: &str) -> bool {
        Reflect::has(o, &k.into()).unwrap_or(false)
    }

    fn err(e: JsValue) -> String {
        get(&e, "message")
            .as_string()
            .or_else(|| e.as_string())
            .unwrap_or_else(|| "This browser can't get notifications".into())
    }

    /// `o.name(args...)`, awaited when it answers a promise.
    async fn call(o: &JsValue, name: &str, args: &[JsValue]) -> Result<JsValue, String> {
        let f = Function::from(get(o, name));
        let arr = js_sys::Array::new();
        for a in args {
            arr.push(a);
        }
        let v = f.apply(o, &arr).map_err(err)?;
        // Promise.resolve passes a plain answer through and waits for a promise.
        JsFuture::from(Promise::resolve(&v)).await.map_err(err)
    }

    pub fn window() -> JsValue {
        web_sys::window().map(JsValue::from).unwrap_or(JsValue::UNDEFINED)
    }

    pub fn secure() -> bool {
        get(&window(), "isSecureContext").as_bool().unwrap_or(false)
    }

    /// Push needs a service worker, the Push API, and (on iPhone and iPad) LootDen added to the
    /// Home Screen.
    pub fn push_works() -> bool {
        let w = window();
        secure() && has(&get(&w, "navigator"), "serviceWorker") && has(&w, "PushManager") && has(&w, "Notification")
    }

    fn container() -> JsValue {
        get(&get(&window(), "navigator"), "serviceWorker")
    }

    async fn registration() -> Result<JsValue, String> {
        let sw = container();
        let existing = call(&sw, "getRegistration", &["/".into()]).await?;
        if !existing.is_undefined() && !existing.is_null() {
            return Ok(existing);
        }
        call(&sw, "register", &["/sw.js".into()]).await
    }

    /// This device's push subscription, if it has one.
    pub async fn subscription() -> Result<Option<JsValue>, String> {
        if !push_works() {
            return Ok(None);
        }
        let reg = registration().await?;
        let sub = call(&get(&reg, "pushManager"), "getSubscription", &[]).await?;
        Ok((!sub.is_null() && !sub.is_undefined()).then_some(sub))
    }

    /// Asks for permission and subscribes; answers the subscription's JSON for the server.
    pub async fn subscribe(public_key: &str) -> Result<serde_json::Value, String> {
        if !push_works() {
            return Err(
                "This browser can't get notifications. On an iPhone or iPad, add LootDen to the Home Screen first."
                    .into(),
            );
        }
        let n = get(&window(), "Notification");
        if call(&n, "requestPermission", &[]).await?.as_string().as_deref() != Some("granted") {
            return Err("Notifications are blocked for this site; allow them in the browser's site settings".into());
        }
        let reg = registration().await?;
        let _ = JsFuture::from(Promise::from(get(&container(), "ready"))).await;
        let pm = get(&reg, "pushManager");
        let mut sub = call(&pm, "getSubscription", &[]).await?;
        if sub.is_null() || sub.is_undefined() {
            let opts = Object::new();
            let _ = Reflect::set(&opts, &"userVisibleOnly".into(), &true.into());
            let key = Uint8Array::from(crate::passkeys::decode(public_key).as_slice());
            let _ = Reflect::set(&opts, &"applicationServerKey".into(), &key);
            sub = call(&pm, "subscribe", &[opts.into()]).await?;
        }
        let j = call(&sub, "toJSON", &[]).await?;
        let text = js_sys::JSON::stringify(&j)
            .map_err(err)?
            .as_string()
            .unwrap_or_default();
        serde_json::from_str(&text).map_err(|e| e.to_string())
    }

    pub fn endpoint(sub: &JsValue) -> String {
        get(sub, "endpoint").as_string().unwrap_or_default()
    }

    pub async fn unsubscribe(sub: &JsValue) -> Result<(), String> {
        call(sub, "unsubscribe", &[]).await.map(|_| ())
    }
}

/// Profile: notifications on this phone or PC, through the installed app or the browser.
#[component]
pub fn PushToggle(admin: bool) -> Element {
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    // Whether this device is subscribed (None until known), and how many devices are.
    let state = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            async move {
                #[cfg(feature = "web")]
                let on = Some(web::subscription().await.ok().flatten().is_some());
                #[cfg(not(feature = "web"))]
                let on = Some(false);
                let devices = client
                    .get_json("/api/push")
                    .await
                    .ok()
                    .and_then(|v| v["devices"].as_i64())
                    .unwrap_or(0);
                (on, devices)
            }
        }
    });
    let mut note = use_signal(|| None::<(String, bool)>);
    let mut busy = use_signal(|| false);
    #[cfg(feature = "web")]
    let works = web::push_works();
    #[cfg(not(feature = "web"))]
    let works = false;
    #[cfg(feature = "web")]
    let secure = web::secure();
    #[cfg(not(feature = "web"))]
    let secure = true;
    // Runs one of the three actions (test, off, on), then reads the state again.
    let act = use_callback({
        let client = client.clone();
        move |what: &'static str| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                note.set(None);
                let res: Result<&'static str, String> = async {
                    match what {
                        "test" => {
                            client
                                .send_json("POST", "/api/push/test", None)
                                .await
                                .map_err(|e| e.message())?;
                            Ok("Sent a test notification.")
                        }
                        #[cfg(feature = "web")]
                        "off" => {
                            if let Some(sub) = web::subscription().await? {
                                let body = json!({ "endpoint": web::endpoint(&sub) });
                                let _ = client.send_json("POST", "/api/push/unsubscribe", Some(&body)).await;
                                web::unsubscribe(&sub).await?;
                            }
                            Ok("Notifications are off on this device.")
                        }
                        #[cfg(feature = "web")]
                        "on" => {
                            let info = client.get_json("/api/push").await.map_err(|e| e.message())?;
                            let sub = web::subscribe(info["publicKey"].as_str().unwrap_or_default()).await?;
                            let body = json!({ "subscription": sub });
                            client
                                .send_json("POST", "/api/push/subscribe", Some(&body))
                                .await
                                .map_err(|e| e.message())?;
                            Ok("Notifications are on for this device.")
                        }
                        _ => Err("This browser can't get notifications".into()),
                    }
                }
                .await;
                reload += 1;
                note.set(Some(match res {
                    Ok(t) => (t.to_string(), false),
                    Err(e) => (e, true),
                }));
                busy.set(false);
            });
        }
    });
    let (on, devices) = state.read().unwrap_or((None, 0));
    let b = *busy.read();
    let who = if admin {
        "The alerts the bell shows (new games, finished downloads, requests and asks for more time)"
    } else {
        "When a game request or an ask for more time is answered"
    };
    rsx! {
        section { class: "panel",
            h2 { "Notifications" }
            p { class: "muted small",
                "{who}, on this device even when LootDen isn't open. On a phone, install LootDen first: Add to Home Screen, or Install app in the browser's menu."
            }
            if !works {
                p { class: "muted small",
                    "This browser can't get notifications"
                    if !secure { " (LootDen needs https)" }
                    "."
                }
            } else {
                div { class: "inline wrap",
                    if on == Some(true) {
                        button { class: "secondary", disabled: b, onclick: move |_| act.call("test"), "Send a test" }
                        button { class: "ghost", disabled: b, onclick: move |_| act.call("off"), "Turn off here" }
                    } else {
                        button { class: "primary", disabled: b || on.is_none(), onclick: move |_| act.call("on"), "Turn on notifications here" }
                    }
                    span { class: "muted small",
                        "{devices} "
                        if devices == 1 { "device" } else { "devices" }
                        " on"
                    }
                }
            }
            if let Some((text, bad)) = note.read().clone() {
                p { class: if bad { "error small" } else { "muted small" }, "{text}" }
            }
        }
    }
}
