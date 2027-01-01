//! The bytes behind an S3 directory, and the addresses and metadata of its objects.

use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures_util::stream::BoxStream;
use tokio::io::AsyncRead;

use crate::path_strings;
use crate::{Result, StorageError};

/// A stream of bytes whose reader owns it: an object's body, or what is to become one.
pub type Body = Pin<Box<dyn AsyncRead + Send>>;

pub fn body_from_bytes(bytes: impl Into<Vec<u8>>) -> Body {
    Box::pin(std::io::Cursor::new(bytes.into()))
}

pub fn empty_body() -> Body {
    Box::pin(tokio::io::empty())
}

/// An object address as stored in the database: `s3://bucket/key`. Directory roots are
/// `s3://bucket/prefix` (no trailing slash); the bucket root is `s3://bucket`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ObjectRef {
    pub bucket: String,
    pub key: String,
}

impl ObjectRef {
    pub const SCHEME: &'static str = "s3://";

    pub fn new(bucket: impl Into<String>, key: impl Into<String>) -> Self {
        Self { bucket: bucket.into(), key: key.into() }
    }

    pub fn is_s3_uri(path: &str) -> bool {
        path.starts_with(Self::SCHEME)
    }

    pub fn parse(uri: &str) -> Result<Self> {
        let Some(rest) = uri.strip_prefix(Self::SCHEME) else {
            return Err(StorageError::InvalidArgument(format!("Not an s3:// uri: {uri}")));
        };
        Ok(match rest.split_once('/') {
            Some((bucket, key)) => Self::new(bucket, key),
            None => Self::new(rest, ""),
        })
    }

    pub fn uri(&self) -> String {
        if self.key.is_empty() {
            format!("{}{}", Self::SCHEME, self.bucket)
        } else {
            format!("{}{}/{}", Self::SCHEME, self.bucket, self.key)
        }
    }

    /// Last segment of the key, i.e. the file name.
    pub fn file_name(&self) -> &str {
        path_strings::file_name(&self.key)
    }
}

impl std::fmt::Display for ObjectRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.uri())
    }
}

/// Metadata of one object, as returned by a HEAD or a listing. For a local file only the key
/// (its path), the size and the modification time are known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectStat {
    pub key: String,
    pub size: u64,
    pub last_modified: Option<DateTime<Utc>>,
    pub etag: Option<String>,
    pub content_type: Option<String>,
}

/// A (partial) object body. `start`/`end` are the inclusive byte offsets actually served,
/// `total_size` the object's full length: enough to build a `Content-Range`. Signed, because
/// an empty object served whole ends at -1.
pub struct RangedObject {
    pub body: Body,
    pub start: i64,
    pub end: i64,
    pub total_size: i64,
    pub etag: Option<String>,
    pub content_type: Option<String>,
}

impl RangedObject {
    pub fn length(&self) -> i64 {
        self.end - self.start + 1
    }

    pub fn partial(&self) -> bool {
        self.start != 0 || self.end != self.total_size - 1
    }
}

impl std::fmt::Debug for RangedObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RangedObject")
            .field("start", &self.start)
            .field("end", &self.end)
            .field("total_size", &self.total_size)
            .field("etag", &self.etag)
            .field("content_type", &self.content_type)
            .finish_non_exhaustive()
    }
}

/// One level of a bucket: the objects directly under a prefix and the child "directories"
/// (common prefixes, without trailing slash).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Listing {
    pub objects: Vec<ObjectStat>,
    pub child_prefixes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadedPart {
    pub part_number: i32,
    pub etag: String,
}

impl UploadedPart {
    pub fn new(part_number: i32, etag: impl Into<String>) -> Self {
        Self { part_number, etag: etag.into() }
    }
}

/// One instance per configured connection, bound to one bucket; keys are bucket-relative (no
/// leading slash). Paths stored in the database are `s3://bucket/key` ([`ObjectRef`]);
/// [`ObjectStore::uri`] / [`ObjectRef::parse`] convert.
#[async_trait]
pub trait ObjectStore: Send + Sync {
    fn bucket(&self) -> &str;

    /// Every object under `prefix`, recursively, lazily paginated.
    fn list(&self, prefix: &str) -> BoxStream<'static, Result<ObjectStat>>;

    /// One level: the objects directly under `prefix` and the child prefixes. `prefix` must end
    /// with `/` or be empty.
    async fn list_shallow(&self, prefix: &str) -> Result<Listing>;

    async fn stat(&self, key: &str) -> Result<Option<ObjectStat>>;

    /// The whole object.
    async fn open(&self, key: &str) -> Result<Body>;

    /// Bytes `from..=to_inclusive`; without an end, to the end of the object.
    async fn open_range(&self, key: &str, from: u64, to_inclusive: Option<u64>) -> Result<RangedObject>;

    async fn put_file(&self, key: &str, file: &Path, content_type: Option<&str>) -> Result<()>;

    async fn put(&self, key: &str, body: Body, length: u64, content_type: Option<&str>) -> Result<()>;

    /// Starts assembling `key` from parts: the way to write an object whose total size exceeds
    /// a single put (5 GB) or that arrives in pieces over time. Nothing is visible under `key`
    /// until [`ObjectStore::complete_multipart_upload`]. Returns the upload id the other
    /// multipart calls need.
    async fn create_multipart_upload(&self, key: &str, content_type: Option<&str>) -> Result<String>;

    /// Stores part `part_number` (1-based); sending a number again replaces that part. Every
    /// part but the last must be at least 5 MiB. The body is streamed, so a failed call cannot
    /// be retried by the store itself: the caller sends the part again. Returns the part's
    /// ETag, needed to complete the upload.
    async fn upload_part(&self, key: &str, upload_id: &str, part_number: i32, body: Body, length: u64)
    -> Result<String>;

    async fn complete_multipart_upload(&self, key: &str, upload_id: &str, parts: &[UploadedPart]) -> Result<()>;

    /// Discards the upload and its stored parts; a no-op when it is already gone. Whoever
    /// starts an upload must remember its key and id to be able to do this: listing pending
    /// uploads is no substitute, MinIO for one only answers that for an exact object key.
    async fn abort_multipart_upload(&self, key: &str, upload_id: &str) -> Result<()>;

    /// Whether an object was deleted.
    async fn delete(&self, key: &str) -> Result<bool>;

    async fn copy_to_local(&self, key: &str, target: &Path) -> Result<()>;

    /// A URL that grants read access to the object for `ttl` without further credentials.
    async fn presign_get(&self, key: &str, ttl: Duration) -> Result<String>;

    fn uri(&self, key: &str) -> String {
        ObjectRef::new(self.bucket(), key).uri()
    }
}
