//! The download clients and the indexer: ports of qbittorrent.ts, transmission.ts, deluge.ts,
//! sabnzbd.ts and prowlarr.ts, over the shared [`Fetch`] so tests answer like the TS fakes.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use serde_json::{Value, json};

use super::settings::{ProwlarrSettings, SabSettings, TorrentClientSettings};
use super::torrent::{SearchResult, TorrentPayload, wait_for};
use crate::metadata::http::{Fetch, Req, Resp, form_encode, query};

/// A number as JSON.stringify writes it: 3, not 3.0.
pub fn whole<S: serde::Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        s.serialize_i64(*v as i64)
    } else {
        s.serialize_f64(*v)
    }
}

pub fn whole_opt<S: serde::Serializer>(v: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
    match v {
        Some(x) => whole(x, s),
        None => s.serialize_none(),
    }
}

/// One download as a client reports it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveDownload {
    pub client: &'static str,
    /// Torrent hash or SABnzbd nzo id.
    pub id: String,
    pub name: String,
    #[serde(serialize_with = "whole")]
    pub size_bytes: f64,
    /// Bytes of the files chosen for download (what a finished download has on disk).
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "whole_opt")]
    pub wanted_bytes: Option<f64>,
    #[serde(serialize_with = "whole")]
    pub progress: f64,
    #[serde(serialize_with = "whole")]
    pub download_speed: f64,
    #[serde(serialize_with = "whole_opt")]
    pub eta_seconds: Option<f64>,
    pub state: &'static str,
    /// Where the client put the files (in the client's own path space).
    pub path: Option<String>,
    /// In the client but outside our category: only used to follow a download we sent there.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub outside_category: bool,
    /// qBittorrent's tags, where LootDen's gm-<id> tag finds its torrent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<String>,
}

type R<T> = Result<T, String>;

fn text(r: &Resp) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

fn json_of(r: &Resp) -> R<Value> {
    serde_json::from_slice(&r.body).map_err(|e| format!("Unexpected answer: {e}"))
}

fn n(v: &Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .unwrap_or(0.0)
}

fn s(v: &Value) -> String {
    v.as_str().map(String::from).unwrap_or_default()
}

// ---- qBittorrent --------------------------------------------------------------------------

fn qb_state(s: &str) -> &'static str {
    match s {
        "downloading" | "metaDL" | "forcedDL" | "stalledDL" | "forcedMetaDL" => "downloading",
        "pausedDL" | "stoppedDL" => "paused",
        "queuedDL" => "queued",
        "queuedUP" | "uploading" | "stalledUP" | "forcedUP" => "seeding",
        "pausedUP" | "stoppedUP" => "completed",
        "checkingDL" | "checkingUP" | "checkingResumeData" | "moving" => "checking",
        "error" | "missingFiles" => "failed",
        _ => "downloading",
    }
}

/// qBittorrent Web API v2 (qBittorrent 4.1+ and 5.x).
pub struct QBittorrent {
    s: TorrentClientSettings,
    f: Arc<dyn Fetch>,
    sid: tokio::sync::Mutex<Option<String>>,
}

enum Body {
    None,
    Form(Vec<(String, String)>),
    Multipart(Vec<u8>, String),
}

impl QBittorrent {
    pub fn new(s: TorrentClientSettings, f: Arc<dyn Fetch>) -> Self {
        Self {
            s,
            f,
            sid: tokio::sync::Mutex::new(None),
        }
    }

    async fn login(&self) -> R<String> {
        let body = query(&[("username", &self.s.username), ("password", &self.s.password)]);
        let req = Req::post(format!("{}/api/v2/auth/login", self.s.url), body)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Referer", self.s.url.clone())
            .header("Origin", self.s.url.clone())
            .timeout(Duration::from_secs(15));
        let res = self.f.fetch(req).await?;
        if !res.ok() || text(&res).trim() == "Fails." {
            return Err("qBittorrent rejected the username or password".into());
        }
        // With "bypass authentication for localhost" there may be no cookie, which is fine.
        Ok(res
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            .find_map(|(_, v)| {
                v.split(';')
                    .next()
                    .and_then(|c| c.trim().strip_prefix("SID="))
                    .map(String::from)
            })
            .unwrap_or_default())
    }

    async fn call(&self, path: &str, body: Body) -> R<Resp> {
        for attempt in 0..2 {
            let sid = {
                let mut sid = self.sid.lock().await;
                if sid.is_none() {
                    *sid = Some(self.login().await?);
                }
                sid.clone().unwrap_or_default()
            };
            let url = format!("{}/api/v2/{path}", self.s.url);
            let mut req = match &body {
                Body::None => Req::get(url),
                Body::Form(pairs) => {
                    let p: Vec<(&str, &str)> = pairs.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
                    Req::post(url, query(&p)).header("Content-Type", "application/x-www-form-urlencoded")
                }
                Body::Multipart(bytes, ct) => Req::post(url, bytes.clone()).header("Content-Type", ct.clone()),
            }
            .header("Referer", self.s.url.clone())
            .timeout(Duration::from_secs(15));
            if !sid.is_empty() {
                req = req.header("Cookie", format!("SID={sid}"));
            }
            let res = self.f.fetch(req).await?;
            if res.status == 403 && attempt == 0 {
                *self.sid.lock().await = None;
                continue;
            }
            return Ok(res);
        }
        unreachable!()
    }

    fn form(pairs: &[(&str, &str)]) -> Body {
        Body::Form(pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect())
    }

    pub async fn test(&self) -> R<String> {
        let res = self.call("app/version", Body::None).await?;
        if !res.ok() {
            return Err(format!("qBittorrent answered {}", res.status));
        }
        Ok(format!("qBittorrent {}", text(&res)))
    }

    async fn has(&self, hash: &str) -> R<bool> {
        let res = self.call(&format!("torrents/info?hashes={hash}"), Body::None).await?;
        Ok(res.ok()
            && json_of(&res)?
                .as_array()
                .into_iter()
                .flatten()
                .any(|t| s(&t["hash"]).to_lowercase() == hash))
    }

    /// Adds a magnet or a .torrent file, then checks qBittorrent really has it: it answers "Ok."
    /// even when it later drops a torrent it can't fetch. Answers the info hash.
    pub async fn add_torrent(&self, payload: &TorrentPayload, tag: &str, verify: Duration) -> R<String> {
        // Adding into a category that doesn't exist yet fails on some versions.
        if !self.s.category.is_empty() {
            let _ = self
                .call(
                    "torrents/createCategory",
                    Self::form(&[("category", &self.s.category), ("savePath", &self.s.save_path)]),
                )
                .await;
        }
        let hash = payload.hash().map(String::from);
        if let Some(h) = &hash
            && self.has(h).await.unwrap_or(false)
        {
            // Already in qBittorrent (added by hand, or an earlier try): take it over.
            let _ = self
                .call("torrents/addTags", Self::form(&[("hashes", h), ("tags", tag)]))
                .await;
            if !self.s.category.is_empty() {
                let _ = self
                    .call(
                        "torrents/setCategory",
                        Self::form(&[("hashes", h), ("category", &self.s.category)]),
                    )
                    .await;
            }
            return Ok(h.clone());
        }
        let boundary = format!(
            "----LootDen{}",
            crate::auth::random_bytes::<8>()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let mut body = Vec::new();
        let mut field = |name: &str, value: &[u8], file: Option<&str>| {
            body.extend(format!("--{boundary}\r\n").as_bytes());
            match file {
                Some(f) => body.extend(
                    format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{}\"\r\nContent-Type: application/x-bittorrent\r\n\r\n", f.replace('"', "%22")).as_bytes(),
                ),
                None => body.extend(format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes()),
            }
            body.extend(value);
            body.extend(b"\r\n");
        };
        match payload {
            TorrentPayload::Magnet { magnet, .. } => field("urls", magnet.as_bytes(), None),
            TorrentPayload::File { file, name, .. } => field("torrents", file, Some(name)),
        }
        if !self.s.category.is_empty() {
            field("category", self.s.category.as_bytes(), None);
        }
        field("tags", tag.as_bytes(), None);
        if !self.s.save_path.is_empty() {
            field("savepath", self.s.save_path.as_bytes(), None);
        }
        body.extend(format!("--{boundary}--\r\n").as_bytes());
        let res = self
            .call(
                "torrents/add",
                Body::Multipart(body, format!("multipart/form-data; boundary={boundary}")),
            )
            .await?;
        let t = text(&res).trim().to_string();
        if res.status == 415 {
            return Err("qBittorrent says the torrent file is invalid".into());
        }
        if !res.ok() || t.to_lowercase().starts_with("fails") {
            return Err(format!(
                "qBittorrent refused the torrent ({}{})",
                res.status,
                if t.is_empty() { String::new() } else { format!(" {t}") }
            ));
        }
        let Some(hash) = hash else { return Ok(tag.into()) };
        if !wait_for(|| self.has(&hash), 10, verify).await {
            return Err("qBittorrent said OK but never added the torrent. Check qBittorrent's log; the magnet may have no peers or the download folder may not be writable.".into());
        }
        Ok(hash)
    }

    pub async fn list(&self) -> R<Vec<ActiveDownload>> {
        let res = self
            .call(
                &format!(
                    "torrents/info?category={}",
                    crate::http::uri_component(&self.s.category)
                ),
                Body::None,
            )
            .await?;
        if !res.ok() {
            return Err(format!("qBittorrent answered {}", res.status));
        }
        Ok(json_of(&res)?
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| {
                let eta = n(&t["eta"]);
                let path = t["content_path"].as_str().map(String::from).or_else(|| {
                    t["save_path"]
                        .as_str()
                        .filter(|p| !p.is_empty())
                        .map(|p| format!("{}/{}", p.trim_end_matches('/'), s(&t["name"])))
                });
                ActiveDownload {
                    client: "qbittorrent",
                    id: s(&t["hash"]),
                    name: s(&t["name"]),
                    size_bytes: if t["total_size"].is_number() {
                        n(&t["total_size"])
                    } else {
                        n(&t["size"])
                    },
                    wanted_bytes: Some(n(&t["size"])),
                    progress: n(&t["progress"]),
                    download_speed: n(&t["dlspeed"]),
                    eta_seconds: (eta < 8_640_000.0).then_some(eta),
                    state: qb_state(t["state"].as_str().unwrap_or("")),
                    path,
                    outside_category: false,
                    tags: Some(s(&t["tags"])),
                }
            })
            .collect())
    }

    /// qBittorrent 5 renamed pause/resume to stop/start; try the new name first.
    async fn either(&self, new: &str, old: &str, id: &str) -> R<()> {
        let res = self.call(new, Self::form(&[("hashes", id)])).await?;
        if res.status == 404 {
            let o = self.call(old, Self::form(&[("hashes", id)])).await?;
            if !o.ok() {
                return Err(format!("qBittorrent answered {}", o.status));
            }
        } else if !res.ok() {
            return Err(format!("qBittorrent answered {}", res.status));
        }
        Ok(())
    }

    pub async fn remove(&self, id: &str, delete_files: bool) -> R<()> {
        let res = self
            .call(
                "torrents/delete",
                Self::form(&[
                    ("hashes", id),
                    ("deleteFiles", if delete_files { "true" } else { "false" }),
                ]),
            )
            .await?;
        if !res.ok() {
            return Err(format!("qBittorrent answered {}", res.status));
        }
        Ok(())
    }
}

// ---- Transmission -------------------------------------------------------------------------

/// Transmission's RPC (3 and 4). Torrents are labelled with the category and LootDen's tag.
pub struct Transmission {
    s: TorrentClientSettings,
    f: Arc<dyn Fetch>,
    session: tokio::sync::Mutex<String>,
}

impl Transmission {
    pub fn new(s: TorrentClientSettings, f: Arc<dyn Fetch>) -> Self {
        Self {
            s,
            f,
            session: tokio::sync::Mutex::new(String::new()),
        }
    }

    fn endpoint(&self) -> String {
        if self.s.url.ends_with("/rpc") {
            self.s.url.clone()
        } else {
            format!("{}/transmission/rpc", self.s.url)
        }
    }

    async fn rpc(&self, method: &str, args: Value) -> R<Value> {
        for attempt in 0..2 {
            let session = self.session.lock().await.clone();
            let mut req = Req::post(
                self.endpoint(),
                json!({ "method": method, "arguments": args }).to_string(),
            )
            .header("Content-Type", "application/json")
            .header("X-Transmission-Session-Id", session)
            .timeout(Duration::from_secs(15));
            if !self.s.username.is_empty() || !self.s.password.is_empty() {
                req = req.header(
                    "Authorization",
                    format!(
                        "Basic {}",
                        STANDARD.encode(format!("{}:{}", self.s.username, self.s.password))
                    ),
                );
            }
            let res = self.f.fetch(req).await?;
            // Transmission's CSRF guard: the first call gets a 409 with the session id to use.
            if res.status == 409 && attempt == 0 {
                *self.session.lock().await = res.header("x-transmission-session-id").unwrap_or("").to_string();
                continue;
            }
            if res.status == 401 {
                return Err("Transmission rejected the username or password".into());
            }
            if !res.ok() {
                return Err(format!("Transmission answered {}", res.status));
            }
            let body = json_of(&res)?;
            if body["result"] != "success" {
                return Err(format!("Transmission: {}", s(&body["result"])));
            }
            return Ok(body["arguments"].clone());
        }
        unreachable!()
    }

    pub async fn test(&self) -> R<String> {
        let r = self.rpc("session-get", json!({ "fields": ["version"] })).await?;
        Ok(format!("Transmission {}", s(&r["version"])))
    }

    async fn get(&self, ids: Option<Vec<String>>) -> R<Vec<Value>> {
        let mut args = json!({ "fields": ["hashString", "name", "totalSize", "sizeWhenDone", "percentDone", "rateDownload", "eta", "status", "error", "downloadDir", "labels"] });
        if let Some(ids) = ids {
            args["ids"] = json!(ids);
        }
        Ok(self.rpc("torrent-get", args).await?["torrents"]
            .as_array()
            .cloned()
            .unwrap_or_default())
    }

    pub async fn add_torrent(&self, payload: &TorrentPayload, tag: &str, verify: Duration) -> R<String> {
        let mut args = match payload {
            TorrentPayload::Magnet { magnet, .. } => json!({ "filename": magnet }),
            TorrentPayload::File { file, .. } => json!({ "metainfo": STANDARD.encode(file) }),
        };
        if !self.s.save_path.is_empty() {
            args["download-dir"] = json!(self.s.save_path);
        }
        let labels: Vec<&str> = [self.s.category.as_str(), tag]
            .into_iter()
            .filter(|l| !l.is_empty())
            .collect();
        args["labels"] = json!(labels);
        let r = self.rpc("torrent-add", args).await?;
        let dup = r.get("torrent-duplicate").filter(|d| d.is_object()).cloned();
        let hash = r
            .get("torrent-added")
            .filter(|d| d.is_object())
            .or(dup.as_ref())
            .and_then(|d| d["hashString"].as_str())
            .map(str::to_lowercase)
            .or_else(|| payload.hash().map(String::from))
            .ok_or("Transmission didn't say which torrent it added")?;
        if dup.is_some() {
            let _ = self
                .rpc("torrent-set", json!({ "ids": [hash], "labels": labels }))
                .await;
        }
        let present = wait_for(
            || async { Ok(!self.get(Some(vec![hash.clone()])).await?.is_empty()) },
            5,
            verify,
        )
        .await;
        if !present {
            return Err("Transmission accepted the torrent but doesn't list it".into());
        }
        Ok(hash)
    }

    pub async fn list(&self) -> R<Vec<ActiveDownload>> {
        Ok(self
            .get(None)
            .await?
            .into_iter()
            .filter(|t| {
                self.s.category.is_empty()
                    || t["labels"]
                        .as_array()
                        .is_some_and(|l| l.iter().any(|x| x.as_str() == Some(&self.s.category)))
            })
            .map(|t| {
                let status = t["status"].as_i64().unwrap_or(-1);
                let done = n(&t["percentDone"]);
                let state = if n(&t["error"]) != 0.0 {
                    "failed"
                } else if status == 0 && done >= 1.0 {
                    "completed"
                } else {
                    match status {
                        0 => "paused",
                        1 | 2 => "checking",
                        3 => "queued",
                        4 => "downloading",
                        5 | 6 => "seeding",
                        _ => "downloading",
                    }
                };
                let eta = n(&t["eta"]);
                ActiveDownload {
                    client: "transmission",
                    id: s(&t["hashString"]).to_lowercase(),
                    name: s(&t["name"]),
                    size_bytes: n(&t["totalSize"]),
                    wanted_bytes: t["sizeWhenDone"].as_f64(),
                    progress: done,
                    download_speed: n(&t["rateDownload"]),
                    eta_seconds: (eta >= 0.0).then_some(eta),
                    state,
                    path: Some(format!(
                        "{}/{}",
                        s(&t["downloadDir"]).trim_end_matches('/'),
                        s(&t["name"])
                    )),
                    outside_category: false,
                    tags: None,
                }
            })
            .collect())
    }
}

// ---- Deluge -------------------------------------------------------------------------------

/// Deluge's Web UI JSON-RPC (Deluge 2). Uses the Label plugin for the category when it's on.
pub struct Deluge {
    s: TorrentClientSettings,
    f: Arc<dyn Fetch>,
    cookie: tokio::sync::Mutex<Option<String>>,
    id: std::sync::atomic::AtomicU64,
}

impl Deluge {
    pub fn new(s: TorrentClientSettings, f: Arc<dyn Fetch>) -> Self {
        Self {
            s,
            f,
            cookie: tokio::sync::Mutex::new(None),
            id: Default::default(),
        }
    }

    async fn raw(&self, method: &str, params: Value) -> R<Value> {
        let id = self.id.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let cookie = self.cookie.lock().await.clone();
        let mut req = Req::post(
            format!("{}/json", self.s.url.trim_end_matches("/json")),
            json!({ "method": method, "params": params, "id": id }).to_string(),
        )
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .timeout(Duration::from_secs(15));
        if let Some(c) = cookie {
            req = req.header("Cookie", c);
        }
        let res = self.f.fetch(req).await?;
        if !res.ok() {
            return Err(format!("Deluge answered {}", res.status));
        }
        if let Some(set) = res
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            .find_map(|(_, v)| {
                v.split(';')
                    .next()
                    .filter(|c| c.trim().starts_with("_session_id="))
                    .map(|c| c.trim().to_string())
            })
        {
            *self.cookie.lock().await = Some(set);
        }
        let body = json_of(&res)?;
        if body["error"].is_object() {
            if body["error"]["code"] == 1 {
                *self.cookie.lock().await = None; // not authenticated
            }
            return Err(format!("Deluge: {}", s(&body["error"]["message"])));
        }
        Ok(body["result"].clone())
    }

    async fn ensure(&self) -> R<()> {
        if self.cookie.lock().await.is_none() && self.raw("auth.login", json!([self.s.password])).await? != json!(true)
        {
            return Err("Deluge rejected the password".into());
        }
        // The web UI talks to a daemon; connect it to the first one if it isn't yet.
        if self.raw("web.connected", json!([])).await? != json!(true) {
            let hosts = self.raw("web.get_hosts", json!([])).await?;
            let first = hosts[0][0].clone();
            if first.is_null() {
                return Err("Deluge's web UI has no daemon to connect to".into());
            }
            self.raw("web.connect", json!([first])).await?;
        }
        Ok(())
    }

    async fn call(&self, method: &str, params: Value) -> R<Value> {
        self.ensure().await?;
        match self.raw(method, params.clone()).await {
            Ok(v) => Ok(v),
            Err(e) if self.cookie.lock().await.is_some() => Err(e),
            Err(_) => {
                self.ensure().await?;
                self.raw(method, params).await
            }
        }
    }

    pub async fn test(&self) -> R<String> {
        let v = self
            .call("daemon.get_version", json!([]))
            .await
            .ok()
            .and_then(|v| v.as_str().map(String::from));
        Ok(format!("Deluge {}", v.unwrap_or_else(|| "2".into())))
    }

    pub async fn add_torrent(&self, payload: &TorrentPayload, verify: Duration) -> R<String> {
        let options = if self.s.save_path.is_empty() {
            json!({})
        } else {
            json!({ "download_location": self.s.save_path })
        };
        let added = match payload {
            TorrentPayload::Magnet { magnet, .. } => {
                self.call("core.add_torrent_magnet", json!([magnet, options])).await?
            }
            TorrentPayload::File { file, name, hash } => match self
                .call("core.add_torrent_file", json!([name, STANDARD.encode(file), options]))
                .await
            {
                Ok(v) => v,
                // Deluge refuses torrents it already has; that's fine when we know the hash.
                Err(e) if e.to_lowercase().contains("already") => json!(hash),
                Err(e) => return Err(e),
            },
        };
        let hash = added
            .as_str()
            .map(String::from)
            .or_else(|| payload.hash().map(String::from))
            .map(|h| h.to_lowercase())
            .ok_or("Deluge didn't add the torrent (it may already be in Deluge)")?;
        if !self.s.category.is_empty() {
            let _ = self.call("label.add", json!([self.s.category])).await;
            let _ = self.call("label.set_torrent", json!([hash, self.s.category])).await;
        }
        let present = wait_for(
            || async {
                let r = self
                    .call("core.get_torrents_status", json!([{ "id": [hash] }, ["name"]]))
                    .await?;
                Ok(r.as_object().is_some_and(|o| !o.is_empty()))
            },
            5,
            verify,
        )
        .await;
        if !present {
            return Err("Deluge accepted the torrent but doesn't list it".into());
        }
        Ok(hash)
    }

    pub async fn list(&self) -> R<Vec<ActiveDownload>> {
        let fields = json!([
            "name",
            "total_size",
            "progress",
            "download_payload_rate",
            "eta",
            "state",
            "save_path",
            "label"
        ]);
        let all = self.call("core.get_torrents_status", json!([{}, fields])).await?;
        Ok(all
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, t)| {
                self.s.category.is_empty() || t["label"].is_null() || t["label"].as_str() == Some(&self.s.category)
            })
            .map(|(hash, t)| {
                let progress = n(&t["progress"]);
                let st = t["state"].as_str().unwrap_or("");
                let eta = n(&t["eta"]);
                ActiveDownload {
                    client: "deluge",
                    id: hash.to_lowercase(),
                    name: s(&t["name"]),
                    size_bytes: n(&t["total_size"]),
                    wanted_bytes: None,
                    progress: progress / 100.0,
                    download_speed: n(&t["download_payload_rate"]),
                    eta_seconds: (eta > 0.0).then_some(eta),
                    state: if st == "Paused" && progress >= 100.0 {
                        "completed"
                    } else {
                        match st {
                            "Downloading" => "downloading",
                            "Seeding" => "seeding",
                            "Paused" => "paused",
                            "Checking" | "Moving" | "Allocating" => "checking",
                            "Queued" => "queued",
                            "Error" => "failed",
                            _ => "downloading",
                        }
                    },
                    path: Some(format!(
                        "{}/{}",
                        s(&t["save_path"]).trim_end_matches('/'),
                        s(&t["name"])
                    )),
                    outside_category: false,
                    tags: None,
                }
            })
            .collect())
    }
}

// ---- SABnzbd ------------------------------------------------------------------------------

/// SABnzbd JSON API.
pub struct Sabnzbd {
    s: SabSettings,
    f: Arc<dyn Fetch>,
}

fn seconds(t: &str) -> f64 {
    t.split(':')
        .fold(0.0, |acc, n| acc * 60.0 + n.trim().parse::<f64>().unwrap_or(f64::NAN))
}

/// A queue slot's status (SABnzbd marks only the job it's on now "Downloading").
fn queue_state(status: &str, paused: bool) -> &'static str {
    if status == "Paused" || paused {
        "paused"
    } else if ["Downloading", "Fetching", "Grabbing"].contains(&status) {
        "downloading"
    } else if ["Checking", "QuickCheck", "Verifying", "Repairing"].contains(&status) {
        "checking"
    } else {
        "queued"
    }
}

impl Sabnzbd {
    pub fn new(s: SabSettings, f: Arc<dyn Fetch>) -> Self {
        Self { s, f }
    }

    async fn api(&self, params: &[(&str, &str)]) -> R<Value> {
        let mut all = params.to_vec();
        all.push(("apikey", &self.s.api_key));
        all.push(("output", "json"));
        let res = self
            .f
            .fetch(Req::get(format!("{}/api?{}", self.s.url, query(&all))).timeout(Duration::from_secs(15)))
            .await?;
        if !res.ok() {
            return Err(format!("SABnzbd answered {}", res.status));
        }
        let body = json_of(&res)?;
        if let Some(e) = body["error"].as_str().filter(|e| !e.is_empty()) {
            return Err(format!("SABnzbd: {e}"));
        }
        Ok(body)
    }

    pub async fn test(&self) -> R<String> {
        let r = self.api(&[("mode", "version")]).await?;
        // "version" works without a valid key, so also touch the queue to check the key.
        self.api(&[("mode", "queue"), ("limit", "1")]).await?;
        Ok(format!("SABnzbd {}", s(&r["version"])))
    }

    pub async fn add(&self, url: &str, name: Option<&str>) -> R<Option<String>> {
        let mut p = vec![("mode", "addurl"), ("name", url), ("cat", self.s.category.as_str())];
        if let Some(n) = name {
            p.push(("nzbname", n));
        }
        let r = self.api(&p).await?;
        if r["status"] != json!(true) {
            return Err("SABnzbd did not accept the NZB".into());
        }
        Ok(r["nzo_ids"][0].as_str().map(String::from))
    }

    pub async fn list(&self) -> R<Vec<ActiveDownload>> {
        // Not filtered by category: SABnzbd files a job under its default category when ours
        // doesn't exist there, and a filtered list then never shows the job we're tracking.
        let queue = self.api(&[("mode", "queue"), ("limit", "500")]).await?;
        let ours = if self.s.category.is_empty() {
            json!({ "history": { "slots": [] } })
        } else {
            self.api(&[("mode", "history"), ("category", &self.s.category), ("limit", "50")])
                .await?
        };
        let all = self.api(&[("mode", "history"), ("limit", "100")]).await?;
        let q = &queue["queue"];
        let speed = n(&q["kbpersec"]) * 1024.0;
        let paused = q["paused"] == json!(true);
        let outside =
            |cat: &Value| !self.s.category.is_empty() && s(cat).to_lowercase() != self.s.category.to_lowercase();
        let slots = q["slots"].as_array().cloned().unwrap_or_default();
        let mut seen = std::collections::HashSet::new();
        let mut out: Vec<ActiveDownload> = slots
            .iter()
            .map(|sl| {
                seen.insert(s(&sl["nzo_id"]));
                let status = sl["status"].as_str().unwrap_or("");
                let state = queue_state(status, paused);
                let left = sl["timeleft"].as_str().unwrap_or("");
                ActiveDownload {
                    client: "sabnzbd",
                    id: s(&sl["nzo_id"]),
                    name: s(&sl["filename"]),
                    size_bytes: n(&sl["mb"]) * 1024.0 * 1024.0,
                    wanted_bytes: None,
                    progress: n(&sl["percentage"]) / 100.0,
                    download_speed: if state == "downloading" && status == "Downloading" {
                        speed
                    } else {
                        0.0
                    },
                    eta_seconds: (state == "downloading" && !left.is_empty()).then(|| seconds(left)),
                    state,
                    path: None,
                    outside_category: outside(&sl["cat"]),
                    tags: None,
                }
            })
            .collect();
        for h in ours["history"]["slots"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(all["history"]["slots"].as_array().into_iter().flatten())
        {
            let id = s(&h["nzo_id"]);
            if !seen.insert(id.clone()) {
                continue;
            }
            let status = h["status"].as_str().unwrap_or("");
            out.push(ActiveDownload {
                client: "sabnzbd",
                id,
                name: s(&h["name"]),
                size_bytes: n(&h["bytes"]),
                wanted_bytes: None,
                progress: if status == "Completed" { 1.0 } else { 0.99 },
                download_speed: 0.0,
                eta_seconds: None,
                state: match status {
                    "Completed" => "completed",
                    "Failed" => "failed",
                    _ => "checking",
                },
                path: h["storage"].as_str().map(String::from),
                outside_category: outside(&h["category"]),
                tags: None,
            });
        }
        Ok(out)
    }

    pub async fn control(&self, name: &str, id: &str) -> R<()> {
        self.api(&[("mode", "queue"), ("name", name), ("value", id)])
            .await
            .map(|_| ())
    }

    pub async fn remove(&self, id: &str, delete_files: bool) -> R<()> {
        let del = if delete_files { "1" } else { "0" };
        self.api(&[("mode", "queue"), ("name", "delete"), ("value", id), ("del_files", del)])
            .await?;
        self.api(&[
            ("mode", "history"),
            ("name", "delete"),
            ("value", id),
            ("del_files", del),
        ])
        .await?;
        Ok(())
    }
}

// ---- One interface over the four ----------------------------------------------------------

/// A configured download client.
pub enum Client {
    QBittorrent(QBittorrent),
    Transmission(Transmission),
    Deluge(Deluge),
    Sabnzbd(Sabnzbd),
}

impl Client {
    pub fn name(&self) -> &'static str {
        match self {
            Self::QBittorrent(_) => "qbittorrent",
            Self::Transmission(_) => "transmission",
            Self::Deluge(_) => "deluge",
            Self::Sabnzbd(_) => "sabnzbd",
        }
    }

    pub fn configured(&self) -> bool {
        match self {
            Self::QBittorrent(c) => !c.s.url.is_empty(),
            Self::Transmission(c) => !c.s.url.is_empty(),
            Self::Deluge(c) => !c.s.url.is_empty(),
            Self::Sabnzbd(c) => !c.s.url.is_empty() && !c.s.api_key.is_empty(),
        }
    }

    pub async fn test(&self) -> R<String> {
        match self {
            Self::QBittorrent(c) => c.test().await,
            Self::Transmission(c) => c.test().await,
            Self::Deluge(c) => c.test().await,
            Self::Sabnzbd(c) => c.test().await,
        }
    }

    pub async fn list(&self) -> R<Vec<ActiveDownload>> {
        match self {
            Self::QBittorrent(c) => c.list().await,
            Self::Transmission(c) => c.list().await,
            Self::Deluge(c) => c.list().await,
            Self::Sabnzbd(c) => c.list().await,
        }
    }

    pub async fn add_torrent(&self, payload: &TorrentPayload, tag: &str, verify: Duration) -> R<String> {
        match self {
            Self::QBittorrent(c) => c.add_torrent(payload, tag, verify).await,
            Self::Transmission(c) => c.add_torrent(payload, tag, verify).await,
            Self::Deluge(c) => c.add_torrent(payload, verify).await,
            Self::Sabnzbd(_) => Err("SABnzbd takes NZBs, not torrents".into()),
        }
    }

    pub async fn pause(&self, id: &str) -> R<()> {
        match self {
            Self::QBittorrent(c) => c.either("torrents/stop", "torrents/pause", id).await,
            Self::Transmission(c) => c.rpc("torrent-stop", json!({ "ids": [id] })).await.map(|_| ()),
            Self::Deluge(c) => c.call("core.pause_torrent", json!([[id]])).await.map(|_| ()),
            Self::Sabnzbd(c) => c.control("pause", id).await,
        }
    }

    pub async fn resume(&self, id: &str) -> R<()> {
        match self {
            Self::QBittorrent(c) => c.either("torrents/start", "torrents/resume", id).await,
            Self::Transmission(c) => c.rpc("torrent-start", json!({ "ids": [id] })).await.map(|_| ()),
            Self::Deluge(c) => c.call("core.resume_torrent", json!([[id]])).await.map(|_| ()),
            Self::Sabnzbd(c) => c.control("resume", id).await,
        }
    }

    pub async fn remove(&self, id: &str, delete_files: bool) -> R<()> {
        match self {
            Self::QBittorrent(c) => c.remove(id, delete_files).await,
            Self::Transmission(c) => c
                .rpc(
                    "torrent-remove",
                    json!({ "ids": [id], "delete-local-data": delete_files }),
                )
                .await
                .map(|_| ()),
            Self::Deluge(c) => c
                .call("core.remove_torrent", json!([id, delete_files]))
                .await
                .map(|_| ()),
            Self::Sabnzbd(c) => c.remove(id, delete_files).await,
        }
    }
}

// ---- Prowlarr -----------------------------------------------------------------------------

/// Searches the indexers configured in Prowlarr (torrent and usenet).
pub struct Prowlarr {
    s: ProwlarrSettings,
    f: Arc<dyn Fetch>,
}

impl Prowlarr {
    pub fn new(s: ProwlarrSettings, f: Arc<dyn Fetch>) -> Self {
        Self { s, f }
    }

    pub fn configured(&self) -> bool {
        !self.s.url.is_empty() && !self.s.api_key.is_empty()
    }

    async fn get(&self, path: &str) -> R<Value> {
        let req = Req::get(format!("{}{path}", self.s.url))
            .header("X-Api-Key", self.s.api_key.clone())
            .timeout(Duration::from_secs(60));
        let res = self.f.fetch(req).await?;
        if !res.ok() {
            return Err(format!("Prowlarr answered {}", res.status));
        }
        json_of(&res)
    }

    pub async fn test(&self) -> R<String> {
        Ok(format!(
            "Prowlarr {}",
            s(&self.get("/api/v1/system/status").await?["version"])
        ))
    }

    pub async fn search(&self, q: &str) -> R<Vec<SearchResult>> {
        let mut qs = format!("query={}&type=search", form_encode(q));
        for c in &self.s.categories {
            qs.push_str(&format!("&categories={c}"));
        }
        let results = self.get(&format!("/api/v1/search?{qs}")).await?;
        let mut out: Vec<SearchResult> = results
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                let link = r["magnetUrl"]
                    .as_str()
                    .filter(|x| !x.is_empty())
                    .or(r["downloadUrl"].as_str().filter(|x| !x.is_empty()))?;
                Some(SearchResult {
                    guid: s(&r["guid"]),
                    title: s(&r["title"]),
                    size_bytes: n(&r["size"]),
                    indexer: s(&r["indexer"]),
                    protocol: if r["protocol"] == "usenet" { "usenet" } else { "torrent" }.into(),
                    download_url: link.into(),
                    info_url: r["infoUrl"].as_str().map(String::from),
                    seeders: r["seeders"].as_f64(),
                    leechers: r["leechers"].as_f64(),
                    published_at: r["publishDate"].as_str().map(String::from),
                })
            })
            .collect();
        out.sort_by(|a, b| {
            b.seeders
                .unwrap_or(0.0)
                .partial_cmp(&a.seeders.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        Ok(out)
    }
}
