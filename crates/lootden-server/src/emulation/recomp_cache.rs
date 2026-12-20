//! Recomp downloads, fetched from the developer's GitHub once and kept on the server, so every
//! PC in the house installs and updates from here: port of
//! packages/server/src/emulation/recomp-cache.ts. Files are checked against GitHub's SHA-256 on
//! the way in; only the newest version of each recomp is kept.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use lootden_shared::recomps::{RecompArch, RecompOs, pick_recomp_asset, sha256_from_digest};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

use crate::metadata::http::{Req, SharedFetch};

/// How long a release list from GitHub is trusted before asking again.
const RELEASES_FRESH: Duration = Duration::from_secs(60 * 60);
/// Recomp releases are a few hundred MB at most; anything bigger isn't one.
const MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedRelease {
    pub version: String,
    pub file_name: String,
    pub sha256: Option<String>,
    /// Already on the server: PCs get it at LAN speed.
    pub cached: bool,
}

/// A release the server is still fetching from GitHub, or the reason it couldn't.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RecompFetch {
    pub received: u64,
    pub total: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
struct Latest {
    version: String,
    file_name: String,
    url: String,
    sha256: Option<String>,
}

/// The parts of a recomp the cache needs.
pub struct Wanted<'a> {
    pub id: &'a str,
    pub repo: &'a str,
}

type Job = watch::Receiver<Option<Result<PathBuf, String>>>;

pub struct RecompCache {
    dir: PathBuf,
    fetch: SharedFetch,
    lists: Mutex<HashMap<String, (Instant, Latest)>>,
    /// Downloads in flight, by target file: two PCs asking at once share one download.
    fetching: Mutex<HashMap<PathBuf, Job>>,
    /// Progress of each download in flight, and the last failure, by target file.
    progress: Arc<Mutex<HashMap<PathBuf, RecompFetch>>>,
}

fn safe(s: &str) -> String {
    // Tags and file names come from GitHub: keep them to one plain folder and file name.
    let mut out = String::new();
    let mut run = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-') {
            out.push(c);
            run = false;
        } else if !run {
            out.push('_');
            run = true;
        }
    }
    let lead = out.len() - out.trim_start_matches('.').len();
    if lead > 0 {
        out = format!("_{}", &out[lead..]);
    }
    out.chars().take(120).collect()
}

fn is_file(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file())
}

impl RecompCache {
    pub fn new(data_dir: &Path, fetch: SharedFetch) -> Self {
        Self {
            dir: data_dir.join("recomp-cache"),
            fetch,
            lists: Default::default(),
            fetching: Default::default(),
            progress: Default::default(),
        }
    }

    /// The newest full release with a file for that kind of PC.
    async fn latest(&self, info: &Wanted<'_>, os: RecompOs, arch: RecompArch) -> Result<Latest, String> {
        let key = format!("{}|{}|{}", info.repo, os.as_str(), arch.as_str());
        if let Some((at, l)) = self.lists.lock().unwrap_or_else(|e| e.into_inner()).get(&key)
            && at.elapsed() < RELEASES_FRESH
        {
            return Ok(l.clone());
        }
        let res = self
            .fetch
            .fetch(
                Req::get(format!(
                    "https://api.github.com/repos/{}/releases?per_page=15",
                    info.repo
                ))
                .header("User-Agent", "LootDen")
                .header("Accept", "application/vnd.github+json"),
            )
            .await?;
        if !res.ok() {
            return Err(format!("GitHub answered {} for {}", res.status, info.repo));
        }
        let releases: Vec<Value> = serde_json::from_slice(&res.body).map_err(|e| e.to_string())?;
        for r in releases {
            if r["draft"].as_bool() == Some(true) || r["prerelease"].as_bool() == Some(true) {
                continue;
            }
            let assets = r["assets"].as_array().cloned().unwrap_or_default();
            let names: Vec<&str> = assets.iter().filter_map(|a| a["name"].as_str()).collect();
            let Some(name) = pick_recomp_asset(&names, os, arch) else {
                continue;
            };
            let Some(asset) = assets.iter().find(|a| a["name"].as_str() == Some(&name)) else {
                continue;
            };
            let latest = Latest {
                version: r["tag_name"].as_str().unwrap_or("").to_string(),
                file_name: name,
                url: asset["browser_download_url"].as_str().unwrap_or("").to_string(),
                sha256: sha256_from_digest(&asset["digest"]),
            };
            self.lists
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, (Instant::now(), latest.clone()));
            return Ok(latest);
        }
        Err(format!("No download for that computer in {}'s releases", info.repo))
    }

    fn target(&self, info: &Wanted<'_>, latest: &Latest) -> PathBuf {
        self.dir
            .join(safe(info.id))
            .join(safe(&latest.version))
            .join(safe(&latest.file_name))
    }

    fn release_of(latest: &Latest, cached: bool) -> CachedRelease {
        CachedRelease {
            version: latest.version.clone(),
            file_name: latest.file_name.clone(),
            sha256: latest.sha256.clone(),
            cached,
        }
    }

    pub async fn release(&self, info: &Wanted<'_>, os: RecompOs, arch: RecompArch) -> Result<CachedRelease, String> {
        let latest = self.latest(info, os, arch).await?;
        let cached = is_file(&self.target(info, &latest));
        Ok(Self::release_of(&latest, cached))
    }

    /// The release file on the server's disk, downloading and checking it first when it isn't there yet.
    pub async fn file(
        &self,
        info: &Wanted<'_>,
        os: RecompOs,
        arch: RecompArch,
    ) -> Result<(PathBuf, CachedRelease), String> {
        let latest = self.latest(info, os, arch).await?;
        let target = self.target(info, &latest);
        let release = Self::release_of(&latest, true);
        if is_file(&target) {
            return Ok((target, release));
        }
        let mut job = self.start(latest, target);
        loop {
            if let Some(done) = job.borrow().clone() {
                return done.map(|p| (p, release));
            }
            if job.changed().await.is_err() {
                return Err("The download stopped".into());
            }
        }
    }

    /// Starts fetching the release onto the server without waiting for it, so a PC can ask
    /// again until it's there (a big release takes longer than a reverse proxy lets one request hang).
    pub async fn prepare(
        &self,
        info: &Wanted<'_>,
        os: RecompOs,
        arch: RecompArch,
    ) -> Result<(CachedRelease, Option<RecompFetch>), String> {
        let latest = self.latest(info, os, arch).await?;
        let target = self.target(info, &latest);
        if is_file(&target) {
            return Ok((Self::release_of(&latest, true), None));
        }
        let release = Self::release_of(&latest, false);
        let in_flight = self.in_flight(&target);
        {
            let mut progress = self.progress.lock().unwrap_or_else(|e| e.into_inner());
            if !in_flight && let Some(failed) = progress.get(&target).filter(|p| p.error.is_some()).cloned() {
                // Report the failure once; the next ask tries again.
                progress.remove(&target);
                return Ok((release, Some(failed)));
            }
        }
        self.start(latest, target.clone());
        let now = self
            .progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&target)
            .cloned()
            .unwrap_or_default();
        Ok((release, Some(now)))
    }

    fn in_flight(&self, target: &Path) -> bool {
        self.fetching
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(target)
            .is_some_and(|j| j.borrow().is_none())
    }

    fn start(&self, latest: Latest, target: PathBuf) -> Job {
        let mut fetching = self.fetching.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = fetching.get(&target).filter(|j| j.borrow().is_none()) {
            return job.clone();
        }
        let (tx, rx) = watch::channel(None);
        fetching.insert(target.clone(), rx.clone());
        self.progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(target.clone(), RecompFetch::default());
        let (fetch, progress) = (self.fetch.clone(), self.progress.clone());
        tokio::spawn(async move {
            let done = download(fetch, &progress, &latest, &target).await;
            {
                let mut p = progress.lock().unwrap_or_else(|e| e.into_inner());
                match &done {
                    Ok(_) => {
                        p.remove(&target);
                    }
                    Err(e) => {
                        p.insert(
                            target.clone(),
                            RecompFetch {
                                error: Some(e.clone()),
                                ..Default::default()
                            },
                        );
                    }
                }
            }
            let _ = tx.send(Some(done));
        });
        rx
    }

    /// The checksum the server worked out when it downloaded the file.
    pub async fn sha256_of(file: &Path) -> Result<String, String> {
        let side = PathBuf::from(format!("{}.sha256", file.display()));
        if let Ok(kept) = tokio::fs::read_to_string(&side).await {
            let k = kept.trim();
            if k.len() == 64 && k.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)) {
                return Ok(k.to_string());
            }
        }
        let file = file.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let mut f = std::fs::File::open(file).map_err(|e| e.to_string())?;
            let mut hash = Sha256::new();
            std::io::copy(&mut f, &mut hash).map_err(|e| e.to_string())?;
            Ok(crate::emulation::bios::hex(&hash.finalize()))
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

async fn download(
    fetch: SharedFetch,
    progress: &Mutex<HashMap<PathBuf, RecompFetch>>,
    latest: &Latest,
    target: &Path,
) -> Result<PathBuf, String> {
    let parent = target.parent().ok_or("No folder")?;
    tokio::fs::create_dir_all(parent).await.map_err(|e| e.to_string())?;
    let part = PathBuf::from(format!("{}.part", target.display()));
    let res = fetch
        .open(Req::get(&latest.url).header("User-Agent", "LootDen"))
        .await?;
    if !(200..300).contains(&res.status) {
        return Err(format!("Downloading {} failed with {}", latest.file_name, res.status));
    }
    let total = res.header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let meter = |received: u64| {
        if let Some(p) = progress.lock().unwrap_or_else(|e| e.into_inner()).get_mut(target) {
            p.total = total;
            p.received = received;
        }
    };
    meter(0);
    let result = async {
        let mut out = tokio::fs::File::create(&part).await.map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        let mut size = 0u64;
        let mut body = res.body;
        while let Some(chunk) = body.next().await {
            let chunk = chunk?;
            size += chunk.len() as u64;
            meter(size);
            if size > MAX_BYTES {
                return Err(format!("{} is bigger than a recomp should be", latest.file_name));
            }
            hash.update(&chunk);
            out.write_all(&chunk).await.map_err(|e| e.to_string())?;
        }
        out.flush().await.map_err(|e| e.to_string())?;
        drop(out);
        let sum = crate::emulation::bios::hex(&hash.finalize());
        if latest.sha256.as_ref().is_some_and(|s| *s != sum) {
            return Err(format!(
                "{} doesn't match the checksum GitHub has for it",
                latest.file_name
            ));
        }
        tokio::fs::write(format!("{}.sha256", target.display()), &sum)
            .await
            .map_err(|e| e.to_string())?;
        tokio::fs::rename(&part, target).await.map_err(|e| e.to_string())
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&part).await;
    }
    result?;
    // Older versions of this recomp aren't needed any more.
    if let (Some(version_dir), Some(versions)) = (target.parent(), target.parent().and_then(Path::parent))
        && let Ok(mut rd) = tokio::fs::read_dir(versions).await
    {
        while let Ok(Some(e)) = rd.next_entry().await {
            if e.path() != version_dir {
                let _ = tokio::fs::remove_dir_all(e.path()).await;
            }
        }
    }
    Ok(target.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::safe;

    #[test]
    fn keeps_github_names_to_one_plain_name() {
        assert_eq!(safe("v1.2 (beta)/x"), "v1.2_beta_x");
        assert_eq!(safe("..hidden"), "_hidden");
        assert_eq!(
            safe("Zelda64Recompiled-v1.2-Windows-x64.zip"),
            "Zelda64Recompiled-v1.2-Windows-x64.zip"
        );
    }
}
