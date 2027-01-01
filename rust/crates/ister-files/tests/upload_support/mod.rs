//! A node for the tests of the upload, artwork and diagnostics routes: a database of its own, a
//! temp directory with a movie library and the cache, an in-memory bucket, a publisher that
//! records what it is given, and the routes themselves.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use ister_config::Config;
use ister_core::messaging::{Broker, MessageSender};
use ister_db::rows::Directory;
use ister_db::testing::TestDb;
use ister_disk::{DiskDeps, Publisher, Sent};
use ister_domain::library_access::LibraryAccess;
use ister_files::FilesDeps;
use ister_node::NodeTokenManager;
use ister_storage::fake::FakeObjectStore;
use ister_storage::{ObjectStore, ObjectStoreRegistry};
use ister_web::Principal;
use ister_web::principal::Role;
use serde_json::Value;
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
    pub s3: Arc<FakeObjectStore>,
    pub router: Router,
    /// A movie library.
    pub library: Uuid,
    /// Its local directory, `<tmp>/movies`.
    pub movies: Directory,
    pub node_id: Uuid,
}

pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| panic!("no JSON: {:?}", self.text()))
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(|value| value.to_str().unwrap())
    }
}

pub fn principal(subject: &str, roles: &[Role]) -> Principal {
    Principal {
        subject: subject.to_string(),
        roles: roles.iter().copied().collect(),
        bearer: true,
        name: Some(format!("Name of {subject}")),
        email: None,
    }
}

pub fn user(subject: &str) -> Principal {
    principal(subject, &[Role::User])
}

pub fn admin() -> Principal {
    principal("boss", &[Role::User, Role::Admin])
}

impl World {
    /// `None` without `ISTER_TEST_DATABASE`: the test then returns early.
    pub async fn create() -> Option<Self> {
        Self::with(|_| {}).await
    }

    pub async fn with(configure: impl FnOnce(&mut Config)) -> Option<Self> {
        let db = TestDb::create().await?;
        let pool = db.pool.clone();
        let tmp = tempfile::tempdir().unwrap();
        let s3 = Arc::new(FakeObjectStore::new(BUCKET));
        let store: Arc<dyn ObjectStore> = s3.clone();
        let registry = Arc::new(ObjectStoreRegistry::of([(S3_CONNECTION.to_string(), store)]).unwrap());
        let mut config = Config::with_defaults([]).unwrap();
        config.set("app.ister.server.name", NODE);
        config.set("app.ister.server.url", "http://test-node");
        config.set("app.ister.server.tmp-dir", tmp.path().join("tmp").to_str().unwrap());
        // The machine the tests run on is not to decide whether an upload fits.
        config.set("app.ister.upload.min-free-space", "0");
        configure(&mut config);
        let sender = MessageSender::new(Broker::from_uri("amqp://127.0.0.1:1/%2F"));
        let tokens = Arc::new(NodeTokenManager::fixed(pool.clone(), "download-token", "upload-token"));
        let mut disk = DiskDeps::from_config(Arc::new(config), pool.clone(), sender, registry, tokens).unwrap();
        disk.publisher = Publisher::recording();
        let node_id = disk.node.get_or_create(&pool).await.unwrap().id;
        let deps = FilesDeps::new(disk, Arc::new(LibraryAccess::new()));
        let router = Router::new()
            .merge(ister_files::upload::routes(deps.clone()))
            .merge(ister_files::artwork::routes(deps.clone()))
            .merge(ister_files::diagnostics::routes(deps.clone()));
        let mut world =
            Self { db, deps, tmp, s3, router, library: Uuid::nil(), movies: placeholder_directory(), node_id };
        let cache = world.tmp.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        world.insert_directory("the-cache", cache.to_str().unwrap(), None, "CACHE", Some(node_id), false).await;
        world.library = world.library("Movies", "MOVIE").await;
        world.movies = world.local_directory("movies", world.library).await;
        Some(world)
    }

    pub fn pool(&self) -> &PgPool {
        self.deps.pool()
    }

    pub async fn close(self) {
        let Self { db, deps, router, .. } = self;
        drop(router);
        drop(deps);
        db.close().await;
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.tmp.path().join("cache")
    }

    pub async fn library(&self, name: &str, library_type: &str) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into library_entity (id, date_created, date_updated, library_type, name, visible_to_all)
             values ($1, now(), now(), $2, $3, true)",
        )
        .bind(id)
        .bind(library_type)
        .bind(name)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    /// A directory of this node, `<tmp>/<name>`, which is made.
    pub async fn local_directory(&self, name: &str, library: Uuid) -> Directory {
        let path = self.tmp.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        self.insert_directory(name, path.to_str().unwrap(), Some(library), "LIBRARY", Some(self.node_id), false).await
    }

    /// A directory another node holds.
    pub async fn remote_directory(&self, name: &str, library: Uuid) -> Directory {
        let node = Uuid::new_v4();
        sqlx::query(
            "insert into node_entity (id, date_created, date_updated, name, url)
             values ($1, now(), now(), 'node-b', 'http://node-b:8080/api')",
        )
        .bind(node)
        .execute(self.pool())
        .await
        .unwrap();
        self.insert_directory(name, &format!("/elsewhere/{name}"), Some(library), "LIBRARY", Some(node), false).await
    }

    pub async fn s3_directory(&self, name: &str, prefix: &str, library: Uuid) -> Directory {
        let path = format!("s3://{BUCKET}/{prefix}");
        let directory = self.insert_directory(name, &path, Some(library), "LIBRARY", None, true).await;
        sqlx::query("insert into directory_node (directory_entity_id, node_entity_id) values ($1, $2)")
            .bind(directory.id)
            .bind(self.node_id)
            .execute(self.pool())
            .await
            .unwrap();
        directory
    }

    async fn insert_directory(
        &self,
        name: &str,
        path: &str,
        library: Option<Uuid>,
        directory_type: &str,
        node: Option<Uuid>,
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
        .bind(node)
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
        ister_storage::directories::find_by_id(self.pool(), id).await.unwrap().unwrap()
    }

    pub async fn movie(&self, name: &str, year: i32) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into movie_entity (id, date_created, date_updated, library_entity_id, name, release_year)
             values ($1, now(), now(), $2, $3, $4)",
        )
        .bind(id)
        .bind(self.library)
        .bind(name)
        .bind(year)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    /// A media file row of a movie; `path` is the stored path.
    pub async fn media_file(&self, directory: &Directory, path: &str, movie: Option<Uuid>, size: i64) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into media_file_entity
               (id, date_created, date_updated, directory_entity_id, path, size, movie_entity_id, game_entry_file)
             values ($1, now(), now(), $2, $3, $4, $5, false)",
        )
        .bind(id)
        .bind(directory.id)
        .bind(path)
        .bind(size)
        .bind(movie)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    /// An image row in the cache directory; `set` are further `column = value` assignments.
    pub async fn image(&self, image_type: &str, set: &str) -> Uuid {
        let id = Uuid::new_v4();
        let cache: Uuid = self.value("select id from directory_entity where directory_type = 'CACHE'").await;
        sqlx::query(
            "insert into image_entity (id, date_created, date_updated, directory_entity_id, path, type, selected)
             values ($1, now(), now(), $2, $3, $4, false)",
        )
        .bind(id)
        .bind(cache)
        .bind(format!("{}/{id}.jpg", self.cache_dir().display()))
        .bind(image_type)
        .execute(self.pool())
        .await
        .unwrap();
        if !set.is_empty() {
            self.execute(&format!("update image_entity set {set} where id = '{id}'")).await;
        }
        id
    }

    /// What was published since the last call.
    pub fn sent(&self) -> Vec<Sent> {
        self.deps.disk.publisher.take()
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

    pub async fn get(&self, path: &str, principal: Option<&Principal>) -> Answer {
        self.send("GET", path, principal, &[], Body::empty()).await
    }

    /// A POST with its `Content-Length`, as every client sends it.
    pub async fn post(
        &self,
        path: &str,
        principal: Option<&Principal>,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Answer {
        let length = body.len().to_string();
        let mut all = headers.to_vec();
        all.push(("Content-Length", &length));
        self.send("POST", path, principal, &all, Body::from(body.to_vec())).await
    }

    pub async fn post_json(&self, path: &str, principal: Option<&Principal>, body: &Value) -> Answer {
        self.post(path, principal, &[("Content-Type", "application/json")], body.to_string().as_bytes()).await
    }

    pub async fn send(
        &self,
        method: &str,
        path: &str,
        principal: Option<&Principal>,
        headers: &[(&str, &str)],
        body: Body,
    ) -> Answer {
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let mut request = request.body(body).unwrap();
        if let Some(principal) = principal {
            request.extensions_mut().insert(principal.clone());
        }
        let response = self.router.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let body = axum::body::to_bytes(body, usize::MAX).await.unwrap().to_vec();
        Answer { status: parts.status, headers: parts.headers, body }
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
