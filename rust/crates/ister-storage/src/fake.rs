//! An in-memory [`ObjectStore`] for tests: a sorted key → bytes map with S3's listing
//! semantics.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures_util::stream::{self, BoxStream, StreamExt};
use tokio::io::AsyncReadExt;
use uuid::Uuid;

use crate::object_store::{Body, Listing, ObjectStat, ObjectStore, RangedObject, UploadedPart, body_from_bytes};
use crate::{Result, StorageError};

#[derive(Default)]
struct State {
    objects: BTreeMap<String, Vec<u8>>,
    modified: BTreeMap<String, DateTime<Utc>>,
    content_types: BTreeMap<String, String>,
    /// upload id → (key, part number → bytes)
    multipart: BTreeMap<String, (String, BTreeMap<i32, Vec<u8>>)>,
}

pub struct FakeObjectStore {
    bucket: String,
    state: Mutex<State>,
}

/// The modification time of an object nobody wrote through the store's own clock.
fn fixed_time() -> DateTime<Utc> {
    DateTime::from_timestamp(1_704_067_200, 0).unwrap_or_default()
}

impl FakeObjectStore {
    pub fn new(bucket: impl Into<String>) -> Self {
        Self { bucket: bucket.into(), state: Mutex::new(State::default()) }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Puts an object there, modified at 2024-01-01T00:00:00Z.
    pub fn insert(&self, key: &str, content: impl Into<Vec<u8>>) -> &Self {
        self.insert_at(key, content, fixed_time())
    }

    pub fn insert_at(&self, key: &str, content: impl Into<Vec<u8>>, modified: DateTime<Utc>) -> &Self {
        let mut state = self.state();
        state.objects.insert(key.to_string(), content.into());
        state.modified.insert(key.to_string(), modified);
        self
    }

    pub fn contains(&self, key: &str) -> bool {
        self.state().objects.contains_key(key)
    }

    pub fn content(&self, key: &str) -> Option<Vec<u8>> {
        self.state().objects.get(key).cloned()
    }

    pub fn keys(&self) -> Vec<String> {
        self.state().objects.keys().cloned().collect()
    }

    /// The upload ids that were started and neither completed nor aborted.
    pub fn pending_uploads(&self) -> Vec<String> {
        self.state().multipart.keys().cloned().collect()
    }

    fn stat_of(state: &State, key: &str) -> Option<ObjectStat> {
        let bytes = state.objects.get(key)?;
        Some(ObjectStat {
            key: key.to_string(),
            size: bytes.len() as u64,
            last_modified: state.modified.get(key).copied(),
            etag: Some(format!("\"etag-{}-{}\"", key.len(), bytes.len())),
            content_type: state.content_types.get(key).cloned(),
        })
    }

    fn store(&self, key: &str, bytes: Vec<u8>, content_type: Option<&str>) {
        let mut state = self.state();
        state.objects.insert(key.to_string(), bytes);
        state.modified.insert(key.to_string(), fixed_time());
        match content_type {
            Some(content_type) => state.content_types.insert(key.to_string(), content_type.to_string()),
            None => state.content_types.remove(key),
        };
    }

    fn bytes_of(&self, key: &str) -> Result<Vec<u8>> {
        self.content(key).ok_or_else(|| StorageError::NotFound(self.uri(key)))
    }
}

async fn read_exactly(mut body: Body, length: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    (&mut body).take(length).read_to_end(&mut bytes).await?;
    Ok(bytes)
}

#[async_trait]
impl ObjectStore for FakeObjectStore {
    fn bucket(&self) -> &str {
        &self.bucket
    }

    fn list(&self, prefix: &str) -> BoxStream<'static, Result<ObjectStat>> {
        let state = self.state();
        let stats: Vec<Result<ObjectStat>> = state
            .objects
            .keys()
            .filter(|key| key.starts_with(prefix))
            .filter_map(|key| Self::stat_of(&state, key))
            .map(Ok)
            .collect();
        stream::iter(stats).boxed()
    }

    async fn list_shallow(&self, prefix: &str) -> Result<Listing> {
        let state = self.state();
        let mut listing = Listing::default();
        for key in state.objects.keys() {
            let Some(rest) = key.strip_prefix(prefix).filter(|rest| !rest.is_empty()) else { continue };
            match rest.split_once('/') {
                None => listing.objects.extend(Self::stat_of(&state, key)),
                Some((child, _)) => {
                    let child = format!("{prefix}{child}");
                    if !listing.child_prefixes.contains(&child) {
                        listing.child_prefixes.push(child);
                    }
                }
            }
        }
        Ok(listing)
    }

    async fn stat(&self, key: &str) -> Result<Option<ObjectStat>> {
        Ok(Self::stat_of(&self.state(), key))
    }

    async fn open(&self, key: &str) -> Result<Body> {
        Ok(body_from_bytes(self.bytes_of(key)?))
    }

    async fn open_range(&self, key: &str, from: u64, to_inclusive: Option<u64>) -> Result<RangedObject> {
        let bytes = self.bytes_of(key)?;
        let total = bytes.len() as u64;
        if from >= total {
            return Err(StorageError::RangeNotSatisfiable {
                uri: self.uri(key),
                range: match to_inclusive {
                    Some(to) => format!("bytes={from}-{to}"),
                    None => format!("bytes={from}-"),
                },
            });
        }
        let end = to_inclusive.filter(|to| *to < total).unwrap_or(total - 1);
        let slice = bytes[from as usize..=end as usize].to_vec();
        let stat = Self::stat_of(&self.state(), key);
        Ok(RangedObject {
            body: body_from_bytes(slice),
            start: from as i64,
            end: end as i64,
            total_size: total as i64,
            etag: stat.as_ref().and_then(|s| s.etag.clone()),
            content_type: stat.and_then(|s| s.content_type),
        })
    }

    async fn put_file(&self, key: &str, file: &Path, content_type: Option<&str>) -> Result<()> {
        let bytes = tokio::fs::read(file).await?;
        self.store(key, bytes, content_type);
        Ok(())
    }

    async fn put(&self, key: &str, body: Body, length: u64, content_type: Option<&str>) -> Result<()> {
        let bytes = read_exactly(body, length).await?;
        self.store(key, bytes, content_type);
        Ok(())
    }

    async fn create_multipart_upload(&self, key: &str, _content_type: Option<&str>) -> Result<String> {
        let upload_id = Uuid::new_v4().to_string();
        self.state().multipart.insert(upload_id.clone(), (key.to_string(), BTreeMap::new()));
        Ok(upload_id)
    }

    async fn upload_part(
        &self,
        _key: &str,
        upload_id: &str,
        part_number: i32,
        body: Body,
        length: u64,
    ) -> Result<String> {
        if !self.state().multipart.contains_key(upload_id) {
            return Err(StorageError::Failed(format!("No such upload: {upload_id}")));
        }
        let bytes = read_exactly(body, length).await?;
        let etag = format!("\"part-{part_number}-{}\"", bytes.len());
        match self.state().multipart.get_mut(upload_id) {
            Some((_, parts)) => parts.insert(part_number, bytes),
            None => return Err(StorageError::Failed(format!("No such upload: {upload_id}"))),
        };
        Ok(etag)
    }

    async fn complete_multipart_upload(&self, key: &str, upload_id: &str, parts: &[UploadedPart]) -> Result<()> {
        let Some((_, mut stored)) = self.state().multipart.remove(upload_id) else {
            return Err(StorageError::Failed(format!("No such upload: {upload_id}")));
        };
        let mut sorted: Vec<&UploadedPart> = parts.iter().collect();
        sorted.sort_by_key(|part| part.part_number);
        let mut assembled = Vec::new();
        for part in sorted {
            let Some(bytes) = stored.remove(&part.part_number) else {
                return Err(StorageError::Failed(format!("Missing part {}", part.part_number)));
            };
            assembled.extend(bytes);
        }
        self.store(key, assembled, None);
        Ok(())
    }

    async fn abort_multipart_upload(&self, _key: &str, upload_id: &str) -> Result<()> {
        self.state().multipart.remove(upload_id);
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<bool> {
        let mut state = self.state();
        state.modified.remove(key);
        state.content_types.remove(key);
        Ok(state.objects.remove(key).is_some())
    }

    async fn copy_to_local(&self, key: &str, target: &Path) -> Result<()> {
        let bytes = self.bytes_of(key)?;
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(target, bytes).await?;
        Ok(())
    }

    async fn presign_get(&self, key: &str, _ttl: Duration) -> Result<String> {
        Ok(format!("https://fake/{}/{key}?X-Amz-Signature=fake", self.bucket))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::read_all;
    use futures_util::TryStreamExt;

    #[tokio::test]
    async fn listing_follows_the_rules_of_a_bucket() {
        let store = FakeObjectStore::new("media");
        store.insert("tree/a.txt", "1").insert("tree/sub/b.txt", "22").insert("tree/sub/deeper/c.txt", "333");
        store.insert("tree/", "").insert("other/x.txt", "x");

        let shallow = store.list_shallow("tree/").await.unwrap();
        // the marker object of the prefix itself is not one of its files
        assert_eq!(shallow.objects.iter().map(|o| o.key.as_str()).collect::<Vec<_>>(), ["tree/a.txt"]);
        assert_eq!(shallow.child_prefixes, ["tree/sub"]);
        assert_eq!(store.list_shallow("").await.unwrap().child_prefixes, ["other", "tree"]);

        let all: Vec<ObjectStat> = store.list("tree/sub/").try_collect().await.unwrap();
        assert_eq!(all.iter().map(|o| (o.key.as_str(), o.size)).collect::<Vec<_>>(), [
            ("tree/sub/b.txt", 2),
            ("tree/sub/deeper/c.txt", 3)
        ]);
    }

    #[tokio::test]
    async fn objects_are_put_read_in_ranges_and_deleted() {
        let store = FakeObjectStore::new("media");
        store.put("a/b.mkv", body_from_bytes("0123456789"), 10, Some("video/x-matroska")).await.unwrap();
        let stat = store.stat("a/b.mkv").await.unwrap().unwrap();
        assert_eq!((stat.size, stat.content_type.as_deref()), (10, Some("video/x-matroska")));
        assert_eq!(store.uri("a/b.mkv"), "s3://media/a/b.mkv");

        let range = store.open_range("a/b.mkv", 2, Some(5)).await.unwrap();
        assert_eq!((range.start, range.end, range.total_size, range.length()), (2, 5, 10, 4));
        assert!(range.partial());
        assert_eq!(read_all(range.body).await, b"2345");
        let tail = store.open_range("a/b.mkv", 7, None).await.unwrap();
        assert_eq!(read_all(tail.body).await, b"789");
        let whole = store.open_range("a/b.mkv", 0, Some(99)).await.unwrap();
        assert!(!whole.partial());
        assert!(matches!(store.open_range("a/b.mkv", 20, Some(30)).await, Err(StorageError::RangeNotSatisfiable { .. })));
        assert!(store.open("missing").await.err().unwrap().is_not_found());

        assert!(store.delete("a/b.mkv").await.unwrap());
        assert!(!store.delete("a/b.mkv").await.unwrap());
        assert_eq!(store.stat("a/b.mkv").await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_multipart_upload_shows_nothing_until_it_is_completed() {
        let store = FakeObjectStore::new("media");
        let upload = store.create_multipart_upload("big.mkv", None).await.unwrap();
        store.upload_part("big.mkv", &upload, 1, body_from_bytes("xxxxx"), 5).await.unwrap();
        // a part sent again replaces the earlier one
        let first = store.upload_part("big.mkv", &upload, 1, body_from_bytes("hello"), 5).await.unwrap();
        let second = store.upload_part("big.mkv", &upload, 2, body_from_bytes("world"), 5).await.unwrap();
        assert!(!store.contains("big.mkv"));
        assert_eq!(store.pending_uploads(), [upload.clone()]);

        let parts = [UploadedPart::new(2, second), UploadedPart::new(1, first)];
        store.complete_multipart_upload("big.mkv", &upload, &parts).await.unwrap();
        assert_eq!(store.content("big.mkv").unwrap(), b"helloworld");
        assert!(store.pending_uploads().is_empty());
        assert!(store.complete_multipart_upload("big.mkv", &upload, &parts).await.is_err());

        let aborted = store.create_multipart_upload("gone.mkv", None).await.unwrap();
        store.abort_multipart_upload("gone.mkv", &aborted).await.unwrap();
        store.abort_multipart_upload("gone.mkv", &aborted).await.unwrap();
        assert!(store.upload_part("gone.mkv", &aborted, 1, body_from_bytes("x"), 1).await.is_err());
    }
}
