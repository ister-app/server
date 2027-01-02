//! Photos over HTTP: the bytes of a photo (`/photo/{id}/...`) and the uploads of ordinary users
//! (`/photo-upload/**`).
//!
//! Who may see a photo is a question of the photo, never of its library, and the admin role
//! gives no way around it: the answer comes from [`ister_query::photos::access`].

mod resource;
mod upload_routes;
pub mod uploads;

use std::path::PathBuf;
use std::sync::Arc;

use ister_disk::photo_library::{PhotoPreviews, PhotoSettings};
use ister_disk::upkeep::thumbnails::THUMBNAIL_DIR;
use ister_domain::users::{Caller, JwtClaims};
use ister_storage::PhotoUploadTarget;
use ister_web::{Principal, Role};

use crate::FilesDeps;
use crate::images::{KeyedLocks, ThumbnailCache};
use uploads::{PhotoUploads, UploadSettings};

/// What the photo routes share.
pub(crate) struct Photos {
    deps: Arc<FilesDeps>,
    uploads: PhotoUploads,
    previews: PhotoPreviews,
    /// The thumbnails, cut from the stored previews; they lie with the downscaled artwork.
    thumbnails: ThumbnailCache,
    /// Where the rendered full-size pictures go: the folder of the thumbnails, so that their
    /// idle sweep takes those nobody looked at for a while as well.
    full_dir: PathBuf,
    /// One render of a full-size picture at a time per picture.
    rendering: KeyedLocks,
}

impl Photos {
    fn new(deps: Arc<FilesDeps>) -> Self {
        let config = deps.config();
        let default = ister_config::default_tmp_dir();
        let tmp_dir = config.string_or("app.ister.server.tmp-dir", &default).unwrap_or_else(|error| {
            tracing::warn!("{error}; photo thumbnails are made in {default}");
            default.clone()
        });
        let photo_settings = PhotoSettings::from_config(config).unwrap_or_else(|error| {
            tracing::error!("{error}; photos are rendered with the default settings");
            PhotoSettings::default()
        });
        let upload_settings = UploadSettings::from_config(config).unwrap_or_else(|error| {
            tracing::error!("{error}; photo uploads run with the default settings");
            UploadSettings::default()
        });
        let upload_directory = config.string_or("app.ister.photos.upload-directory", "").unwrap_or_default();
        let target = PhotoUploadTarget::new(deps.pool().clone(), upload_directory);
        let previews = PhotoPreviews::new(
            &photo_settings.vipsthumbnail,
            photo_settings.preview_size,
            deps.disk.ffmpeg.ffmpeg_path(),
            tmp_dir.clone(),
        );
        Self {
            uploads: PhotoUploads::new(deps.clone(), target, upload_settings),
            deps,
            previews,
            thumbnails: ThumbnailCache::new(&tmp_dir),
            full_dir: PathBuf::from(tmp_dir).join(THUMBNAIL_DIR),
            rendering: KeyedLocks::default(),
        }
    }
}

/// The caller as the services know one: a login brings its claims, a token only who it is.
fn caller_of(principal: &Principal) -> Caller {
    if principal.bearer {
        let claims = JwtClaims { name: principal.name.clone(), email: principal.email.clone() };
        Caller::jwt(principal.subject.clone(), claims, principal.has(Role::Admin))
    } else {
        Caller::stream_token(principal.subject.clone())
    }
}

pub fn routes(deps: Arc<FilesDeps>) -> axum::Router {
    let photos = Arc::new(Photos::new(deps));
    axum::Router::new().merge(resource::routes()).merge(upload_routes::routes()).with_state(photos)
}
