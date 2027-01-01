//! A node for the tests of the game routes: a database of its own, a temp directory with a
//! game library and the cache, an in-memory bucket, and the routes themselves.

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
use ister_disk::DiskDeps;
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
    /// A game library everybody may see.
    pub library: Uuid,
    /// Its local directory, `<tmp>/games`.
    pub directory: Directory,
    node_id: Uuid,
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
        configure(&mut config);
        // Without a broker a send fails, which a test that sends will notice.
        let sender = MessageSender::new(Broker::from_uri("amqp://127.0.0.1:1/%2F"));
        let tokens = Arc::new(NodeTokenManager::fixed(pool.clone(), "download-token", "upload-token"));
        let disk = DiskDeps::from_config(Arc::new(config), pool.clone(), sender, registry, tokens).unwrap();
        let node_id = disk.node.get_or_create(&pool).await.unwrap().id;
        let deps = FilesDeps::new(disk, Arc::new(LibraryAccess::new()));
        let router = ister_files::games::routes(deps.clone());
        let library = Uuid::new_v4();
        let mut world =
            Self { db, deps, tmp, s3, router, library, directory: placeholder_directory(), node_id };
        world.library = world.library("games", true).await;
        std::fs::create_dir_all(world.tmp.path().join("cache")).unwrap();
        let cache = world.tmp.path().join("cache");
        world.insert_directory("the-cache", cache.to_str().unwrap(), None, "CACHE", false).await;
        let games = world.tmp.path().join("games");
        std::fs::create_dir_all(&games).unwrap();
        world.directory =
            world.insert_directory("games", games.to_str().unwrap(), Some(world.library), "LIBRARY", false).await;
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

    pub async fn library(&self, name: &str, visible_to_all: bool) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into library_entity (id, date_created, date_updated, library_type, name, visible_to_all)
             values ($1, now(), now(), 'GAME', $2, $3)",
        )
        .bind(id)
        .bind(name)
        .bind(visible_to_all)
        .execute(self.pool())
        .await
        .unwrap();
        id
    }

    pub async fn s3_directory(&self, name: &str, prefix: &str) -> Directory {
        self.insert_directory(name, &format!("s3://{BUCKET}/{prefix}"), Some(self.library), "LIBRARY", true).await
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
        ister_storage::directories::find_by_id(self.pool(), id).await.unwrap().unwrap()
    }

    /// A game row; `set` are further `column = value` assignments.
    pub async fn game(&self, library: Uuid, name: &str, platform: &str, form: &str, set: &str) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into game_entity (id, date_created, date_updated, library_entity_id, platform, form, name)
             values ($1, now(), now(), $2, $3, $4, $5)",
        )
        .bind(id)
        .bind(library)
        .bind(platform)
        .bind(form)
        .bind(name)
        .execute(self.pool())
        .await
        .unwrap();
        if !set.is_empty() {
            self.execute(&format!("update game_entity set {set} where id = '{id}'")).await;
        }
        id
    }

    /// A single-file game of the library everybody sees.
    pub async fn rom(&self, name: &str) -> Uuid {
        self.game(self.library, name, "N64", "ROM", "").await
    }

    /// Writes a file below the game directory and attaches it to the game; its stored path.
    pub async fn game_file(&self, game: Uuid, relative: &str, content: &[u8], entry: bool) -> String {
        let path = self.write(relative, content);
        let modified: chrono::DateTime<chrono::Utc> = std::fs::metadata(&path).unwrap().modified().unwrap().into();
        sqlx::query(
            "insert into media_file_entity
               (id, date_created, date_updated, directory_entity_id, path, size, game_entity_id, game_entry_file,
                file_last_modified_time)
             values ($1, now(), now(), $2, $3, $4, $5, $6, $7)",
        )
        .bind(Uuid::new_v4())
        .bind(self.directory.id)
        .bind(&path)
        .bind(content.len() as i64)
        .bind(game)
        .bind(entry)
        .bind(modified)
        .execute(self.pool())
        .await
        .unwrap();
        path
    }

    /// Writes a file below the game directory; its absolute path.
    pub fn write(&self, relative: &str, content: &[u8]) -> String {
        let path = std::path::Path::new(&self.directory.path).join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path.to_str().unwrap().to_string()
    }

    pub async fn user_id(&self, subject: &str) -> Uuid {
        self.value(&format!("select id from user_entity where external_id = '{subject}'")).await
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

    pub async fn count(&self, table: &str) -> i64 {
        self.value(&format!("select count(*) from {table}")).await
    }

    pub async fn get(&self, path: &str, principal: Option<&Principal>, headers: &[(&str, &str)]) -> Answer {
        self.send("GET", path, principal, headers, Body::empty()).await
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
