#![allow(dead_code)]

//! Rows for the browse tests, inserted with plain SQL.

use chrono::{DateTime, Duration, Utc};
use sqlx::PgPool;
use uuid::Uuid;

/// A value of a column.
#[derive(Clone)]
pub enum V {
    Id(Uuid),
    Text(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    At(DateTime<Utc>),
}

impl From<Uuid> for V {
    fn from(value: Uuid) -> Self {
        Self::Id(value)
    }
}

impl From<&str> for V {
    fn from(value: &str) -> Self {
        Self::Text(value.to_string())
    }
}

impl From<i64> for V {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<f64> for V {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

impl From<bool> for V {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<DateTime<Utc>> for V {
    fn from(value: DateTime<Utc>) -> Self {
        Self::At(value)
    }
}

/// A moment `minutes` ago, whole seconds.
pub fn ago(minutes: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(Utc::now().timestamp(), 0).unwrap() - Duration::minutes(minutes)
}

/// Inserts a row and gives its id. `date_created` and `date_updated` are now unless given.
pub async fn insert(pool: &PgPool, table: &str, fields: &[(&str, V)]) -> Uuid {
    let id = Uuid::new_v4();
    let mut columns = vec!["id".to_string()];
    let mut fields: Vec<(&str, V)> = fields.to_vec();
    for stamp in ["date_created", "date_updated"] {
        if !fields.iter().any(|(name, _)| *name == stamp) {
            fields.push((stamp, V::At(Utc::now())));
        }
    }
    columns.extend(fields.iter().map(|(name, _)| name.to_string()));
    let places: Vec<String> = (1..=columns.len()).map(|n| format!("${n}")).collect();
    let sql = format!("insert into {table} ({}) values ({})", columns.join(", "), places.join(", "));
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id);
    for (_, value) in fields {
        query = match value {
            V::Id(value) => query.bind(value),
            V::Text(value) => query.bind(value),
            V::Int(value) => query.bind(value),
            V::Float(value) => query.bind(value),
            V::Bool(value) => query.bind(value),
            V::At(value) => query.bind(value),
        };
    }
    query.execute(pool).await.unwrap_or_else(|error| panic!("insert into {table}: {error}"));
    id
}

/// `fields!["name" => "A", "release_year" => 1999]`
#[macro_export]
macro_rules! fields {
    ($($name:literal => $value:expr),* $(,)?) => {
        &[$(($name, $crate::browse_video_fixtures::V::from($value))),*]
    };
}

pub async fn library(pool: &PgPool, name: &str, kind: &str, visible_to_all: bool) -> Uuid {
    insert(pool, "library_entity", fields!["name" => name, "library_type" => kind, "visible_to_all" => visible_to_all])
        .await
}

pub async fn grant(pool: &PgPool, user: Uuid, library: Uuid) {
    insert(pool, "user_library_access", fields!["user_entity_id" => user, "library_entity_id" => library]).await;
}

pub async fn node(pool: &PgPool, name: &str) -> Uuid {
    insert(pool, "node_entity", fields!["name" => name, "url" => format!("http://{name}").as_str(), "version" => "1"])
        .await
}

pub async fn directory(pool: &PgPool, name: &str, node: Uuid, library: Uuid) -> Uuid {
    insert(
        pool,
        "directory_entity",
        fields![
            "name" => name, "path" => format!("/{name}").as_str(), "directory_type" => "LIBRARY",
            "node_entity_id" => node, "library_entity_id" => library
        ],
    )
    .await
}

pub async fn movie(pool: &PgPool, library: Uuid, name: &str, year: i64, created: DateTime<Utc>) -> Uuid {
    insert(
        pool,
        "movie_entity",
        fields!["library_entity_id" => library, "name" => name, "release_year" => year, "date_created" => created],
    )
    .await
}

pub async fn show(pool: &PgPool, library: Uuid, name: &str, year: i64) -> Uuid {
    insert(pool, "show_entity", fields!["library_entity_id" => library, "name" => name, "release_year" => year]).await
}

pub async fn season(pool: &PgPool, show: Uuid, number: i64) -> Uuid {
    insert(pool, "season_entity", fields!["show_entity_id" => show, "number" => number]).await
}

pub async fn episode(pool: &PgPool, show: Uuid, season: Uuid, number: i64, created: DateTime<Utc>) -> Uuid {
    insert(
        pool,
        "episode_entity",
        fields!["show_entity_id" => show, "season_entity_id" => season, "number" => number, "date_created" => created],
    )
    .await
}

pub async fn person(pool: &PgPool, library: Option<Uuid>, name: &str) -> Uuid {
    match library {
        Some(library) => insert(pool, "person_entity", fields!["library_entity_id" => library, "name" => name]).await,
        None => insert(pool, "person_entity", fields!["name" => name]).await,
    }
}

pub async fn media_file(pool: &PgPool, directory: Uuid, path: &str, owner: (&str, Uuid)) -> Uuid {
    insert(
        pool,
        "media_file_entity",
        &[
            ("directory_entity_id", V::Id(directory)),
            ("path", V::from(path)),
            ("size", V::Int(5_000_000_000)),
            ("duration_in_milliseconds", V::Int(60_000)),
            (owner.0, V::Id(owner.1)),
        ],
    )
    .await
}

/// A play of something by a user, `minutes` ago.
pub async fn play(pool: &PgPool, user: Uuid, target: (&str, Uuid), watched: bool, progress: i64, minutes: i64) -> Uuid {
    insert(
        pool,
        "watch_status_entity",
        &[
            ("play_queue_item_id", V::Id(Uuid::new_v4())),
            ("user_entity_id", V::Id(user)),
            (target.0, V::Id(target.1)),
            ("watched", V::Bool(watched)),
            ("progress_in_milliseconds", V::Int(progress)),
            ("date_created", V::At(ago(minutes))),
            ("date_updated", V::At(ago(minutes))),
        ],
    )
    .await
}

pub async fn rate(pool: &PgPool, user: Uuid, target: (&str, Uuid), value: i64, minutes: i64) -> Uuid {
    insert(
        pool,
        "rating_entity",
        &[
            ("user_entity_id", V::Id(user)),
            (target.0, V::Id(target.1)),
            ("value", V::Int(value)),
            ("date_updated", V::At(ago(minutes))),
        ],
    )
    .await
}

/// The values of one key of a list of objects.
pub fn pluck(list: &serde_json::Value, key: &str) -> Vec<serde_json::Value> {
    list.as_array().unwrap_or_else(|| panic!("no list: {list}")).iter().map(|item| item[key].clone()).collect()
}
