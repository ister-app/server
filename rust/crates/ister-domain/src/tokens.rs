//! Stream tokens: the short-lived `?token=` of a player, the long-lived backup token of a phone,
//! and the tokens nodes authenticate to each other with.

use chrono::{DateTime, Duration, Utc};
use ister_db::rows::StreamToken;
use sqlx::PgPool;
use uuid::Uuid;

/// A player's token lives this long.
pub const USER_TOKEN_TTL: Duration = Duration::hours(24);
/// A node token lives this long; nodes refresh theirs every [`NODE_TOKEN_REFRESH`], so the
/// previous one stays valid for two more hours and covers transcodes in flight.
pub const NODE_TOKEN_TTL: Duration = Duration::hours(14);
pub const NODE_TOKEN_REFRESH: std::time::Duration = std::time::Duration::from_secs(12 * 60 * 60);

async fn insert(
    pool: &PgPool,
    user: Option<Uuid>,
    expires_at: DateTime<Utc>,
    download: bool,
    upload: bool,
    backup: bool,
    device_id: Option<&str>,
) -> sqlx::Result<StreamToken> {
    sqlx::query_as(
        "insert into stream_token_entity
           (id, date_created, date_updated, user_entity_id, token, expires_at, download, upload, backup, device_id)
         values ($1, now(), now(), $2, $3, $4, $5, $6, $7, $8)
         returning id, date_created, date_updated, user_entity_id, token, expires_at, download, upload, backup, device_id",
    )
    .bind(Uuid::new_v4())
    .bind(user)
    .bind(Uuid::new_v4())
    .bind(expires_at)
    .bind(download)
    .bind(upload)
    .bind(backup)
    .bind(device_id)
    .fetch_one(pool)
    .await
}

pub async fn create_token(pool: &PgPool, user: Uuid) -> sqlx::Result<StreamToken> {
    insert(pool, Some(user), Utc::now() + USER_TOKEN_TTL, false, false, false, None).await
}

/// Node tokens authenticate node-to-node traffic. Download and upload are separate tokens, so a
/// leaked download token cannot be used to write files.
pub async fn create_node_download_token(pool: &PgPool) -> sqlx::Result<StreamToken> {
    insert(pool, None, Utc::now() + NODE_TOKEN_TTL, true, false, false, None).await
}

pub async fn create_node_upload_token(pool: &PgPool) -> sqlx::Result<StreamToken> {
    insert(pool, None, Utc::now() + NODE_TOKEN_TTL, false, true, false, None).await
}

/// The token when it exists and has not expired; anything that is not a token is `None`.
pub async fn validate(pool: &PgPool, token: &str) -> sqlx::Result<Option<StreamToken>> {
    let Ok(token) = Uuid::parse_str(token) else { return Ok(None) };
    sqlx::query_as(
        "select id, date_created, date_updated, user_entity_id, token, expires_at, download, upload, backup, device_id
         from stream_token_entity where token = $1 and expires_at > now()",
    )
    .bind(token)
    .fetch_optional(pool)
    .await
}

/// The backup token of one device of one user. A device has one: asking again replaces the old
/// token, so a re-installed app does not leave a usable token behind.
pub async fn create_backup_token(
    pool: &PgPool,
    user: Uuid,
    device_id: &str,
    ttl: Duration,
) -> sqlx::Result<StreamToken> {
    let mut tx = pool.begin().await?;
    sqlx::query("delete from stream_token_entity where user_entity_id = $1 and device_id = $2 and backup")
        .bind(user)
        .bind(device_id)
        .execute(&mut *tx)
        .await?;
    let token: StreamToken = sqlx::query_as(
        "insert into stream_token_entity
           (id, date_created, date_updated, user_entity_id, token, expires_at, download, upload, backup, device_id)
         values ($1, now(), now(), $2, $3, $4, false, false, true, $5)
         returning id, date_created, date_updated, user_entity_id, token, expires_at, download, upload, backup, device_id",
    )
    .bind(Uuid::new_v4())
    .bind(user)
    .bind(Uuid::new_v4())
    .bind(Utc::now() + ttl)
    .bind(device_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(token)
}

/// Pushes a backup token's expiry out again: it only dies when the device stops using it. Not
/// written more than once a day.
pub async fn extend_backup_token(pool: &PgPool, token: &str, ttl: Duration) -> sqlx::Result<()> {
    let Ok(token) = Uuid::parse_str(token) else { return Ok(()) };
    let wanted = Utc::now() + ttl;
    sqlx::query(
        "update stream_token_entity set expires_at = $2, date_updated = now()
         where token = $1 and backup and expires_at > now() and expires_at < $3",
    )
    .bind(token)
    .bind(wanted)
    .bind(wanted - Duration::days(1))
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn revoke_backup_tokens(pool: &PgPool, user: Uuid, device_id: &str) -> sqlx::Result<()> {
    sqlx::query("delete from stream_token_entity where user_entity_id = $1 and device_id = $2 and backup")
        .bind(user)
        .bind(device_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// The hourly sweep.
pub async fn delete_expired(pool: &PgPool) -> sqlx::Result<u64> {
    Ok(sqlx::query("delete from stream_token_entity where expires_at < now()").execute(pool).await?.rows_affected())
}
