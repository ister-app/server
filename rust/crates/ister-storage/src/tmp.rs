//! The cluster-shared copy of the HLS transcode working directories (`{mediaFileId}/…`): the
//! node running a pass publishes finished segments, done markers and playlists here, and every
//! node serving playback reads them through into its local tmp dir on a miss. Encoding itself
//! always happens on a local filesystem.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::config::SharedStorageProperties;
use crate::object_store::{ObjectStat, ObjectStore};
use crate::path_strings::strip;
use crate::registry::ObjectStoreRegistry;
use crate::{Result, StorageError};

#[async_trait]
pub trait TmpStore: Send + Sync {
    async fn stat(&self, media_file_id: Uuid, file_name: &str) -> Result<Option<ObjectStat>>;

    /// Downloads one file of the media file's working directory; `false` when it is not there
    /// (yet).
    async fn copy_to_local(&self, media_file_id: Uuid, file_name: &str, target: &Path) -> Result<bool>;

    /// Publishes a finished local file (segment, done marker, playlist) under the media file's
    /// prefix.
    async fn put(&self, media_file_id: Uuid, file: &Path) -> Result<()>;

    /// Every published file of the media file, keyed by its file name.
    async fn list(&self, media_file_id: Uuid) -> Result<Vec<ObjectStat>>;

    /// The media file ids that have a working directory published.
    async fn media_file_ids(&self) -> Result<Vec<Uuid>>;

    /// Newest modification time across the media file's published files.
    async fn last_activity(&self, media_file_id: Uuid) -> Result<Option<DateTime<Utc>>>;

    /// Removes everything published for the media file.
    async fn delete_all(&self, media_file_id: Uuid) -> Result<()>;
}

/// [`TmpStore`] on a bucket prefix: `prefix/{mediaFileId}/{fileName}`.
pub struct S3TmpStore {
    store: Arc<dyn ObjectStore>,
    prefix: String,
}

impl S3TmpStore {
    pub fn new(store: Arc<dyn ObjectStore>, prefix: &str) -> Self {
        let prefix = if prefix.is_empty() { String::new() } else { format!("{prefix}/") };
        Self { store, prefix }
    }

    fn key(&self, media_file_id: Uuid, file_name: &str) -> String {
        format!("{}{media_file_id}/{file_name}", self.prefix)
    }
}

fn content_type(name: &str) -> Option<&'static str> {
    if name.ends_with(".m3u8") {
        Some("application/vnd.apple.mpegurl")
    } else if name.ends_with(".ts") {
        Some("video/mp2t")
    } else {
        None
    }
}

#[async_trait]
impl TmpStore for S3TmpStore {
    async fn stat(&self, media_file_id: Uuid, file_name: &str) -> Result<Option<ObjectStat>> {
        self.store.stat(&self.key(media_file_id, file_name)).await
    }

    async fn copy_to_local(&self, media_file_id: Uuid, file_name: &str, target: &Path) -> Result<bool> {
        match self.store.copy_to_local(&self.key(media_file_id, file_name), target).await {
            Ok(()) => Ok(true),
            Err(error) if error.is_not_found() => Ok(false),
            Err(error) => Err(error),
        }
    }

    async fn put(&self, media_file_id: Uuid, file: &Path) -> Result<()> {
        let Some(name) = file.file_name().and_then(|name| name.to_str()) else {
            return Err(StorageError::InvalidArgument(format!("Not a publishable file name: {}", file.display())));
        };
        self.store.put_file(&self.key(media_file_id, name), file, content_type(name)).await
    }

    async fn list(&self, media_file_id: Uuid) -> Result<Vec<ObjectStat>> {
        let dir = format!("{}{media_file_id}/", self.prefix);
        let listing = self.store.list_shallow(&dir).await?;
        Ok(listing
            .objects
            .into_iter()
            .map(|object| ObjectStat { key: object.key.strip_prefix(&dir).unwrap_or(&object.key).to_string(), ..object })
            .collect())
    }

    async fn media_file_ids(&self) -> Result<Vec<Uuid>> {
        let listing = self.store.list_shallow(&self.prefix).await?;
        Ok(listing
            .child_prefixes
            .iter()
            .filter_map(|child| child.strip_prefix(&self.prefix))
            // The textual form the ids are written in, nothing looser: `lost+found` is no id.
            .filter(|name| name.len() == 36)
            .filter_map(|name| Uuid::parse_str(name).ok())
            .collect())
    }

    async fn last_activity(&self, media_file_id: Uuid) -> Result<Option<DateTime<Utc>>> {
        Ok(self.list(media_file_id).await?.into_iter().filter_map(|object| object.last_modified).max())
    }

    async fn delete_all(&self, media_file_id: Uuid) -> Result<()> {
        for object in self.list(media_file_id).await? {
            self.store.delete(&self.key(media_file_id, &object.key)).await?;
        }
        Ok(())
    }
}

/// The cluster-shared HLS tmp store when `app.ister.server.tmp-s3-connection` is set, else
/// none: decided once at startup from the configuration.
#[derive(Default)]
pub struct TmpStoreProvider {
    shared: Option<Arc<dyn TmpStore>>,
}

impl TmpStoreProvider {
    pub fn new(properties: &SharedStorageProperties, registry: &ObjectStoreRegistry) -> Result<Self> {
        if !properties.is_shared_tmp() {
            return Ok(Self { shared: None });
        }
        let connection = properties.tmp_s3_connection.as_deref().unwrap_or_default();
        let store = registry.by_connection(connection).ok_or_else(|| {
            StorageError::State(format!(
                "app.ister.server.tmp-s3-connection refers to S3 connection '{connection}' which is not configured \
                 (app.ister.s3.connections)"
            ))
        })?;
        let prefix = strip_slashes(&properties.tmp_s3_prefix);
        tracing::info!("HLS transcode output is shared through s3://{}/{prefix}", store.bucket());
        Ok(Self { shared: Some(Arc::new(S3TmpStore::new(store, prefix))) })
    }

    /// A provider of a store that already exists, or of none.
    pub fn of(shared: Option<Arc<dyn TmpStore>>) -> Self {
        Self { shared }
    }

    pub fn shared(&self) -> Option<Arc<dyn TmpStore>> {
        self.shared.clone()
    }
}

/// The prefix without its leading and trailing slashes.
fn strip_slashes(value: &str) -> &str {
    strip(value).trim_matches('/')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeObjectStore;
    use crate::object_store::Listing;
    use crate::testing::{ScriptedStore, registry_of};
    use std::path::PathBuf;

    const MEDIA_FILE: Uuid = Uuid::from_u128(0x6f1e2d3c_0000_4000_8000_000000000001);

    fn dir() -> String {
        format!("tmp/{MEDIA_FILE}/")
    }

    fn store(objects: &Arc<ScriptedStore>) -> S3TmpStore {
        S3TmpStore::new(objects.clone(), "tmp")
    }

    fn object(key: &str, size: u64, modified: Option<DateTime<Utc>>) -> ObjectStat {
        ObjectStat {
            key: key.to_string(),
            size,
            last_modified: modified,
            etag: Some(format!("etag-{size}")),
            content_type: Some("video/mp2t".to_string()),
        }
    }

    fn at(time: &str) -> DateTime<Utc> {
        time.parse().unwrap()
    }

    #[tokio::test]
    async fn a_file_lives_under_prefix_media_file_id_file_name() {
        assert_eq!(dir(), "tmp/6f1e2d3c-0000-4000-8000-000000000001/");
        let objects = ScriptedStore::new();
        let stat = object(&format!("{}v0_00001.ts", dir()), 10, Some(Utc::now()));
        objects.stat_answers(&format!("{}v0_00001.ts", dir()), [Some(stat.clone())]);

        assert_eq!(store(&objects).stat(MEDIA_FILE, "v0_00001.ts").await.unwrap(), Some(stat));
    }

    #[tokio::test]
    async fn without_a_prefix_the_media_file_id_is_the_top_level() {
        let objects = ScriptedStore::new();
        assert_eq!(S3TmpStore::new(objects.clone(), "").stat(MEDIA_FILE, "master.m3u8").await.unwrap(), None);
        assert_eq!(objects.calls(), [format!("stat {MEDIA_FILE}/master.m3u8")]);
    }

    #[tokio::test]
    async fn copy_to_local_downloads_the_object() {
        let objects = ScriptedStore::new();
        let target = Path::new("/tmp/ister/v0_00001.ts");

        assert!(store(&objects).copy_to_local(MEDIA_FILE, "v0_00001.ts", target).await.unwrap());

        assert_eq!(objects.calls(), [format!("copy_to_local {}v0_00001.ts | /tmp/ister/v0_00001.ts", dir())]);
    }

    #[tokio::test]
    async fn copy_to_local_of_a_segment_that_is_not_published_yet_is_false_not_an_error() {
        let objects = ScriptedStore::new();
        objects.on_copy_to_local(|key, _| Box::pin(async move { Err(StorageError::NotFound(key)) }));

        assert!(!store(&objects).copy_to_local(MEDIA_FILE, "v0_00002.ts", Path::new("/tmp/ister/v0_00002.ts")).await.unwrap());
    }

    #[tokio::test]
    async fn copy_to_local_passes_a_real_failure_on() {
        let objects = ScriptedStore::new();
        objects.on_copy_to_local(|_, _| Box::pin(async { Err(StorageError::Failed("bucket unreachable".to_string())) }));

        let error = store(&objects)
            .copy_to_local(MEDIA_FILE, "v0_00002.ts", Path::new("/tmp/ister/v0_00002.ts"))
            .await
            .unwrap_err();

        assert_eq!(error.to_string(), "bucket unreachable");
    }

    #[tokio::test]
    async fn published_files_get_the_content_type_a_player_expects() {
        let objects = ScriptedStore::new();
        let store = store(&objects);

        for file in ["/tmp/ister/x/v0.m3u8", "/tmp/ister/x/v0_00001.ts", "/tmp/ister/x/done_v0", "/tmp/ister/x/bsub_3.json"] {
            store.put(MEDIA_FILE, &PathBuf::from(file)).await.unwrap();
        }

        assert_eq!(objects.calls(), [
            format!("put_file {}v0.m3u8 | /tmp/ister/x/v0.m3u8 | Some(\"application/vnd.apple.mpegurl\")", dir()),
            format!("put_file {}v0_00001.ts | /tmp/ister/x/v0_00001.ts | Some(\"video/mp2t\")", dir()),
            format!("put_file {}done_v0 | /tmp/ister/x/done_v0 | None", dir()),
            format!("put_file {}bsub_3.json | /tmp/ister/x/bsub_3.json | None", dir()),
        ]);
    }

    #[tokio::test]
    async fn list_names_the_files_relative_to_the_media_file() {
        let objects = ScriptedStore::new();
        let modified = Some(at("2026-12-01T10:00:00Z"));
        objects.listing(&dir(), Listing {
            objects: vec![
                object(&format!("{}master.m3u8", dir()), 100, modified),
                object(&format!("{}v0_00001.ts", dir()), 2_000, modified),
            ],
            child_prefixes: vec![format!("{}.pass-1", dir())],
        });

        let files = store(&objects).list(MEDIA_FILE).await.unwrap();

        assert_eq!(files.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["master.m3u8", "v0_00001.ts"]);
        assert_eq!(files[1], object("v0_00001.ts", 2_000, modified));
    }

    #[tokio::test]
    async fn media_file_ids_are_the_child_prefixes_that_are_uuids() {
        let objects = ScriptedStore::new();
        let other = Uuid::new_v4();
        objects.listing("tmp/", Listing {
            objects: vec![object("tmp/stray-file", 1, Some(Utc::now()))],
            child_prefixes: vec![format!("tmp/{MEDIA_FILE}"), "tmp/lost+found".to_string(), format!("tmp/{other}")],
        });

        assert_eq!(store(&objects).media_file_ids().await.unwrap(), [MEDIA_FILE, other]);
    }

    #[tokio::test]
    async fn media_file_ids_without_a_prefix_list_the_bucket_root() {
        let objects = ScriptedStore::new();
        objects.listing("", Listing { objects: vec![], child_prefixes: vec![MEDIA_FILE.to_string()] });

        assert_eq!(S3TmpStore::new(objects.clone(), "").media_file_ids().await.unwrap(), [MEDIA_FILE]);
    }

    #[tokio::test]
    async fn last_activity_is_the_newest_modification_time() {
        let objects = ScriptedStore::new();
        let older = at("2026-12-01T10:00:00Z");
        let newest = at("2026-12-01T10:05:00Z");
        objects.listing(&dir(), Listing {
            objects: vec![
                object(&format!("{}a.ts", dir()), 1, Some(older)),
                object(&format!("{}b.ts", dir()), 2, Some(newest)),
                object(&format!("{}c.ts", dir()), 3, None),
            ],
            child_prefixes: vec![],
        });

        assert_eq!(store(&objects).last_activity(MEDIA_FILE).await.unwrap(), Some(newest));
    }

    #[tokio::test]
    async fn a_media_file_with_nothing_published_has_no_last_activity() {
        let objects = ScriptedStore::new();
        assert_eq!(store(&objects).last_activity(MEDIA_FILE).await.unwrap(), None);
    }

    #[tokio::test]
    async fn delete_all_removes_every_published_file_of_the_media_file_and_nothing_else() {
        let objects = ScriptedStore::new();
        objects.listing(&dir(), Listing {
            objects: vec![
                object(&format!("{}master.m3u8", dir()), 100, Some(Utc::now())),
                object(&format!("{}v0_00001.ts", dir()), 2_000, Some(Utc::now())),
            ],
            child_prefixes: vec![],
        });

        store(&objects).delete_all(MEDIA_FILE).await.unwrap();

        assert_eq!(objects.calls(), [
            format!("list_shallow {}", dir()),
            format!("delete {}master.m3u8", dir()),
            format!("delete {}v0_00001.ts", dir()),
        ]);
    }

    fn shared(connection: Option<&str>, prefix: &str) -> SharedStorageProperties {
        SharedStorageProperties {
            tmp_s3_connection: connection.map(str::to_string),
            tmp_s3_prefix: prefix.to_string(),
            ..SharedStorageProperties::default()
        }
    }

    #[tokio::test]
    async fn without_a_tmp_connection_nothing_is_shared() {
        let registry = ObjectStoreRegistry::default();
        assert!(TmpStoreProvider::new(&shared(None, "tmp"), &registry).unwrap().shared().is_none());
        assert!(TmpStoreProvider::new(&shared(Some(" "), "tmp"), &registry).unwrap().shared().is_none());
        assert!(TmpStoreProvider::of(None).shared().is_none());
    }

    #[tokio::test]
    async fn a_tmp_connection_that_is_not_configured_is_refused_by_name() {
        match TmpStoreProvider::new(&shared(Some("garage"), "tmp"), &ObjectStoreRegistry::default()) {
            Err(StorageError::State(message)) => {
                assert!(message.contains("'garage'"));
                assert!(message.contains("app.ister.s3.connections"));
            }
            _ => panic!("a tmp store without its connection"),
        }
    }

    #[tokio::test]
    async fn the_shared_tmp_store_lives_under_the_prefix_without_its_slashes() {
        let fake = Arc::new(FakeObjectStore::new("ister"));
        let registry = registry_of("garage", fake.clone());
        let provider = TmpStoreProvider::new(&shared(Some("garage"), " /hls/tmp/ "), &registry).unwrap();
        let store = provider.shared().unwrap();

        let tmp = tempfile::tempdir().unwrap();
        let segment = tmp.path().join("v0_00001.ts");
        std::fs::write(&segment, "ts").unwrap();
        store.put(MEDIA_FILE, &segment).await.unwrap();

        assert_eq!(fake.keys(), [format!("hls/tmp/{MEDIA_FILE}/v0_00001.ts")]);
        // publishing leaves the local file where it is
        assert!(segment.exists());
        assert_eq!(store.stat(MEDIA_FILE, "v0_00001.ts").await.unwrap().unwrap().content_type.as_deref(), Some("video/mp2t"));
        assert_eq!(store.media_file_ids().await.unwrap(), [MEDIA_FILE]);

        let back = tmp.path().join("back").join("v0_00001.ts");
        assert!(store.copy_to_local(MEDIA_FILE, "v0_00001.ts", &back).await.unwrap());
        assert_eq!(std::fs::read(&back).unwrap(), b"ts");
        assert!(!store.copy_to_local(MEDIA_FILE, "v0_00002.ts", &back).await.unwrap());

        store.delete_all(MEDIA_FILE).await.unwrap();
        assert!(fake.keys().is_empty());
    }

    #[test]
    fn slashes_and_blanks_around_a_prefix_are_dropped() {
        assert_eq!(strip_slashes("tmp"), "tmp");
        assert_eq!(strip_slashes(" //hls/tmp// "), "hls/tmp");
        assert_eq!(strip_slashes("/"), "");
        assert_eq!(strip_slashes(""), "");
    }
}
