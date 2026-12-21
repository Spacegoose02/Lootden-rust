//! Everything a front end (the CLI, the desktop app) needs to download, unpack, install,
//! check and remove games on this PC. Ports `packages/client/src` of the TS app.

pub mod activity;
pub mod config;
pub mod dlc;
pub mod downloader;
pub mod drives;
pub mod exeversion;
pub mod extractor;
pub mod installed;
pub mod installer;
pub mod launchactions;
pub mod launcher;
pub mod mover;
pub mod peer;
pub mod playtime;
pub mod prepare;
pub mod queue;
pub mod rate;
pub mod runners;
pub mod saves;
pub mod stardew;
pub mod stores;
pub mod throttle;
pub mod truckmods;
pub mod updates;
pub mod verify;

use std::fmt;
use std::sync::Arc;
use std::time::SystemTime;

use tokio::sync::watch;

/// Why a job was stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Abort {
    /// The download queue stopped it to run again later (outside the window, paused, or moved
    /// down). Downloads resume from their `.part` files, so nothing fetched is lost.
    Hold,
    /// Cancelled for good.
    Cancelled,
    /// Stopped by the person or the app (play time is up, the app is closing).
    Stopped,
}

impl fmt::Display for Abort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Abort::Hold => "Held back by the download queue",
            Abort::Cancelled => "Cancelled",
            Abort::Stopped => "Stopped",
        })
    }
}

/// An abort signal, like the TS `AbortSignal`: shared by clones; the first reason given wins.
#[derive(Debug, Clone)]
pub struct Signal(Arc<watch::Sender<Option<Abort>>>);

impl Default for Signal {
    fn default() -> Self {
        Self::new()
    }
}

impl Signal {
    pub fn new() -> Self {
        Self(Arc::new(watch::channel(None).0))
    }

    /// Stops whatever watches this signal. Later calls keep the first reason.
    pub fn abort(&self, reason: Abort) {
        self.0.send_if_modified(|r| {
            if r.is_none() {
                *r = Some(reason);
                true
            } else {
                false
            }
        });
    }

    pub fn reason(&self) -> Option<Abort> {
        *self.0.borrow()
    }

    pub fn is_aborted(&self) -> bool {
        self.reason().is_some()
    }

    /// An error when aborted (the TS `throwIfAborted`).
    pub fn check(&self) -> Result<()> {
        match self.reason() {
            Some(r) => Err(Error::Aborted(r)),
            None => Ok(()),
        }
    }

    /// Waits until the signal is aborted, and says why.
    pub async fn aborted(&self) -> Abort {
        let mut rx = self.0.subscribe();
        let got = rx
            .wait_for(Option::is_some)
            .await
            .ok()
            .map(|r| r.unwrap_or(Abort::Stopped));
        match got {
            Some(r) => r,
            // The sender lives as long as self, so this can't happen; never wake.
            None => std::future::pending().await,
        }
    }

    /// Whether two signals are the same one.
    pub fn same(&self, other: &Signal) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Waits on `signal` when there is one, else forever.
pub(crate) async fn aborted(signal: Option<&Signal>) -> Abort {
    match signal {
        Some(s) => s.aborted().await,
        None => std::future::pending().await,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A problem to show the person, in the TS app's words.
    #[error("{0}")]
    Failed(String),
    #[error("{0}")]
    Aborted(Abort),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{}", .0.message())]
    Client(#[from] crate::Error),
}

impl Error {
    pub fn failed(message: impl Into<String>) -> Self {
        Error::Failed(message.into())
    }

    /// The reason, when the job was stopped rather than failing.
    pub fn abort(&self) -> Option<Abort> {
        match self {
            Error::Aborted(a) => Some(*a),
            _ => None,
        }
    }
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        Error::Client(crate::Error::Http(e))
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// This computer's name, as Node's `os.hostname()` gives it: what install and play reports
/// name the PC by.
pub fn hostname() -> String {
    gethostname::gethostname().to_string_lossy().into_owned()
}

/// Now, as JavaScript's `toISOString()` writes it: "2026-12-19T15:49:58.123Z".
pub fn now_iso() -> String {
    iso_time(SystemTime::now())
}

/// A time as JavaScript's `toISOString()` writes it.
pub fn iso_time(t: SystemTime) -> String {
    let ms = match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    };
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// JSON as `JSON.stringify(value, null, 2) + "\n"` writes it (the manifest format).
pub(crate) fn pretty_json(value: &serde_json::Value) -> String {
    let mut s = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".into());
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn iso_times_like_javascript() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_millis(1_797_736_844_155);
        assert_eq!(iso_time(t), "2026-12-20T03:20:44.155Z");
        assert_eq!(iso_time(SystemTime::UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
    }

    #[tokio::test]
    async fn the_first_reason_wins() {
        let s = Signal::new();
        let c = s.clone();
        let waiter = tokio::spawn(async move { c.aborted().await });
        s.abort(Abort::Hold);
        s.abort(Abort::Cancelled);
        assert_eq!(waiter.await.unwrap(), Abort::Hold);
        assert_eq!(s.reason(), Some(Abort::Hold));
        assert!(matches!(s.check(), Err(Error::Aborted(Abort::Hold))));
    }
}
