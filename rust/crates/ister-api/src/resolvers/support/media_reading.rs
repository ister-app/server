//! Where somebody is in a book, as the reader and the `updateReadingProgress` mutation both
//! store it.

use chrono::Utc;
use ister_db::rows::{Book, WatchStatus};
use ister_domain::{continue_watching, users, watch_status};
use ister_web::Principal;
use uuid::Uuid;

use super::media_common::{self as common, domain_error, find, may_see};
use crate::app::{self, App};
use crate::{ApiError, ApiResult};

/// From here on a book counts as read: nobody reads the last pages.
const FINISHED_FROM: f64 = 0.97;

/// The book, when it exists and the caller may see its library.
pub async fn visible_book(app: &App, principal: &Principal, book_id: Uuid) -> ApiResult<Option<Book>> {
    let Some(book) = find::<Book>(&app.pool, book_id).await? else { return Ok(None) };
    let allowed = common::allowed(app, principal).await?;
    Ok(may_see(&allowed, book.library_entity_id).then_some(book))
}

/// A position in an epub.
pub struct ReadingPosition<'a> {
    pub location: Option<&'a str>,
    pub progress: f64,
    /// The epub the location was recorded in; `None` leaves what is stored alone.
    pub media_file_id: Option<Option<Uuid>>,
}

/// Stores the caller's reading position in a book and brings their continue-watching entry
/// up to date, in the transaction given. The row keeps its `date_updated` when nothing changed.
pub async fn save_reading_position(
    conn: &mut sqlx::PgConnection,
    principal: &Principal,
    book_id: Uuid,
    position: &ReadingPosition<'_>,
) -> ApiResult<WatchStatus> {
    let user = users::get_or_create(&mut *conn, &app::caller(principal)).await.map_err(domain_error)?;
    let status = watch_status::get_or_create_for_book(&mut *conn, user.id, book_id).await?;
    let media_file_id = position.media_file_id.unwrap_or(status.reading_location_media_file_id);
    let saved: WatchStatus = sqlx::query_as(ister_db::sql(format!(
        "update watch_status_entity set
           reading_location = $2, reading_progress = $3, watched = $4, reading_location_media_file_id = $5,
           date_updated = case
             when (reading_location, reading_progress, watched, reading_location_media_file_id)
                  is distinct from ($2, $3::float8, $4, $5::uuid) then $6 else date_updated end
         where id = $1 returning {}",
        WatchStatus::COLUMNS
    )))
    .bind(status.id)
    .bind(position.location)
    .bind(position.progress.clamp(0.0, 1.0))
    .bind(position.progress >= FINISHED_FROM)
    .bind(media_file_id)
    .bind(Utc::now())
    .fetch_one(&mut *conn)
    .await?;
    continue_watching::on_watch_status_changed(conn, &saved).await?;
    Ok(saved)
}

/// A progress that is no number cannot be stored.
pub fn checked_progress(progress: f64) -> ApiResult<f64> {
    if progress.is_nan() { Err(ApiError::bad_request("Invalid argument")) } else { Ok(progress) }
}
