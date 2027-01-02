//! Writing into a CACHE directory without knowing whether it is a local directory or a bucket
//! prefix. Every derived file (background stills, covers, downloaded artwork, extracted
//! subtitles, podcast downloads) goes through a [`CacheStore`]; the returned *stored path* is
//! what the row records and what every reader resolves again through the directory's storage
//! kind.
//!
//! Stored paths are always `directory.path + "/" + relative_key`, for both kinds, so a helper
//! node can predict the owner's path for an upload it hands over.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use futures_util::stream::{self, BoxStream, StreamExt};
use ister_config::{Config, ConfigError};
use ister_db::PgPool;
use ister_db::rows::Directory;
use uuid::Uuid;

use crate::config::SharedStorageProperties;
use crate::directories::{self, TYPE_CACHE, is_s3};
use crate::fs_util;
use crate::node::ThisNode;
use crate::object_store::{Body, ObjectRef, ObjectStat, ObjectStore, body_from_bytes};
use crate::path_strings;
use crate::registry::ObjectStoreRegistry;
use crate::{Result, StorageError};

#[async_trait]
pub trait CacheStore: Send + Sync {
    fn directory(&self) -> &Directory;

    /// The stored path a relative key would get, without writing anything.
    fn path_for(&self, relative_key: &str) -> String {
        path_strings::join(&self.directory().path, relative_key)
    }

    /// Moves/uploads a finished local file into the cache; the source is consumed.
    async fn write_file(&self, relative_key: &str, file: &Path, content_type: Option<&str>) -> Result<String>;

    async fn write(&self, relative_key: &str, body: Body, length: u64, content_type: Option<&str>) -> Result<String>;

    async fn write_bytes(&self, relative_key: &str, bytes: Vec<u8>, content_type: Option<&str>) -> Result<String> {
        let length = bytes.len() as u64;
        self.write(relative_key, body_from_bytes(bytes), length, content_type).await
    }

    async fn exists(&self, stored_path: &str) -> Result<bool>;

    async fn stat(&self, stored_path: &str) -> Result<Option<ObjectStat>>;

    async fn delete(&self, stored_path: &str) -> Result<bool>;

    /// Every file/object in the cache, recursively; keys are stored paths.
    fn list(&self) -> BoxStream<'static, Result<ObjectStat>>;
}

/// [`CacheStore`] on a node-local cache directory: files land under `directory.path`.
pub struct LocalCacheStore {
    directory: Directory,
}

impl LocalCacheStore {
    pub fn new(directory: Directory) -> Self {
        Self { directory }
    }

    /// The target of a key and the stored path it is recorded under.
    fn target(&self, relative_key: &str) -> (PathBuf, String) {
        let stored = path_strings::normalized(&self.path_for(relative_key));
        (PathBuf::from(&stored), stored)
    }
}

async fn create_parent(target: &Path) -> Result<()> {
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    Ok(())
}

fn local_stat(stored_path: &str) -> Option<ObjectStat> {
    let metadata = std::fs::metadata(stored_path).ok().filter(|m| m.is_file())?;
    Some(ObjectStat {
        key: stored_path.to_string(),
        size: metadata.len(),
        last_modified: fs_util::modified(&metadata),
        etag: None,
        content_type: None,
    })
}

#[async_trait]
impl CacheStore for LocalCacheStore {
    fn directory(&self) -> &Directory {
        &self.directory
    }

    async fn write_file(&self, relative_key: &str, file: &Path, _content_type: Option<&str>) -> Result<String> {
        let (target, stored) = self.target(relative_key);
        create_parent(&target).await?;
        fs_util::move_file(file, &target, true).await?;
        Ok(stored)
    }

    async fn write(&self, relative_key: &str, mut body: Body, _length: u64, _content_type: Option<&str>) -> Result<String> {
        let (target, stored) = self.target(relative_key);
        create_parent(&target).await?;
        // Under a name no reader asks for until the last byte is there.
        let mut name = std::ffi::OsString::from(".");
        name.push(target.file_name().unwrap_or_default());
        name.push(format!(".part-{}", Uuid::new_v4()));
        let tmp = target.with_file_name(name);
        let written = async {
            let mut file = tokio::fs::File::create(&tmp).await?;
            tokio::io::copy(&mut body, &mut file).await?;
            tokio::io::AsyncWriteExt::flush(&mut file).await?;
            drop(file);
            fs_util::move_file(&tmp, &target, true).await
        }
        .await;
        if written.is_err() {
            let _ = tokio::fs::remove_file(&tmp).await;
        }
        written?;
        Ok(stored)
    }

    async fn exists(&self, stored_path: &str) -> Result<bool> {
        Ok(fs_util::is_regular_file(Path::new(stored_path)).await)
    }

    async fn stat(&self, stored_path: &str) -> Result<Option<ObjectStat>> {
        let stored_path = stored_path.to_string();
        Ok(tokio::task::spawn_blocking(move || local_stat(&stored_path)).await.unwrap_or(None))
    }

    async fn delete(&self, stored_path: &str) -> Result<bool> {
        Ok(fs_util::delete_if_exists(Path::new(stored_path)).await?)
    }

    fn list(&self) -> BoxStream<'static, Result<ObjectStat>> {
        let root = PathBuf::from(&self.directory.path);
        let (sender, receiver) = tokio::sync::mpsc::channel::<Result<ObjectStat>>(256);
        // The walk runs beside the reader and waits for it: a cache holds more files than
        // anybody wants in memory at once.
        tokio::task::spawn_blocking(move || {
            if !std::fs::metadata(&root).is_ok_and(|m| m.is_dir()) {
                return;
            }
            let walked = fs_util::walk_files(&root, &mut |path| match local_stat(&path_strings::portable(&path.to_string_lossy())) {
                Some(stat) => sender.blocking_send(Ok(stat)).is_ok(),
                None => true,
            });
            if let Err(error) = walked {
                let _ = sender.blocking_send(Err(StorageError::Io(error)));
            }
        });
        stream::unfold(receiver, |mut receiver| async move { receiver.recv().await.map(|item| (item, receiver)) }).boxed()
    }
}

/// [`CacheStore`] on a bucket prefix: stored paths are `s3://bucket/prefix/key`.
pub struct S3CacheStore {
    directory: Directory,
    store: Arc<dyn ObjectStore>,
    prefix: String,
}

impl S3CacheStore {
    pub fn new(directory: Directory, store: Arc<dyn ObjectStore>) -> Self {
        let prefix = match directory.s3_prefix.as_deref() {
            Some(prefix) if !prefix.is_empty() => format!("{prefix}/"),
            _ => String::new(),
        };
        Self { directory, store, prefix }
    }

    fn key_for(&self, relative_key: &str) -> String {
        format!("{}{}", self.prefix, relative_key.strip_prefix('/').unwrap_or(relative_key))
    }
}

fn key_of(stored_path: &str) -> Result<String> {
    Ok(ObjectRef::parse(stored_path)?.key)
}

#[async_trait]
impl CacheStore for S3CacheStore {
    fn directory(&self) -> &Directory {
        &self.directory
    }

    async fn write_file(&self, relative_key: &str, file: &Path, content_type: Option<&str>) -> Result<String> {
        let key = self.key_for(relative_key);
        self.store.put_file(&key, file, content_type).await?;
        fs_util::delete_if_exists(file).await?;
        Ok(self.store.uri(&key))
    }

    async fn write(&self, relative_key: &str, body: Body, length: u64, content_type: Option<&str>) -> Result<String> {
        let key = self.key_for(relative_key);
        self.store.put(&key, body, length, content_type).await?;
        Ok(self.store.uri(&key))
    }

    async fn exists(&self, stored_path: &str) -> Result<bool> {
        Ok(self.stat(stored_path).await?.is_some())
    }

    async fn stat(&self, stored_path: &str) -> Result<Option<ObjectStat>> {
        let stat = self.store.stat(&key_of(stored_path)?).await?;
        Ok(stat.map(|stat| ObjectStat { key: stored_path.to_string(), ..stat }))
    }

    async fn delete(&self, stored_path: &str) -> Result<bool> {
        self.store.delete(&key_of(stored_path)?).await
    }

    fn list(&self) -> BoxStream<'static, Result<ObjectStat>> {
        let bucket = self.store.bucket().to_string();
        self.store
            .list(&self.prefix)
            .map(move |stat| stat.map(|stat| ObjectStat { key: ObjectRef::new(bucket.as_str(), stat.key).uri(), ..stat }))
            .boxed()
    }
}

/// The cache directory derived files are written to, and the [`CacheStore`] that writes them.
/// By default the node's own `<node>-cache-directory`; with
/// `app.ister.server.cache-s3-connection` set, the cluster-shared S3 cache `<cluster>-s3-cache`
/// that every node configured the same way is attached to. Readers never come here: they
/// resolve a row's path through its directory's storage kind, which is also how the rows of a
/// retired node-local cache keep working.
pub struct CacheDirectoryResolver {
    pool: PgPool,
    node: ThisNode,
    shared_storage: SharedStorageProperties,
    registry: Arc<ObjectStoreRegistry>,
    cluster_name: String,
}

impl CacheDirectoryResolver {
    pub fn new(
        pool: PgPool,
        node: ThisNode,
        shared_storage: SharedStorageProperties,
        registry: Arc<ObjectStoreRegistry>,
        cluster_name: impl Into<String>,
    ) -> Self {
        Self { pool, node, shared_storage, registry, cluster_name: cluster_name.into() }
    }

    pub fn from_config(
        config: &Config,
        pool: PgPool,
        registry: Arc<ObjectStoreRegistry>,
    ) -> std::result::Result<Self, ConfigError> {
        let cluster_name = match config.get("app.ister.cluster.name")? {
            Some(name) => name,
            None => config.string("app.ister.server.name")?,
        };
        Ok(Self::new(
            pool,
            ThisNode::from_config(config)?,
            SharedStorageProperties::from_config(config)?,
            registry,
            cluster_name,
        ))
    }

    /// Name of the cluster-shared S3 cache directory (also its queue suffix).
    pub fn shared_cache_dir_name(cluster_name: &str) -> String {
        format!("{cluster_name}-s3-cache")
    }

    pub async fn for_this_node_if_any(&self) -> Result<Option<Directory>> {
        if self.shared_storage.is_shared_cache() {
            return directories::find_by_name(&self.pool, &Self::shared_cache_dir_name(&self.cluster_name)).await;
        }
        let node = self.node.get_or_create(&self.pool).await?;
        Ok(directories::find_by_type_and_node(&self.pool, TYPE_CACHE, node.id).await?.into_iter().next())
    }

    pub async fn for_this_node(&self) -> Result<Directory> {
        self.for_this_node_if_any()
            .await?
            .ok_or_else(|| StorageError::State("This node has no cache directory".to_string()))
    }

    /// The store writing into this node's cache directory.
    pub async fn store(&self) -> Result<Box<dyn CacheStore>> {
        self.store_for(self.for_this_node().await?)
    }

    pub fn store_for(&self, cache_directory: Directory) -> Result<Box<dyn CacheStore>> {
        if is_s3(&cache_directory) {
            let store = self.registry.for_directory(&cache_directory)?;
            return Ok(Box::new(S3CacheStore::new(cache_directory, store)));
        }
        Ok(Box::new(LocalCacheStore::new(cache_directory)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeObjectStore;
    use crate::testing::{local_directory, read_all, registry_of, s3_directory};
    use futures_util::TryStreamExt;
    use ister_db::testing::TestDb;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tempfile::TempDir;
    use tokio::io::{AsyncRead, ReadBuf};

    struct Local {
        tmp: TempDir,
        root: PathBuf,
        store: LocalCacheStore,
    }

    fn local() -> Local {
        let tmp = tempfile::tempdir().unwrap();
        // not created up front: the first write makes it
        // In the spelling a directory has in the database, which is what the paths of what is
        // stored are built on.
        let root = PathBuf::from(path_strings::portable(tmp.path().join("cache").to_str().unwrap()).into_owned());
        let store = LocalCacheStore::new(local_directory("node-cache-directory", root.to_str().unwrap()));
        Local { tmp, root, store }
    }

    impl Local {
        fn root(&self) -> &str {
            self.root.to_str().unwrap()
        }

        fn source(&self, name: &str, content: &str) -> PathBuf {
            let path = self.tmp.path().join(name);
            std::fs::write(&path, content).unwrap();
            path
        }

        fn files_under_root(&self) -> Vec<PathBuf> {
            let mut files = Vec::new();
            fs_util::walk_files(&self.root, &mut |path| {
                files.push(path);
                true
            })
            .unwrap();
            files
        }
    }

    #[tokio::test]
    async fn the_stored_path_is_the_directory_path_plus_the_key() {
        let t = local();
        assert_eq!(t.store.directory().name, "node-cache-directory");
        assert_eq!(t.store.path_for("photos/ab/abc.jpg"), format!("{}/photos/ab/abc.jpg", t.root()));
    }

    #[tokio::test]
    async fn writing_a_file_moves_it_into_the_cache() {
        let t = local();
        let source = t.source("finished.jpg", "jpeg");

        let stored = t.store.write_file("photos/ab/abc.jpg", &source, Some("image/jpeg")).await.unwrap();

        assert_eq!(stored, t.store.path_for("photos/ab/abc.jpg"));
        assert_eq!(std::fs::read_to_string(&stored).unwrap(), "jpeg");
        // the source is consumed
        assert!(!source.exists());
    }

    #[tokio::test]
    async fn writing_a_file_replaces_what_was_there() {
        let t = local();
        t.store.write_file("cover.jpg", &t.source("old.jpg", "old"), Some("image/jpeg")).await.unwrap();

        let stored = t.store.write_file("cover.jpg", &t.source("new.jpg", "new"), Some("image/jpeg")).await.unwrap();

        assert_eq!(std::fs::read_to_string(&stored).unwrap(), "new");
        assert_eq!(t.files_under_root(), [PathBuf::from(&stored)]);
    }

    #[tokio::test]
    async fn writing_a_stream_leaves_only_the_finished_file() {
        let t = local();
        let stored =
            t.store.write("subs/1/en.srt", body_from_bytes("1\nhello"), 7, Some("application/x-subrip")).await.unwrap();

        assert_eq!(stored, format!("{}/subs/1/en.srt", t.root()));
        assert_eq!(std::fs::read_to_string(&stored).unwrap(), "1\nhello");
        // no ".part-" temp file next to it
        assert_eq!(t.files_under_root(), [PathBuf::from(&stored)]);
    }

    #[tokio::test]
    async fn writing_a_stream_replaces_what_was_there() {
        let t = local();
        t.store.write_bytes("a.txt", b"first".to_vec(), Some("text/plain")).await.unwrap();

        let stored = t.store.write_bytes("a.txt", b"second".to_vec(), Some("text/plain")).await.unwrap();

        assert_eq!(std::fs::read_to_string(&stored).unwrap(), "second");
        assert_eq!(t.files_under_root().len(), 1);
    }

    /// Three bytes, then the connection is gone.
    struct Broken {
        served: usize,
    }

    impl AsyncRead for Broken {
        fn poll_read(mut self: Pin<&mut Self>, _cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
            if self.served < 3 {
                self.served += 1;
                buf.put_slice(b"x");
                return Poll::Ready(Ok(()));
            }
            Poll::Ready(Err(std::io::Error::other("connection reset")))
        }
    }

    #[tokio::test]
    async fn a_stream_that_breaks_off_leaves_nothing_behind() {
        let t = local();
        let broken: Body = Box::pin(Broken { served: 0 });

        let error = t.store.write("podcasts/episode.mp3", broken, 100, Some("audio/mpeg")).await.unwrap_err();

        assert!(matches!(error, StorageError::Io(_)));
        assert_eq!(error.to_string(), "connection reset");
        assert!(!t.store.exists(&t.store.path_for("podcasts/episode.mp3")).await.unwrap());
        assert_eq!(std::fs::read_dir(t.root.join("podcasts")).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn exists_and_stat_only_see_regular_files() {
        let t = local();
        let stored = t.store.write_bytes("a/b.txt", b"12345".to_vec(), Some("text/plain")).await.unwrap();

        assert!(t.store.exists(&stored).await.unwrap());
        let stat = t.store.stat(&stored).await.unwrap().unwrap();
        assert_eq!(stat.key, stored);
        assert_eq!(stat.size, 5);
        assert!(stat.last_modified.is_some());
        assert_eq!(stat.etag, None);
        // a folder is not a cache entry, and neither is a path that is not there
        let folder = t.root.join("a");
        assert!(!t.store.exists(folder.to_str().unwrap()).await.unwrap());
        assert_eq!(t.store.stat(folder.to_str().unwrap()).await.unwrap(), None);
        let missing = t.root.join("a/missing.txt");
        assert!(!t.store.exists(missing.to_str().unwrap()).await.unwrap());
        assert_eq!(t.store.stat(missing.to_str().unwrap()).await.unwrap(), None);
    }

    #[tokio::test]
    async fn delete_tells_whether_something_was_there() {
        let t = local();
        let stored = t.store.write_bytes("a.txt", b"x".to_vec(), Some("text/plain")).await.unwrap();

        assert!(t.store.delete(&stored).await.unwrap());
        assert!(!t.store.delete(&stored).await.unwrap());
        assert!(!t.store.exists(&stored).await.unwrap());
    }

    #[tokio::test]
    async fn list_walks_the_whole_cache_with_stored_paths_as_keys() {
        let t = local();
        let cover = t.store.write_bytes("covers/1.jpg", b"abc".to_vec(), Some("image/jpeg")).await.unwrap();
        let preview = t.store.write_bytes("photos/ab/abc.jpg", b"abcdef".to_vec(), Some("image/jpeg")).await.unwrap();

        let listed: Vec<ObjectStat> = t.store.list().try_collect().await.unwrap();
        let mut listed: Vec<(String, u64)> = listed.into_iter().map(|stat| (stat.key, stat.size)).collect();
        listed.sort();
        assert_eq!(listed, [(cover, 3), (preview, 6)]);
    }

    #[tokio::test]
    async fn list_of_a_cache_directory_that_does_not_exist_yet_is_empty() {
        let t = local();
        let listed: Vec<ObjectStat> = t.store.list().try_collect().await.unwrap();
        assert!(listed.is_empty());
    }

    #[tokio::test]
    async fn a_key_with_doubled_separators_is_stored_under_the_path_the_filesystem_gives_it() {
        let t = local();
        let stored = t.store.write_bytes("/subs//1/en.srt", b"x".to_vec(), None).await.unwrap();
        assert_eq!(stored, format!("{}/subs/1/en.srt", t.root()));
        assert!(t.store.exists(&stored).await.unwrap());
    }

    fn s3_cache(prefix: &str) -> (Arc<FakeObjectStore>, S3CacheStore) {
        let fake = Arc::new(FakeObjectStore::new("ister"));
        let path = if prefix.is_empty() { "s3://ister".to_string() } else { format!("s3://ister/{prefix}") };
        let store = S3CacheStore::new(s3_directory("cluster-s3-cache", &path, "garage"), fake.clone());
        (fake, store)
    }

    #[tokio::test]
    async fn an_s3_cache_stores_under_the_prefix_of_its_directory() {
        let (fake, store) = s3_cache("cache");
        assert_eq!(store.path_for("photos/ab/abc.jpg"), "s3://ister/cache/photos/ab/abc.jpg");

        let stored = store.write_bytes("photos/ab/abc.jpg", b"jpeg".to_vec(), Some("image/jpeg")).await.unwrap();
        assert_eq!(stored, store.path_for("photos/ab/abc.jpg"));
        assert_eq!(fake.content("cache/photos/ab/abc.jpg").unwrap(), b"jpeg");
        // a key that starts with a separator is the same key
        assert_eq!(store.write_bytes("/subs/1.srt", b"1".to_vec(), None).await.unwrap(), "s3://ister/cache/subs/1.srt");

        assert!(store.exists(&stored).await.unwrap());
        let stat = store.stat(&stored).await.unwrap().unwrap();
        assert_eq!((stat.key.as_str(), stat.size, stat.content_type.as_deref()), (stored.as_str(), 4, Some("image/jpeg")));

        let mut listed: Vec<String> = store.list().map_ok(|stat| stat.key).try_collect().await.unwrap();
        listed.sort();
        assert_eq!(listed, ["s3://ister/cache/photos/ab/abc.jpg", "s3://ister/cache/subs/1.srt"]);

        assert!(store.delete(&stored).await.unwrap());
        assert!(!store.delete(&stored).await.unwrap());
        assert!(!store.exists(&stored).await.unwrap());
        assert_eq!(store.stat(&stored).await.unwrap(), None);
    }

    #[tokio::test]
    async fn an_s3_cache_consumes_the_file_it_is_handed() {
        let (fake, store) = s3_cache("cache");
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("still.jpg");
        std::fs::write(&source, "jpeg").unwrap();

        let stored = store.write_file("stills/1.jpg", &source, Some("image/jpeg")).await.unwrap();

        assert_eq!(stored, "s3://ister/cache/stills/1.jpg");
        assert_eq!(fake.content("cache/stills/1.jpg").unwrap(), b"jpeg");
        assert!(!source.exists());
    }

    #[tokio::test]
    async fn an_s3_cache_without_a_prefix_is_the_bucket_root_and_lists_all_of_it() {
        let (fake, store) = s3_cache("");
        fake.insert("elsewhere/a.txt", "a");
        assert_eq!(store.write_bytes("covers/1.jpg", b"c".to_vec(), None).await.unwrap(), "s3://ister/covers/1.jpg");
        let mut listed: Vec<String> = store.list().map_ok(|stat| stat.key).try_collect().await.unwrap();
        listed.sort();
        assert_eq!(listed, ["s3://ister/covers/1.jpg", "s3://ister/elsewhere/a.txt"]);
    }

    async fn insert_node(pool: &PgPool, name: &str) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query("insert into node_entity (id, date_created, date_updated, name, url) values ($1, now(), now(), $2, $3)")
            .bind(id)
            .bind(name)
            .bind(format!("http://{name}:8080"))
            .execute(pool)
            .await
            .unwrap();
        id
    }

    async fn insert_local_directory(pool: &PgPool, name: &str, path: &str, directory_type: &str, node: Uuid) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into directory_entity (id, date_created, date_updated, node_entity_id, name, path, directory_type) \
             values ($1, now(), now(), $2, $3, $4, $5)",
        )
        .bind(id)
        .bind(node)
        .bind(name)
        .bind(path)
        .bind(directory_type)
        .execute(pool)
        .await
        .unwrap();
        id
    }

    fn resolver(db: &TestDb, shared: SharedStorageProperties, registry: Arc<ObjectStoreRegistry>) -> CacheDirectoryResolver {
        CacheDirectoryResolver::new(db.pool.clone(), ThisNode::new("node-a", "http://node-a:8080", "1.0.0"), shared, registry, "home")
    }

    #[tokio::test]
    async fn without_a_shared_cache_the_cache_is_the_cache_directory_of_this_node() {
        let Some(db) = TestDb::create().await else { return };
        let tmp = tempfile::tempdir().unwrap();
        let cache_path = tmp.path().join("cache");
        let subject = resolver(&db, SharedStorageProperties::default(), Arc::new(ObjectStoreRegistry::default()));

        // a node that never started has none; asking registers the node
        assert_eq!(subject.for_this_node_if_any().await.unwrap(), None);
        assert!(matches!(subject.for_this_node().await, Err(StorageError::State(m)) if m == "This node has no cache directory"));
        let node = crate::node::find_by_name(&db.pool, "node-a").await.unwrap().unwrap();

        let other = insert_node(&db.pool, "node-b").await;
        insert_local_directory(&db.pool, "node-b-cache-directory", "/cache-b", "CACHE", other).await;
        insert_local_directory(&db.pool, "disk1", "/disk1", "LIBRARY", node.id).await;
        let cache =
            insert_local_directory(&db.pool, "node-a-cache-directory", cache_path.to_str().unwrap(), "CACHE", node.id).await;

        let found = subject.for_this_node().await.unwrap();
        assert_eq!(found.id, cache);
        assert_eq!(found.name, "node-a-cache-directory");
        assert_eq!(directories::find_by_id(&db.pool, cache).await.unwrap(), Some(found));

        let store = subject.store().await.unwrap();
        let stored = store.write_bytes("covers/1.jpg", b"jpeg".to_vec(), None).await.unwrap();
        assert_eq!(stored, format!("{}/covers/1.jpg", cache_path.display()));
        assert_eq!(std::fs::read(&stored).unwrap(), b"jpeg");
        db.close().await;
    }

    #[tokio::test]
    async fn with_a_shared_cache_the_cache_is_the_s3_directory_of_the_cluster() {
        let Some(db) = TestDb::create().await else { return };
        let fake = Arc::new(FakeObjectStore::new("ister"));
        let shared = SharedStorageProperties {
            cache_s3_connection: Some("garage".to_string()),
            ..SharedStorageProperties::default()
        };
        let subject = resolver(&db, shared, registry_of("garage", fake.clone()));
        assert_eq!(CacheDirectoryResolver::shared_cache_dir_name("home"), "home-s3-cache");

        // not created yet by a node's startup
        assert_eq!(subject.for_this_node_if_any().await.unwrap(), None);
        // the node-local cache of this node is passed over once the shared one is configured
        let node = insert_node(&db.pool, "node-a").await;
        insert_local_directory(&db.pool, "node-a-cache-directory", "/cache", "CACHE", node).await;
        assert_eq!(subject.for_this_node_if_any().await.unwrap(), None);

        sqlx::query(
            "insert into directory_entity (id, date_created, date_updated, name, path, directory_type, storage_kind, \
             s3_connection, s3_bucket, s3_prefix) \
             values ($1, now(), now(), 'home-s3-cache', 's3://ister/cache', 'CACHE', 'S3', 'garage', 'ister', 'cache')",
        )
        .bind(Uuid::new_v4())
        .execute(&db.pool)
        .await
        .unwrap();

        let found = subject.for_this_node().await.unwrap();
        assert_eq!(found.name, "home-s3-cache");
        assert_eq!(found.node_entity_id, None);
        let store = subject.store().await.unwrap();
        let stored = store.write_bytes("covers/1.jpg", b"jpeg".to_vec(), Some("image/jpeg")).await.unwrap();
        assert_eq!(stored, "s3://ister/cache/covers/1.jpg");
        assert_eq!(read_all(fake.open("cache/covers/1.jpg").await.unwrap()).await, b"jpeg");
        db.close().await;
    }

    #[tokio::test]
    async fn the_store_of_an_s3_cache_needs_its_connection_on_this_node() {
        let Some(db) = TestDb::create().await else { return };
        let subject = resolver(&db, SharedStorageProperties::default(), Arc::new(ObjectStoreRegistry::default()));
        let directory = s3_directory("home-s3-cache", "s3://ister/cache", "garage");
        assert!(matches!(subject.store_for(directory), Err(StorageError::State(_))));
        db.close().await;
    }

    #[tokio::test]
    async fn the_cluster_name_falls_back_to_the_name_of_the_server() {
        let Some(db) = TestDb::create().await else { return };
        // the shipped default of app.ister.cluster.name is the server's name
        let config = Config::with_defaults([
            ("APP_ISTER_SERVER_NAME".to_string(), "solo".to_string()),
            ("APP_ISTER_SERVER_CACHE_S3_CONNECTION".to_string(), "garage".to_string()),
        ])
        .unwrap();
        let subject =
            CacheDirectoryResolver::from_config(&config, db.pool.clone(), Arc::new(ObjectStoreRegistry::default())).unwrap();
        assert_eq!(subject.cluster_name, "solo");
        assert_eq!(subject.node.name, "solo");
        assert!(subject.shared_storage.is_shared_cache());
        sqlx::query(
            "insert into directory_entity (id, date_created, date_updated, name, path, directory_type, storage_kind, \
             s3_connection, s3_bucket, s3_prefix) \
             values ($1, now(), now(), 'solo-s3-cache', 's3://ister/cache', 'CACHE', 'S3', 'garage', 'ister', 'cache')",
        )
        .bind(Uuid::new_v4())
        .execute(&db.pool)
        .await
        .unwrap();
        assert_eq!(subject.for_this_node().await.unwrap().name, "solo-s3-cache");
        db.close().await;
    }
}
