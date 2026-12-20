//! Taking an upload's body onto disk through a `.part` file, with a size limit.

use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;

/// `<target>.part`, where an upload is written before it is known to be whole.
pub fn part_of(target: &Path) -> PathBuf {
    PathBuf::from(format!("{}.part", target.display()))
}

/// Writes the body to `part`, refusing more than `max` bytes with `too_big`; returns the size.
/// The part file is removed when anything goes wrong.
pub async fn receive(
    mut body: axum::body::BodyDataStream,
    part: &Path,
    max: u64,
    too_big: &str,
) -> Result<u64, String> {
    let result = async {
        let mut out = tokio::fs::File::create(part).await.map_err(|e| e.to_string())?;
        let mut size = 0u64;
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|e| e.to_string())?;
            size += chunk.len() as u64;
            if size > max {
                return Err(too_big.to_string());
            }
            out.write_all(&chunk).await.map_err(|e| e.to_string())?;
        }
        out.flush().await.map_err(|e| e.to_string())?;
        Ok(size)
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(part).await;
    }
    result
}

/// Keeps only web addresses (http or https) as a mod's source, as `new URL(s).toString()` writes them.
pub fn clean_source(input: Option<&str>) -> Option<String> {
    let s = input.unwrap_or("").trim();
    if s.is_empty() {
        return None;
    }
    let u = url::Url::parse(s).ok()?;
    matches!(u.scheme(), "https" | "http").then(|| u.as_str().chars().take(500).collect())
}

/// A stored file name: anything but `[\w.() -]` becomes "_" (runs of them, one "_").
pub fn stored_name(file_name: &str) -> String {
    let mut out = String::new();
    let mut odd = false;
    for c in file_name.chars() {
        if c.is_ascii_alphanumeric() || "_.() -".contains(c) {
            out.push(c);
            odd = false;
        } else if !odd {
            out.push('_');
            odd = true;
        }
    }
    format!(
        "{}-{out}",
        crate::emulation::bios::hex(&crate::auth::random_bytes::<6>())
    )
}
