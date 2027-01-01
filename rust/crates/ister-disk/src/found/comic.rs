//! COMIC_FILE_FOUND: what is inside a scanned cbz or pdf volume of a comic. The page count goes
//! to the media file; a ComicInfo.xml in a cbz becomes a metadata row of the volume and may
//! correct the position and title its file name gave; the cover is the first page. An epub
//! volume is read as any other epub.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::Utc;
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_db::rows::Book;
use ister_domain::scanner;
use ister_wire::EventType;
use ister_wire::enums::SearchEntityType;
use ister_wire::messages::ComicFileFoundData;
use sqlx::PgConnection;

use super::epub::file_and_book;
use super::metadata::{self, Owner, first_of_year};
use super::{cover, pdf, source_uri_of};
use crate::activity;
use crate::comic::{self, ComicInfoXml};
use crate::deps::DiskDeps;
use crate::events::Events;
use crate::store;

pub struct ComicFileFoundHandler {
    deps: DiskDeps,
}

impl ComicFileFoundHandler {
    pub fn new(deps: DiskDeps) -> Self {
        Self { deps }
    }
}

/// What a volume's file holds.
#[derive(Default)]
struct Contents {
    page_count: i32,
    info: Option<ComicInfoXml>,
    /// The bytes of the cover and the extension it is stored with.
    cover: Option<(Vec<u8>, String)>,
}

fn read_cbz(path: &Path) -> Contents {
    let pages = comic::pages(path);
    let info = comic::comic_info(path);
    let cover = comic::cover_page(&pages)
        .and_then(|page| comic::read_entry(path, page).map(|bytes| (bytes, comic::cover_extension(page))));
    Contents { page_count: i32::try_from(pages.len()).unwrap_or(i32::MAX), info, cover }
}

async fn read_pdf(path: PathBuf) -> Result<Contents, HandlerError> {
    let page_count = tokio::task::spawn_blocking({
        let path = path.clone();
        move || pdf::page_count(&path)
    })
    .await
    .map_err(anyhow::Error::from)?;
    // No cover is fine: the cover of a sibling cbz or epub, or a folder.jpg, wins anyway.
    let cover = pdf::render_cover_jpeg(&path).await.map(|bytes| (bytes, "jpg".to_string()));
    Ok(Contents { page_count, info: None, cover })
}

/// What a volume says about itself outranks its file name: the row of this file, and Number and
/// Title as the volume's position in its series and the title it is shown with.
async fn apply_comic_info(
    conn: &mut PgConnection,
    volume: &mut Book,
    info: &ComicInfoXml,
    path: &str,
) -> sqlx::Result<()> {
    metadata::upsert(conn, Owner::Book(volume.id), &source_uri_of(path), |texts| {
        texts.title = info.title.clone();
        texts.description = info.summary.clone();
        texts.released = first_of_year(info.year);
    })
    .await?;

    let series_index = info.number.or(volume.series_index);
    let title = info.title.clone().or_else(|| volume.title.clone());
    if series_index != volume.series_index || title != volume.title {
        volume.date_updated = sqlx::query_scalar(
            "update book_entity set series_index = $2, title = $3, date_updated = $4 where id = $1
             returning date_updated",
        )
        .bind(volume.id)
        .bind(series_index)
        .bind(&title)
        .bind(Utc::now())
        .fetch_one(&mut *conn)
        .await?;
        volume.series_index = series_index;
        volume.title = title;
    }
    scanner::refresh_book_release_year(conn, volume).await?;

    // A Manga element decides for the whole series, also over a direction that was only
    // detected; a volume without one leaves the series as it is, for the enrichment to fill.
    if let (Some(_), Some(series_id)) = (&info.manga, volume.series_entity_id) {
        let direction = if info.right_to_left() { "RTL" } else { "LTR" };
        sqlx::query(
            "update series_entity set default_reading_direction = $2, date_updated = $3
             where id = $1 and default_reading_direction is distinct from $2",
        )
        .bind(series_id)
        .bind(direction)
        .bind(Utc::now())
        .execute(conn)
        .await?;
    }
    Ok(())
}

#[async_trait]
impl Handler for ComicFileFoundHandler {
    type Message = ComicFileFoundData;

    fn handles(&self) -> EventType {
        EventType::ComicFileFound
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let ctx = store::directory_context(&self.deps.pool, message.directory_entity_uuid).await?;
        let path = message.path.as_deref().ok_or_else(|| HandlerError::permanent("a comic without a path"))?;
        let found = file_and_book(&self.deps, message.media_file_entity_uuid, message.book_entity_uuid).await?;
        let Some((media_file, mut volume)) = found else {
            tracing::warn!("ComicFileFound: media file or volume not found for path={path} — skipping");
            return Ok(());
        };
        activity::describe_media_file(&self.deps.pool, &ctx, &media_file).await?.report();

        let lower = path.to_lowercase();
        let is_cbz = lower.ends_with(".cbz");
        if !is_cbz && !lower.ends_with(".pdf") {
            tracing::warn!("ComicFileFound for unsupported extension: {path}");
            return Ok(());
        }
        let local = self
            .deps
            .local_copy
            .of(&ctx.directory, path)
            .await
            .map_err(|e| anyhow::anyhow!("Cannot read comic {path}: {e}"))?;
        let file = local.path().to_path_buf();
        let contents = if is_cbz {
            tokio::task::spawn_blocking(move || read_cbz(&file)).await.map_err(anyhow::Error::from)?
        } else {
            read_pdf(file).await?
        };
        drop(local);

        let mut stored_cover = None;
        if let Some((bytes, extension)) = contents.cover
            && let Some(cache_directory) = cover::wanted(&self.deps, volume.id).await?
        {
            stored_cover = cover::store(&self.deps, cache_directory, volume.id, bytes, &extension, path).await;
        }

        let mut events = Events::new();
        let mut tx = self.deps.pool.begin().await?;
        if contents.page_count > 0 && media_file.page_count != Some(contents.page_count) {
            sqlx::query("update media_file_entity set page_count = $2, date_updated = $3 where id = $1")
                .bind(media_file.id)
                .bind(contents.page_count)
                .bind(Utc::now())
                .execute(&mut *tx)
                .await?;
        }
        if let Some(info) = &contents.info {
            apply_comic_info(&mut tx, &mut volume, info, path).await?;
        }
        if let Some(stored) = stored_cover {
            stored.announce(&mut events);
        }
        events.domain().search_index(SearchEntityType::Book, volume.id);
        tx.commit().await?;
        self.deps.publisher.publish(events).await?;
        Ok(())
    }
}
