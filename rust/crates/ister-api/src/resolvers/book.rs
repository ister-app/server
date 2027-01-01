//! Books: one, a page of them, what hangs off a book and how far the caller is in it.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use ister_db::rows::{Book, Chapter, Metadata, Person, Series};
use ister_domain::book_progress::{self, BookProgressMode};
use serde_json::json;
use uuid::Uuid;

use super::support::media_common::{
    self as common, Browse, METADATA_ORDER, browse, children, empty_page, find, load_children, load_images,
    load_media_files, load_parent_row, load_release_year, load_watch_statuses, may_see, optional, or_empty,
    page_args, require_user, scope, signed_in, sort_args, sort_column,
};
use super::support::media_reading::{ReadingPosition, checked_progress, save_reading_position, visible_book};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::{entities, entity};
use crate::time::instant;
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .query("bookById", book_by_id)
        .query("books", books)
        .mutation("updateReadingProgress", update_reading_progress)
        .field("Book", "author", author)
        .field("Book", "title", title)
        .field("Book", "series", series)
        .field("Book", "releaseYear", release_year)
        .field("Book", "chapters", chapters)
        .field("Book", "resumeChapter", resume_chapter)
        .field("Book", "epubFiles", epub_files)
        .field("Book", "metadata", metadata)
        .field("Book", "images", images)
        .field("Book", "progress", progress)
        .field("Book", "watchStatus", watch_status);
}

async fn book_by_id(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let Some(book) = find::<Book>(&call.state.pool, call.arg("id")?).await? else { return Ok(Json::Null) };
    let allowed = common::allowed(call.state, principal).await?;
    optional(may_see(&allowed, book.library_entity_id).then_some(&book))
}

async fn books(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let app = call.state;
    let paging = page_args(&call, 20)?;
    let (sorting, ascending) = sort_args(&call)?;
    let allowed = common::allowed(app, principal).await?;
    let order = sort_column(sorting);
    if let Some(author) = call.opt::<Uuid>("authorId")? {
        if find::<Person>(&app.pool, author).await?.is_none() {
            return Ok(empty_page(paging.0, paging.1));
        }
        // The books of an author come from every library the caller may see.
        let mut request = Browse::new(allowed.map(|ids| ids.into_iter().collect()), order, ascending, paging);
        request.person = Some(("person_entity_id", author));
        return browse::<Book>(&app.pool, request).await;
    }
    let Some(libraries) = scope(&allowed, call.opt("libraryId")?) else { return Ok(empty_page(paging.0, paging.1)) };
    browse::<Book>(&app.pool, Browse::new(libraries, order, ascending, paging)).await
}

async fn update_reading_progress(call: Call<'_, App>) -> ApiResult<Json> {
    let principal = require_user(&call)?;
    let app = call.state;
    let book_id: Uuid = call.arg("bookId")?;
    let location: String = call.arg("location")?;
    let progress = checked_progress(call.arg("progress")?)?;
    let book = visible_book(app, principal, book_id).await?.ok_or(ApiError::NotFound)?;
    let mut transaction = app.pool.begin().await?;
    let position = ReadingPosition { location: Some(&location), progress, media_file_id: None };
    let saved = save_reading_position(&mut transaction, principal, book.id, &position).await?;
    transaction.commit().await?;
    entity(&saved)
}

async fn author(call: Call<'_, App>) -> ApiResult<Json> {
    load_parent_row::<Person>(&call, "personEntityId").await
}

/// The name without the series it starts with, where that is known; otherwise the name.
async fn title(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(match call.parent_field::<Option<String>>("title")? {
        Some(title) => json!(title),
        None => call.parent_field("name")?,
    })
}

async fn series(call: Call<'_, App>) -> ApiResult<Json> {
    load_parent_row::<Series>(&call, "seriesEntityId").await
}

/// The book's own year is only there when its file or folder carries a "(YYYY)"; otherwise
/// the year is in the metadata read from the epub, the nfo or Open Library.
async fn release_year(call: Call<'_, App>) -> ApiResult<Json> {
    load_release_year(&call, "Book.releaseYear", "book_entity_id").await
}

async fn chapters(call: Call<'_, App>) -> ApiResult<Json> {
    load_children::<Chapter>(&call, "Book.chapters", "book_entity_id", "number asc, id asc").await
}

/// Where the caller continues listening: the chapter played last, or the next unfinished one
/// after it. Chapters skipped earlier in the book are left behind.
async fn resume_chapter(call: Call<'_, App>) -> ApiResult<Json> {
    let app = call.state;
    let principal = signed_in(&call)?;
    call.batch
        .load("Book.resumeChapter", call.parent_field::<Uuid>("id")?, |book_ids| async move {
            let user = app.user(Some(principal)).await?;
            let chapters = children::<Chapter>(&app.pool, "book_entity_id", "number asc, id asc", &book_ids).await?;
            let chapter_ids: Vec<Uuid> = chapters.values().flatten().map(|chapter| chapter.id).collect();
            let statuses: Vec<(Uuid, bool, DateTime<Utc>)> = sqlx::query_as(
                "select chapter_entity_id, watched, date_updated from watch_status_entity
                 where user_entity_id = $1 and chapter_entity_id = any($2)
                 order by date_updated desc",
            )
            .bind(user.id)
            .bind(&chapter_ids)
            .fetch_all(&app.pool)
            .await?;
            // The most recent row of a chapter is the one that counts.
            let mut watched: HashMap<Uuid, bool> = HashMap::new();
            for (chapter, is_watched, _) in &statuses {
                watched.entry(*chapter).or_insert(*is_watched);
            }
            let mut resume = HashMap::new();
            for (book, chapters) in chapters {
                let last = statuses.iter().map(|(chapter, ..)| chapter).find(|id| chapters.iter().any(|c| c.id == **id));
                let Some(index) = last.and_then(|last| chapters.iter().position(|chapter| chapter.id == *last)) else {
                    continue;
                };
                if let Some(next) =
                    chapters[index..].iter().find(|chapter| !watched.get(&chapter.id).copied().unwrap_or(false))
                {
                    resume.insert(book, entity(next)?);
                }
            }
            Ok(resume)
        })
        .await
}

async fn epub_files(call: Call<'_, App>) -> ApiResult<Json> {
    load_media_files(&call, "Book.epubFiles", "book_entity_id").await
}

/// The nfo first, then the epub, then Open Library: a client that takes the first row shows
/// the same title every time.
async fn metadata(call: Call<'_, App>) -> ApiResult<Json> {
    let pool = &call.state.pool;
    let loaded = call
        .batch
        .load("Book.metadata", call.parent_field::<Uuid>("id")?, |ids| async move {
            let mut lists = HashMap::new();
            for (book, mut rows) in children::<Metadata>(pool, "book_entity_id", METADATA_ORDER, &ids).await? {
                rows.sort_by_key(|row| (source_rank(row.source_uri.as_deref()), row.date_created));
                lists.insert(book, entities(&rows)?);
            }
            Ok(lists)
        })
        .await?;
    Ok(or_empty(loaded))
}

fn source_rank(source_uri: Option<&str>) -> u8 {
    let source_uri = source_uri.unwrap_or("");
    if source_uri.ends_with(".nfo") {
        0
    } else if source_uri.ends_with(".epub") {
        1
    } else if source_uri.starts_with("openlibrary://") {
        2
    } else {
        3
    }
}

async fn images(call: Call<'_, App>) -> ApiResult<Json> {
    load_images(&call, "Book.images", "book_entity_id").await
}

/// How far the caller is in the book as a whole; null when it was never started.
async fn progress(call: Call<'_, App>) -> ApiResult<Json> {
    let app = call.state;
    let principal = signed_in(&call)?;
    call.batch
        .load("Book.progress", call.parent_field::<Uuid>("id")?, |book_ids| async move {
            let user = app.user(Some(principal)).await?;
            let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
            let progress = book_progress::for_books(&mut connection, user.id, &book_ids).await?;
            Ok(progress
                .into_iter()
                .map(|(book, progress)| {
                    let mode = match progress.mode {
                        BookProgressMode::Reading => "READING",
                        BookProgressMode::Listening => "LISTENING",
                    };
                    let json = json!({
                        "mode": mode,
                        "progress": progress.progress,
                        "finished": progress.finished,
                        "durationInMilliseconds": progress.duration_in_milliseconds,
                        "positionInMilliseconds": progress.position_in_milliseconds,
                        "updatedAt": instant(progress.updated_at),
                    });
                    (book, json)
                })
                .collect())
        })
        .await
}

async fn watch_status(call: Call<'_, App>) -> ApiResult<Json> {
    load_watch_statuses(&call, "Book.watchStatus", "book_entity_id").await
}

#[cfg(test)]
mod tests {
    use super::source_rank;

    #[test]
    fn the_nfo_goes_before_the_epub_and_that_before_open_library() {
        let ranks: Vec<u8> = [Some("/books/a/book.nfo"), Some("/books/a/a.epub"), Some("openlibrary://OL1W"), None]
            .into_iter()
            .map(source_rank)
            .collect();
        assert_eq!(ranks, [0, 1, 2, 3]);
        assert_eq!(source_rank(Some("wikidata://Q1")), 3);
    }
}
