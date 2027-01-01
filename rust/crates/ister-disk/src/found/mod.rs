//! Reading what a scan found: images, NFO files, epubs and comics.

mod comic;
mod cover;
mod epub;
mod image;
mod metadata;
mod nfo;
pub mod pdf;
mod update_images;

use chrono::{DateTime, SubsecRound, Utc};
use ister_core::HandlerError;
use ister_core::messaging::Listener;
use ister_core::schedule::Scheduler;
use ister_db::rows::{Book, Directory};
use ister_storage::{FileAccess, StorageError};
use ister_wire::EventType;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::deps::DiskDeps;
use crate::subtitle_path;
use crate::text;
use crate::wiring::owner_queues;

pub use comic::ComicFileFoundHandler;
pub use epub::EpubFileFoundHandler;
pub use image::ImageFoundHandler;
pub use nfo::NfoFileFoundHandler;
pub use update_images::{BlurHashChunks, BlurHashSettings, Chunk, ENCODE_MAX_SIDE, UpdateImagesRequestedHandler};

/// The consumers of this module, on the queues of this node.
pub fn listeners(deps: &DiskDeps) -> Vec<Listener> {
    let concurrency = deps.concurrency;
    // A value that cannot be read stops the server in `schedule`; the defaults only keep this
    // function total.
    let blur_hash = BlurHashSettings::from_config(&deps.config).unwrap_or_default();
    vec![
        Listener::new(ImageFoundHandler::new(deps.clone()), owner_queues(deps, EventType::ImageFound), concurrency),
        Listener::new(
            UpdateImagesRequestedHandler::new(deps.clone(), blur_hash),
            owner_queues(deps, EventType::UpdateImagesRequested),
            concurrency,
        ),
        Listener::new(NfoFileFoundHandler::new(deps.clone()), owner_queues(deps, EventType::NfoFileFound), concurrency),
        Listener::new(
            EpubFileFoundHandler::new(deps.clone()),
            owner_queues(deps, EventType::EpubFileFound),
            concurrency,
        ),
        Listener::new(
            ComicFileFoundHandler::new(deps.clone()),
            owner_queues(deps, EventType::ComicFileFound),
            concurrency,
        ),
    ]
}

/// The jobs of this module that run on a clock: none. The settings of the consumers are checked
/// here, so that a value that cannot be read is said at startup.
pub fn schedule(deps: &DiskDeps, _scheduler: &mut Scheduler) -> Result<(), String> {
    BlurHashSettings::from_config(&deps.config).map(|_| ()).map_err(|e| e.to_string())
}

fn storage(error: StorageError) -> HandlerError {
    HandlerError::Other(error.into())
}

/// What the storage says about when a file was made and last written, as the rows keep it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileTimes {
    created: Option<DateTime<Utc>>,
    last_modified: Option<DateTime<Utc>>,
}

/// `None` when the file is gone. The times are cut to the microsecond the database keeps, so
/// that a row read back compares equal to the file it was written from.
async fn file_times(files: &FileAccess, directory: &Directory, path: &str) -> Result<Option<FileTimes>, StorageError> {
    let Some(stat) = files.stat(directory, path).await? else { return Ok(None) };
    let created = FileAccess::creation_time(path, &stat).await?;
    Ok(Some(FileTimes {
        created: created.map(|time| time.trunc_subsecs(6)),
        last_modified: stat.last_modified.map(|time| time.trunc_subsecs(6)),
    }))
}

/// `file://path` for a local file, the `s3://` uri itself for an object: what a derived row
/// records as where it came from.
fn source_uri_of(path: &str) -> String {
    if ister_storage::ObjectRef::is_s3_uri(path) { path.to_string() } else { format!("file://{path}") }
}

/// The ISO 639-3 code ("nld") of a BCP 47 tag ("nl", "nl-NL"), which is what the `language`
/// column of a metadata row holds; `None` for a missing, blank or unknown tag.
fn to_iso3(language_tag: Option<&str>) -> Option<String> {
    let tag = text::strip(language_tag?);
    if tag.is_empty() || tag.contains('.') {
        return None;
    }
    // The language table lives with the subtitle paths, which read a tag from "name.<tag>.srt".
    subtitle_path::lang_code_to_iso3(&format!("x.{tag}.srt")).ok().flatten().filter(|code| !code.is_empty())
}

async fn find_book(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<Book>> {
    sqlx::query_as(ister_db::sql(format!("select {} from book_entity where id = $1", Book::COLUMNS)))
        .bind(id)
        .fetch_optional(conn)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_tag_becomes_its_three_letter_code() {
        assert_eq!(to_iso3(Some("nl")).as_deref(), Some("nld"));
        assert_eq!(to_iso3(Some(" en-US ")).as_deref(), Some("eng"));
        assert_eq!(to_iso3(Some("nld")).as_deref(), Some("nld"));
        assert_eq!(to_iso3(Some("  ")), None);
        assert_eq!(to_iso3(Some("xx")), None);
        assert_eq!(to_iso3(Some("nl_NL")), None);
        assert_eq!(to_iso3(Some("dutch")), None);
        assert_eq!(to_iso3(None), None);
    }

    #[test]
    fn a_source_uri_names_the_file_or_the_object() {
        assert_eq!(source_uri_of("/books/Author/Book.epub"), "file:///books/Author/Book.epub");
        assert_eq!(source_uri_of("s3://media/books/Book.epub"), "s3://media/books/Book.epub");
    }
}
