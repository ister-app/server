//! The row every node keeps of itself.

use ister_db::rows::Node;
use sqlx::PgPool;
use uuid::Uuid;

const COLUMNS: &str = "id, date_created, date_updated, name, url, version";

pub async fn find_by_name(pool: &PgPool, name: &str) -> sqlx::Result<Option<Node>> {
    sqlx::query_as(ister_db::sql(format!("select {COLUMNS} from node_entity where name = $1")))
        .bind(name)
        .fetch_optional(pool)
        .await
}

pub async fn find_by_id(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<Node>> {
    sqlx::query_as(ister_db::sql(format!("select {COLUMNS} from node_entity where id = $1")))
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// At startup: the node's row with its present URL and version.
pub async fn update_or_create(pool: &PgPool, name: &str, url: &str, version: &str) -> sqlx::Result<Node> {
    let updated: Option<Node> = sqlx::query_as(ister_db::sql(format!(
        "update node_entity set url = $2, version = $3, date_updated = now() where name = $1 returning {COLUMNS}"
    )))
    .bind(name)
    .bind(url)
    .bind(version)
    .fetch_optional(pool)
    .await?;
    if let Some(node) = updated {
        return Ok(node);
    }
    sqlx::query_as(ister_db::sql(format!(
        "insert into node_entity (id, date_created, date_updated, name, url, version)
         values ($1, now(), now(), $2, $3, $4) returning {COLUMNS}"
    )))
    .bind(Uuid::new_v4())
    .bind(name)
    .bind(url)
    .bind(version)
    .fetch_one(pool)
    .await
}
