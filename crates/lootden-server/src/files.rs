//! Game file downloads for clients, with byte ranges so an interrupted download resumes where
//! it stopped: port of the files route and `parseRange` in packages/server/src/routes/games.ts.

use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use crate::http::{AppError, uri_component};
use crate::scanner::resolve_game_file;
use crate::{AppState, Principal};

pub fn routes() -> Router<AppState> {
    // The trailing /{name} form lets in-browser emulators see the file's extension.
    Router::new()
        .route("/api/games/{id}/files/{index}", get(file))
        .route("/api/games/{id}/files/{index}/{name}", get(file_named))
}

/// A `Range` header's meaning for a file of `size` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    /// No range, or one we don't serve (several ranges, other units): send the whole file.
    Full,
    /// Bytes `start..=end`.
    Part { start: u64, end: u64 },
    /// Can't be satisfied: 416.
    Invalid,
}

/// Parses a single `bytes=start-end` range, as the TS `parseRange` does.
pub fn parse_range(header: Option<&str>, size: u64) -> ByteRange {
    let Some(h) = header.filter(|h| !h.is_empty()) else {
        return ByteRange::Full;
    };
    let Some((s, e)) = h.strip_prefix("bytes=").and_then(|r| r.split_once('-')) else {
        return ByteRange::Full;
    };
    let digits = |x: &str| x.bytes().all(|b| b.is_ascii_digit());
    if !digits(s) || !digits(e) {
        return ByteRange::Full;
    }
    // Past u64, a number is bigger than any file (JS reads it as a huge float).
    let num = |x: &str| x.parse::<u64>().unwrap_or(u64::MAX);
    let (start, end) = if s.is_empty() {
        if e.is_empty() {
            return ByteRange::Invalid;
        }
        let suffix = num(e);
        if suffix == 0 {
            return ByteRange::Invalid;
        }
        (size.saturating_sub(suffix), size.wrapping_sub(1))
    } else {
        let start = num(s);
        let end = if e.is_empty() {
            size.wrapping_sub(1)
        } else {
            num(e).min(size.wrapping_sub(1))
        };
        (start, end)
    };
    if size == 0 || start >= size || start > end {
        return ByteRange::Invalid;
    }
    ByteRange::Part { start, end }
}

async fn file(
    State(state): State<AppState>,
    p: Principal,
    Path((id, index)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    serve(state, p, id, index, headers).await
}

async fn file_named(
    State(state): State<AppState>,
    p: Principal,
    Path((id, index, _name)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    serve(state, p, id, index, headers).await
}

/// A file's version for ETag and If-Range: its size and modification time (whole milliseconds, as
/// TS `fileEtag` floors `mtimeMs`), so a replaced file gets a new one.
pub fn file_etag(size: u64, modified: Option<std::time::SystemTime>) -> String {
    let ms = modified
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis());
    format!("\"{size:x}-{ms:x}\"")
}

/// `Number(index)` for the index forms clients send ("3", " 3", "3.0").
fn file_index(s: &str) -> Option<usize> {
    let n: f64 = s.trim().parse().ok()?;
    (n >= 0.0 && n.fract() == 0.0 && n < usize::MAX as f64).then_some(n as usize)
}

async fn serve(
    state: AppState,
    p: Principal,
    id: String,
    index: String,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    // Kid profiles cannot download games that are not known to be kid-safe.
    let game = state.visible_game(&p, id).await?;
    let not_found = || AppError::NotFound("File not found".into());
    let entry = file_index(&index)
        .and_then(|i| game.files.get(i))
        .ok_or_else(not_found)?;
    let full = resolve_game_file(
        state.library.games_dir(),
        game.summary.layout,
        &game.summary.source,
        &entry.path,
    )
    .ok_or_else(|| AppError::Internal(anyhow::anyhow!("Path escapes the games folder")))?;
    let gone = || AppError::NotFound("File is gone from disk; rescan the library".into());
    let mut f = tokio::fs::File::open(&full).await.map_err(|_| gone())?;
    let meta = f.metadata().await.map_err(|_| gone())?;
    let size = meta.len();
    let etag = file_etag(size, meta.modified().ok());

    let name = entry.path.rsplit('/').next().unwrap_or(&entry.path);
    let mut res = Response::builder()
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, &etag)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&format!("attachment; filename*=UTF-8''{}", uri_component(name)))
                .map_err(|e| AppError::Internal(e.into()))?,
        );
    // If-Range: a PC resuming a download of a file that has since been replaced gets the whole
    // new file, not the new file's tail glued onto the old one's head.
    let if_range = headers
        .get(header::IF_RANGE)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty());
    let range = if if_range.is_some_and(|v| v != etag) {
        ByteRange::Full
    } else {
        parse_range(headers.get(header::RANGE).and_then(|v| v.to_str().ok()), size)
    };
    let body = match range {
        ByteRange::Invalid => {
            return Ok((
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{size}"))],
            )
                .into_response());
        }
        ByteRange::Part { start, end } => {
            f.seek(std::io::SeekFrom::Start(start))
                .await
                .map_err(|e| AppError::Internal(e.into()))?;
            let len = end - start + 1;
            res = res
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"))
                .header(header::CONTENT_LENGTH, len);
            Body::from_stream(ReaderStream::with_capacity(f.take(len), 256 * 1024))
        }
        ByteRange::Full => {
            res = res.header(header::CONTENT_LENGTH, size);
            Body::from_stream(ReaderStream::with_capacity(f, 256 * 1024))
        }
    };
    res.body(body).map_err(|e| AppError::Internal(e.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_open_closed_suffix_and_invalid_ranges() {
        // server.test.ts "parseRange".
        assert_eq!(parse_range(Some("bytes=2-"), 10), ByteRange::Part { start: 2, end: 9 });
        assert_eq!(parse_range(Some("bytes=2-4"), 10), ByteRange::Part { start: 2, end: 4 });
        assert_eq!(parse_range(Some("bytes=-3"), 10), ByteRange::Part { start: 7, end: 9 });
        assert_eq!(parse_range(Some("bytes=10-"), 10), ByteRange::Invalid);
        assert_eq!(parse_range(None, 10), ByteRange::Full);
        // And the rest of the TS function's branches.
        assert_eq!(
            parse_range(Some("bytes=2-99"), 10),
            ByteRange::Part { start: 2, end: 9 }
        );
        assert_eq!(parse_range(Some("bytes=-30"), 10), ByteRange::Part { start: 0, end: 9 });
        assert_eq!(parse_range(Some("bytes=-"), 10), ByteRange::Invalid);
        assert_eq!(parse_range(Some("bytes=-0"), 10), ByteRange::Invalid);
        assert_eq!(parse_range(Some("bytes=5-2"), 10), ByteRange::Invalid);
        assert_eq!(
            parse_range(Some("bytes=0-1,4-5"), 10),
            ByteRange::Full,
            "several ranges: whole file"
        );
        assert_eq!(parse_range(Some("items=0-1"), 10), ByteRange::Full);
        assert_eq!(parse_range(Some("bytes=0-"), 0), ByteRange::Invalid);
        assert_eq!(
            parse_range(Some("bytes=99999999999999999999999-"), 10),
            ByteRange::Invalid
        );
    }

    #[test]
    fn reads_indexes_like_number() {
        assert_eq!(file_index("3"), Some(3));
        assert_eq!(file_index("3.0"), Some(3));
        assert_eq!(file_index("x"), None);
        assert_eq!(file_index("-1"), None);
        assert_eq!(file_index("1.5"), None);
    }
}
