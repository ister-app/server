//! What the readers in the players load: the files inside an epub one at a time, and the
//! volumes of a comic by the page or whole.
//!
//! Who may read a book is settled before a handler runs (the library of the media file); the
//! paths take the login or a stream token, because a webview cannot set a header on what a
//! page loads by itself.

mod archive;
mod comic;
mod epub;
pub mod pdf_pages;

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use ister_db::rows::MediaFile;
use ister_disk::store;
use uuid::Uuid;

use crate::range::storage_error;
use crate::{FilesDeps, FilesResult};

/// Kept by a client for good: what is behind these urls never changes without its `ETag`
/// changing, and only the one person may keep it.
const CACHE_CONTROL_IMMUTABLE: &str = "private, max-age=31536000, immutable";

pub fn routes(deps: Arc<FilesDeps>) -> Router {
    epub::routes(deps.clone()).merge(comic::routes(deps))
}

/// The media file of an id that is attached to a book; a reader has nothing to do with others.
async fn book_file(deps: &FilesDeps, id: Uuid) -> FilesResult<Option<MediaFile>> {
    let mut conn = deps.pool().acquire().await?;
    Ok(store::find_media_file_by_id(&mut conn, id).await?.filter(|file| file.book_entity_id.is_some()))
}

/// The file on this machine: itself when it is local, a copy when it is in a bucket. `None`
/// when it is gone.
async fn local_file(deps: &FilesDeps, file: &MediaFile) -> FilesResult<Option<PathBuf>> {
    let Some(directory) = store::find_directory(deps.pool(), file.directory_entity_id).await? else {
        return Ok(None);
    };
    let path = deps.disk.local_copy.local_path(&directory, &file.path).await.map_err(storage_error)?;
    Ok(match path {
        Some(path) if tokio::fs::try_exists(&path).await.unwrap_or(false) => Some(path),
        _ => None,
    })
}

/// What comes after the last dot of a name, in lower case.
fn extension_of(name: &str) -> String {
    name.rfind('.').map(|dot| name[dot + 1..].to_lowercase()).unwrap_or_default()
}
