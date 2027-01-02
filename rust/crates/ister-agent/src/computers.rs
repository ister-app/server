//! The computers somebody added to the cluster, as the database keeps them.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

/// The longest name a computer is kept under; what is longer is cut.
const LONGEST_NAME: usize = 100;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Computer {
    pub id: Uuid,
    pub date_created: DateTime<Utc>,
    pub name: String,
    pub platform: Option<String>,
    /// The `external_id` of the user who added it.
    pub added_by: String,
    pub added_by_name: Option<String>,
    pub approved: bool,
    pub last_seen_at: Option<DateTime<Utc>>,
}

const COLUMNS: &str = "id, date_created, name, platform, added_by, added_by_name, approved, last_seen_at";

fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn cut(text: &str, longest: usize) -> String {
    text.trim().chars().take(longest).collect()
}

/// Adds a computer, and answers it with the token it is to present from now on. The token is
/// kept nowhere else: only its hash is stored.
pub async fn add(
    pool: &PgPool,
    name: &str,
    platform: Option<&str>,
    added_by: &str,
    added_by_name: Option<&str>,
    approved: bool,
) -> anyhow::Result<(Computer, String)> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!("no random numbers: {error}"))?;
    let token = URL_SAFE_NO_PAD.encode(bytes);
    let name = match cut(name, LONGEST_NAME) {
        name if name.is_empty() => "Computer".to_string(),
        name => name,
    };
    let computer = sqlx::query_as(ister_db::sql(format!(
        "insert into joined_computer (id, date_created, name, platform, added_by, added_by_name, approved, token_hash) \
         values ($1, now(), $2, $3, $4, $5, $6, $7) returning {COLUMNS}"
    )))
    .bind(Uuid::new_v4())
    .bind(name)
    .bind(platform.map(|platform| cut(platform, 64)).filter(|platform| !platform.is_empty()))
    .bind(added_by)
    .bind(added_by_name)
    .bind(approved)
    .bind(hash(&token))
    .fetch_one(pool)
    .await?;
    Ok((computer, token))
}

/// Every computer, or only those `added_by` added; the newest first.
pub async fn list(pool: &PgPool, added_by: Option<&str>) -> sqlx::Result<Vec<Computer>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {COLUMNS} from joined_computer where $1::varchar is null or added_by = $1 order by date_created desc"
    )))
    .bind(added_by)
    .fetch_all(pool)
    .await
}

pub async fn find(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<Computer>> {
    sqlx::query_as(ister_db::sql(format!("select {COLUMNS} from joined_computer where id = $1")))
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// The computer that presents `token`, which is thereby seen.
pub async fn by_token(pool: &PgPool, token: &str) -> sqlx::Result<Option<Computer>> {
    sqlx::query_as(ister_db::sql(format!(
        "update joined_computer set last_seen_at = now() where token_hash = $1 returning {COLUMNS}"
    )))
    .bind(hash(token))
    .fetch_optional(pool)
    .await
}

/// Lets a computer in. False when there is none with this id.
pub async fn approve(pool: &PgPool, id: Uuid) -> sqlx::Result<bool> {
    let changed = sqlx::query("update joined_computer set approved = true where id = $1").bind(id).execute(pool).await?;
    Ok(changed.rows_affected() > 0)
}

/// Removes a computer: its token is worth nothing from then on.
pub async fn remove(pool: &PgPool, id: Uuid) -> sqlx::Result<bool> {
    let removed = sqlx::query("delete from joined_computer where id = $1").bind(id).execute(pool).await?;
    Ok(removed.rows_affected() > 0)
}
