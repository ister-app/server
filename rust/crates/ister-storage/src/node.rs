//! The row of the node this process is.

use ister_config::{Config, ConfigError};
use ister_db::PgPool;
use ister_db::rows::Node;
use uuid::Uuid;

use crate::Result;

/// The identity a node registers itself under: `app.ister.server.name` and
/// `app.ister.server.url`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThisNode {
    pub name: String,
    pub url: String,
    pub version: String,
}

impl ThisNode {
    pub fn new(name: impl Into<String>, url: impl Into<String>, version: impl Into<String>) -> Self {
        Self { name: name.into(), url: url.into(), version: version.into() }
    }

    pub fn from_config(config: &Config) -> std::result::Result<Self, ConfigError> {
        Ok(Self {
            name: config.string("app.ister.server.name")?,
            url: config.string("app.ister.server.url")?,
            version: config.string_or("git.build.version", "?.?.?-development")?,
        })
    }

    /// The node's row, made when this is the first time the node shows itself. An existing row
    /// is returned as it is: bringing its url and version up to date is the startup's work.
    pub async fn get_or_create(&self, pool: &PgPool) -> Result<Node> {
        if let Some(node) = find_by_name(pool, &self.name).await? {
            return Ok(node);
        }
        // Two parts of a starting node may get here at once; the name is unique, so the second
        // insert gives way and reads the row of the first.
        let insert = format!(
            "insert into {} (id, date_created, date_updated, name, url, version) \
             values ($1, now(), now(), $2, $3, $4) on conflict (name) do nothing",
            Node::TABLE
        );
        sqlx::query(ister_db::sql(insert))
            .bind(Uuid::new_v4())
            .bind(&self.name)
            .bind(&self.url)
            .bind(&self.version)
            .execute(pool)
            .await?;
        find_by_name(pool, &self.name).await?.ok_or_else(|| sqlx::Error::RowNotFound.into())
    }
}

pub async fn find_by_name(pool: &PgPool, name: &str) -> Result<Option<Node>> {
    let query = format!("select {} from {} where name = $1", Node::COLUMNS, Node::TABLE);
    Ok(sqlx::query_as(ister_db::sql(query)).bind(name).fetch_optional(pool).await?)
}

pub async fn find_by_id(pool: &PgPool, id: Uuid) -> Result<Option<Node>> {
    let query = format!("select {} from {} where id = $1", Node::COLUMNS, Node::TABLE);
    Ok(sqlx::query_as(ister_db::sql(query)).bind(id).fetch_optional(pool).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ister_db::testing::TestDb;

    #[test]
    fn the_identity_comes_from_the_server_keys() {
        let config = Config::with_defaults([
            ("APP_ISTER_SERVER_NAME".to_string(), "node-a".to_string()),
            ("APP_ISTER_SERVER_URL".to_string(), "http://node-a:8080".to_string()),
        ])
        .unwrap();
        let node = ThisNode::from_config(&config).unwrap();
        assert_eq!(node, ThisNode::new("node-a", "http://node-a:8080", "?.?.?-development"));
    }

    #[tokio::test]
    async fn a_node_is_created_once_and_found_afterwards() {
        let Some(db) = TestDb::create().await else { return };
        let this = ThisNode::new("node-a", "http://node-a:8080", "1.2.3");
        assert_eq!(find_by_name(&db.pool, "node-a").await.unwrap(), None);

        let created = this.get_or_create(&db.pool).await.unwrap();
        assert_eq!(created.name, "node-a");
        assert_eq!(created.url, "http://node-a:8080");
        assert_eq!(created.version.as_deref(), Some("1.2.3"));

        // a later start with another url finds the row and leaves it alone
        let moved = ThisNode::new("node-a", "http://elsewhere:8080", "2.0.0");
        let found = moved.get_or_create(&db.pool).await.unwrap();
        assert_eq!(found, created);
        assert_eq!(find_by_id(&db.pool, created.id).await.unwrap(), Some(created));
        assert_eq!(find_by_id(&db.pool, Uuid::new_v4()).await.unwrap(), None);
        db.close().await;
    }

    #[tokio::test]
    async fn two_first_appearances_at_once_make_one_row() {
        let Some(db) = TestDb::create().await else { return };
        let this = ThisNode::new("node-a", "http://node-a:8080", "1.2.3");
        let (a, b) = tokio::join!(this.get_or_create(&db.pool), this.get_or_create(&db.pool));
        assert_eq!(a.unwrap().id, b.unwrap().id);
        db.close().await;
    }
}
