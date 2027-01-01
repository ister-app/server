//! A node for the tests of the downloads, the images and the readers: a database of its own, a
//! temp directory for its library directory, its cache and its tmp dir, an in-memory bucket,
//! and the routes of this crate around them.

#![allow(dead_code)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use ister_config::Config;
use ister_core::ffmpeg::Ffmpeg;
use ister_core::queues::{DirectoryQueueNames, HelperProperties};
use ister_db::rows::Directory;
use ister_db::testing::TestDb;
use ister_disk::deps::ScanSettings;
use ister_disk::{DiskDeps, Publisher};
use ister_domain::library_access::LibraryAccess;
use ister_files::FilesDeps;
use ister_node::{MediaFileInputResolver, NodeTokenManager, RemoteNodeClient};
use ister_storage::fake::FakeObjectStore;
use ister_storage::{
    CacheDirectoryResolver, FileAccess, LibraryWriteStoreResolver, LocalCopy, ObjectStore, ObjectStoreRegistry,
    S3Properties, SharedStorageProperties, ThisNode,
};
use sqlx::PgPool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

pub const NODE: &str = "test-node";
pub const S3_CONNECTION: &str = "fake";
pub const BUCKET: &str = "media";

pub struct World {
    pub db: TestDb,
    pub deps: Arc<FilesDeps>,
    pub tmp: TempDir,
    pub node_id: Uuid,
    pub s3: Arc<FakeObjectStore>,
    /// A local library directory of this node, `<tmp>/library`.
    pub library: Directory,
    /// An S3 library directory this node is attached to, `s3://media/library`.
    pub s3_library: Directory,
    /// This node's cache directory, `<tmp>/cache`.
    pub cache: Directory,
}

/// What a route answered, read to the end.
pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap()
    }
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
        let disk = DiskDeps {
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
            ffmpeg: Arc::new(Ffmpeg::new(PathBuf::from("/usr/bin"))),
            scan: Arc::new(ScanSettings::default()),
            scan_state: Arc::default(),
            concurrency: 1,
        };
        let deps = FilesDeps::new(disk, Arc::new(LibraryAccess::new()));
        for folder in ["library", "cache"] {
            std::fs::create_dir_all(tmp.path().join(folder)).unwrap();
        }
        let library_path = tmp.path().join("library").to_str().unwrap().to_string();
        let cache_path = tmp.path().join("cache").to_str().unwrap().to_string();
        let library = directory(&pool, node_id, "library", &library_path, "LIBRARY", false).await;
        let s3_library = directory(&pool, node_id, "library-s3", "s3://media/library", "LIBRARY", true).await;
        let cache = directory(&pool, node_id, &format!("{NODE}-cache-directory"), &cache_path, "CACHE", false).await;
        Some(Self { db, deps, tmp, node_id, s3, library, s3_library, cache })
    }

    pub fn pool(&self) -> &PgPool {
        self.deps.pool()
    }

    pub async fn close(self) {
        let Self { db, deps, .. } = self;
        drop(deps);
        db.close().await;
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.tmp.path().join("tmp")
    }

    /// The routes of one family, as they are served.
    pub fn app(&self, routes: fn(Arc<FilesDeps>) -> Router) -> Router {
        routes(self.deps.clone())
    }

    /// Writes a file below the local library directory; its path as a row stores it.
    pub fn write(&self, relative: &str, content: &[u8]) -> String {
        let path = Path::new(&self.library.path).join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path.to_str().unwrap().to_string()
    }

    /// Puts an object below the S3 library directory; its `s3://` uri as a row stores it.
    pub fn put(&self, relative: &str, content: &[u8]) -> String {
        self.s3.insert(&format!("library/{relative}"), content.to_vec());
        format!("s3://{BUCKET}/library/{relative}")
    }

    /// A media file row of this path, in the directory the path is in.
    pub async fn media_file(&self, path: &str, set: &str) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into media_file_entity (id, date_created, date_updated, directory_entity_id, path, size)
             values ($1, now(), now(), $2, $3, 1)",
        )
        .bind(id)
        .bind(self.directory_of(path))
        .bind(path)
        .execute(self.pool())
        .await
        .unwrap();
        if !set.is_empty() {
            self.execute(&format!("update media_file_entity set {set} where id = '{id}'")).await;
        }
        id
    }

    /// A media file row of this path that is a format of a book.
    pub async fn book_file(&self, path: &str, set: &str) -> Uuid {
        let book = self.book().await;
        let id = self.media_file(path, set).await;
        self.execute(&format!("update media_file_entity set book_entity_id = '{book}' where id = '{id}'")).await;
        id
    }

    pub async fn book(&self) -> Uuid {
        let library = Uuid::new_v4();
        sqlx::query(
            "insert into library_entity (id, date_created, date_updated, library_type, name)
             values ($1, now(), now(), 'BOOK', $2)",
        )
        .bind(library)
        .bind(format!("books-{library}"))
        .execute(self.pool())
        .await
        .unwrap();
        let book = Uuid::new_v4();
        sqlx::query(
            "insert into book_entity (id, date_created, date_updated, library_entity_id, name, release_year, path_year)
             values ($1, now(), now(), $2, 'A book', 0, 0)",
        )
        .bind(book)
        .bind(library)
        .execute(self.pool())
        .await
        .unwrap();
        book
    }

    pub async fn image(&self, path: &str) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into image_entity (id, date_created, date_updated, directory_entity_id, path, type)
             values ($1, now(), now(), $2, $3, 'COVER')",
        )
        .bind(id)
        .bind(self.directory_of(path))
        .bind(path)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    pub async fn stream(&self, media_file: Uuid, codec_type: &str, path: &str) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into media_file_stream_entity
               (id, date_created, date_updated, media_file_entity_id, stream_index, codec_name, codec_type, width,
                height, path)
             values ($1, now(), now(), $2, 0, 'subrip', $3, 0, 0, $4)",
        )
        .bind(id)
        .bind(media_file)
        .bind(codec_type)
        .bind(path)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    fn directory_of(&self, path: &str) -> Uuid {
        if path.starts_with("s3://") { self.s3_library.id } else { self.library.id }
    }

    pub async fn execute(&self, statement: &str) {
        sqlx::query(sqlx::AssertSqlSafe(statement.to_string())).execute(self.pool()).await.unwrap();
    }
}

async fn directory(pool: &PgPool, node: Uuid, name: &str, path: &str, directory_type: &str, s3: bool) -> Directory {
    let id = Uuid::new_v4();
    let location = s3.then(|| ister_storage::ObjectRef::parse(path).unwrap());
    sqlx::query(
        "insert into directory_entity
           (id, date_created, date_updated, node_entity_id, name, path, directory_type,
            storage_kind, s3_connection, s3_bucket, s3_prefix)
         values ($1, now(), now(), $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(id)
    .bind((!s3).then_some(node))
    .bind(name)
    .bind(path)
    .bind(directory_type)
    .bind(if s3 { "S3" } else { "LOCAL" })
    .bind(s3.then_some(S3_CONNECTION))
    .bind(location.as_ref().map(|l| l.bucket.clone()))
    .bind(location.as_ref().map(|l| l.key.clone()))
    .execute(pool)
    .await
    .unwrap();
    if s3 {
        sqlx::query("insert into directory_node (directory_entity_id, node_entity_id) values ($1, $2)")
            .bind(id)
            .bind(node)
            .execute(pool)
            .await
            .unwrap();
    }
    ister_disk::store::find_directory(pool, id).await.unwrap().unwrap()
}

/// One request to the routes; `headers` are name and value pairs.
pub async fn call(app: &Router, method: &str, uri: &str, headers: &[(&str, &str)], body: Vec<u8>) -> Answer {
    let mut request = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = axum::body::to_bytes(body, usize::MAX).await.unwrap().to_vec();
    Answer { status: parts.status, headers: parts.headers, body }
}

pub async fn get(app: &Router, uri: &str) -> Answer {
    call(app, "GET", uri, &[], Vec::new()).await
}

pub async fn get_with(app: &Router, uri: &str, headers: &[(&str, &str)]) -> Answer {
    call(app, "GET", uri, headers, Vec::new()).await
}

/// A zip archive of these entries, in this order; `stored` names the ones that are not packed.
pub fn zip_bytes(entries: &[(&str, &[u8])], stored: &[&str]) -> Vec<u8> {
    use zip::write::SimpleFileOptions;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        let method =
            if stored.contains(name) { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated };
        zip.start_file(*name, SimpleFileOptions::default().compression_method(method)).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// A picture of one colour, as PNG or JPEG bytes by the extension of `name`.
pub fn picture(name: &str, width: u32, height: u32, transparent: bool) -> Vec<u8> {
    let format = if name.ends_with(".png") { image::ImageFormat::Png } else { image::ImageFormat::Jpeg };
    let mut bytes = std::io::Cursor::new(Vec::new());
    if transparent {
        let pixels = image::RgbaImage::from_pixel(width, height, image::Rgba([40, 80, 120, 0]));
        image::DynamicImage::from(pixels).write_to(&mut bytes, format).unwrap();
    } else {
        let pixels = image::RgbImage::from_pixel(width, height, image::Rgb([40, 80, 120]));
        image::DynamicImage::from(pixels).write_to(&mut bytes, format).unwrap();
    }
    bytes.into_inner()
}

pub fn dimensions(bytes: &[u8]) -> (u32, u32) {
    let decoded = ister_files::images::scaler::decode(bytes).unwrap();
    (decoded.width(), decoded.height())
}
