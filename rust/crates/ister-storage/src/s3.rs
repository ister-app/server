//! [`ObjectStore`] on the AWS SDK. Works against AWS (no endpoint) and any S3-compatible server
//! (endpoint override + path-style; flexible checksums are only sent when the server requires
//! them, which keeps MinIO/Garage/Ceph happy).

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Mutex;
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use aws_config::default_provider::credentials::DefaultCredentialsChain;
use aws_sdk_s3::Client;
use aws_sdk_s3::config::timeout::TimeoutConfig;
use aws_sdk_s3::config::{
    BehaviorVersion, Credentials, ProvideCredentials, Region, RequestChecksumCalculation,
    ResponseChecksumValidation, SharedCredentialsProvider,
};
use aws_sdk_s3::error::{ProvideErrorMetadata, SdkError};
use aws_sdk_s3::presigning::PresigningConfig;
use aws_sdk_s3::primitives::{ByteStream, SdkBody};
use aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart, Object};
use bytes::{BufMut, Bytes, BytesMut};
use chrono::{DateTime, Utc};
use futures_util::stream::{self, BoxStream, StreamExt, TryStreamExt};
use tokio::io::AsyncWriteExt;
use tokio::sync::OnceCell;

use crate::config::S3Connection;
use crate::object_store::{Body, Listing, ObjectStat, ObjectStore, RangedObject, UploadedPart};
use crate::path_strings::is_blank;
use crate::{Result, StorageError};

pub struct S3ObjectStore {
    client: Client,
    bucket: String,
    name: String,
}

impl S3ObjectStore {
    /// Builds the client; nothing is sent until the first call.
    pub fn new(connection: &S3Connection) -> Result<Self> {
        let name = connection.name.clone().unwrap_or_default();
        let bucket = connection.bucket.clone().unwrap_or_default();
        if is_blank(&connection.region) {
            return Err(StorageError::State(format!("app.ister.s3.connections[{name}].region must not be blank")));
        }
        let region = Region::new(connection.region.clone());
        let mut builder = aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(region.clone())
            .credentials_provider(credentials(connection, region))
            .force_path_style(connection.path_style)
            .timeout_config(
                TimeoutConfig::builder()
                    .connect_timeout(Duration::from_secs(10))
                    .read_timeout(Duration::from_secs(5 * 60))
                    .build(),
            );
        if let Some(endpoint) = connection.endpoint.as_deref().filter(|endpoint| !is_blank(endpoint)) {
            builder = builder
                .endpoint_url(endpoint)
                .request_checksum_calculation(RequestChecksumCalculation::WhenRequired)
                .response_checksum_validation(ResponseChecksumValidation::WhenRequired);
        }
        Ok(Self { client: Client::from_conf(builder.build()), bucket, name })
    }

    /// The name of the connection this store was built from.
    pub fn name(&self) -> &str {
        &self.name
    }

    fn failure<E>(&self, what: &str, key: &str, error: SdkError<E>) -> StorageError
    where
        E: std::error::Error + Send + Sync + 'static,
    {
        StorageError::s3(format!("S3 {what} failed for {}", self.uri(key)), error)
    }
}

fn credentials(connection: &S3Connection, region: Region) -> SharedCredentialsProvider {
    match connection.access_key.as_deref().filter(|key| !is_blank(key)) {
        Some(access_key) => SharedCredentialsProvider::new(Credentials::new(
            access_key,
            connection.secret_key.clone().unwrap_or_default(),
            None,
            None,
            "app.ister.s3.connections",
        )),
        // AWS: instance profile / env / ~/.aws; the usual chain
        None => SharedCredentialsProvider::new(DefaultChain { region, chain: OnceCell::new() }),
    }
}

/// The default chain, put together at the first request that needs credentials: building it
/// reads the environment and profile files, which a client that never talks should not do.
#[derive(Debug)]
struct DefaultChain {
    region: Region,
    chain: OnceCell<DefaultCredentialsChain>,
}

impl ProvideCredentials for DefaultChain {
    fn provide_credentials<'a>(&'a self) -> aws_credential_types::provider::future::ProvideCredentials<'a>
    where
        Self: 'a,
    {
        aws_credential_types::provider::future::ProvideCredentials::new(async move {
            let chain = self
                .chain
                .get_or_init(|| DefaultCredentialsChain::builder().region(self.region.clone()).build())
                .await;
            chain.provide_credentials().await
        })
    }
}

fn status<E>(error: &SdkError<E>) -> Option<u16> {
    error.raw_response().map(|response| response.status().as_u16())
}

fn timestamp(value: Option<&aws_sdk_s3::primitives::DateTime>) -> Option<DateTime<Utc>> {
    value.and_then(|t| DateTime::from_timestamp(t.secs(), t.subsec_nanos()))
}

fn to_stat(object: &Object) -> ObjectStat {
    ObjectStat {
        key: object.key().unwrap_or_default().to_string(),
        size: object.size().map_or(0, |size| size.max(0) as u64),
        last_modified: timestamp(object.last_modified()),
        etag: object.e_tag().map(str::to_string),
        content_type: None,
    }
}

/// An upload body read from a stream, as far as the announced length goes. The reader sits in a
/// mutex only to make the body shareable between threads, which the client asks of it; it is
/// never locked, the one poller has it exclusively.
struct ReaderBody {
    reader: Mutex<Body>,
    remaining: u64,
}

const READ_CHUNK: usize = 64 * 1024;

impl http_body::Body for ReaderBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<http_body::Frame<Bytes>, std::io::Error>>> {
        let this = self.get_mut();
        if this.remaining == 0 {
            return Poll::Ready(None);
        }
        let reader = this.reader.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner());
        let capacity = READ_CHUNK.min(usize::try_from(this.remaining).unwrap_or(READ_CHUNK));
        let mut buffer = BytesMut::with_capacity(capacity);
        // Never past the announced length: what follows in the stream is not this body's.
        let mut limited = (&mut buffer).limit(capacity);
        match tokio_util::io::poll_read_buf(reader.as_mut(), cx, &mut limited) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Some(Err(error))),
            Poll::Ready(Ok(0)) => Poll::Ready(Some(Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!("body ended {} bytes short", this.remaining),
            )))),
            Poll::Ready(Ok(read)) => {
                this.remaining -= read as u64;
                Poll::Ready(Some(Ok(http_body::Frame::data(buffer.freeze()))))
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.remaining == 0
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact(self.remaining)
    }
}

fn streamed(body: Body, length: u64) -> ByteStream {
    ByteStream::new(SdkBody::from_body_1_x(ReaderBody { reader: Mutex::new(body), remaining: length }))
}

fn content_length(length: u64) -> i64 {
    i64::try_from(length).unwrap_or(i64::MAX)
}

fn part_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    target.with_file_name(name)
}

#[async_trait]
impl ObjectStore for S3ObjectStore {
    fn bucket(&self) -> &str {
        &self.bucket
    }

    fn list(&self, prefix: &str) -> BoxStream<'static, Result<ObjectStat>> {
        let client = self.client.clone();
        let bucket = self.bucket.clone();
        let prefix = prefix.to_string();
        let uri = self.uri(&prefix);
        // The state is the continuation token of the next page; `None` once the last one is out.
        stream::try_unfold(Some(None::<String>), move |state| {
            let client = client.clone();
            let bucket = bucket.clone();
            let prefix = prefix.clone();
            let uri = uri.clone();
            async move {
                let Some(token) = state else { return Ok::<_, StorageError>(None) };
                let page = client
                    .list_objects_v2()
                    .bucket(bucket)
                    .prefix(prefix)
                    .set_continuation_token(token)
                    .send()
                    .await
                    .map_err(|e| StorageError::s3(format!("S3 list failed for {uri}"), e))?;
                let objects: Vec<Result<ObjectStat>> = page.contents().iter().map(|o| Ok(to_stat(o))).collect();
                let next = match page.next_continuation_token() {
                    Some(token) if page.is_truncated() == Some(true) => Some(Some(token.to_string())),
                    _ => None,
                };
                Ok(Some((stream::iter(objects), next)))
            }
        })
        .try_flatten()
        .boxed()
    }

    async fn list_shallow(&self, prefix: &str) -> Result<Listing> {
        let mut listing = Listing::default();
        let mut token: Option<String> = None;
        loop {
            let page = self
                .client
                .list_objects_v2()
                .bucket(&self.bucket)
                .prefix(prefix)
                .delimiter("/")
                .set_continuation_token(token)
                .send()
                .await
                .map_err(|e| self.failure("list", prefix, e))?;
            listing.objects.extend(
                page.contents()
                    .iter()
                    // the "directory marker" object some tools create for the prefix itself
                    .filter(|o| o.key() != Some(prefix))
                    .map(to_stat),
            );
            listing.child_prefixes.extend(
                page.common_prefixes()
                    .iter()
                    .filter_map(|cp| cp.prefix())
                    .map(|p| p.strip_suffix('/').unwrap_or(p).to_string()),
            );
            token = match page.next_continuation_token() {
                Some(next) if page.is_truncated() == Some(true) => Some(next.to_string()),
                _ => return Ok(listing),
            };
        }
    }

    async fn stat(&self, key: &str) -> Result<Option<ObjectStat>> {
        match self.client.head_object().bucket(&self.bucket).key(key).send().await {
            Ok(head) => Ok(Some(ObjectStat {
                key: key.to_string(),
                size: head.content_length().map_or(0, |size| size.max(0) as u64),
                last_modified: timestamp(head.last_modified()),
                etag: head.e_tag().map(str::to_string),
                content_type: head.content_type().map(str::to_string),
            })),
            Err(error) if status(&error) == Some(404) => Ok(None),
            Err(error) => Err(self.failure("head", key, error)),
        }
    }

    async fn open(&self, key: &str) -> Result<Body> {
        match self.client.get_object().bucket(&self.bucket).key(key).send().await {
            Ok(object) => Ok(Box::pin(object.body.into_async_read())),
            Err(error) if error.code() == Some("NoSuchKey") => Err(StorageError::NotFound(self.uri(key))),
            Err(error) => Err(self.failure("get", key, error)),
        }
    }

    async fn open_range(&self, key: &str, from: u64, to_inclusive: Option<u64>) -> Result<RangedObject> {
        let range = match to_inclusive {
            Some(to) => format!("bytes={from}-{to}"),
            None => format!("bytes={from}-"),
        };
        let response = match self.client.get_object().bucket(&self.bucket).key(key).range(&range).send().await {
            Ok(response) => response,
            Err(error) if error.code() == Some("NoSuchKey") => return Err(StorageError::NotFound(self.uri(key))),
            Err(error) if status(&error) == Some(416) => {
                return Err(StorageError::RangeNotSatisfiable { uri: self.uri(key), range });
            }
            Err(error) => return Err(self.failure("ranged get", key, error)),
        };
        let (start, end, total_size) = match response.content_range().and_then(parse_content_range) {
            Some(served) => served,
            // server ignored the range (e.g. whole object requested from 0)
            None => {
                let total = response.content_length().unwrap_or(0);
                (0, total - 1, total)
            }
        };
        Ok(RangedObject {
            start,
            end,
            total_size,
            etag: response.e_tag().map(str::to_string),
            content_type: response.content_type().map(str::to_string),
            body: Box::pin(response.body.into_async_read()),
        })
    }

    async fn put_file(&self, key: &str, file: &Path, content_type: Option<&str>) -> Result<()> {
        let body = ByteStream::from_path(file)
            .await
            .map_err(|e| StorageError::s3(format!("S3 put failed for {}", self.uri(key)), e))?;
        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .set_content_type(content_type.map(str::to_string))
            .body(body)
            .send()
            .await
            .map_err(|e| self.failure("put", key, e))?;
        Ok(())
    }

    async fn put(&self, key: &str, body: Body, length: u64, content_type: Option<&str>) -> Result<()> {
        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .set_content_type(content_type.map(str::to_string))
            .content_length(content_length(length))
            .body(streamed(body, length))
            .send()
            .await
            .map_err(|e| self.failure("put", key, e))?;
        Ok(())
    }

    async fn create_multipart_upload(&self, key: &str, content_type: Option<&str>) -> Result<String> {
        let created = self
            .client
            .create_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .set_content_type(content_type.map(str::to_string))
            .send()
            .await
            .map_err(|e| self.failure("multipart create", key, e))?;
        created.upload_id().map(str::to_string).ok_or_else(|| {
            StorageError::Failed(format!("S3 multipart create for {} answered without an upload id", self.uri(key)))
        })
    }

    async fn upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: i32,
        body: Body,
        length: u64,
    ) -> Result<String> {
        let uploaded = self
            .client
            .upload_part()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .part_number(part_number)
            .content_length(content_length(length))
            .body(streamed(body, length))
            .send()
            .await
            .map_err(|e| StorageError::s3(format!("S3 part {part_number} failed for {}", self.uri(key)), e))?;
        Ok(uploaded.e_tag().unwrap_or_default().to_string())
    }

    async fn complete_multipart_upload(&self, key: &str, upload_id: &str, parts: &[UploadedPart]) -> Result<()> {
        // S3 rejects a part list that is not in ascending order.
        let mut sorted: Vec<&UploadedPart> = parts.iter().collect();
        sorted.sort_by_key(|part| part.part_number);
        let completed = sorted
            .into_iter()
            .map(|part| CompletedPart::builder().part_number(part.part_number).e_tag(&part.etag).build())
            .collect();
        self.client
            .complete_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .multipart_upload(CompletedMultipartUpload::builder().set_parts(Some(completed)).build())
            .send()
            .await
            .map_err(|e| self.failure("multipart complete", key, e))?;
        Ok(())
    }

    async fn abort_multipart_upload(&self, key: &str, upload_id: &str) -> Result<()> {
        match self.client.abort_multipart_upload().bucket(&self.bucket).key(key).upload_id(upload_id).send().await {
            Ok(_) => Ok(()),
            // already completed or aborted
            Err(error) if error.code() == Some("NoSuchUpload") => Ok(()),
            Err(error) => Err(self.failure("multipart abort", key, error)),
        }
    }

    async fn delete(&self, key: &str) -> Result<bool> {
        if self.stat(key).await?.is_none() {
            return Ok(false);
        }
        self.client
            .delete_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .map_err(|e| self.failure("delete", key, e))?;
        Ok(true)
    }

    async fn copy_to_local(&self, key: &str, target: &Path) -> Result<()> {
        let tmp = part_path(target);
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        crate::fs_util::delete_if_exists(&tmp).await?;
        let downloaded = async {
            let object = match self.client.get_object().bucket(&self.bucket).key(key).send().await {
                Ok(object) => object,
                Err(error) if error.code() == Some("NoSuchKey") => {
                    return Err(StorageError::NotFound(self.uri(key)));
                }
                Err(error) => return Err(self.failure("download", key, error)),
            };
            let mut file = tokio::fs::File::create(&tmp).await?;
            let mut body = object.body.into_async_read();
            tokio::io::copy(&mut body, &mut file).await.map_err(|e| {
                StorageError::s3(format!("S3 download failed for {}", self.uri(key)), e)
            })?;
            file.flush().await?;
            drop(file);
            tokio::fs::rename(&tmp, target).await?;
            Ok(())
        }
        .await;
        if downloaded.is_err() {
            let _ = tokio::fs::remove_file(&tmp).await;
        }
        downloaded
    }

    async fn presign_get(&self, key: &str, ttl: Duration) -> Result<String> {
        let config = PresigningConfig::expires_in(ttl)
            .map_err(|e| StorageError::s3(format!("S3 presign failed for {}", self.uri(key)), e))?;
        let request = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .presigned(config)
            .await
            .map_err(|e| self.failure("presign", key, e))?;
        Ok(request.uri().to_string())
    }
}

/// `bytes 0-99/1234` → (0, 99, 1234).
fn parse_content_range(value: &str) -> Option<(i64, i64, i64)> {
    let (served, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = served.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_content_range_names_what_was_served() {
        assert_eq!(parse_content_range("bytes 0-99/1234"), Some((0, 99, 1234)));
        assert_eq!(parse_content_range("bytes 7-9/10"), Some((7, 9, 10)));
        assert_eq!(parse_content_range("items 0-99/1234"), None);
        assert_eq!(parse_content_range("bytes */1234"), None);
    }

    #[test]
    fn a_download_is_staged_next_to_its_target() {
        assert_eq!(part_path(Path::new("/scratch/ab/Book.epub")), PathBuf::from("/scratch/ab/Book.epub.part"));
    }

    #[tokio::test]
    async fn an_upload_body_stops_at_the_announced_length() {
        use http_body::Body as _;
        let mut body = ReaderBody { reader: Mutex::new(crate::body_from_bytes(b"0123456789".to_vec())), remaining: 4 };
        assert_eq!(body.size_hint().exact(), Some(4));
        let frame = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await.unwrap().unwrap();
        assert_eq!(frame.into_data().unwrap(), Bytes::from_static(b"0123"));
        assert!(body.is_end_stream());
        assert!(std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await.is_none());
    }

    #[tokio::test]
    async fn an_upload_body_that_ends_early_is_an_error() {
        use http_body::Body as _;
        let mut body = ReaderBody { reader: Mutex::new(crate::body_from_bytes(b"01".to_vec())), remaining: 4 };
        let first = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await.unwrap().unwrap();
        assert_eq!(first.into_data().unwrap(), Bytes::from_static(b"01"));
        let second = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await.unwrap();
        assert_eq!(second.unwrap_err().kind(), std::io::ErrorKind::UnexpectedEof);
    }
}
