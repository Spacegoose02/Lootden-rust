//! Resuming downloads to `<dest>.part` (TS `downloader.ts`).

use std::path::Path;

use tokio::io::AsyncWriteExt;

use super::throttle::RateLimiter;
use super::{Error, Result, Signal, aborted};
use crate::Client;

pub struct Download<'a> {
    pub client: &'a Client,
    pub url: String,
    pub dest: &'a Path,
    pub expected_size: u64,
    pub signal: Option<&'a Signal>,
    /// The PC's download speed limit, shared by every download.
    pub limiter: Option<&'a RateLimiter>,
}

async fn size_of(p: &Path) -> Option<u64> {
    tokio::fs::metadata(p).await.ok().map(|m| m.len())
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Downloads to "<dest>.part" and renames on completion. An existing .part file is resumed
/// with a Range request, so an interrupted 80 GB download picks up where it stopped. Answers
/// false when the file was already complete. `progress` gets (received, total).
///
/// The server's ETag is kept beside the .part file ("<dest>.part.etag") and sent as If-Range
/// when resuming: if the file was replaced in between, the server sends all of the new one
/// instead of a tail that doesn't belong to the bytes already here.
pub async fn download_file(d: &Download<'_>, progress: &mut (dyn FnMut(u64, u64) + Send)) -> Result<bool> {
    let dest = d.dest;
    let expected = d.expected_size;
    if size_of(dest).await == Some(expected) {
        return Ok(false);
    }
    if let Some(dir) = dest.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let mut part = dest.as_os_str().to_owned();
    part.push(".part");
    let part = std::path::PathBuf::from(part);
    let etag_path = etag_path(&part);

    for _attempt in 0..2 {
        let mut offset = size_of(&part).await.unwrap_or(0);
        if offset > expected {
            tokio::fs::remove_file(&part).await?;
            offset = 0;
        }
        if offset < expected || expected == 0 {
            let mut req = d.client.get_url(&d.url);
            if offset > 0 {
                req = req.header(reqwest::header::RANGE, format!("bytes={offset}-"));
                let etag = tokio::fs::read_to_string(&etag_path).await.unwrap_or_default();
                if !etag.trim().is_empty() {
                    req = req.header(reqwest::header::IF_RANGE, etag.trim());
                }
            }
            let mut res = tokio::select! {
                r = req.send() => r?,
                r = aborted(d.signal) => return Err(Error::Aborted(r)),
            };
            if res.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
                // The server's copy changed under us; start over.
                let _ = tokio::fs::remove_file(&part).await;
                let _ = tokio::fs::remove_file(&etag_path).await;
                continue;
            }
            if !res.status().is_success() {
                return Err(Error::failed(format!(
                    "Download failed with {} for {}",
                    res.status().as_u16(),
                    file_name(dest)
                )));
            }
            let resumed = res.status() == reqwest::StatusCode::PARTIAL_CONTENT;
            if !resumed {
                offset = 0;
                // A fresh start: remember which version of the file these bytes are from.
                match res.headers().get(reqwest::header::ETAG).and_then(|v| v.to_str().ok()) {
                    Some(fresh) => {
                        let _ = tokio::fs::write(&etag_path, fresh).await;
                    }
                    None => {
                        let _ = tokio::fs::remove_file(&etag_path).await;
                    }
                }
            }
            let mut received = offset;
            progress(received, expected);
            let mut file = tokio::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .append(resumed)
                .truncate(!resumed)
                .open(&part)
                .await?;
            loop {
                let chunk = tokio::select! {
                    c = res.chunk() => c?,
                    r = aborted(d.signal) => {
                        file.flush().await?;
                        return Err(Error::Aborted(r));
                    }
                };
                let Some(chunk) = chunk else { break };
                if let Some(l) = d.limiter {
                    tokio::select! {
                        _ = l.take(chunk.len()) => {},
                        r = aborted(d.signal) => {
                            file.flush().await?;
                            return Err(Error::Aborted(r));
                        }
                    }
                }
                file.write_all(&chunk).await?;
                received += chunk.len() as u64;
                progress(received, expected);
            }
            file.flush().await?;
            drop(file);
        }
        let final_size = size_of(&part).await;
        if final_size != Some(expected) {
            return Err(Error::failed(format!(
                "Size mismatch for {}: expected {expected}, got {}. Run install again to resume.",
                file_name(dest),
                final_size.map(|n| n.to_string()).unwrap_or_else(|| "null".into())
            )));
        }
        tokio::fs::rename(&part, dest).await?;
        let _ = tokio::fs::remove_file(&etag_path).await;
        return Ok(true);
    }
    Err(Error::failed(format!(
        "Download failed with 416 for {}",
        file_name(dest)
    )))
}

/// Where the ETag of a ".part" file's bytes is kept: "<dest>.part.etag".
pub fn etag_path(part: &Path) -> std::path::PathBuf {
    let mut p = part.as_os_str().to_owned();
    p.push(".etag");
    p.into()
}
