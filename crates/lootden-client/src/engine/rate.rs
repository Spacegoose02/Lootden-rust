//! Speed, time left and status lines for long jobs (TS `rate.ts`).

use std::sync::Arc;
use std::time::Instant;

/// Speed and time left for a long job (zipping, uploading, deleting): fed the running total,
/// it smooths the rate over the last few seconds so the estimate doesn't jump about.
#[derive(Clone)]
pub struct RateMeter {
    clock: Arc<dyn Fn() -> f64 + Send + Sync>,
    smoothing: f64,
    last: Option<(f64, f64)>,
    current: Option<f64>,
}

impl std::fmt::Debug for RateMeter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RateMeter").field("rate", &self.current).finish()
    }
}

impl Default for RateMeter {
    fn default() -> Self {
        let start = Instant::now();
        Self::with_clock(move || start.elapsed().as_secs_f64() * 1000.0)
    }
}

impl RateMeter {
    /// `clock` gives milliseconds.
    pub fn with_clock(clock: impl Fn() -> f64 + Send + Sync + 'static) -> Self {
        Self {
            clock: Arc::new(clock),
            smoothing: 0.3,
            last: None,
            current: None,
        }
    }

    /// Units per second so far; None until there are two readings at least half a second apart.
    pub fn sample(&mut self, done: f64) -> Option<f64> {
        let t = (self.clock)();
        let Some((lt, ld)) = self.last.filter(|(_, ld)| done >= *ld) else {
            self.last = Some((t, done));
            self.current = None;
            return None;
        };
        let seconds = (t - lt) / 1000.0;
        if seconds < 0.5 {
            return self.current;
        }
        let r = (done - ld) / seconds;
        self.current = Some(match self.current {
            None => r,
            Some(c) => c + self.smoothing * (r - c),
        });
        self.last = Some((t, done));
        self.current
    }

    pub fn rate(&self) -> Option<f64> {
        self.current
    }

    /// Seconds left at the current rate, or None when there's no rate yet.
    pub fn eta(&self, done: f64, total: f64) -> Option<u64> {
        let c = self.current.filter(|c| *c > 0.0)?;
        if total == 0.0 {
            return None;
        }
        Some(((total - done) / c).round().max(0.0) as u64)
    }
}

/// "1 h 4 min", "3 min", "40 s".
pub fn format_eta(seconds: u64) -> String {
    if seconds >= 3600 {
        return format!("{} h {} min", seconds / 3600, js_round((seconds % 3600) as f64 / 60.0));
    }
    if seconds >= 90 {
        return format!("{} min", js_round(seconds as f64 / 60.0));
    }
    format!("{} s", seconds.max(1))
}

/// `Math.round`: halves go up.
fn js_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

/// "123.8 GB", "640 MB", "12 KB".
pub fn format_size(bytes: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut n = bytes;
    let mut i = 0;
    while n >= 1024.0 && i < UNITS.len() - 1 {
        n /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n:.0} {}", UNITS[i])
    } else {
        format!("{n:.1} {}", UNITS[i])
    }
}

/// "20,000".
fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What a status line reports.
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub done: f64,
    pub total: f64,
    /// Counting files instead of bytes.
    pub files_unit: bool,
    pub files: Option<u64>,
    pub total_files: Option<u64>,
    pub rate: Option<f64>,
    pub eta_seconds: Option<u64>,
}

/// One status line for a long job: "Zipping the installed game: 45% (55.7 GB of 123.8 GB,
/// 1,234 of 20,000 files) · 210.0 MB/s · about 6 min left".
pub fn progress_line(label: &str, p: &Progress) -> String {
    if p.total == 0.0 {
        return label.to_string();
    }
    let pct = 100f64.min((p.done / p.total * 100.0).floor());
    let amounts = if p.files_unit {
        format!("{} of {} files", count(p.done as u64), count(p.total as u64))
    } else {
        let files = match p.total_files.filter(|n| *n > 0) {
            Some(t) => format!(", {} of {} files", count(p.files.unwrap_or(0)), count(t)),
            None => String::new(),
        };
        format!("{} of {}{files}", format_size(p.done), format_size(p.total))
    };
    let mut parts = vec![format!("{label}: {pct}% ({amounts})")];
    if let Some(r) = p.rate.filter(|r| *r > 0.0) {
        parts.push(if p.files_unit {
            format!("{} files/s", js_round(r))
        } else {
            format!("{}/s", format_size(r))
        });
    }
    if let Some(eta) = p.eta_seconds
        && p.done < p.total
    {
        parts.push(format!("about {} left", format_eta(eta)));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn measures_speed_and_time_left() {
        let t = Arc::new(Mutex::new(0.0));
        let tc = t.clone();
        let mut m = RateMeter::with_clock(move || *tc.lock().unwrap());
        assert_eq!(m.sample(0.0), None);
        *t.lock().unwrap() = 200.0;
        assert_eq!(m.sample(50.0), None, "too soon after the first reading");
        *t.lock().unwrap() = 2000.0;
        assert_eq!(m.sample(400.0), Some(200.0));
        assert_eq!(m.eta(400.0, 1000.0), Some(3));
        assert_eq!(format_eta(3), "3 s");
        assert_eq!(format_eta(600), "10 min");
        assert_eq!(format_eta(3900), "1 h 5 min");
    }

    #[test]
    fn writes_one_status_line_with_percent_amounts_speed_and_time_left() {
        let gb = 1024f64.powi(3);
        assert_eq!(
            progress_line(
                "Zipping the installed game",
                &Progress {
                    done: 55.7 * gb,
                    total: 123.8 * gb,
                    files: Some(1234),
                    total_files: Some(20000),
                    rate: Some(200.0 * 1024f64.powi(2)),
                    eta_seconds: Some(360),
                    ..Default::default()
                }
            ),
            "Zipping the installed game: 44% (55.7 GB of 123.8 GB, 1,234 of 20,000 files) · 200.0 MB/s · about 6 min left"
        );
        assert_eq!(
            progress_line(
                "Checking files",
                &Progress {
                    done: 10.0,
                    total: 40.0,
                    files_unit: true,
                    ..Default::default()
                }
            ),
            "Checking files: 25% (10 of 40 files)"
        );
        assert_eq!(progress_line("Counting", &Progress::default()), "Counting");
    }
}
