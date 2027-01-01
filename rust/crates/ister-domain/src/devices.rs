//! The devices a user plays on: registered by the app, kept alive by its pings.

use chrono::{Duration, Utc};
use ister_db::rows::Device;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::enums::DevicePlatform;
use crate::error::Result;
use crate::users::{self, Caller};

/// A ping only writes when the stored moment is older than this.
const LAST_SEEN_WRITE_INTERVAL: Duration = Duration::seconds(60);

/// The device of this user with this id. Also the ownership check: someone else's device is `None`.
pub async fn find_owned(conn: &mut PgConnection, user_id: Uuid, device_id: Uuid) -> sqlx::Result<Option<Device>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from device_entity where user_entity_id = $1 and device_id = $2",
        Device::COLUMNS
    )))
    .bind(user_id)
    .bind(device_id)
    .fetch_optional(conn)
    .await
}

/// Registers the device or refreshes it. The name is only taken at the first registration: the
/// user may have renamed the device since.
pub async fn register(
    conn: &mut PgConnection,
    caller: &Caller,
    device_id: Uuid,
    name: &str,
    platform: DevicePlatform,
) -> Result<Device> {
    let user = users::get_or_create(conn, caller).await?;
    let now = Utc::now();
    let device = match find_owned(conn, user.id, device_id).await? {
        Some(existing) => {
            sqlx::query_as(ister_db::sql(format!(
                "update device_entity set platform = $2, last_seen_at = $3, date_updated = $3 where id = $1
                 returning {}",
                Device::COLUMNS
            )))
            .bind(existing.id)
            .bind(platform.as_str())
            .bind(now)
            .fetch_one(conn)
            .await?
        }
        None => {
            sqlx::query_as(ister_db::sql(format!(
                "insert into device_entity
                   (id, date_created, date_updated, user_entity_id, device_id, name, platform, last_seen_at)
                 values ($1, $2, $2, $3, $4, $5, $6, $2) returning {}",
                Device::COLUMNS
            )))
            .bind(Uuid::new_v4())
            .bind(now)
            .bind(user.id)
            .bind(device_id)
            .bind(name)
            .bind(platform.as_str())
            .fetch_one(conn)
            .await?
        }
    };
    Ok(device)
}

/// `false` when the device is not registered (any more): the app then registers again.
pub async fn ping(conn: &mut PgConnection, caller: &Caller, device_id: Uuid) -> Result<bool> {
    let user = users::get_or_create(conn, caller).await?;
    let Some(device) = find_owned(conn, user.id, device_id).await? else { return Ok(false) };
    let now = Utc::now();
    if device.last_seen_at < now - LAST_SEEN_WRITE_INTERVAL {
        sqlx::query("update device_entity set last_seen_at = $2, date_updated = $2 where id = $1")
            .bind(device.id)
            .bind(now)
            .execute(conn)
            .await?;
    }
    Ok(true)
}

pub async fn rename(conn: &mut PgConnection, caller: &Caller, device_id: Uuid, name: &str) -> Result<Option<Device>> {
    let user = users::get_or_create(conn, caller).await?;
    let Some(device) = find_owned(conn, user.id, device_id).await? else { return Ok(None) };
    if device.name == name {
        return Ok(Some(device));
    }
    Ok(Some(
        sqlx::query_as(ister_db::sql(format!(
            "update device_entity set name = $2, date_updated = $3 where id = $1 returning {}",
            Device::COLUMNS
        )))
        .bind(device.id)
        .bind(name)
        .bind(Utc::now())
        .fetch_one(conn)
        .await?,
    ))
}

/// Removes the device and, registered or not, the backup tokens it was given: a removed device
/// must not keep uploading photos.
pub async fn remove(conn: &mut PgConnection, caller: &Caller, device_id: Uuid) -> Result<bool> {
    let user = users::get_or_create(conn, caller).await?;
    let removed = sqlx::query("delete from device_entity where user_entity_id = $1 and device_id = $2")
        .bind(user.id)
        .bind(device_id)
        .execute(&mut *conn)
        .await?
        .rows_affected();
    sqlx::query("delete from stream_token_entity where user_entity_id = $1 and device_id = $2 and backup")
        .bind(user.id)
        .bind(device_id.to_string())
        .execute(conn)
        .await?;
    Ok(removed > 0)
}

/// The caller's devices, the one seen last first.
pub async fn list_for_user(conn: &mut PgConnection, caller: &Caller) -> Result<Vec<Device>> {
    let user = users::get_or_create(conn, caller).await?;
    Ok(sqlx::query_as(ister_db::sql(format!(
        "select {} from device_entity where user_entity_id = $1 order by last_seen_at desc",
        Device::COLUMNS
    )))
    .bind(user.id)
    .fetch_all(conn)
    .await?)
}
