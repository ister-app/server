//! What a user chose per library, per comic series and per podcast.

use chrono::Utc;
use ister_db::rows::User;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::enums::{ReadingDirection, SortingEnum, SortingOrder};
use crate::error::{DomainError, Result};
use crate::users::{self, Caller};

pub const DEFAULT_SORTING: SortingEnum = SortingEnum::Name;
pub const DEFAULT_SORTING_ORDER: SortingOrder = SortingOrder::Ascending;
/// Newest first, the way a podcast app lists them.
pub const DEFAULT_EPISODE_ORDER: SortingOrder = SortingOrder::Descending;
pub const FALLBACK_DIRECTION: ReadingDirection = ReadingDirection::Ltr;

async fn require(conn: &mut PgConnection, table: &'static str, kind: &str, id: Uuid) -> Result<()> {
    let found: bool = sqlx::query_scalar(ister_db::sql(format!("select exists (select 1 from {table} where id = $1)")))
        .bind(id)
        .fetch_one(conn)
        .await?;
    if found { Ok(()) } else { Err(DomainError::not_found(kind, id)) }
}

fn stored<T>(column: &str, value: Option<T>, table: &str) -> Result<T> {
    value.ok_or_else(|| DomainError::State(format!("Unknown value '{column}' in {table}")))
}

// --- library: sorting ---

async fn library_preference(
    conn: &mut PgConnection,
    user: &User,
    library_id: Uuid,
) -> Result<Option<(Uuid, SortingEnum, SortingOrder)>> {
    require(conn, "library_entity", "Library", library_id).await?;
    let row: Option<(Uuid, String, String)> = sqlx::query_as(
        "select id, sorting, sorting_order from user_library_preference
         where user_entity_id = $1 and library_entity_id = $2",
    )
    .bind(user.id)
    .bind(library_id)
    .fetch_optional(conn)
    .await?;
    row.map(|(id, sorting, order)| {
        Ok((
            id,
            stored(&sorting, SortingEnum::parse(&sorting), "user_library_preference")?,
            stored(&order, SortingOrder::parse(&order), "user_library_preference")?,
        ))
    })
    .transpose()
}

pub async fn sorting(conn: &mut PgConnection, caller: &Caller, library_id: Uuid) -> Result<SortingEnum> {
    let user = users::get_or_create(conn, caller).await?;
    Ok(library_preference(conn, &user, library_id).await?.map_or(DEFAULT_SORTING, |(_, sorting, _)| sorting))
}

pub async fn sorting_order(conn: &mut PgConnection, caller: &Caller, library_id: Uuid) -> Result<SortingOrder> {
    let user = users::get_or_create(conn, caller).await?;
    Ok(library_preference(conn, &user, library_id).await?.map_or(DEFAULT_SORTING_ORDER, |(_, _, order)| order))
}

pub async fn set_sorting(
    conn: &mut PgConnection,
    caller: &Caller,
    library_id: Uuid,
    sorting: SortingEnum,
    sorting_order: SortingOrder,
) -> Result<()> {
    let user = users::get_or_create(conn, caller).await?;
    match library_preference(conn, &user, library_id).await? {
        Some((_, old_sorting, old_order)) if old_sorting == sorting && old_order == sorting_order => {}
        Some((id, _, _)) => {
            sqlx::query(
                "update user_library_preference set sorting = $2, sorting_order = $3, date_updated = $4 where id = $1",
            )
            .bind(id)
            .bind(sorting.as_str())
            .bind(sorting_order.as_str())
            .bind(Utc::now())
            .execute(conn)
            .await?;
        }
        None => {
            sqlx::query(
                "insert into user_library_preference
                   (id, date_created, date_updated, user_entity_id, library_entity_id, sorting, sorting_order)
                 values ($1, $2, $2, $3, $4, $5, $6)",
            )
            .bind(Uuid::new_v4())
            .bind(Utc::now())
            .bind(user.id)
            .bind(library_id)
            .bind(sorting.as_str())
            .bind(sorting_order.as_str())
            .execute(conn)
            .await?;
        }
    }
    Ok(())
}

// --- comic series: reading direction ---

/// The user's own choice wins; then what was detected for the series; then left-to-right.
pub fn resolve_reading_direction(
    preference: Option<ReadingDirection>,
    series_default: Option<ReadingDirection>,
) -> ReadingDirection {
    preference.or(series_default).unwrap_or(FALLBACK_DIRECTION)
}

async fn series_default(conn: &mut PgConnection, series_id: Uuid) -> Result<Option<ReadingDirection>> {
    let row: Option<(Option<String>,)> =
        sqlx::query_as("select default_reading_direction from series_entity where id = $1")
            .bind(series_id)
            .fetch_optional(conn)
            .await?;
    let Some((direction,)) = row else { return Err(DomainError::not_found("Series", series_id)) };
    direction.map(|text| stored(&text, ReadingDirection::parse(&text), "series_entity")).transpose()
}

async fn series_preference(
    conn: &mut PgConnection,
    user: &User,
    series_id: Uuid,
) -> Result<Option<(Uuid, ReadingDirection)>> {
    let row: Option<(Uuid, String)> = sqlx::query_as(
        "select id, reading_direction from user_series_preference where user_entity_id = $1 and series_entity_id = $2",
    )
    .bind(user.id)
    .bind(series_id)
    .fetch_optional(conn)
    .await?;
    row.map(|(id, text)| Ok((id, stored(&text, ReadingDirection::parse(&text), "user_series_preference")?)))
        .transpose()
}

pub async fn reading_direction(conn: &mut PgConnection, caller: &Caller, series_id: Uuid) -> Result<ReadingDirection> {
    let detected = series_default(conn, series_id).await?;
    let user = users::get_or_create(conn, caller).await?;
    let preference = series_preference(conn, &user, series_id).await?.map(|(_, direction)| direction);
    Ok(resolve_reading_direction(preference, detected))
}

/// `None` clears the user's choice, so the series default applies again.
pub async fn set_reading_direction(
    conn: &mut PgConnection,
    caller: &Caller,
    series_id: Uuid,
    direction: Option<ReadingDirection>,
) -> Result<()> {
    let user = users::get_or_create(conn, caller).await?;
    series_default(conn, series_id).await?;
    let existing = series_preference(conn, &user, series_id).await?;
    match (direction, existing) {
        (None, Some((id, _))) => {
            sqlx::query("delete from user_series_preference where id = $1").bind(id).execute(conn).await?;
        }
        (None, None) => {}
        (Some(direction), Some((_, old))) if old == direction => {}
        (Some(direction), Some((id, _))) => {
            sqlx::query("update user_series_preference set reading_direction = $2, date_updated = $3 where id = $1")
                .bind(id)
                .bind(direction.as_str())
                .bind(Utc::now())
                .execute(conn)
                .await?;
        }
        (Some(direction), None) => {
            sqlx::query(
                "insert into user_series_preference
                   (id, date_created, date_updated, user_entity_id, series_entity_id, reading_direction)
                 values ($1, $2, $2, $3, $4, $5)",
            )
            .bind(Uuid::new_v4())
            .bind(Utc::now())
            .bind(user.id)
            .bind(series_id)
            .bind(direction.as_str())
            .execute(conn)
            .await?;
        }
    }
    Ok(())
}

// --- podcast: episode order ---

async fn podcast_preference(
    conn: &mut PgConnection,
    user: &User,
    podcast_id: Uuid,
) -> Result<Option<(Uuid, SortingOrder)>> {
    require(conn, "podcast_entity", "Podcast", podcast_id).await?;
    let row: Option<(Uuid, String)> = sqlx::query_as(
        "select id, episode_order from user_podcast_preference where user_entity_id = $1 and podcast_entity_id = $2",
    )
    .bind(user.id)
    .bind(podcast_id)
    .fetch_optional(conn)
    .await?;
    row.map(|(id, text)| Ok((id, stored(&text, SortingOrder::parse(&text), "user_podcast_preference")?))).transpose()
}

pub async fn episode_order(conn: &mut PgConnection, caller: &Caller, podcast_id: Uuid) -> Result<SortingOrder> {
    let user = users::get_or_create(conn, caller).await?;
    Ok(podcast_preference(conn, &user, podcast_id).await?.map_or(DEFAULT_EPISODE_ORDER, |(_, order)| order))
}

pub async fn set_episode_order(
    conn: &mut PgConnection,
    caller: &Caller,
    podcast_id: Uuid,
    episode_order: SortingOrder,
) -> Result<()> {
    let user = users::get_or_create(conn, caller).await?;
    match podcast_preference(conn, &user, podcast_id).await? {
        Some((_, old)) if old == episode_order => {}
        Some((id, _)) => {
            sqlx::query("update user_podcast_preference set episode_order = $2, date_updated = $3 where id = $1")
                .bind(id)
                .bind(episode_order.as_str())
                .bind(Utc::now())
                .execute(conn)
                .await?;
        }
        None => {
            sqlx::query(
                "insert into user_podcast_preference
                   (id, date_created, date_updated, user_entity_id, podcast_entity_id, episode_order)
                 values ($1, $2, $2, $3, $4, $5)",
            )
            .bind(Uuid::new_v4())
            .bind(Utc::now())
            .bind(user.id)
            .bind(podcast_id)
            .bind(episode_order.as_str())
            .execute(conn)
            .await?;
        }
    }
    Ok(())
}
