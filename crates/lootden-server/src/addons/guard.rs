//! The fetch add-ons are given: a 30 second timeout, http and https only, and no addresses on
//! the server's own network unless an admin set the account up, redirects included, so a
//! profile can't make the server read the LAN. Port of `guardedFetch` in the TS registry.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use crate::metadata::http::{BoxFuture, Fetch, Req, Resp, SharedFetch};

/// Looks a host name up: every address it has. Tests answer with a fake.
pub type Resolver = Arc<dyn Fn(String) -> BoxFuture<'static, Vec<IpAddr>> + Send + Sync>;

/// The system's resolver; a name it can't find has no addresses.
pub fn system_resolver() -> Resolver {
    Arc::new(|host: String| {
        Box::pin(async move {
            if let Ok(ip) = host.parse::<IpAddr>() {
                return vec![ip];
            }
            match tokio::net::lookup_host((host.as_str(), 0)).await {
                Ok(addrs) => addrs.map(|a| a.ip()).collect(),
                Err(_) => Vec::new(),
            }
        })
    })
}

/// Loopback, private, link-local, carrier-grade NAT and multicast addresses (TS `isPrivateAddress`).
pub fn is_private_address(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            a == 10
                || a == 127
                || a == 0
                || (a == 169 && b == 254)
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && b == 168)
                || (a == 100 && (64..=127).contains(&b))
                || a >= 224
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private_address(&IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            v6.is_loopback() || v6.is_unspecified() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

pub struct Guarded {
    pub inner: SharedFetch,
    pub resolver: Resolver,
    pub allow_private: bool,
}

impl Fetch for Guarded {
    fn fetch(&self, req: Req) -> BoxFuture<'_, Result<Resp, String>> {
        Box::pin(async move {
            // An add-on that asked for redirects by hand (a sign-in that redirects to an app link) gets them.
            let by_hand = !req.follow_redirects;
            let mut url = url::Url::parse(&req.url).map_err(|_| format!("Invalid URL: {}", req.url))?;
            for _ in 0..5 {
                if url.scheme() != "http" && url.scheme() != "https" {
                    return Err("Add-ons can only call http and https addresses".into());
                }
                let host = url.host_str().unwrap_or("").to_string();
                if !self.allow_private {
                    let bare = host.trim_start_matches('[').trim_end_matches(']').to_string();
                    let ips = (self.resolver)(bare).await;
                    if ips.iter().any(is_private_address) {
                        return Err(format!(
                            "{host} is on the server's own network; only an admin's account can use it"
                        ));
                    }
                }
                let mut hop = req.clone();
                hop.url = url.to_string();
                hop.follow_redirects = false;
                hop.timeout = Duration::from_secs(30);
                let res = self.inner.fetch(hop).await?;
                let location = (300..400)
                    .contains(&res.status)
                    .then(|| res.header("location").map(String::from))
                    .flatten();
                let Some(location) = location.filter(|_| !by_hand) else {
                    return Ok(res);
                };
                url = url
                    .join(&location)
                    .map_err(|_| format!("Invalid redirect: {location}"))?;
            }
            Err("Too many redirects".into())
        })
    }

    fn rate_limited(&self) -> bool {
        self.inner.rate_limited()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_private_addresses() {
        let p = |s: &str| is_private_address(&s.parse().unwrap());
        assert!(p("192.168.1.5") && p("10.0.0.1") && p("127.0.0.1") && p("172.20.0.1") && p("100.64.0.1"));
        assert!(p("::1") && p("fd00::1") && p("fe80::1") && p("::ffff:192.168.0.1"));
        assert!(!p("93.184.216.34") && !p("172.32.0.1") && !p("2606:4700::1"));
    }
}
