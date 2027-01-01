//! A file or a stored object as an HTTP answer, whole or the part a `Range` header asks for.
//!
//! One range per request (`bytes=a-b`, `bytes=a-`, `bytes=-n`); a `Range` header that is
//! anything else, or that starts past the end, is answered with `416` and `Content-Range:
//! bytes */<size>`. The bodies are streamed: a film is tens of gigabytes. An S3 object is opened
//! with the range asked for, never read through from its start, so a seek near the end of a
//! film costs what it costs on a disk.

use std::io::SeekFrom;
use std::path::Path;

use axum::body::Body;
use axum::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG, RANGE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use ister_db::rows::Directory;
use ister_storage::{FileAccess, ObjectRef, ObjectStore, StorageError};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use crate::{FilesError, FilesResult};

/// The bytes `start..=end` of something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

impl ByteRange {
    pub fn length(&self) -> u64 {
        self.end - self.start + 1
    }

    /// The `Content-Range` of this part of `size` bytes.
    pub fn content_range(&self, size: u64) -> String {
        format!("bytes {}-{}/{size}", self.start, self.end)
    }
}

/// What a request asks of something of a known size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// No `Range` header.
    Whole,
    Part(ByteRange),
    /// A `Range` header that cannot be served: `416`.
    Unsatisfiable,
}

/// One range out of a `Range` header value; `None` when it is not one range of bytes, when it
/// starts past the end, or when there is nothing to take a range of (`size` 0). An end past the
/// last byte is cut back to it, a suffix longer than the whole is the whole.
pub fn parse_range(header: &str, size: u64) -> Option<ByteRange> {
    let spec = header.strip_prefix("bytes=")?;
    if header.contains(',') || size == 0 {
        return None;
    }
    let (start, end) = spec.trim().split_once('-')?;
    let (start, end) = (start.trim(), end.trim());
    if start.is_empty() {
        let suffix = end.parse::<i64>().ok().filter(|suffix| *suffix > 0)? as u64;
        return Some(ByteRange { start: size.saturating_sub(suffix), end: size - 1 });
    }
    let start = start.parse::<i64>().ok()?;
    let end = if end.is_empty() { size as i64 - 1 } else { end.parse::<i64>().ok()?.min(size as i64 - 1) };
    if start < 0 || start > end {
        return None;
    }
    Some(ByteRange { start: start as u64, end: end as u64 })
}

/// What the `Range` header of a request asks of `size` bytes.
pub fn asked(request: &HeaderMap, size: u64) -> Asked {
    match request.get(RANGE) {
        None => Asked::Whole,
        Some(value) => match value.to_str().ok().and_then(|header| parse_range(header, size)) {
            Some(range) => Asked::Part(range),
            None => Asked::Unsatisfiable,
        },
    }
}

/// The answer to a range that cannot be served.
pub fn unsatisfiable(size: u64) -> Response {
    let mut response = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
    set(response.headers_mut(), CONTENT_RANGE, &format!("bytes */{size}"));
    response
}

/// The status and headers of an answer with `range` out of `size` bytes (`None`: all of them),
/// around the body the caller has opened at the right place. `Content-Length` is what the body
/// must give.
pub fn answer(range: Option<ByteRange>, size: u64, content_type: &str, body: Body) -> Response {
    let mut response = body.into_response();
    *response.status_mut() = if range.is_some() { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK };
    let headers = response.headers_mut();
    headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    set(headers, CONTENT_TYPE, content_type);
    headers.insert(CONTENT_LENGTH, HeaderValue::from(range.map_or(size, |range| range.length())));
    if let Some(range) = range {
        set(headers, CONTENT_RANGE, &range.content_range(size));
    }
    response
}

/// A body of exactly `length` bytes out of a reader that stands at the first of them.
pub fn body_of(reader: impl AsyncRead + Send + 'static, length: u64) -> Body {
    Body::from_stream(ReaderStream::with_capacity(reader.take(length), 64 * 1024))
}

/// A file of this machine. `200` with the whole file, `206` with the one range asked for,
/// `416` when it cannot be satisfied; `Accept-Ranges`, `Content-Length` and `Content-Range` set.
/// [`FilesError::NotFound`] when there is no such regular file.
pub async fn file(path: &Path, content_type: &str, request: &HeaderMap) -> FilesResult<Response> {
    let metadata = match tokio::fs::metadata(path).await {
        Ok(metadata) if metadata.is_file() => metadata,
        _ => return Err(FilesError::NotFound),
    };
    let size = metadata.len();
    let range = match asked(request, size) {
        Asked::Unsatisfiable => return Ok(unsatisfiable(size)),
        Asked::Part(range) => Some(range),
        Asked::Whole => None,
    };
    let mut file = tokio::fs::File::open(path).await?;
    if let Some(range) = range.filter(|range| range.start > 0) {
        file.seek(SeekFrom::Start(range.start)).await?;
    }
    Ok(answer(range, size, content_type, body_of(file, range.map_or(size, |range| range.length()))))
}

/// A file of a directory, local or S3, by its stored path (`s3://bucket/key` for S3): as
/// [`file`], and for an S3 object with its `ETag`.
///
/// A range of an S3 object is asked of the store, as [`object`] does.
pub async fn stored(
    files: &FileAccess,
    directory: &Directory,
    path: &str,
    content_type: &str,
    request: &HeaderMap,
) -> FilesResult<Response> {
    if !ObjectRef::is_s3_uri(path) {
        return file(Path::new(path), content_type, request).await;
    }
    let store = files.store_of(directory).map_err(storage_error)?;
    let key = ObjectRef::parse(path).map_err(storage_error)?.key;
    object(store.as_ref(), &key, content_type, request, false).await
}

/// An object of a store, with the range asked for opened at the store. `head` answers with the
/// headers alone, without opening the object. [`FilesError::NotFound`] when there is none.
pub async fn object(
    store: &dyn ObjectStore,
    key: &str,
    content_type: &str,
    request: &HeaderMap,
    head: bool,
) -> FilesResult<Response> {
    let Some(stat) = store.stat(key).await.map_err(storage_error)? else {
        return Err(FilesError::NotFound);
    };
    let range = match asked(request, stat.size) {
        Asked::Unsatisfiable => return Ok(unsatisfiable(stat.size)),
        Asked::Part(range) => Some(range),
        Asked::Whole => None,
    };
    let length = range.map_or(stat.size, |range| range.length());
    let body = if head || length == 0 {
        Body::empty()
    } else {
        let (from, to) = range.map_or((0, stat.size - 1), |range| (range.start, range.end));
        body_of(store.open_range(key, from, Some(to)).await.map_err(storage_error)?.body, length)
    };
    let mut response = answer(range, stat.size, content_type, body);
    set_etag(response.headers_mut(), stat.etag.as_deref());
    Ok(response)
}

/// A failure of the storage as the client gets to see it: gone is `404`, a path that cannot be
/// right `400`, a node that is not set up for it `500`, and anything the disk or the bucket
/// could not do right now `503`.
pub fn storage_error(error: StorageError) -> FilesError {
    if error.is_not_found() {
        return FilesError::NotFound;
    }
    match error {
        StorageError::InvalidArgument(message) => FilesError::BadRequest(message),
        StorageError::Io(error) => FilesError::from(error),
        error @ (StorageError::S3 { .. } | StorageError::RangeNotSatisfiable { .. } | StorageError::Failed(_)) => {
            tracing::warn!("Request failed with I/O error: {error}");
            FilesError::Unavailable
        }
        other => FilesError::internal(other),
    }
}

/// The `ETag` of an object, quoted when the store gave it bare.
fn set_etag(headers: &mut HeaderMap, etag: Option<&str>) {
    if let Some(etag) = etag {
        let quoted = if etag.starts_with('"') { etag.to_string() } else { format!("\"{etag}\"") };
        set(headers, ETAG, &quoted);
    }
}

fn set(headers: &mut HeaderMap, name: axum::http::HeaderName, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.insert(name, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(start: u64, end: u64) -> Option<ByteRange> {
        Some(ByteRange { start, end })
    }

    #[test]
    fn one_range_of_bytes_is_understood() {
        assert_eq!(parse_range("bytes=0-99", 1000), range(0, 99));
        assert_eq!(parse_range("bytes=500-", 1000), range(500, 999));
        assert_eq!(parse_range("bytes=-100", 1000), range(900, 999));
        assert_eq!(parse_range("bytes= 2 - 5 ", 1000), range(2, 5));
        // an end past the last byte is cut back, a suffix longer than the whole is the whole
        assert_eq!(parse_range("bytes=990-2000", 1000), range(990, 999));
        assert_eq!(parse_range("bytes=-5000", 1000), range(0, 999));
    }

    #[test]
    fn anything_else_is_no_range() {
        for header in ["bytes=1000-", "bytes=5-2", "bytes=0-1,5-6", "items=0-5", "bytes=abc", "bytes=-0", "bytes=-"] {
            assert_eq!(parse_range(header, 1000), None, "{header}");
        }
        assert_eq!(parse_range("bytes=0-", 0), None);
    }

    #[tokio::test]
    async fn a_file_is_served_whole_in_part_or_not_at_all() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("film.mkv");
        std::fs::write(&path, b"0123456789").unwrap();

        let whole = file(&path, "video/x-matroska", &HeaderMap::new()).await.unwrap();
        assert_eq!(whole.status(), StatusCode::OK);
        assert_eq!(whole.headers()[ACCEPT_RANGES], "bytes");
        assert_eq!(whole.headers()[CONTENT_LENGTH], "10");
        assert_eq!(whole.headers()[CONTENT_TYPE], "video/x-matroska");
        assert_eq!(bytes(whole).await, b"0123456789");

        let part = file(&path, "video/x-matroska", &asking("bytes=2-5")).await.unwrap();
        assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(part.headers()[CONTENT_RANGE], "bytes 2-5/10");
        assert_eq!(part.headers()[CONTENT_LENGTH], "4");
        assert_eq!(bytes(part).await, b"2345");

        let tail = file(&path, "video/x-matroska", &asking("bytes=-3")).await.unwrap();
        assert_eq!(tail.headers()[CONTENT_RANGE], "bytes 7-9/10");
        assert_eq!(bytes(tail).await, b"789");

        let past = file(&path, "video/x-matroska", &asking("bytes=10-")).await.unwrap();
        assert_eq!(past.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(past.headers()[CONTENT_RANGE], "bytes */10");

        let missing = file(&tmp.path().join("gone.mkv"), "video/x-matroska", &HeaderMap::new()).await;
        assert!(matches!(missing, Err(FilesError::NotFound)));
        assert!(matches!(file(tmp.path(), "video/x-matroska", &HeaderMap::new()).await, Err(FilesError::NotFound)));
    }

    fn asking(range: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(RANGE, HeaderValue::from_str(range).unwrap());
        headers
    }

    async fn bytes(response: Response) -> Vec<u8> {
        axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap().to_vec()
    }
}
