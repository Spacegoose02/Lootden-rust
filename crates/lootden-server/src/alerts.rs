//! Alerts for admins: port of packages/server/src/alerts/notifier.ts. Each alert is kept in
//! the `notifications` table (the bell in the web UI, the last 200), pushed through an Apprise
//! API server when its kind is switched on under Settings, and handed to listeners (Web Push,
//! the family chat) that register with [`Notifier::listen`].

use std::sync::{Arc, RwLock};
use std::time::Duration;

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::AppState;
use crate::metadata::http::Req;
use crate::scanner::now;

/// Extra details some alerts carry, so a chat bot can put buttons on them.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AlertMeta {
    /// A game request waiting for an answer: id, by, title, note.
    pub request: Option<Value>,
    /// A kid's ask for more time today: id, by, minutes, note.
    pub time: Option<Value>,
}

/// One alert as it was sent, for listeners.
#[derive(Debug, Clone)]
pub struct Sent {
    pub kind: String,
    pub title: String,
    pub body: Option<String>,
    pub link: Option<String>,
    /// Its kind is switched on in Settings (or it is a test or a failure).
    pub wanted: bool,
    pub meta: AlertMeta,
}

/// An alert as `GET /api/alerts` lists it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Alert {
    pub id: i64,
    pub kind: String,
    pub title: String,
    pub body: Option<String>,
    pub link: Option<String>,
    pub created_at: String,
    pub read: bool,
}

type Listener = Arc<dyn Fn(&AppState, &Sent) + Send + Sync>;

/// Who hears about alerts besides the bell and Apprise.
#[derive(Default)]
pub struct Notifier {
    listeners: RwLock<Vec<Listener>>,
}

impl Notifier {
    /// Called for every alert (in the order they were added); a listener never stops the alert.
    pub fn listen(&self, f: impl Fn(&AppState, &Sent) + Send + Sync + 'static) {
        self.listeners
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::new(f));
    }

    fn listeners(&self) -> Vec<Listener> {
        self.listeners.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Records an alert and keeps the last 200; returns the "notify" settings section.
pub fn record(
    c: &Connection,
    kind: &str,
    title: &str,
    body: Option<&str>,
    link: Option<&str>,
) -> rusqlite::Result<Value> {
    c.execute(
        "INSERT INTO notifications (kind, title, body, link, created_at) VALUES (?, ?, ?, ?, ?)",
        params![kind, title, body, link, now()],
    )?;
    c.execute(
        "DELETE FROM notifications WHERE id NOT IN (SELECT id FROM notifications ORDER BY id DESC LIMIT 200)",
        [],
    )?;
    Ok(crate::downloads::settings::load(c)?.notify)
}

/// The latest alerts and how many are unread.
pub fn list(c: &Connection, limit: i64) -> rusqlite::Result<(Vec<Alert>, i64)> {
    let mut stmt = c.prepare(
        "SELECT id, kind, title, body, link, created_at, read_at FROM notifications ORDER BY id DESC LIMIT ?",
    )?;
    let alerts = stmt
        .query_map([limit], |r| {
            Ok(Alert {
                id: r.get(0)?,
                kind: r.get(1)?,
                title: r.get(2)?,
                body: r.get(3)?,
                link: r.get(4)?,
                created_at: r.get(5)?,
                read: r.get::<_, Option<String>>(6)?.is_some(),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let unread = c.query_row("SELECT COUNT(*) FROM notifications WHERE read_at IS NULL", [], |r| {
        r.get(0)
    })?;
    Ok((alerts, unread))
}

pub fn mark_read(c: &Connection) -> rusqlite::Result<()> {
    c.execute("UPDATE notifications SET read_at = ? WHERE read_at IS NULL", [now()])?;
    Ok(())
}

impl AppState {
    /// Records an alert and sends it on when that kind is switched on. Never fails.
    pub async fn notify(&self, kind: &str, title: &str, body: Option<&str>, link: Option<&str>, meta: AlertMeta) {
        let (k, t, b, l) = (
            kind.to_string(),
            title.to_string(),
            body.map(String::from),
            link.map(String::from),
        );
        let notify = match self
            .with_db(move |c, _| Ok(record(c, &k, &t, b.as_deref(), l.as_deref())?))
            .await
        {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!("Could not record an alert: {e:?}");
                return;
            }
        };
        let wanted = kind == "test" || kind == "failed" || notify[kind].as_bool() == Some(true);
        let sent = Sent {
            kind: kind.into(),
            title: title.into(),
            body: body.map(String::from),
            link: link.map(String::from),
            wanted,
            meta,
        };
        for f in self.alerts.listeners() {
            // A listener never stops the alert.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self, &sent)));
        }
        let apprise = notify["appriseUrl"].as_str().unwrap_or_default();
        if apprise.is_empty() || !wanted {
            return;
        }
        if let Err(e) = self.apprise(&notify, title, body, link).await {
            tracing::warn!(err = %e, "Apprise notification failed");
        }
    }

    /// Posts to Apprise: a stateful key (…/notify/<key>) or the stateless endpoint with target URLs.
    pub async fn apprise(
        &self,
        notify: &Value,
        title: &str,
        body: Option<&str>,
        link: Option<&str>,
    ) -> Result<(), String> {
        let base = notify["appriseUrl"]
            .as_str()
            .unwrap_or_default()
            .trim_end_matches('/')
            .to_string();
        let stateful = base
            .rsplit_once("/notify/")
            .is_some_and(|(_, key)| !key.is_empty() && !key.contains('/'));
        let targets: Vec<&str> = notify["appriseTargets"]
            .as_str()
            .unwrap_or_default()
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .collect();
        if !stateful && targets.is_empty() {
            return Err("Add an Apprise config key to the URL (…/notify/lootden) or at least one target URL".into());
        }
        let public = self.settings.get().public_url;
        let full = link
            .map(|l| format!("{}{l}", public.trim_end_matches('/')))
            .unwrap_or_default();
        let text = [body.unwrap_or_default(), full.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let mut payload = serde_json::Map::new();
        if !stateful {
            payload.insert("urls".into(), json!(targets.join(",")));
        }
        payload.insert("title".into(), json!(format!("LootDen: {title}")));
        payload.insert(
            "body".into(),
            json!(if text.is_empty() { title.to_string() } else { text }),
        );
        payload.insert("type".into(), json!("info"));
        let url = if stateful { base } else { format!("{base}/notify") };
        let req = Req::post(url, Value::Object(payload).to_string())
            .header("Content-Type", "application/json")
            .timeout(Duration::from_secs(15));
        let res = self.metadata.fetch.fetch(req).await?;
        if !res.ok() {
            let t: String = String::from_utf8_lossy(&res.body).chars().take(200).collect();
            return Err(format!("Apprise answered {}: {t}", res.status));
        }
        Ok(())
    }
}

/// The family chat's incoming webhook (Settings, Scanning & alerts), or "" when none is set.
pub fn chat_webhook(c: &Connection) -> rusqlite::Result<String> {
    let notify = crate::downloads::settings::load(c)?.notify;
    Ok(notify["chatWebhook"].as_str().unwrap_or_default().to_string())
}

impl AppState {
    /// Posts a message into the family chat through its incoming webhook (a Dendrop or Discord
    /// webhook). The body is Discord's shape, which Dendrop reads too.
    pub async fn chat(&self, text: &str) -> Result<(), String> {
        let url = self
            .with_db(|c, _| Ok(chat_webhook(c)?))
            .await
            .map_err(|e| format!("{e:?}"))?;
        if url.is_empty() {
            return Err("Add a chat webhook first (Settings, Scanning & alerts)".into());
        }
        let body = json!({ "content": text, "username": "LootDen" }).to_string();
        let req = Req::post(url, body)
            .header("Content-Type", "application/json")
            .timeout(Duration::from_secs(15));
        let res = self.metadata.fetch.fetch(req).await?;
        if !res.ok() {
            return Err(format!("The chat webhook answered {}", res.status));
        }
        Ok(())
    }
}
