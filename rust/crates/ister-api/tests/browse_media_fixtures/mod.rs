#![allow(dead_code)]

use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

/// Inserts a row of the given columns; id and dates are made up where they are not given.
/// Answers the id.
pub async fn put(pool: &PgPool, table: &str, mut fields: Value) -> Uuid {
    let object = fields.as_object_mut().unwrap();
    let id = match object.get("id") {
        Some(id) => Uuid::parse_str(id.as_str().unwrap()).unwrap(),
        None => Uuid::new_v4(),
    };
    object.insert("id".into(), json!(id));
    for date in ["date_created", "date_updated"] {
        object.entry(date).or_insert(json!("2026-06-01T12:00:00Z"));
    }
    let columns = object.keys().map(|key| format!("\"{key}\"")).collect::<Vec<_>>().join(", ");
    let statement =
        format!("insert into {table} ({columns}) select {columns} from jsonb_populate_record(null::{table}, $1)");
    sqlx::query(sqlx::AssertSqlSafe(statement)).bind(sqlx::types::Json(&fields)).execute(pool).await.unwrap();
    id
}

pub async fn library(pool: &PgPool, library_type: &str, name: &str, visible_to_all: bool) -> Uuid {
    put(pool, "library_entity", json!({"library_type": library_type, "name": name, "visible_to_all": visible_to_all})).await
}

/// A directory on a node, for the files and images that must be in one.
pub async fn directory(pool: &PgPool) -> Uuid {
    let node = put(pool, "node_entity", json!({"name": format!("node-{}", Uuid::new_v4().simple()), "url": "http://n"})).await;
    put(
        pool,
        "directory_entity",
        json!({"name": format!("dir-{}", Uuid::new_v4().simple()), "path": "/media", "directory_type": "LIBRARY",
               "node_entity_id": node}),
    )
    .await
}

pub async fn person(pool: &PgPool, name: &str) -> Uuid {
    put(pool, "person_entity", json!({"name": name})).await
}

/// A watch status of a user; `subject` is the column that names what it is about.
pub async fn watch_status(pool: &PgPool, user: Uuid, subject: &str, id: Uuid, more: Value) -> Uuid {
    let mut fields = json!({"user_entity_id": user, "play_queue_item_id": id, "watched": false, subject: id});
    for (key, value) in more.as_object().unwrap() {
        fields[key] = value.clone();
    }
    put(pool, "watch_status_entity", fields).await
}

pub async fn count(pool: &PgPool, statement: &'static str) -> i64 {
    sqlx::query_scalar(statement).fetch_one(pool).await.unwrap()
}
