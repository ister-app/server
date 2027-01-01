//! A node for a test: a database of its own, a temp directory for its library directories and
//! its cache, an in-memory bucket, and the dependencies of the handlers with a publisher that
//! records instead of sending.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ister_config::Config;
use ister_core::ffmpeg::Ffmpeg;
use ister_core::queues::{DirectoryQueueNames, HelperProperties};
use ister_db::rows::{Directory, Library, MediaFile};
use ister_db::testing::TestDb;
use ister_disk::deps::ScanSettings;
use ister_disk::store::{self, DirectoryContext};
use ister_disk::{DiskDeps, Publisher, Sent};
use ister_node::{MediaFileInputResolver, NodeTokenManager, RemoteNodeClient};
use ister_storage::fake::FakeObjectStore;
use ister_storage::{
    CacheDirectoryResolver, FileAccess, LibraryWriteStoreResolver, LocalCopy, ObjectStore, ObjectStoreRegistry,
    S3Properties, SharedStorageProperties, ThisNode,
};
use sqlx::PgPool;
use tempfile::TempDir;
use uuid::Uuid;

pub const NODE: &str = "test-node";
pub const S3_CONNECTION: &str = "fake";
pub const BUCKET: &str = "media";

pub struct World {
    pub db: TestDb,
    pub deps: DiskDeps,
    pub tmp: TempDir,
    pub node_id: Uuid,
    /// The bucket behind the connection [`S3_CONNECTION`].
    pub s3: Arc<FakeObjectStore>,
    /// This node's cache directory, `<tmp>/cache`.
    pub cache: Directory,
}

impl World {
    /// `None` without `ISTER_TEST_DATABASE`: the test then returns early.
    pub async fn create() -> Option<Self> {
        let db = TestDb::create().await?;
        let pool = db.pool.clone();
        let tmp = tempfile::tempdir().unwrap();
        let s3 = Arc::new(FakeObjectStore::new(BUCKET));
        let store: Arc<dyn ObjectStore> = s3.clone();
        let registry = Arc::new(ObjectStoreRegistry::of([(S3_CONNECTION.to_string(), store)]).unwrap());
        let node = ThisNode::new(NODE, "http://test-node", "0.0.0-test");
        let node_id = node.get_or_create(&pool).await.unwrap().id;
        let tokens = Arc::new(NodeTokenManager::fixed(pool.clone(), "download-token", "upload-token"));
        let tmp_dir = tmp.path().join("tmp");
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let mut config = Config::with_defaults([]).unwrap();
        config.set("app.ister.server.name", NODE);
        config.set("app.ister.server.tmp-dir", tmp_dir.to_str().unwrap());
        let deps = DiskDeps {
            config: Arc::new(config),
            pool: pool.clone(),
            publisher: Publisher::recording(),
            node: node.clone(),
            queue_names: Arc::new(DirectoryQueueNames::new(
                Vec::new(),
                HelperProperties::default(),
                Vec::new(),
                false,
                NODE,
                "test-cluster",
            )),
            registry: registry.clone(),
            files: FileAccess::new(registry.clone()),
            local_copy: Arc::new(LocalCopy::new(registry.clone(), &S3Properties::default(), tmp_dir.to_str().unwrap())),
            cache: Arc::new(CacheDirectoryResolver::new(
                pool.clone(),
                node.clone(),
                SharedStorageProperties::default(),
                registry.clone(),
                "test-cluster",
            )),
            write_stores: Arc::new(LibraryWriteStoreResolver::new(pool.clone(), node.clone(), registry.clone())),
            inputs: Arc::new(MediaFileInputResolver::new(
                pool.clone(),
                tokens.clone(),
                registry.clone(),
                S3Properties::default(),
                NODE,
                "http://test-node",
            )),
            remote: RemoteNodeClient::new(tokens),
            ffmpeg: Arc::new(Ffmpeg::new(ffmpeg_dir())),
            scan: Arc::new(ScanSettings::default()),
            scan_state: Arc::default(),
            concurrency: 3,
        };
        let mut world =
            Self { db, deps, tmp, node_id, s3, cache: placeholder_directory() };
        let cache_path = world.tmp.path().join("cache");
        std::fs::create_dir_all(&cache_path).unwrap();
        world.cache = world
            .insert_directory(&format!("{NODE}-cache-directory"), cache_path.to_str().unwrap(), None, "CACHE", false)
            .await;
        Some(world)
    }

    pub fn pool(&self) -> &PgPool {
        &self.deps.pool
    }

    pub async fn close(self) {
        self.db.close().await;
    }

    /// What was published since the last call.
    pub fn sent(&self) -> Vec<Sent> {
        self.deps.publisher.take()
    }

    /// The queues of what was published since the last call, without the search index requests.
    pub fn sent_queues(&self) -> Vec<String> {
        self.sent().into_iter().map(|m| m.queue).filter(|q| q != "app.ister.server.SearchIndexRequested").collect()
    }

    pub async fn library(&self, library_type: &str) -> Library {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into library_entity (id, date_created, date_updated, library_type, name)
             values ($1, now(), now(), $2, $3)",
        )
        .bind(id)
        .bind(library_type)
        .bind(format!("{library_type}-{id}"))
        .execute(self.pool())
        .await
        .unwrap();
        store::find_library(self.pool(), id).await.unwrap().unwrap()
    }

    async fn insert_directory(
        &self,
        name: &str,
        path: &str,
        library: Option<Uuid>,
        directory_type: &str,
        s3: bool,
    ) -> Directory {
        let id = Uuid::new_v4();
        let location = s3.then(|| ister_storage::ObjectRef::parse(path).unwrap());
        sqlx::query(
            "insert into directory_entity
               (id, date_created, date_updated, node_entity_id, library_entity_id, name, path, directory_type,
                storage_kind, s3_connection, s3_bucket, s3_prefix)
             values ($1, now(), now(), $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(id)
        .bind((!s3).then_some(self.node_id))
        .bind(library)
        .bind(name)
        .bind(path)
        .bind(directory_type)
        .bind(if s3 { "S3" } else { "LOCAL" })
        .bind(s3.then_some(S3_CONNECTION))
        .bind(location.as_ref().map(|l| l.bucket.clone()))
        .bind(location.as_ref().map(|l| l.key.clone()))
        .execute(self.pool())
        .await
        .unwrap();
        if s3 {
            sqlx::query("insert into directory_node (directory_entity_id, node_entity_id) values ($1, $2)")
                .bind(id)
                .bind(self.node_id)
                .execute(self.pool())
                .await
                .unwrap();
        }
        store::find_directory(self.pool(), id).await.unwrap().unwrap()
    }

    /// A local library directory `<tmp>/<name>` of this node, created on disk.
    pub async fn local_directory(&self, name: &str, library: &Library) -> DirectoryContext {
        let path = self.tmp.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        let directory = self.insert_directory(name, path.to_str().unwrap(), Some(library.id), "LIBRARY", false).await;
        store::context_of(self.pool(), directory).await.unwrap()
    }

    /// A local library directory of this node at `<tmp>/<relative>`, which is made when it is not there.
    pub async fn local_directory_at(&self, name: &str, relative: &str, library: &Library) -> DirectoryContext {
        let path = self.tmp.path().join(relative);
        std::fs::create_dir_all(&path).unwrap();
        let directory = self.insert_directory(name, path.to_str().unwrap(), Some(library.id), "LIBRARY", false).await;
        store::context_of(self.pool(), directory).await.unwrap()
    }

    /// An S3 library directory `s3://media/<prefix>` this node is attached to.
    pub async fn s3_directory(&self, name: &str, library: &Library, prefix: &str) -> DirectoryContext {
        let path = format!("s3://{BUCKET}/{prefix}");
        let directory = self.insert_directory(name, &path, Some(library.id), "LIBRARY", true).await;
        store::context_of(self.pool(), directory).await.unwrap()
    }

    /// A library of this type with one local directory named `name`.
    pub async fn library_directory(&self, library_type: &str, name: &str) -> DirectoryContext {
        let library = self.library(library_type).await;
        self.local_directory(name, &library).await
    }

    /// Writes a file below a local directory; returns its absolute path as the rows store it.
    pub fn write(&self, ctx: &DirectoryContext, relative: &str, content: &[u8]) -> String {
        let path = Path::new(&ctx.directory.path).join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path.to_str().unwrap().to_string()
    }

    /// Puts an object below an S3 directory; returns its `s3://` uri as the rows store it.
    pub fn put(&self, ctx: &DirectoryContext, relative: &str, content: &[u8]) -> String {
        let uri = format!("{}/{relative}", ctx.directory.path);
        self.s3.insert(&ister_storage::ObjectRef::parse(&uri).unwrap().key, content.to_vec());
        uri
    }

    pub async fn media_file(&self, ctx: &DirectoryContext, path: &str) -> Option<MediaFile> {
        let mut conn = self.pool().acquire().await.unwrap();
        store::find_media_file(&mut conn, ctx.directory.id, path).await.unwrap()
    }

    /// Has the scanners of the directory look at one file, as a scan request for it would.
    pub async fn file_scan(&self, ctx: &DirectoryContext, path: &str, size: i64) {
        use ister_core::messaging::Handler;
        let request = ister_wire::messages::FileScanRequestedData {
            event_type: Some(ister_wire::EventType::FileScanRequested),
            path: Some(path.to_string()),
            regular_file: Some(true),
            size,
            directory_entity_uuid: Some(ctx.directory.id),
            ..Default::default()
        };
        ister_disk::scan::FileScanRequestedHandler::new(self.deps.clone()).handle(request).await.unwrap();
    }

    /// Scans the directory, as a scan request for it would.
    pub async fn scan(&self, ctx: &DirectoryContext) -> Result<(), ister_core::HandlerError> {
        use ister_core::messaging::Handler;
        let request = ister_wire::messages::NewDirectoriesScanRequestedData {
            event_type: Some(ister_wire::EventType::NewDirectoriesScanRequest),
            directory_entity_uuid: Some(ctx.directory.id),
            ..Default::default()
        };
        ister_disk::scan::NewDirectoriesScanRequestedHandler::new(self.deps.clone()).handle(request).await
    }

    /// A stream row of a media file; `set` are further `column = value` assignments.
    pub async fn stream(&self, media_file: Uuid, codec_type: &str, width: i32, set: &str) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into media_file_stream_entity
               (id, date_created, date_updated, media_file_entity_id, stream_index, codec_name, codec_type, width,
                height, path)
             values ($1, now(), now(), $2, 0, 'h264', $3, $4, 0, '')",
        )
        .bind(id)
        .bind(media_file)
        .bind(codec_type)
        .bind(width)
        .execute(self.pool())
        .await
        .unwrap();
        if !set.is_empty() {
            self.execute(&format!("update media_file_stream_entity set {set} where id = '{id}'")).await;
        }
        id
    }

    /// Runs one statement of the test's own making.
    pub async fn execute(&self, statement: &str) {
        sqlx::query(sqlx::AssertSqlSafe(statement.to_string())).execute(self.pool()).await.unwrap();
    }

    /// The one value a query of the test's own making gives.
    pub async fn value<T>(&self, query: &str) -> T
    where
        T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
    {
        sqlx::query_scalar(sqlx::AssertSqlSafe(query.to_string())).fetch_one(self.pool()).await.unwrap()
    }

    /// The messages published since the last call on queues of this event, search requests left out.
    pub fn sent_of<T: ister_wire::WireMessage>(&self, event: ister_wire::EventType) -> Vec<T> {
        let base = event.queue_base().unwrap_or_default();
        self.sent()
            .into_iter()
            .filter(|m| m.queue == base || m.queue.starts_with(&format!("{base}.")))
            .filter_map(|m| m.as_message())
            .collect()
    }

    /// `select count(*) from <table>`.
    pub async fn count(&self, table: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("select count(*) from {table}")))
            .fetch_one(self.pool())
            .await
            .unwrap()
    }
}

fn placeholder_directory() -> Directory {
    Directory {
        id: Uuid::nil(),
        date_created: Default::default(),
        date_updated: Default::default(),
        node_entity_id: None,
        library_entity_id: None,
        name: String::new(),
        path: String::new(),
        directory_type: String::new(),
        storage_kind: String::new(),
        s3_connection: None,
        s3_bucket: None,
        s3_prefix: None,
    }
}

/// The folder ffmpeg and ffprobe are in, from `PATH`; `/usr/bin` when they are nowhere.
pub fn ffmpeg_dir() -> PathBuf {
    which("ffprobe").and_then(|path| path.parent().map(Path::to_path_buf)).unwrap_or_else(|| PathBuf::from("/usr/bin"))
}

/// The full path of a program on `PATH`.
pub fn which(program: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")
        .and_then(|paths| std::env::split_paths(&paths).map(|dir| dir.join(program)).find(|path| path.is_file()))
}

pub fn has_ffmpeg() -> bool {
    which("ffmpeg").is_some() && which("ffprobe").is_some()
}
