//! Who may have the media an id-addressed path names.
//!
//! `/hls/{mediaFileId}`, `/epub/{mediaFileId}`, `/comic/{mediaFileId}`, `/mediaFile/{mediaFileId}`,
//! `/game/{gameId}` and `/images/{imageId}` are a question of the library the thing belongs to;
//! `/photo/{assetId}`, and the video of a photo on the media-file paths, are a question of the
//! photo itself. Something without a library (the portrait of a person) is for everybody.

use std::sync::Arc;

use ister_domain::library_access::LibraryAccess;
use ister_domain::media_library;
use ister_query::photos::access::{self, Viewer};
use ister_web::Principal;
use ister_web::middleware::MediaAccess;
use sqlx::PgPool;
use uuid::Uuid;

use crate::app;

const MEDIA_FILE_PATHS: [&str; 4] = ["/hls/", "/epub/", "/comic/", "/mediaFile/"];
const GAME_PATH: &str = "/game/";
const IMAGE_PATH: &str = "/images/";
const PHOTO_PATH: &str = "/photo/";

pub struct LibraryMediaAccess {
    pub pool: PgPool,
    pub library_access: Arc<LibraryAccess>,
}

fn is_media_file_path(path: &str) -> bool {
    MEDIA_FILE_PATHS.iter().any(|prefix| path.starts_with(prefix))
}

/// The segment right after the first one: the id the path is about.
fn id_of(path: &str) -> Option<Uuid> {
    Uuid::parse_str(path.split('/').nth(2)?).ok()
}

#[async_trait::async_trait]
impl MediaAccess for LibraryMediaAccess {
    fn applies_to(&self, path: &str) -> bool {
        is_media_file_path(path)
            || path.starts_with(GAME_PATH)
            || path.starts_with(IMAGE_PATH)
            || path.starts_with(PHOTO_PATH)
    }

    async fn allowed(&self, path: &str, principal: &Principal) -> anyhow::Result<bool> {
        // An id that is none: the handler gives its usual answer.
        let Some(id) = id_of(path) else { return Ok(true) };
        let caller = app::caller(principal);
        let mut connection = self.pool.acquire().await?;
        let viewer = Viewer { access: &self.library_access, caller: &caller };
        if path.starts_with(PHOTO_PATH) {
            return Ok(access::can_view(&mut connection, viewer, id).await?);
        }
        let library = if is_media_file_path(path) {
            // A video of a photo library streams like any other, but who may see it is the
            // photo's question, not the library's.
            if let Some(verdict) = access::can_view_media_file(&mut connection, viewer, id).await? {
                return Ok(verdict);
            }
            media_library::of_media_file_id(&mut connection, id).await?
        } else if path.starts_with(GAME_PATH) {
            media_library::of_game_id(&mut connection, id).await?
        } else {
            media_library::of_image_id(&mut connection, id).await?
        };
        match library {
            Some(library) => Ok(self.library_access.can_access(&mut connection, Some(library.id), &caller).await?),
            None => Ok(true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_id_is_the_second_segment() {
        let id = Uuid::new_v4();
        assert_eq!(id_of(&format!("/hls/{id}/master.m3u8")), Some(id));
        assert_eq!(id_of(&format!("/images/{id}/download")), Some(id));
        assert_eq!(id_of("/hls/not-an-id/master.m3u8"), None);
        assert_eq!(id_of("/hls"), None);
    }
}
