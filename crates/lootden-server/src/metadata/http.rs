//! Outgoing HTTP for the metadata sources: port of packages/server/src/metadata/http.ts.
//! Requests go through [`Fetch`], so tests answer them like the TS tests' fake fetch, and
//! through a per-host [`RateLimiter`] with retries on 429 and 5xx.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
/// A response body arriving in pieces, for downloads too big to hold in memory.
pub type BodyStream = Pin<Box<dyn futures_util::Stream<Item = Result<Vec<u8>, String>> + Send>>;

/// A response whose body is still arriving: see [`Fetch::open`].
pub struct Streaming {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: BodyStream,
}

impl Streaming {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Req {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
    /// Follow redirects (the default); off to see a redirect's Location (torrent links).
    pub follow_redirects: bool,
}

impl Req {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: "GET",
            url: url.into(),
            headers: Vec::new(),
            body: None,
            timeout: Duration::from_secs(20),
            follow_redirects: true,
        }
    }

    pub fn post(url: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        Self {
            method: "POST",
            body: Some(body.into()),
            ..Self::get(url)
        }
    }

    pub fn header(mut self, k: &str, v: impl Into<String>) -> Self {
        self.headers.push((k.to_string(), v.into()));
        self
    }

    pub fn no_redirects(mut self) -> Self {
        self.follow_redirects = false;
        self
    }

    pub fn timeout(mut self, t: Duration) -> Self {
        self.timeout = t;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Something that answers HTTP requests: the network, or a test's fake.
pub trait Fetch: Send + Sync {
    fn fetch(&self, req: Req) -> BoxFuture<'_, Result<Resp, String>>;
    /// Whether to space requests out (the real network); fakes answer at once.
    fn rate_limited(&self) -> bool {
        true
    }
    /// Like [`Fetch::fetch`], with the body as a stream (big downloads). Fakes need not
    /// override it: the default answers from `fetch` in one piece.
    fn open(&self, req: Req) -> BoxFuture<'_, Result<Streaming, String>> {
        Box::pin(async move {
            let r = self.fetch(req).await?;
            Ok(Streaming {
                status: r.status,
                headers: r.headers,
                body: Box::pin(futures_util::stream::iter([Ok(r.body)])),
            })
        })
    }
}

/// The network, through reqwest.
pub struct Network {
    client: reqwest::Client,
    /// The same, without following redirects.
    manual: reqwest::Client,
}

impl Default for Network {
    fn default() -> Self {
        let make = |policy| {
            reqwest::Client::builder()
                .user_agent(concat!("LootDen/", env!("CARGO_PKG_VERSION")))
                .redirect(policy)
                .build()
                .unwrap_or_default()
        };
        Self {
            client: make(reqwest::redirect::Policy::default()),
            manual: make(reqwest::redirect::Policy::none()),
        }
    }
}

impl Fetch for Network {
    fn fetch(&self, req: Req) -> BoxFuture<'_, Result<Resp, String>> {
        Box::pin(async move {
            let method = reqwest::Method::from_bytes(req.method.as_bytes()).map_err(|e| e.to_string())?;
            let client = if req.follow_redirects {
                &self.client
            } else {
                &self.manual
            };
            let mut r = client.request(method, &req.url).timeout(req.timeout);
            for (k, v) in &req.headers {
                r = r.header(k, v);
            }
            if let Some(b) = req.body {
                r = r.body(b);
            }
            let res = r.send().await.map_err(|e| e.to_string())?;
            let status = res.status().as_u16();
            let headers = res
                .headers()
                .iter()
                .filter_map(|(k, v)| Some((k.to_string(), v.to_str().ok()?.to_string())))
                .collect();
            let body = res.bytes().await.map_err(|e| e.to_string())?.to_vec();
            Ok(Resp { status, headers, body })
        })
    }

    fn open(&self, req: Req) -> BoxFuture<'_, Result<Streaming, String>> {
        use futures_util::StreamExt;
        Box::pin(async move {
            // No overall timeout: a big file takes as long as it takes; connecting still has one.
            let mut r = self.client.get(&req.url);
            for (k, v) in &req.headers {
                r = r.header(k, v);
            }
            let res = r.send().await.map_err(|e| e.to_string())?;
            let status = res.status().as_u16();
            let headers = res
                .headers()
                .iter()
                .filter_map(|(k, v)| Some((k.to_string(), v.to_str().ok()?.to_string())))
                .collect();
            let body = res
                .bytes_stream()
                .map(|c| c.map(|b| b.to_vec()).map_err(|e| e.to_string()));
            Ok(Streaming {
                status,
                headers,
                body: Box::pin(body),
            })
        })
    }
}

pub type SharedFetch = Arc<dyn Fetch>;

/// Spaces requests to one host and backs off when the host says "too many requests".
pub struct RateLimiter {
    min_interval: Duration,
    next: tokio::sync::Mutex<tokio::time::Instant>,
}

impl RateLimiter {
    pub fn new(min_interval_ms: u64) -> Self {
        Self {
            min_interval: Duration::from_millis(min_interval_ms),
            next: tokio::sync::Mutex::new(tokio::time::Instant::now()),
        }
    }

    /// Waits for this request's slot.
    async fn slot(&self) {
        let mut next = self.next.lock().await;
        let now = tokio::time::Instant::now();
        if *next > now {
            tokio::time::sleep_until(*next).await;
        }
        *next = tokio::time::Instant::now() + self.min_interval;
    }

    /// Pushes the next slot out, e.g. after a 429.
    async fn pause(&self, d: Duration) {
        let mut next = self.next.lock().await;
        let later = tokio::time::Instant::now() + d;
        if later > *next {
            *next = later;
        }
    }
}

/// An HTTP error with its status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpError {
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

fn host_of(url: &str) -> &str {
    url.split_once("://")
        .map(|(_, r)| r.split(['/', '?']).next().unwrap_or(""))
        .unwrap_or(url)
}

/// A request with up to three retries on 429/5xx through the limiter; answers the response.
pub async fn limited(fetch: &dyn Fetch, limiter: &RateLimiter, req: Req) -> Result<Resp, HttpError> {
    for attempt in 0.. {
        if fetch.rate_limited() {
            limiter.slot().await;
        }
        let res = fetch.fetch(req.clone()).await.map_err(|e| HttpError {
            status: 0,
            message: format!("{} didn't answer: {e}", host_of(&req.url)),
        })?;
        if (res.status == 429 || res.status >= 500) && attempt < 3 {
            let retry = res
                .header("retry-after")
                .and_then(|r| r.parse::<u64>().ok())
                .unwrap_or(1 << attempt);
            if fetch.rate_limited() {
                limiter.pause(Duration::from_secs(retry)).await;
            }
            continue;
        }
        if !res.ok() {
            let text: String = String::from_utf8_lossy(&res.body).chars().take(200).collect();
            return Err(HttpError {
                status: res.status,
                message: format!("{} answered {}: {text}", host_of(&req.url), res.status),
            });
        }
        return Ok(res);
    }
    unreachable!()
}

/// [`limited`], then the body as JSON.
pub async fn limited_json<T: DeserializeOwned>(
    fetch: &dyn Fetch,
    limiter: &RateLimiter,
    req: Req,
) -> Result<T, HttpError> {
    let url = req.url.clone();
    let res = limited(fetch, limiter, req).await?;
    serde_json::from_slice(&res.body).map_err(|e| HttpError {
        status: res.status,
        message: format!("{} sent something that isn't the expected JSON: {e}", host_of(&url)),
    })
}

/// `URLSearchParams` text for these pairs.
pub fn query(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", form_encode(k), form_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// application/x-www-form-urlencoded, as `URLSearchParams` writes it.
pub fn form_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_like_url_search_params() {
        assert_eq!(query(&[("term", "Portal 2"), ("cc", "us")]), "term=Portal+2&cc=us");
        assert_eq!(form_encode("a&b=c/d"), "a%26b%3Dc%2Fd");
        assert_eq!(host_of("https://api.igdb.com/v4/games"), "api.igdb.com");
    }
}
