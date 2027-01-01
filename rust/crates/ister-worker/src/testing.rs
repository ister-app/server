//! A database, a cache directory and the worker's dependencies for one test, plus rows written
//! the way the server leaves them.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;

use ister_config::Config;
use ister_core::messaging::{Broker, MessageSender};
use ister_db::rows::Directory;
use ister_db::testing::TestDb;
use ister_storage::ObjectStoreRegistry;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgPool, Postgres, QueryBuilder};
use tempfile::TempDir;
use uuid::Uuid;

use crate::deps::WorkerDeps;

pub const NODE: &str = "node-a";
/// Refuses every connection: a provider a test did not point at its own stub.
pub const NOWHERE: &str = "http://127.0.0.1:9";

/// A column value of a fixture row.
#[derive(Debug, Clone)]
pub enum V {
    Uuid(Uuid),
    Text(String),
    Int(i32),
    Long(i64),
    Double(f64),
    Bool(bool),
    Time(chrono::DateTime<chrono::Utc>),
    Date(chrono::NaiveDate),
    Null,
}

impl From<Uuid> for V {
    fn from(value: Uuid) -> Self {
        Self::Uuid(value)
    }
}

impl From<Option<Uuid>> for V {
    fn from(value: Option<Uuid>) -> Self {
        value.map_or(Self::Null, Self::Uuid)
    }
}

impl From<&str> for V {
    fn from(value: &str) -> Self {
        Self::Text(value.to_string())
    }
}

impl From<String> for V {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<i32> for V {
    fn from(value: i32) -> Self {
        Self::Int(value)
    }
}

impl From<i64> for V {
    fn from(value: i64) -> Self {
        Self::Long(value)
    }
}

impl From<f64> for V {
    fn from(value: f64) -> Self {
        Self::Double(value)
    }
}

impl From<bool> for V {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<chrono::DateTime<chrono::Utc>> for V {
    fn from(value: chrono::DateTime<chrono::Utc>) -> Self {
        Self::Time(value)
    }
}

impl From<chrono::NaiveDate> for V {
    fn from(value: chrono::NaiveDate) -> Self {
        Self::Date(value)
    }
}

pub struct World {
    pub db: TestDb,
    pub deps: Arc<WorkerDeps>,
    /// This node's row.
    pub node_id: Uuid,
    /// `node-a-cache-directory`, a folder under [`World::tmp`].
    pub cache_directory: Directory,
    pub tmp: TempDir,
}

impl World {
    /// `None` when no test database is configured: the test returns early.
    pub async fn create() -> Option<Self> {
        Self::with(&[]).await
    }

    /// With configuration keys set (`("app.ister.worker.tmdb.api-base", &server.uri())`).
    /// Every provider a test does not point somewhere refuses the connection.
    pub async fn with(settings: &[(&str, &str)]) -> Option<Self> {
        let db = TestDb::create().await?;
        let tmp = tempfile::tempdir().expect("a temp directory");
        let mut config = Config::with_defaults([]).expect("the embedded defaults");
        let defaults = [
            ("app.ister.server.name", NODE.to_string()),
            ("app.ister.server.url", "http://node-a:8080".to_string()),
            ("app.ister.server.tmp-dir", tmp.path().join("tmp").to_string_lossy().into_owned()),
            ("app.ister.worker.tmdb.api-base", NOWHERE.to_string()),
            ("app.ister.worker.tmdb.image-base", format!("{NOWHERE}/img")),
            ("app.ister.worker.musicbrainz.base", NOWHERE.to_string()),
            ("app.ister.worker.musicbrainz.coverart-release-base", NOWHERE.to_string()),
            ("app.ister.worker.musicbrainz.coverart-release-group-base", NOWHERE.to_string()),
            ("app.ister.worker.musicbrainz.commons-filepath-base", format!("{NOWHERE}/")),
            ("app.ister.worker.musicbrainz.min-request-interval-millis", "0".to_string()),
            ("app.ister.worker.openlibrary.base", NOWHERE.to_string()),
            ("app.ister.worker.openlibrary.covers-base", format!("{NOWHERE}/")),
            ("app.ister.worker.openlibrary.author-photo-base", format!("{NOWHERE}/")),
            ("app.ister.worker.openlibrary.min-request-interval-millis", "0".to_string()),
            ("app.ister.worker.wikidata.entity-base", format!("{NOWHERE}/")),
            ("app.ister.worker.wikidata.api-base", NOWHERE.to_string()),
            ("app.ister.worker.wikipedia.summary-template", format!("{NOWHERE}/{{lang}}/{{title}}")),
            ("app.ister.worker.wikipedia.min-request-interval-millis", "0".to_string()),
            ("app.ister.worker.ludusavi.manifest-url", format!("{NOWHERE}/manifest.yaml")),
            ("app.ister.worker.steam-artwork.cdn-base", NOWHERE.to_string()),
        ];
        for (key, value) in defaults {
            config.set(key, value);
        }
        for (key, value) in settings {
            config.set(key, *value);
        }
        let node_id = insert(&db.pool, "node_entity", &[("name", V::from(NODE)), ("url", V::from("http://node-a:8080"))]).await;
        let cache_path = tmp.path().join("cache").to_string_lossy().into_owned();
        let cache_id = insert(
            &db.pool,
            "directory_entity",
            &[
                ("node_entity_id", V::from(node_id)),
                ("name", V::from(format!("{NODE}-cache-directory"))),
                ("path", V::from(cache_path)),
                ("directory_type", V::from("CACHE")),
            ],
        )
        .await;
        let cache_directory = fetch_one(
            &db.pool,
            &format!("select {} from directory_entity where id = $1", Directory::COLUMNS),
            cache_id,
        )
        .await;
        // Nothing connects until something is sent, and the tests look at what would be sent.
        let sender = MessageSender::new(Broker::from_uri("amqp://127.0.0.1:9/%2F"));
        let registry = Arc::new(ObjectStoreRegistry::of([]).expect("an empty registry"));
        let deps = WorkerDeps::from_config(&config, db.pool.clone(), sender, registry).expect("the worker's dependencies");
        Some(Self { db, deps, node_id, cache_directory, tmp })
    }

    pub fn pool(&self) -> &PgPool {
        &self.db.pool
    }

    pub async fn conn(&self) -> sqlx::pool::PoolConnection<Postgres> {
        self.db.pool.acquire().await.expect("a connection")
    }

    pub async fn close(self) {
        self.db.close().await;
    }

    /// The folder the cache directory's row points at.
    pub fn cache_path(&self) -> PathBuf {
        PathBuf::from(&self.cache_directory.path)
    }

    /// Inserts a row with a fresh id and both timestamps set to now; returns the id.
    pub async fn insert(&self, table: &str, columns: &[(&str, V)]) -> Uuid {
        insert(self.pool(), table, columns).await
    }

    /// Sets columns of the row with this id.
    pub async fn update(&self, table: &str, id: Uuid, columns: &[(&str, V)]) {
        let mut query = QueryBuilder::<Postgres>::new(format!("update {table} set "));
        for (index, (column, value)) in columns.iter().enumerate() {
            if index > 0 {
                query.push(", ");
            }
            query.push(format!("{column} = "));
            push(&mut query, value);
        }
        query.push(" where id = ");
        query.push_bind(id);
        query.build().execute(self.pool()).await.unwrap_or_else(|error| panic!("update {table}: {error}"));
    }

    /// The rows a query gives, with at most one bound id (`$1`).
    pub async fn rows<T>(&self, sql: &str, id: Option<Uuid>) -> Vec<T>
    where
        T: for<'r> FromRow<'r, PgRow> + Send + Unpin,
    {
        let mut query = sqlx::query_as(sqlx::AssertSqlSafe(sql.to_string()));
        if let Some(id) = id {
            query = query.bind(id);
        }
        query.fetch_all(self.pool()).await.unwrap_or_else(|error| panic!("{sql}: {error}"))
    }

    /// The one row with this id; `columns` and `table` are the constants of the row type.
    pub async fn row<T>(&self, table: &str, columns: &str, id: Uuid) -> T
    where
        T: for<'r> FromRow<'r, PgRow> + Send + Unpin,
    {
        fetch_one(self.pool(), &format!("select {columns} from {table} where id = $1"), id).await
    }

    pub async fn count(&self, sql: &str, id: Option<Uuid>) -> i64 {
        let mut query = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()));
        if let Some(id) = id {
            query = query.bind(id);
        }
        query.fetch_one(self.pool()).await.unwrap_or_else(|error| panic!("{sql}: {error}"))
    }

    pub async fn node(&self, name: &str) -> Uuid {
        self.insert("node_entity", &[("name", V::from(name)), ("url", V::from(format!("http://{name}:8080")))]).await
    }

    pub async fn library(&self, library_type: &str) -> Uuid {
        let name = format!("{library_type}-{}", Uuid::new_v4());
        self.insert("library_entity", &[("library_type", V::from(library_type)), ("name", V::from(name))]).await
    }

    /// A local library directory `/media/<name>`, on a node of its own called `node-of-<name>`.
    pub async fn directory(&self, name: &str, library: Option<Uuid>) -> Uuid {
        let node = self.node(&format!("node-of-{name}")).await;
        self.directory_on(name, library, node).await
    }

    /// A local library directory `/media/<name>` on the given node.
    pub async fn directory_on(&self, name: &str, library: Option<Uuid>, node: Uuid) -> Uuid {
        self.insert(
            "directory_entity",
            &[
                ("node_entity_id", V::from(node)),
                ("library_entity_id", V::from(library)),
                ("name", V::from(name)),
                ("path", V::from(format!("/media/{name}"))),
                ("directory_type", V::from("LIBRARY")),
            ],
        )
        .await
    }

    pub async fn movie(&self, library: Uuid, name: &str, year: i32) -> Uuid {
        self.insert(
            "movie_entity",
            &[("library_entity_id", V::from(library)), ("name", V::from(name)), ("release_year", V::from(year))],
        )
        .await
    }

    pub async fn show(&self, library: Uuid, name: &str, year: i32) -> Uuid {
        self.insert(
            "show_entity",
            &[("library_entity_id", V::from(library)), ("name", V::from(name)), ("release_year", V::from(year))],
        )
        .await
    }

    pub async fn season(&self, show: Uuid, number: i32) -> Uuid {
        self.insert("season_entity", &[("show_entity_id", V::from(show)), ("number", V::from(number))]).await
    }

    pub async fn episode(&self, show: Uuid, season: Uuid, number: i32) -> Uuid {
        self.insert(
            "episode_entity",
            &[("show_entity_id", V::from(show)), ("season_entity_id", V::from(season)), ("number", V::from(number))],
        )
        .await
    }

    /// A person; `library` is `None` for one that only TMDB knows.
    pub async fn person(&self, library: Option<Uuid>, name: &str) -> Uuid {
        self.insert("person_entity", &[("library_entity_id", V::from(library)), ("name", V::from(name))]).await
    }

    pub async fn album(&self, library: Uuid, person: Uuid, name: &str, year: i32) -> Uuid {
        self.insert(
            "album_entity",
            &[
                ("library_entity_id", V::from(library)),
                ("person_entity_id", V::from(person)),
                ("name", V::from(name)),
                ("release_year", V::from(year)),
            ],
        )
        .await
    }

    /// A book; without an author it is a comic volume.
    pub async fn book(&self, library: Uuid, author: Option<Uuid>, name: &str) -> Uuid {
        self.insert(
            "book_entity",
            &[
                ("library_entity_id", V::from(library)),
                ("person_entity_id", V::from(author)),
                ("name", V::from(name)),
                ("release_year", V::from(0)),
            ],
        )
        .await
    }

    pub async fn series(&self, library: Uuid, author: Option<Uuid>, name: &str) -> Uuid {
        self.insert(
            "series_entity",
            &[("library_entity_id", V::from(library)), ("person_entity_id", V::from(author)), ("name", V::from(name))],
        )
        .await
    }

    /// A media file row; `owner` is the column that points at what the file is of.
    pub async fn media_file(&self, directory: Uuid, path: &str, owner: &str, owner_id: Uuid) -> Uuid {
        self.insert(
            "media_file_entity",
            &[
                ("directory_entity_id", V::from(directory)),
                ("path", V::from(path)),
                ("size", V::from(1_i64)),
                (owner, V::from(owner_id)),
            ],
        )
        .await
    }

    /// An image row in the cache directory; `owner` is the column that points at its item.
    pub async fn image(&self, owner: &str, owner_id: Uuid, image_type: &str, selected: bool) -> Uuid {
        self.insert(
            "image_entity",
            &[
                ("directory_entity_id", V::from(self.cache_directory.id)),
                ("path", V::from(format!("{}/{}.jpg", self.cache_directory.path, Uuid::new_v4()))),
                ("type", V::from(image_type)),
                ("selected", V::from(selected)),
                (owner, V::from(owner_id)),
            ],
        )
        .await
    }

    pub async fn user(&self, external_id: &str) -> Uuid {
        self.insert("user_entity", &[("external_id", V::from(external_id)), ("name", V::from("User"))]).await
    }
}

fn push(query: &mut QueryBuilder<Postgres>, value: &V) {
    match value {
        V::Uuid(value) => query.push_bind(*value),
        V::Text(value) => query.push_bind(value.clone()),
        V::Int(value) => query.push_bind(*value),
        V::Long(value) => query.push_bind(*value),
        V::Double(value) => query.push_bind(*value),
        V::Bool(value) => query.push_bind(*value),
        V::Time(value) => query.push_bind(*value),
        V::Date(value) => query.push_bind(*value),
        V::Null => query.push("null"),
    };
}

async fn insert(pool: &PgPool, table: &str, columns: &[(&str, V)]) -> Uuid {
    let id = Uuid::new_v4();
    let names: Vec<&str> = columns.iter().map(|(name, _)| *name).collect();
    let mut query = QueryBuilder::<Postgres>::new(format!("insert into {table} (id, date_created, date_updated"));
    for name in &names {
        query.push(format!(", {name}"));
    }
    query.push(") values (");
    query.push_bind(id);
    query.push(", now(), now()");
    for (_, value) in columns {
        query.push(", ");
        push(&mut query, value);
    }
    query.push(")");
    query.build().execute(pool).await.unwrap_or_else(|error| panic!("insert into {table} {names:?}: {error}"));
    id
}

async fn fetch_one<T>(pool: &PgPool, sql: &str, id: Uuid) -> T
where
    T: for<'r> FromRow<'r, PgRow> + Send + Unpin,
{
    sqlx::query_as(sqlx::AssertSqlSafe(sql.to_string()))
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
}
