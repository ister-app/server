//! Where somebody is in a book, for the reader: it runs in a plain webview, without a GraphQL
//! client, and signs in with a stream token.
//!
//! A book can be read and listened to, and both have to continue in the same place. The
//! reader is the one that knows which moment of the audiobook belongs to a place in the epub;
//! it is served both positions here and hands both in when it saves.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use ister_db::rows::{Book, Chapter, MediaFile, WatchStatus};
use ister_domain::{continue_watching, users, watch_status};
use ister_web::{Principal, Role};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::{self, App};
use crate::resolvers::support::media_common::{children, domain_error};
use crate::resolvers::support::media_reading::{ReadingPosition, checked_progress, save_reading_position, visible_book};
use crate::time::instant;
use crate::{ApiError, ApiResult};

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/reading-progress", get(reading_progress).post(update_reading_progress))
        .route("/book-progress", get(book_progress))
}

fn require_user(principal: Option<&Extension<Principal>>) -> ApiResult<&Principal> {
    match principal {
        None => Err(ApiError::Unauthorized),
        Some(Extension(principal)) if principal.has(Role::User) => Ok(principal),
        Some(_) => Err(ApiError::Forbidden),
    }
}

/// The `bookId` of the query string.
fn book_id(query: &HashMap<String, String>) -> ApiResult<Uuid> {
    query.get("bookId").and_then(|id| Uuid::parse_str(id).ok()).ok_or_else(|| ApiError::bad_request("Invalid argument"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadingProgressRequest {
    book_id: Option<Uuid>,
    location: Option<String>,
    #[serde(default)]
    progress: f64,
    /// The chapter of the audiobook the place in the epub belongs to; absent when the reader
    /// could not tell (a book without audio).
    chapter_id: Option<Uuid>,
    position_in_milliseconds: Option<i64>,
    /// The epub `location` was recorded in.
    reading_location_media_file_id: Option<Uuid>,
}

fn reading_response(book: &Book, status: &WatchStatus) -> Json<Value> {
    Json(json!({
        "bookId": book.id,
        "location": status.reading_location,
        "progress": status.reading_progress,
        "finished": status.watched,
    }))
}

async fn update_reading_progress(
    State(app): State<Arc<App>>,
    principal: Option<Extension<Principal>>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let principal = require_user(principal.as_ref())?;
    let request: ReadingProgressRequest =
        serde_json::from_slice(&body).map_err(|_| ApiError::bad_request("Invalid argument"))?;
    let book_id = request.book_id.ok_or_else(|| ApiError::bad_request("Invalid argument"))?;
    let progress = checked_progress(request.progress)?;
    let book = visible_book(&app, principal, book_id).await?.ok_or(ApiError::NotFound)?;

    let mut transaction = app.pool.begin().await?;
    let position = ReadingPosition {
        location: request.location.as_deref(),
        progress,
        media_file_id: Some(request.reading_location_media_file_id),
    };
    let saved = save_reading_position(&mut transaction, principal, book.id, &position).await?;
    if let (Some(chapter_id), Some(position)) = (request.chapter_id, request.position_in_milliseconds) {
        listen_from(&mut transaction, saved.user_entity_id, &book, chapter_id, position).await?;
    }
    transaction.commit().await?;
    Ok(reading_response(&book, &saved))
}

/// Puts a reading position on the audiobook as well: the chapter the reader is in gets the
/// position, the chapters before it count as listened to, the ones after it as untouched.
/// Without this a switch from reading to listening would start at chapter one again.
///
/// The chapter the reader is in is written last, so that it is the most recently touched one:
/// that is the chapter listening continues with.
async fn listen_from(
    conn: &mut sqlx::PgConnection,
    user_id: Uuid,
    book: &Book,
    chapter_id: Uuid,
    position_in_milliseconds: i64,
) -> ApiResult<()> {
    let chapters: Vec<Chapter> = sqlx::query_as(ister_db::sql(format!(
        "select {} from chapter_entity where book_entity_id = $1 order by number asc, id asc",
        Chapter::COLUMNS
    )))
    .bind(book.id)
    .fetch_all(&mut *conn)
    .await?;
    // A chapter of another book says nothing about this one.
    let Some(current) = chapters.iter().find(|chapter| chapter.id == chapter_id) else { return Ok(()) };
    let mut current_status = None;
    for chapter in &chapters {
        let status = watch_status::get_or_create_for_chapter(&mut *conn, user_id, chapter.id).await?;
        match chapter.number.cmp(&current.number) {
            std::cmp::Ordering::Equal => current_status = Some(status),
            std::cmp::Ordering::Less => {
                sqlx::query(
                    "update watch_status_entity set watched = true, date_updated = $2 where id = $1 and not watched",
                )
                .bind(status.id)
                .bind(Utc::now())
                .execute(&mut *conn)
                .await?;
            }
            std::cmp::Ordering::Greater => {
                sqlx::query(
                    "update watch_status_entity set watched = false, progress_in_milliseconds = 0, date_updated = $2
                     where id = $1 and (watched or progress_in_milliseconds is distinct from 0)",
                )
                .bind(status.id)
                .bind(Utc::now())
                .execute(&mut *conn)
                .await?;
            }
        }
    }
    if let Some(status) = current_status {
        let saved: WatchStatus = sqlx::query_as(ister_db::sql(format!(
            "update watch_status_entity set watched = false, progress_in_milliseconds = $2, date_updated = $3
             where id = $1 returning {}",
            WatchStatus::COLUMNS
        )))
        .bind(status.id)
        .bind(position_in_milliseconds.max(0))
        .bind(Utc::now())
        .fetch_one(&mut *conn)
        .await?;
        // Once for all of them: the entry is the book's, and this is the chapter to continue with.
        continue_watching::on_watch_status_changed(conn, &saved).await?;
    }
    Ok(())
}

/// The caller's reading position row of a book, made when there is none yet.
async fn reading_status(app: &App, principal: &Principal, book: &Book) -> ApiResult<WatchStatus> {
    let mut transaction = app.pool.begin().await?;
    let user = users::get_or_create(&mut transaction, &app::caller(principal)).await.map_err(domain_error)?;
    let status = watch_status::get_or_create_for_book(&mut transaction, user.id, book.id).await?;
    transaction.commit().await?;
    Ok(status)
}

async fn reading_progress(
    State(app): State<Arc<App>>,
    principal: Option<Extension<Principal>>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let principal = require_user(principal.as_ref())?;
    let Some(book) = visible_book(&app, principal, book_id(&query)?).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let status = reading_status(&app, principal, &book).await?;
    Ok(reading_response(&book, &status).into_response())
}

/// Everything the reader needs to continue, in the epub and in the audiobook.
async fn book_progress(
    State(app): State<Arc<App>>,
    principal: Option<Extension<Principal>>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let principal = require_user(principal.as_ref())?;
    let Some(book) = visible_book(&app, principal, book_id(&query)?).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let reading = reading_status(&app, principal, &book).await?;

    let chapters: Vec<Chapter> = children(&app.pool, "book_entity_id", "number asc, id asc", &[book.id])
        .await?
        .remove(&book.id)
        .unwrap_or_default();
    let chapter_ids: Vec<Uuid> = chapters.iter().map(|chapter| chapter.id).collect();
    let mut files = children::<MediaFile>(&app.pool, "chapter_entity_id", "id asc", &chapter_ids).await?;
    let statuses: Vec<(Uuid, Option<i64>, bool, DateTime<Utc>)> = sqlx::query_as(
        "select chapter_entity_id, progress_in_milliseconds, watched, date_updated from watch_status_entity
         where user_entity_id = $1 and chapter_entity_id = any($2) order by date_created asc, id asc",
    )
    .bind(reading.user_entity_id)
    .bind(&chapter_ids)
    .fetch_all(&app.pool)
    .await?;
    let mut by_chapter: HashMap<Uuid, (Option<i64>, bool, DateTime<Utc>)> = HashMap::new();
    for (chapter, progress, watched, updated) in statuses {
        by_chapter.entry(chapter).or_insert((progress, watched, updated));
    }
    let chapters: Vec<Value> = chapters
        .iter()
        .map(|chapter| {
            let status = by_chapter.get(&chapter.id);
            let duration = files
                .remove(&chapter.id)
                .and_then(|files| files.into_iter().next())
                .and_then(|file| file.duration_in_milliseconds);
            json!({
                "id": chapter.id,
                "number": chapter.number,
                "durationInMilliseconds": duration,
                "progressInMilliseconds": status.and_then(|status| status.0).unwrap_or(0),
                "watched": status.is_some_and(|status| status.1),
                "updatedAt": status.map(|status| instant(status.2)),
            })
        })
        .collect();
    let epub_files: Vec<Value> = children::<MediaFile>(&app.pool, "book_entity_id", "id asc", &[book.id])
        .await?
        .remove(&book.id)
        .unwrap_or_default()
        .iter()
        .map(|file| json!({"id": file.id, "mediaOverlays": file.media_overlays == Some(true)}))
        .collect();
    let body = json!({
        "bookId": book.id,
        "reading": {
            "location": reading.reading_location,
            "mediaFileId": reading.reading_location_media_file_id,
            "progress": reading.reading_progress,
            // A row without a location is one this request made, not a moment of reading.
            "updatedAt": reading.reading_location.as_ref().map(|_| instant(reading.date_updated)),
        },
        "chapters": chapters,
        "epubFiles": epub_files,
    });
    Ok(Json(body).into_response())
}
