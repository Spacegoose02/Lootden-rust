//! Background jobs the desktop app shows while they run (TS `activity.ts`).

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Serialize;

use super::rate::RateMeter;

/// What a background job is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ActivityKind {
    Update,
    Dlc,
    Upload,
    Verify,
    Repair,
    Uninstall,
}

/// A long job the desktop app runs in the background, such as applying an update.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityItem {
    pub id: String,
    pub kind: ActivityKind,
    pub title: String,
    pub game_id: Option<String>,
    pub game_title: Option<String>,
    pub message: String,
    pub received: Option<f64>,
    pub total: Option<f64>,
    /// "bytes" or "files".
    pub unit: &'static str,
    pub rate: Option<f64>,
    pub eta_seconds: Option<u64>,
    pub cancellable: bool,
    pub started_at: String,
}

/// A change to a job's status. `Some(None)` clears a count.
#[derive(Debug, Clone, Default)]
pub struct ActivityPatch {
    pub message: Option<String>,
    pub received: Option<Option<f64>>,
    pub total: Option<Option<f64>>,
    pub cancellable: Option<bool>,
    pub unit: Option<&'static str>,
}

type Meter = Arc<dyn Fn() -> RateMeter + Send + Sync>;

/// The background jobs running on this PC, kept by the app rather than a page, so a job
/// started on one page keeps going (and stays visible) after you move to another.
pub struct ActivityBoard {
    items: BTreeMap<String, ActivityItem>,
    order: Vec<String>,
    meters: BTreeMap<String, RateMeter>,
    new_meter: Meter,
    on_change: Option<Box<dyn Fn(Vec<ActivityItem>) + Send + Sync>>,
}

impl Default for ActivityBoard {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ActivityBoard {
    pub fn new(on_change: Option<Box<dyn Fn(Vec<ActivityItem>) + Send + Sync>>) -> Self {
        Self {
            items: BTreeMap::new(),
            order: Vec::new(),
            meters: BTreeMap::new(),
            new_meter: Arc::new(RateMeter::default),
            on_change,
        }
    }

    pub fn list(&self) -> Vec<ActivityItem> {
        self.order.iter().filter_map(|id| self.items.get(id).cloned()).collect()
    }

    pub fn get(&self, id: &str) -> Option<ActivityItem> {
        self.items.get(id).cloned()
    }

    pub fn start(&mut self, id: &str, kind: ActivityKind, title: &str, game: Option<(&str, &str)>) {
        self.meters.insert(id.into(), (self.new_meter)());
        if !self.items.contains_key(id) {
            self.order.push(id.into());
        }
        self.items.insert(
            id.into(),
            ActivityItem {
                id: id.into(),
                kind,
                title: title.into(),
                game_id: game.map(|g| g.0.into()),
                game_title: game.map(|g| g.1.into()),
                message: "Starting…".into(),
                received: None,
                total: None,
                unit: "bytes",
                rate: None,
                eta_seconds: None,
                cancellable: true,
                started_at: super::now_iso(),
            },
        );
        self.changed();
    }

    /// Changes a job's status. A new received count feeds its speed and time left; a step with
    /// nothing to count clears them, and a new total starts the speed afresh.
    pub fn update(&mut self, id: &str, patch: ActivityPatch) {
        let Some(cur) = self.items.get(id).cloned() else { return };
        let mut next = cur.clone();
        if let Some(m) = patch.message {
            next.message = m;
        }
        if let Some(c) = patch.cancellable {
            next.cancellable = c;
        }
        if let Some(u) = patch.unit {
            next.unit = u;
        }
        let counted = patch.received.is_some() || patch.total.is_some();
        if let Some(r) = patch.received {
            next.received = r;
        }
        if let Some(t) = patch.total {
            next.total = t;
        }
        if counted {
            if next.received.is_none() || next.total.is_none() || next.total != cur.total || next.unit != cur.unit {
                self.meters.insert(id.into(), (self.new_meter)());
            }
            let meter = self.meters.entry(id.into()).or_insert_with(|| (self.new_meter)());
            next.rate = next.received.and_then(|r| meter.sample(r));
            next.eta_seconds = match (next.received, next.total) {
                (Some(r), Some(t)) => meter.eta(r, t),
                _ => None,
            };
        }
        self.items.insert(id.into(), next);
        self.changed();
    }

    pub fn end(&mut self, id: &str) {
        self.meters.remove(id);
        if self.items.remove(id).is_some() {
            self.order.retain(|x| x != id);
            self.changed();
        }
    }

    fn changed(&self) {
        if let Some(f) = &self.on_change {
            f(self.list());
        }
    }
}
