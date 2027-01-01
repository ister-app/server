//! EPUB_FILE_FOUND: what is inside a scanned epub. The OPF metadata becomes a metadata row of
//! the book, the cover goes to the cache, and the media file learns whether the epub reads
//! itself aloud and for how long. That is decided from what the epub holds, never from its name.

use async_trait::async_trait;
use chrono::Utc;
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_db::rows::{Book, MediaFile};
use ister_domain::{book_series, scanner};
use ister_wire::EventType;
use ister_wire::enums::SearchEntityType;
use ister_wire::messages::EpubFileFoundData;
use sqlx::PgConnection;

use super::metadata::{self, Owner, first_of_year};
use super::{cover, find_book, source_uri_of, to_iso3};
use crate::activity;
use crate::deps::DiskDeps;
use crate::epub::{self, EpubInfo};
use crate::events::Events;
use crate::store;

pub struct EpubFileFoundHandler {
    deps: DiskDeps,
}

impl EpubFileFoundHandler {
    pub fn new(deps: DiskDeps) -> Self {
        Self { deps }
    }
}

/// The media file and the book a message names; `None` when either is gone.
pub(super) async fn file_and_book(
    deps: &DiskDeps,
    media_file_id: Option<uuid::Uuid>,
    book_id: Option<uuid::Uuid>,
) -> sqlx::Result<Option<(MediaFile, Book)>> {
    let (Some(media_file_id), Some(book_id)) = (media_file_id, book_id) else { return Ok(None) };
    let mut conn = deps.pool.acquire().await?;
    let Some(media_file) = store::find_media_file_by_id(&mut conn, media_file_id).await? else { return Ok(None) };
    Ok(find_book(&mut conn, book_id).await?.map(|book| (media_file, book)))
}

/// One row per epub, next to the row of an nfo and the row of a book database: which of them is
/// shown is for the reader of the rows to decide, not for their writers.
async fn save_book_metadata(
    conn: &mut PgConnection,
    events: &mut Events,
    book: &mut Book,
    info: &EpubInfo,
    path: &str,
) -> sqlx::Result<()> {
    if info.title.is_none() && info.description.is_none() && info.release_year <= 0 {
        return Ok(());
    }
    metadata::upsert(conn, Owner::Book(book.id), &source_uri_of(path), |texts| {
        texts.title = info.title.clone();
        texts.description = info.description.clone();
        texts.language = to_iso3(info.language.as_deref());
        texts.released = first_of_year(info.release_year);
    })
    .await?;
    scanner::refresh_book_release_year(conn, book).await?;
    events.domain().search_index(SearchEntityType::Book, book.id);
    Ok(())
}

#[async_trait]
impl Handler for EpubFileFoundHandler {
    type Message = EpubFileFoundData;

    fn handles(&self) -> EventType {
        EventType::EpubFileFound
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let ctx = store::directory_context(&self.deps.pool, message.directory_entity_uuid).await?;
        let path = message.path.as_deref().ok_or_else(|| HandlerError::permanent("an epub without a path"))?;
        let found = file_and_book(&self.deps, message.media_file_entity_uuid, message.book_entity_uuid).await?;
        let Some((media_file, mut book)) = found else {
            tracing::warn!("EpubFileFound: media file or book not found for path={path} — skipping");
            return Ok(());
        };
        activity::describe_media_file(&self.deps.pool, &ctx, &media_file).await?.report();

        let local = self
            .deps
            .local_copy
            .of(&ctx.directory, path)
            .await
            .map_err(|e| anyhow::anyhow!("Cannot read epub {path}: {e}"))?;
        let epub_file = local.path().to_path_buf();
        let parsed = tokio::task::spawn_blocking({
            let epub_file = epub_file.clone();
            move || epub::parse(&epub_file)
        })
        .await
        .map_err(anyhow::Error::from)?;
        let Some(info) = parsed else { return Ok(()) };

        // The cover is cut out and written before the transaction opens; only its event waits
        // for the commit.
        let mut stored_cover = None;
        if let Some(entry) = info.cover_entry.clone()
            && let Some(cache_directory) = cover::wanted(&self.deps, book.id).await?
        {
            let extension = if entry.to_lowercase().ends_with(".png") { "png" } else { "jpg" };
            let bytes = tokio::task::spawn_blocking(move || epub::read_entry(&epub_file, &entry))
                .await
                .map_err(anyhow::Error::from)?;
            if let Some(bytes) = bytes {
                stored_cover = cover::store(&self.deps, cache_directory, book.id, bytes, extension, path).await;
            }
        }
        drop(local);

        let duration = if info.duration_in_milliseconds > 0 {
            Some(info.duration_in_milliseconds)
        } else {
            media_file.duration_in_milliseconds
        };
        let isbn_is_new = info.isbn.is_some() && info.isbn != media_file.isbn;
        let isbn = info.isbn.clone().or_else(|| media_file.isbn.clone());
        let changed = media_file.media_overlays != Some(info.media_overlays)
            || media_file.duration_in_milliseconds != duration
            || media_file.isbn != isbn;

        let mut events = Events::new();
        let mut tx = self.deps.pool.begin().await?;
        if changed {
            sqlx::query(
                "update media_file_entity
                 set media_overlays = $2, duration_in_milliseconds = $3, isbn = $4, date_updated = $5
                 where id = $1",
            )
            .bind(media_file.id)
            .bind(info.media_overlays)
            .bind(duration)
            .bind(isbn)
            .bind(Utc::now())
            .execute(&mut *tx)
            .await?;
        }
        save_book_metadata(&mut tx, &mut events, &mut book, &info, path).await?;
        book_series::assign_from_epub(
            &mut tx,
            events.domain(),
            &mut book,
            info.series_name.as_deref(),
            info.series_index,
        )
        .await?;
        if let Some(stored) = stored_cover {
            stored.announce(&mut events);
        }
        // A comic volume has no author and is not looked up in a book database: its series gets
        // its metadata elsewhere.
        if isbn_is_new && book.person_entity_id.is_some() {
            // With the exact ISBN the book database matches again: the ISBN of a translation
            // leads to the original work and the year it first appeared. That lookup never
            // sends this event, so there is no loop.
            events.domain().book_found(book.id);
        }
        tx.commit().await?;
        self.deps.publisher.publish(events).await?;
        Ok(())
    }
}
