//! The PC's download speed limit and download window (TS `throttle.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;
type Sleep = Arc<dyn Fn(f64) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// A shared download speed limit: every download on the PC takes bytes from one bucket, so
/// two games downloading at once share the limit instead of each getting it. The limit is read
/// each time, so changing it in settings applies to downloads already running.
#[derive(Clone)]
pub struct RateLimiter {
    bytes_per_second: Arc<dyn Fn() -> f64 + Send + Sync>,
    clock: Clock,
    sleep: Sleep,
    /// (tokens, last time in ms)
    state: Arc<Mutex<(f64, f64)>>,
}

impl std::fmt::Debug for RateLimiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RateLimiter").field("limit", &self.limit()).finish()
    }
}

impl RateLimiter {
    /// `bytes_per_second`: 0 or less is no limit.
    pub fn new(bytes_per_second: impl Fn() -> f64 + Send + Sync + 'static) -> Self {
        let start = Instant::now();
        Self::with_clock(
            bytes_per_second,
            move || start.elapsed().as_secs_f64() * 1000.0,
            |ms| Box::pin(tokio::time::sleep(Duration::from_secs_f64(ms / 1000.0))),
        )
    }

    /// With a clock (milliseconds) and a sleep (milliseconds) of the caller's, for tests.
    pub fn with_clock(
        bytes_per_second: impl Fn() -> f64 + Send + Sync + 'static,
        clock: impl Fn() -> f64 + Send + Sync + 'static,
        sleep: impl Fn(f64) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync + 'static,
    ) -> Self {
        let last = clock();
        Self {
            bytes_per_second: Arc::new(bytes_per_second),
            clock: Arc::new(clock),
            sleep: Arc::new(sleep),
            state: Arc::new(Mutex::new((0.0, last))),
        }
    }

    /// The limit in bytes a second; 0 is none.
    pub fn limit(&self) -> f64 {
        let n = (self.bytes_per_second)();
        if n.is_finite() && n > 0.0 { n } else { 0.0 }
    }

    /// Waits until `bytes` may go through.
    pub async fn take(&self, bytes: usize) {
        loop {
            let rate = self.limit();
            if rate == 0.0 {
                return;
            }
            let wait = {
                let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let t = (self.clock)();
                // At most a second's worth saved up, so a pause doesn't allow a burst afterwards.
                s.0 = rate.min(s.0 + (t - s.1) / 1000.0 * rate);
                s.1 = t;
                // A chunk larger than a second's worth goes through once the bucket is full.
                let need = (bytes as f64).min(rate);
                if s.0 >= need {
                    s.0 -= need;
                    return;
                }
                10f64.max(((need - s.0) / rate * 1000.0).ceil())
            };
            (self.sleep)(wait).await;
        }
    }
}

/// "HH:MM" to minutes after midnight, or None.
pub fn clock_minutes(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let ok =
        |x: &str, len: std::ops::RangeInclusive<usize>| len.contains(&x.len()) && x.bytes().all(|b| b.is_ascii_digit());
    if !ok(h, 1..=2) || !ok(m, 2..=2) {
        return None;
    }
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// A daily window, e.g. overnight: `from` "23:00", `to` "07:00".
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Window {
    pub from: String,
    pub to: String,
}

/// Whether `minute_of_day` (local time) falls in a daily window; a window that ends before it
/// starts runs past midnight. No window, or a broken one, is any time.
pub fn in_window(window: Option<&Window>, minute_of_day: u32) -> bool {
    let Some(w) = window else { return true };
    let (Some(from), Some(to)) = (clock_minutes(&w.from), clock_minutes(&w.to)) else {
        return true;
    };
    if from == to {
        return true;
    }
    let now = minute_of_day;
    if from < to {
        now >= from && now < to
    } else {
        now >= from || now < to
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn holds_bytes_back_to_the_limit_shared_by_everything_that_takes_from_it() {
        let t = Arc::new(Mutex::new(0.0f64));
        let slept = Arc::new(Mutex::new(Vec::new()));
        let (tc, ts, sl) = (t.clone(), t.clone(), slept.clone());
        let lim = RateLimiter::with_clock(
            || 1000.0,
            move || *tc.lock().unwrap(),
            move |ms| {
                sl.lock().unwrap().push(ms);
                *ts.lock().unwrap() += ms;
                Box::pin(async {})
            },
        );
        for _ in 0..5 {
            lim.take(500).await;
        }
        // 2,500 bytes at 1,000 a second, starting empty: about 2.5 seconds.
        let took = *t.lock().unwrap();
        assert!((2400.0..=2600.0).contains(&took), "took {took}ms");
        let free = RateLimiter::new(|| 0.0);
        free.take(10_000_000).await;
        assert_eq!(free.limit(), 0.0, "0 is no limit");
    }

    #[test]
    fn knows_overnight_windows() {
        let w = |from: &str, to: &str| Window {
            from: from.into(),
            to: to.into(),
        };
        let night = w("23:00", "07:00");
        let at = |h: u32, m: u32| h * 60 + m;
        assert!(in_window(Some(&night), at(23, 30)));
        assert!(in_window(Some(&night), at(3, 0)));
        assert!(!in_window(Some(&night), at(7, 0)));
        assert!(!in_window(Some(&night), at(12, 0)));
        assert!(in_window(Some(&w("09:00", "17:00")), at(12, 0)));
        assert!(in_window(None, at(12, 0)));
        assert!(
            in_window(Some(&w("bad", "07:00")), at(12, 0)),
            "a broken window doesn't block downloads"
        );
        assert_eq!(clock_minutes(" 7:05 "), Some(425));
        assert_eq!(clock_minutes("24:00"), None);
        assert_eq!(clock_minutes("7:5"), None);
    }
}
