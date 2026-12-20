//! The PC's download queue (TS `queue.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tokio::sync::oneshot;

use super::throttle::{Window, in_window};
use super::{Abort, Error, Result, Signal};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum QueueState {
    Queued,
    Waiting,
    Running,
    Paused,
}

impl QueueState {
    pub fn as_str(self) -> &'static str {
        match self {
            QueueState::Queued => "queued",
            QueueState::Waiting => "waiting",
            QueueState::Running => "running",
            QueueState::Paused => "paused",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QueueItem {
    pub id: String,
    pub title: String,
    pub state: QueueState,
    /// Set when the item is held back: "Waits for 01:00" or "Paused".
    pub note: Option<String>,
}

/// Where a job moves in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Up,
    Down,
    Top,
}

type BoxFuture<T> = Pin<Box<dyn Future<Output = Result<T>> + Send>>;
type Run<T> = Arc<dyn Fn(Signal) -> BoxFuture<T> + Send + Sync>;

pub struct QueueOptions {
    /// Downloads at once (1 is like Steam: one after another).
    pub max_concurrent: Box<dyn Fn() -> usize + Send + Sync>,
    /// Only download in this daily window, e.g. overnight; None is any time.
    pub window: Box<dyn Fn() -> Option<Window> + Send + Sync>,
    /// The local time as minutes after midnight.
    pub clock: Box<dyn Fn() -> u32 + Send + Sync>,
    /// Called whenever the list or a state changes.
    pub on_change: Option<Box<dyn Fn(Vec<QueueItem>) + Send + Sync>>,
}

impl QueueOptions {
    /// One at a time, any time, on the local clock.
    pub fn new(max_concurrent: impl Fn() -> usize + Send + Sync + 'static) -> Self {
        Self {
            max_concurrent: Box::new(max_concurrent),
            window: Box::new(|| None),
            clock: Box::new(local_minute_of_day),
            on_change: None,
        }
    }
}

/// The local time of day in minutes (UTC when the system won't say its offset).
pub fn local_minute_of_day() -> u32 {
    let now = time::OffsetDateTime::now_utc();
    let local = time::UtcOffset::current_local_offset()
        .map(|o| now.to_offset(o))
        .unwrap_or(now);
    u32::from(local.hour()) * 60 + u32::from(local.minute())
}

struct Job<T> {
    key: u64,
    id: String,
    title: String,
    run: Run<T>,
    state: QueueState,
    /// Paused by hand: stays put until resumed.
    held: bool,
    signal: Option<Signal>,
    done: Option<oneshot::Sender<Result<T>>>,
}

struct Inner<T> {
    jobs: Vec<Job<T>>,
    next_key: u64,
    timer: Option<tokio::task::JoinHandle<()>>,
}

/// The PC's download queue: downloads run in order, so many at a time, only inside the
/// download window if there is one, and can be moved up, paused and resumed. A job that's
/// stopped (window closed, paused) is aborted with [`Abort::Hold`] and started again later;
/// downloads resume from their .part files, so nothing already fetched is lost.
pub struct DownloadQueue<T: Send + 'static> {
    opts: Arc<QueueOptions>,
    inner: Arc<Mutex<Inner<T>>>,
}

impl<T: Send + 'static> Clone for DownloadQueue<T> {
    fn clone(&self) -> Self {
        Self {
            opts: self.opts.clone(),
            inner: self.inner.clone(),
        }
    }
}

impl<T: Send + 'static> DownloadQueue<T> {
    pub fn new(opts: QueueOptions) -> Self {
        Self {
            opts: Arc::new(opts),
            inner: Arc::new(Mutex::new(Inner {
                jobs: Vec::new(),
                next_key: 0,
                timer: None,
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner<T>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn list(&self) -> Vec<QueueItem> {
        let inner = self.lock();
        self.items(&inner)
    }

    fn items(&self, inner: &Inner<T>) -> Vec<QueueItem> {
        let minute = (self.opts.clock)();
        let w = (self.opts.window)();
        let open = in_window(w.as_ref(), minute);
        inner
            .jobs
            .iter()
            .map(|j| QueueItem {
                id: j.id.clone(),
                title: j.title.clone(),
                state: j.state,
                note: if j.held {
                    Some("Paused".into())
                } else if j.state == QueueState::Waiting && !open {
                    w.as_ref().map(|w| format!("Waits for {}", w.from))
                } else {
                    None
                },
            })
            .collect()
    }

    pub fn has(&self, id: &str) -> bool {
        self.lock().jobs.iter().any(|j| j.id == id)
    }

    /// Adds a download. Fails at once when it's already queued; otherwise the answer is a
    /// future that resolves when the job finally finishes (or is cancelled).
    pub fn add<F, Fut>(&self, id: &str, title: &str, run: F) -> Result<impl Future<Output = Result<T>> + use<F, Fut, T>>
    where
        F: Fn(Signal) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<T>> + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        {
            let mut inner = self.lock();
            if inner.jobs.iter().any(|j| j.id == id) {
                return Err(Error::failed("Already in the download queue"));
            }
            let key = inner.next_key;
            inner.next_key += 1;
            inner.jobs.push(Job {
                key,
                id: id.into(),
                title: title.into(),
                run: Arc::new(move |s| Box::pin(run(s))),
                state: QueueState::Queued,
                held: false,
                signal: None,
                done: Some(tx),
            });
            self.pump_locked(&mut inner);
        }
        Ok(async move { rx.await.unwrap_or(Err(Error::Aborted(Abort::Cancelled))) })
    }

    /// Moves a download up or down one place, or to the top.
    pub fn move_to(&self, id: &str, to: Move) -> Result<()> {
        let mut inner = self.lock();
        let i = inner
            .jobs
            .iter()
            .position(|j| j.id == id)
            .ok_or_else(|| Error::failed("Not in the download queue"))?;
        let job = inner.jobs.remove(i);
        let at = match to {
            Move::Top => 0,
            Move::Up => i.saturating_sub(1),
            Move::Down => (i + 1).min(inner.jobs.len()),
        };
        inner.jobs.insert(at, job);
        self.pump_locked(&mut inner);
        Ok(())
    }

    pub fn pause(&self, id: &str) -> Result<()> {
        let mut inner = self.lock();
        let j = inner
            .jobs
            .iter_mut()
            .find(|j| j.id == id)
            .ok_or_else(|| Error::failed("Not in the download queue"))?;
        j.held = true;
        if j.state == QueueState::Running {
            stop(j);
        } else {
            j.state = QueueState::Paused;
        }
        self.pump_locked(&mut inner);
        Ok(())
    }

    pub fn resume(&self, id: &str) -> Result<()> {
        let mut inner = self.lock();
        let j = inner
            .jobs
            .iter_mut()
            .find(|j| j.id == id)
            .ok_or_else(|| Error::failed("Not in the download queue"))?;
        j.held = false;
        if j.state == QueueState::Paused {
            j.state = QueueState::Queued;
        }
        self.pump_locked(&mut inner);
        Ok(())
    }

    /// Cancels a download for good (its .part files stay for a later install).
    pub fn cancel(&self, id: &str) {
        let mut inner = self.lock();
        let Some(i) = inner.jobs.iter().position(|j| j.id == id) else {
            return;
        };
        let mut j = inner.jobs.remove(i);
        if let Some(s) = j.signal.take() {
            s.abort(Abort::Cancelled);
        }
        if let Some(tx) = j.done.take() {
            let _ = tx.send(Err(Error::Aborted(Abort::Cancelled)));
        }
        self.pump_locked(&mut inner);
    }

    /// Starts, stops and re-checks what should run now.
    pub fn pump(&self) {
        let mut inner = self.lock();
        self.pump_locked(&mut inner);
    }

    fn pump_locked(&self, inner: &mut Inner<T>) {
        let open = in_window((self.opts.window)().as_ref(), (self.opts.clock)());
        let mut slots = (self.opts.max_concurrent)().max(1);
        let mut starts = Vec::new();
        for j in inner.jobs.iter_mut() {
            if j.held {
                if j.state == QueueState::Running {
                    stop(j);
                }
                j.state = QueueState::Paused;
                continue;
            }
            let should_run = open && slots > 0;
            if should_run {
                slots -= 1;
            }
            if should_run && j.state != QueueState::Running {
                let signal = Signal::new();
                j.signal = Some(signal.clone());
                j.state = QueueState::Running;
                starts.push((j.key, j.run.clone(), signal));
            } else if !should_run && j.state == QueueState::Running {
                stop(j);
            } else if !should_run {
                j.state = if open { QueueState::Queued } else { QueueState::Waiting };
            }
        }
        for (key, run, signal) in starts {
            let me = self.clone();
            tokio::spawn(async move {
                let result = run(signal.clone()).await;
                me.settle(key, signal, result);
            });
        }
        // Check the window again each minute while anything is waiting.
        let waiting = inner.jobs.iter().any(|j| j.state != QueueState::Running && !j.held);
        if waiting && inner.timer.is_none() {
            let me = Arc::downgrade(&self.inner);
            let opts = self.opts.clone();
            inner.timer = Some(tokio::spawn(async move {
                let mut every = tokio::time::interval(Duration::from_secs(60));
                every.tick().await;
                loop {
                    every.tick().await;
                    let Some(inner) = me.upgrade() else { return };
                    DownloadQueue {
                        opts: opts.clone(),
                        inner,
                    }
                    .pump();
                }
            }));
        } else if !waiting && let Some(t) = inner.timer.take() {
            t.abort();
        }
        if let Some(f) = &self.opts.on_change {
            f(self.items(inner));
        }
    }

    fn settle(&self, key: u64, signal: Signal, result: Result<T>) {
        let mut inner = self.lock();
        let Some(i) = inner.jobs.iter().position(|j| j.key == key) else {
            return;
        };
        // Stopped by the queue: it stays in the list and starts again later.
        if result.is_err() && signal.reason() == Some(Abort::Hold) {
            if inner.jobs[i].signal.as_ref().is_some_and(|s| s.same(&signal)) {
                inner.jobs[i].signal = None;
            }
            self.pump_locked(&mut inner);
            return;
        }
        if inner.jobs[i].signal.as_ref().is_some_and(|s| !s.same(&signal)) {
            return;
        }
        let mut j = inner.jobs.remove(i);
        if let Some(tx) = j.done.take() {
            let _ = tx.send(result);
        }
        self.pump_locked(&mut inner);
    }

    /// Stops the minute timer.
    pub fn close(&self) {
        if let Some(t) = self.lock().timer.take() {
            t.abort();
        }
    }
}

fn stop<T>(j: &mut Job<T>) {
    j.state = if j.held {
        QueueState::Paused
    } else {
        QueueState::Waiting
    };
    if let Some(s) = j.signal.take() {
        s.abort(Abort::Hold);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::sync::Notify;

    /// A job that runs until released (or stopped), counting its starts.
    #[derive(Clone, Default)]
    struct TestJob {
        starts: Arc<AtomicU32>,
        release: Arc<Notify>,
        signal: Arc<Mutex<Option<Signal>>>,
    }

    impl TestJob {
        fn run(
            &self,
        ) -> impl Fn(Signal) -> Pin<Box<dyn Future<Output = Result<&'static str>> + Send>> + Send + Sync + 'static
        {
            let me = self.clone();
            move |signal: Signal| {
                let me = me.clone();
                Box::pin(async move {
                    me.starts.fetch_add(1, Ordering::SeqCst);
                    *me.signal.lock().unwrap() = Some(signal.clone());
                    tokio::select! {
                        _ = me.release.notified() => Ok("done"),
                        r = signal.aborted() => Err(Error::Aborted(r)),
                    }
                })
            }
        }
        fn starts(&self) -> u32 {
            self.starts.load(Ordering::SeqCst)
        }
        fn reason(&self) -> Option<Abort> {
            self.signal.lock().unwrap().as_ref().and_then(Signal::reason)
        }
    }

    async fn tick() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    fn states<T: Send>(q: &DownloadQueue<T>) -> Vec<String> {
        q.list()
            .iter()
            .map(|i| format!("{}:{}", i.id, i.state.as_str()))
            .collect()
    }

    #[tokio::test]
    async fn runs_one_at_a_time_in_order_moves_pauses_and_resumes() {
        let q = DownloadQueue::new(QueueOptions::new(|| 1));
        let (a, b, c) = (TestJob::default(), TestJob::default(), TestJob::default());
        let pa = q.add("a", "A", a.run()).unwrap();
        let pb = q.add("b", "B", b.run()).unwrap();
        let pc = q.add("c", "C", c.run()).unwrap();
        assert_eq!(states(&q), ["a:running", "b:queued", "c:queued"]);
        assert_eq!(
            q.add("a", "A", a.run()).err().unwrap().to_string(),
            "Already in the download queue"
        );
        tick().await;

        // C to the top: it takes A's place and A waits (resuming later).
        q.move_to("c", Move::Top).unwrap();
        tick().await;
        assert_eq!(states(&q), ["c:running", "a:queued", "b:queued"]);
        assert_eq!(a.reason(), Some(Abort::Hold));

        q.pause("c").unwrap();
        tick().await;
        assert_eq!(states(&q), ["c:paused", "a:running", "b:queued"]);
        assert_eq!(a.starts(), 2, "A started again");
        assert_eq!(q.list()[0].note.as_deref(), Some("Paused"));

        a.release.notify_one();
        assert_eq!(pa.await.unwrap(), "done");
        tick().await;
        assert_eq!(states(&q), ["c:paused", "b:running"]);
        q.resume("c").unwrap();
        tick().await;
        assert_eq!(states(&q), ["c:running", "b:queued"]);
        q.cancel("b");
        assert_eq!(pb.await.err().unwrap().to_string(), "Cancelled");
        c.release.notify_one();
        assert_eq!(pc.await.unwrap(), "done");
        assert!(q.list().is_empty());
        q.close();
    }

    #[tokio::test]
    async fn waits_for_the_download_window_and_stops_when_it_closes() {
        let hour = Arc::new(AtomicU32::new(12));
        let h = hour.clone();
        let q = DownloadQueue::new(QueueOptions {
            max_concurrent: Box::new(|| 2),
            window: Box::new(|| {
                Some(Window {
                    from: "01:00".into(),
                    to: "06:00".into(),
                })
            }),
            clock: Box::new(move || h.load(Ordering::SeqCst) * 60),
            on_change: None,
        });
        let (a, b) = (TestJob::default(), TestJob::default());
        let pa = q.add("a", "A", a.run()).unwrap();
        let _pb = q.add("b", "B", b.run()).unwrap();
        let notes: Vec<_> = q
            .list()
            .iter()
            .map(|i| format!("{}:{}", i.state.as_str(), i.note.clone().unwrap_or_default()))
            .collect();
        assert_eq!(notes, ["waiting:Waits for 01:00", "waiting:Waits for 01:00"]);
        tick().await;
        assert_eq!(a.starts(), 0);
        hour.store(2, Ordering::SeqCst);
        q.pump();
        assert_eq!(states(&q), ["a:running", "b:running"], "two at once");
        tick().await;
        hour.store(7, Ordering::SeqCst);
        q.pump();
        tick().await;
        assert_eq!(states(&q), ["a:waiting", "b:waiting"]);
        hour.store(3, Ordering::SeqCst);
        q.pump();
        tick().await;
        a.release.notify_one();
        assert_eq!(pa.await.unwrap(), "done");
        q.cancel("b");
        q.close();
    }
}
