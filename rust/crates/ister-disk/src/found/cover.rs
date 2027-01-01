//! The cover a book or comic volume carries inside its own file, kept in the cache.

use ister_core::HandlerError;
use ister_db::rows::Directory;
use ister_wire::EventType;
use ister_wire::enums::ImageType;
use ister_wire::messages::ImageFoundData;
use uuid::Uuid;

use super::{source_uri_of, storage};
use crate::deps::DiskDeps;
use crate::events::Events;

/// A cover that was written to the cache and still has to be announced.
pub(super) struct StoredCover {
    cache_directory: Directory,
    stored_path: String,
    book_id: Uuid,
    source_uri: String,
}

impl StoredCover {
    /// The image row is made by the consumer of this event, on the queue of the cache directory.
    pub(super) fn announce(self, events: &mut Events) {
        let data = ImageFoundData {
            event_type: Some(EventType::ImageFound),
            directory_entity_id: Some(self.cache_directory.id),
            path: Some(self.stored_path),
            image_type: Some(ImageType::Cover),
            source_uri: Some(self.source_uri),
            book_entity_id: Some(self.book_id),
            ..Default::default()
        };
        events.push_scoped(EventType::ImageFound, &self.cache_directory.name, &data);
    }
}

/// The cache directory a cover of this book would go to. `None` when the book has an image
/// already (a cover.jpg next to it, a sibling file's cover: whatever came first stays) or when
/// this node has no cache directory.
pub(super) async fn wanted(deps: &DiskDeps, book_id: Uuid) -> Result<Option<Directory>, HandlerError> {
    let has_image: bool = sqlx::query_scalar("select exists(select 1 from image_entity where book_entity_id = $1)")
        .bind(book_id)
        .fetch_one(&deps.pool)
        .await?;
    if has_image {
        return Ok(None);
    }
    deps.cache.for_this_node_if_any().await.map_err(storage)
}

/// Writes the cover as `book-covers/<book id>/cover.<extension>`. A cover that cannot be written
/// is no reason to fail the file it came from.
pub(super) async fn store(
    deps: &DiskDeps,
    cache_directory: Directory,
    book_id: Uuid,
    bytes: Vec<u8>,
    extension: &str,
    source_path: &str,
) -> Option<StoredCover> {
    let content_type = if extension == "png" { "image/png" } else { "image/jpeg" };
    let key = format!("book-covers/{book_id}/cover.{extension}");
    let written = match deps.cache.store_for(cache_directory.clone()) {
        Ok(store) => store.write_bytes(&key, bytes, Some(content_type)).await,
        Err(e) => Err(e),
    };
    match written {
        Ok(stored_path) => {
            Some(StoredCover { cache_directory, stored_path, book_id, source_uri: source_uri_of(source_path) })
        }
        Err(e) => {
            tracing::warn!("Could not write cover for {source_path}: {e}");
            None
        }
    }
}
