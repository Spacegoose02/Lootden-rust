//! The fetch every release source uses (port of sources/client.ts): only the hosts it's
//! allowed, a sliding one-minute window and an hourly cap, a timeout, and a polite wait and
//! retry when the server says slow down.

use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::Value;

use crate::metadata::http::{Req, Resp, SharedFetch};

/// Looks a host name up: its addresses.
pub type Resolver = Arc<dyn Fn(String) -> BoxFuture<'static, Vec<String>> + Send + Sync>;

/// The system's DNS.
pub fn system_resolver() -> Resolver {
    Arc::new(|host: String| {
        Box::pin(async move {
            tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map(|a| a.map(|s| s.ip().to_string()).collect())
                .unwrap_or_default()
        })
    })
}

/// True for loopback, private, link-local and other addresses that aren't on the internet.
pub fn is_private_address(ip: &str) -> bool {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V4(v)) => {
            let [a, b, ..] = v.octets();
            a == 10
                || a == 127
                || a == 0
                || (a == 169 && b == 254)
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && b == 168)
                || (a == 100 && (64..=127).contains(&b))
                || a >= 224
        }
        Ok(IpAddr::V6(v)) => {
            if let Some(v4) = v.to_ipv4_mapped() {
                return is_private_address(&v4.to_string());
            }
            let s = v.to_string();
            s == "::1" || s == "::" || s.starts_with("fc") || s.starts_with("fd") || s.starts_with("fe80")
        }
        Err(_) => false,
    }
}

#[derive(Clone)]
pub struct ClientOptions {
    /// Hosts this source may call. Anything else, including redirects elsewhere, is refused.
    pub hosts: Vec<String>,
    pub per_minute: usize,
    pub per_hour: usize,
    /// Lets a source on your own network (e.g. 192.168.x.x) be reached; off for public sources.
    pub allow_private: bool,
}

pub struct SourceClient {
    name: String,
    opts: ClientOptions,
    fetch: SharedFetch,
    resolve: Resolver,
    stamps: Mutex<Vec<i64>>,
    /// One request at a time per source keeps the limits honest.
    queue: tokio::sync::Mutex<()>,
}

fn now_ms() -> i64 {
    crate::family::now_ms()
}

impl SourceClient {
    pub fn new(name: &str, opts: ClientOptions, fetch: SharedFetch, resolve: Resolver) -> Self {
        Self {
            name: name.to_string(),
            opts,
            fetch,
            resolve,
            stamps: Mutex::new(Vec::new()),
            queue: tokio::sync::Mutex::new(()),
        }
    }

    /// Requests made in the last hour (for Settings).
    pub fn used_this_hour(&self) -> usize {
        let cutoff = now_ms() - 3_600_000;
        self.stamps
            .lock()
            .expect("stamps")
            .iter()
            .filter(|t| **t > cutoff)
            .count()
    }

    async fn check_url(&self, raw: &str) -> Result<url::Url, String> {
        let n = &self.name;
        let url = url::Url::parse(raw).map_err(|_| format!("{n}: \"{raw}\" isn't a web address"))?;
        if url.scheme() != "https" && url.scheme() != "http" {
            return Err(format!("{n}: only http and https addresses"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(format!("{n}: put credentials in the API key, not the address"));
        }
        let host = url.host_str().unwrap_or_default().to_lowercase();
        if !self.opts.hosts.iter().any(|h| h.to_lowercase() == host) {
            return Err(format!(
                "{n} isn't allowed to call {host}; add it to the source's extra hosts in Settings"
            ));
        }
        if !self.opts.allow_private {
            let bare = host.trim_start_matches('[').trim_end_matches(']').to_string();
            let ips = if bare.parse::<IpAddr>().is_ok() {
                vec![bare]
            } else {
                (self.resolve)(host.clone()).await
            };
            if ips.is_empty() {
                return Err(format!("{n}: can't find {host}"));
            }
            if ips.iter().any(|ip| is_private_address(ip)) {
                return Err(format!(
                    "{n}: {host} is on a private network; switch on \"On my network\" for this source"
                ));
            }
        }
        Ok(url)
    }

    /// Waits for a free slot in the minute window; refuses once the hourly cap is used.
    async fn slot(&self) -> Result<(), String> {
        loop {
            let wait = {
                let now = now_ms();
                let mut stamps = self.stamps.lock().expect("stamps");
                stamps.retain(|t| *t > now - 3_600_000);
                if stamps.len() >= self.opts.per_hour {
                    return Err(format!(
                        "{} has used its {} requests for this hour",
                        self.name, self.opts.per_hour
                    ));
                }
                let minute: Vec<i64> = stamps.iter().copied().filter(|t| *t > now - 60_000).collect();
                if minute.len() < self.opts.per_minute {
                    stamps.push(now);
                    return Ok(());
                }
                minute[0] + 60_000 - now + 5
            };
            tokio::time::sleep(Duration::from_millis(wait.max(1) as u64)).await;
        }
    }

    /// A GET to an allowed host. Redirects are followed only to allowed hosts.
    pub async fn get(&self, raw: &str, headers: &[(&str, String)]) -> Result<Resp, String> {
        let _turn = self.queue.lock().await;
        let mut url = self.check_url(raw).await?;
        let (mut attempt, mut hops) = (0u32, 0u32);
        loop {
            self.slot().await?;
            let mut req = Req::get(url.as_str())
                .no_redirects()
                .timeout(Duration::from_secs(20))
                .header("User-Agent", "LootDen")
                .header("Accept", "application/json, application/xml;q=0.9, */*;q=0.5");
            for (k, v) in headers {
                req = req.header(k, v.clone());
            }
            let res = self
                .fetch
                .fetch(req)
                .await
                .map_err(|e| format!("{}: couldn't connect ({e})", self.name))?;
            if (300..400).contains(&res.status)
                && let Some(loc) = res.header("location")
            {
                hops += 1;
                if hops > 5 {
                    return Err(format!("{}: too many redirects", self.name));
                }
                let next = url
                    .join(loc)
                    .map_err(|_| format!("{}: \"{loc}\" isn't a web address", self.name))?;
                url = self.check_url(next.as_str()).await?;
                continue;
            }
            if (res.status == 429 || res.status == 503) && attempt < 3 {
                let after = res
                    .header("retry-after")
                    .and_then(|v| v.trim().parse::<f64>().ok())
                    .filter(|n| *n > 0.0);
                let ms = after
                    .map(|s| s * 1000.0)
                    .unwrap_or(2000.0 * 2f64.powi(attempt as i32))
                    .min(60_000.0);
                tokio::time::sleep(Duration::from_millis(ms as u64)).await;
                attempt += 1;
                continue;
            }
            if res.status == 429 {
                return Err(format!("{} is limiting requests right now; try again later", self.name));
            }
            return Ok(res);
        }
    }

    /// GET + JSON, with a readable error for non-2xx answers.
    pub async fn json(&self, url: &str, headers: &[(&str, String)]) -> Result<Value, String> {
        let res = self.get(url, headers).await?;
        if res.status == 401 || res.status == 403 {
            return Err(format!("{} didn't accept the API key ({})", self.name, res.status));
        }
        if !res.ok() {
            return Err(format!("{} answered {}", self.name, res.status));
        }
        serde_json::from_slice(&res.body).map_err(|_| format!("{} didn't answer with JSON", self.name))
    }

    pub async fn text(&self, url: &str) -> Result<String, String> {
        let res = self.get(url, &[]).await?;
        if !res.ok() {
            return Err(format!("{} answered {}", self.name, res.status));
        }
        Ok(String::from_utf8_lossy(&res.body).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_addresses_off_the_internet() {
        assert!(is_private_address("127.0.0.1") && is_private_address("::1") && is_private_address("169.254.169.254"));
        assert!(is_private_address("192.168.1.20") && is_private_address("::ffff:10.0.0.1"));
        assert!(!is_private_address("8.8.8.8") && !is_private_address("93.184.216.34"));
    }
}
