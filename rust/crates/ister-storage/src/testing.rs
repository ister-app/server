//! What the tests of this crate share: directory rows that exist only in memory, and a store
//! that records what was asked of it and answers what the test told it to.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use futures_util::stream::{self, BoxStream, StreamExt};
use ister_db::rows::Directory;
use tokio::io::AsyncReadExt;
use uuid::Uuid;

use crate::directories::{STORAGE_LOCAL, STORAGE_S3, TYPE_LIBRARY};
use crate::object_store::{Body, Listing, ObjectRef, ObjectStat, ObjectStore, RangedObject, UploadedPart};
use crate::registry::ObjectStoreRegistry;
use crate::{Result, StorageError};

pub(crate) fn local_directory(name: &str, path: &str) -> Directory {
    Directory {
        id: Uuid::new_v4(),
        date_created: DateTime::<Utc>::default(),
        date_updated: DateTime::<Utc>::default(),
        node_entity_id: Some(Uuid::new_v4()),
        library_entity_id: None,
        name: name.to_string(),
        path: path.to_string(),
        directory_type: TYPE_LIBRARY.to_string(),
        storage_kind: STORAGE_LOCAL.to_string(),
        s3_connection: None,
        s3_bucket: None,
        s3_prefix: None,
    }
}

pub(crate) fn s3_directory(name: &str, path: &str, connection: &str) -> Directory {
    let location = ObjectRef::parse(path).expect("an s3:// path for an S3 directory");
    Directory {
        node_entity_id: None,
        storage_kind: STORAGE_S3.to_string(),
        s3_connection: Some(connection.to_string()),
        s3_bucket: Some(location.bucket),
        s3_prefix: Some(location.key),
        ..local_directory(name, path)
    }
}

pub(crate) fn registry_of(connection: &str, store: Arc<dyn ObjectStore>) -> Arc<ObjectStoreRegistry> {
    Arc::new(ObjectStoreRegistry::of([(connection.to_string(), store)]).expect("one store under one name"))
}

pub(crate) async fn read_all(mut body: Body) -> Vec<u8> {
    let mut bytes = Vec::new();
    body.read_to_end(&mut bytes).await.expect("a readable body");
    bytes
}

pub(crate) fn object(key: &str, size: u64) -> ObjectStat {
    ObjectStat {
        key: key.to_string(),
        size,
        last_modified: Some(Utc::now()),
        etag: Some("etag".to_string()),
        content_type: None,
    }
}

type CopyToLocal = Arc<dyn Fn(String, PathBuf) -> BoxFuture<'static, Result<()>> + Send + Sync>;

/// Answers from a script and keeps a line per call, in the order the calls came.
#[derive(Default)]
pub(crate) struct ScriptedStore {
    calls: Mutex<Vec<String>>,
    /// What consecutive `stat` calls of a key answer; the last answer repeats.
    stats: Mutex<HashMap<String, VecDeque<Option<ObjectStat>>>>,
    listings: Mutex<HashMap<String, Listing>>,
    complete_failure: Mutex<Option<String>>,
    copy_to_local: Mutex<Option<CopyToLocal>>,
}

impl ScriptedStore {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn record(&self, call: String) {
        self.calls.lock().unwrap().push(call);
    }

    pub(crate) fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    pub(crate) fn calls_of(&self, operation: &str) -> Vec<String> {
        self.calls().into_iter().filter(|call| call.split(' ').next() == Some(operation)).collect()
    }

    pub(crate) fn stat_answers(&self, key: &str, answers: impl IntoIterator<Item = Option<ObjectStat>>) {
        self.stats.lock().unwrap().insert(key.to_string(), answers.into_iter().collect());
    }

    pub(crate) fn listing(&self, prefix: &str, listing: Listing) {
        self.listings.lock().unwrap().insert(prefix.to_string(), listing);
    }

    pub(crate) fn fail_complete(&self, message: &str) {
        *self.complete_failure.lock().unwrap() = Some(message.to_string());
    }

    pub(crate) fn on_copy_to_local<F>(&self, download: F)
    where
        F: Fn(String, PathBuf) -> BoxFuture<'static, Result<()>> + Send + Sync + 'static,
    {
        *self.copy_to_local.lock().unwrap() = Some(Arc::new(download));
    }

    /// Downloads succeed and write `content`, or the key when there is none given.
    pub(crate) fn downloads_write(&self, content: Option<&str>) {
        let content = content.map(str::to_string);
        self.on_copy_to_local(move |key, target| {
            let content = content.clone().unwrap_or(key);
            Box::pin(async move {
                tokio::fs::create_dir_all(target.parent().expect("a target inside a folder")).await?;
                tokio::fs::write(&target, content).await?;
                Ok(())
            })
        });
    }
}

#[async_trait]
impl ObjectStore for ScriptedStore {
    fn bucket(&self) -> &str {
        "bucket"
    }

    fn list(&self, prefix: &str) -> BoxStream<'static, Result<ObjectStat>> {
        self.record(format!("list {prefix}"));
        stream::empty().boxed()
    }

    async fn list_shallow(&self, prefix: &str) -> Result<Listing> {
        self.record(format!("list_shallow {prefix}"));
        Ok(self.listings.lock().unwrap().get(prefix).cloned().unwrap_or_default())
    }

    async fn stat(&self, key: &str) -> Result<Option<ObjectStat>> {
        self.record(format!("stat {key}"));
        let mut stats = self.stats.lock().unwrap();
        let Some(answers) = stats.get_mut(key) else { return Ok(None) };
        if answers.len() > 1 { Ok(answers.pop_front().flatten()) } else { Ok(answers.front().cloned().flatten()) }
    }

    async fn open(&self, key: &str) -> Result<Body> {
        self.record(format!("open {key}"));
        Err(StorageError::NotFound(self.uri(key)))
    }

    async fn open_range(&self, key: &str, from: u64, to_inclusive: Option<u64>) -> Result<RangedObject> {
        self.record(format!("open_range {key} {from} {to_inclusive:?}"));
        Err(StorageError::NotFound(self.uri(key)))
    }

    async fn put_file(&self, key: &str, file: &Path, content_type: Option<&str>) -> Result<()> {
        self.record(format!("put_file {key} | {} | {content_type:?}", file.display()));
        Ok(())
    }

    async fn put(&self, key: &str, body: Body, length: u64, content_type: Option<&str>) -> Result<()> {
        let bytes = read_all(body).await;
        self.record(format!("put {key} | {} bytes, announced {length} | {content_type:?}", bytes.len()));
        Ok(())
    }

    async fn create_multipart_upload(&self, key: &str, content_type: Option<&str>) -> Result<String> {
        self.record(format!("create_multipart_upload {key} | {content_type:?}"));
        Ok("upload-1".to_string())
    }

    async fn upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: i32,
        body: Body,
        length: u64,
    ) -> Result<String> {
        let bytes = read_all(body).await;
        self.record(format!(
            "upload_part {key} | {upload_id} | {part_number} | {} bytes, announced {length}",
            bytes.len()
        ));
        Ok(format!("etag-{part_number}"))
    }

    async fn complete_multipart_upload(&self, key: &str, upload_id: &str, parts: &[UploadedPart]) -> Result<()> {
        let parts: Vec<String> = parts.iter().map(|p| format!("{}={}", p.part_number, p.etag)).collect();
        self.record(format!("complete_multipart_upload {key} | {upload_id} | {}", parts.join(",")));
        match self.complete_failure.lock().unwrap().clone() {
            Some(message) => Err(StorageError::Failed(message)),
            None => Ok(()),
        }
    }

    async fn abort_multipart_upload(&self, key: &str, upload_id: &str) -> Result<()> {
        self.record(format!("abort_multipart_upload {key} | {upload_id}"));
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<bool> {
        self.record(format!("delete {key}"));
        Ok(true)
    }

    async fn copy_to_local(&self, key: &str, target: &Path) -> Result<()> {
        self.record(format!("copy_to_local {key} | {}", target.display()));
        let download = self.copy_to_local.lock().unwrap().clone();
        match download {
            Some(download) => download(key.to_string(), target.to_path_buf()).await,
            None => Ok(()),
        }
    }

    async fn presign_get(&self, key: &str, ttl: Duration) -> Result<String> {
        self.record(format!("presign_get {key} | {}", ttl.as_secs()));
        Ok(format!("https://scripted/{key}"))
    }
}
