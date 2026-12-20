//! Tells open web pages that something changed, so they fetch again at once instead of on a
//! timer: `GET /api/events`, server-sent events naming the topic. Port of packages/server/src/
//! live.ts and routes/live.ts. Bursts go out as one event per topic a moment later; library
//! changes wait longer, since metadata arrives game by game and each event makes open pages
//! fetch the game list. Events carry no data: pages fetch again with their own permissions.

use std::collections::HashSet;
use std::convert::Infallible;
use std::sync::Mutex;
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::{Stream, StreamExt};
use tokio::sync::broadcast;

use crate::AppState;
use crate::auth::Principal;

/// Streams are closed after this long; the browser reconnects, which checks the sign-in again.
const MAX_STREAM: Duration = Duration::from_secs(60 * 60);

/// What changed: library, alerts, downloads, playing or screenshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LiveEvent {
    pub topic: &'static str,
    /// Only admins hear it (alerts, downloads).
    pub admin_only: bool,
}

fn delay(topic: &str) -> Duration {
    Duration::from_millis(match topic {
        "library" => 2000,
        "screenshots" => 500,
        _ => 250,
    })
}

pub struct Live {
    tx: broadcast::Sender<LiveEvent>,
    pending: Mutex<HashSet<&'static str>>,
}

impl Default for Live {
    fn default() -> Self {
        Self {
            tx: broadcast::channel(64).0,
            pending: Mutex::new(HashSet::new()),
        }
    }
}

impl Live {
    /// Says `topic` changed, once per burst. Needs a tokio runtime (it waits a moment first).
    pub fn publish(self: &std::sync::Arc<Self>, topic: &'static str, admin_only: bool) {
        if !self.pending.lock().expect("live lock").insert(topic) {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(delay(topic)).await;
            me.pending.lock().expect("live lock").remove(topic);
            let _ = me.tx.send(LiveEvent { topic, admin_only });
        });
    }

    pub fn subscribe(&self) -> broadcast::Receiver<LiveEvent> {
        self.tx.subscribe()
    }
}

impl AppState {
    /// Tells open pages that `topic` changed (see [`Live::publish`]).
    pub fn tell_pages(&self, topic: &'static str, admin_only: bool) {
        self.live.publish(topic, admin_only);
    }
}

fn events(rx: broadcast::Receiver<LiveEvent>, admin: bool) -> impl Stream<Item = Result<Event, Infallible>> {
    // The browser waits 5 seconds before reconnecting.
    let first = futures_util::stream::once(async { Ok(Event::default().retry(Duration::from_secs(5)).comment("")) });
    let changes = futures_util::stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(e) => return Some((e, rx)),
                // A lagging receiver skipped some; the next event makes the page fetch again anyway.
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
    .filter_map(move |e| async move {
        (!e.admin_only || admin).then(|| Ok(Event::default().event(e.topic).data("{}")))
    });
    first.chain(changes).take_until(tokio::time::sleep(MAX_STREAM))
}

async fn stream(State(state): State<AppState>, p: Principal) -> Response {
    let sse = Sse::new(events(state.live.subscribe(), p.is_admin()))
        // Comments keep proxies and tunnels from timing the stream out.
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(25)).text("ping"));
    let mut res = sse.into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    // nginx and similar proxies would otherwise hold events back in a buffer.
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    res
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/events", get(stream))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn sends_a_burst_as_one_event() {
        let live = Arc::new(Live::default());
        let mut rx = live.subscribe();
        for _ in 0..20 {
            live.publish("alerts", true);
        }
        let e = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            e,
            LiveEvent {
                topic: "alerts",
                admin_only: true
            }
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(400), rx.recv())
                .await
                .is_err(),
            "only one"
        );
    }
}
