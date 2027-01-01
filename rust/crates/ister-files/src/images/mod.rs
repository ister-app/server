//! The artwork: `GET /images/{id}/download`, as it is or scaled down to a `?width=`.
//!
//! Who may see an image is settled before the handler runs (the library of what the image
//! belongs to). The answers are for one person (`private`) and may be kept for a day, after
//! which a client asks again with the `ETag`: a scanned image keeps its id when the file behind
//! it is replaced, so "never changes" would be a lie here.

mod locks;
pub mod scaler;
pub mod thumbnails;

use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use ister_db::rows::Image;
use ister_disk::store;
use ister_storage::{ObjectRef, ObjectStore};
use tokio::io::AsyncReadExt;

pub(crate) use locks::KeyedLocks;
pub use scaler::{Alpha, Scaled};
pub use thumbnails::{Thumbnail, ThumbnailCache};

use crate::download::{bare, uuid_of};
use crate::range::{self, storage_error};
use crate::{FilesDeps, FilesError, FilesResult};

const CACHE_CONTROL_REVALIDATE: &str = "private, max-age=86400";

/// The widths a picture is scaled to; a width asked for becomes the smallest of these that
/// covers it. The players ask for widths off the same ladder. Rounding to it is what keeps a
/// url written by hand from filling the disk with a thumbnail per pixel.
const WIDTH_BUCKETS: [u32; 7] = [160, 240, 320, 480, 640, 960, 1280];

struct Images {
    deps: Arc<FilesDeps>,
    /// `None` when the tmp dir is not configured: every picture is then served as it is.
    thumbnails: Option<ThumbnailCache>,
}

pub fn routes(deps: Arc<FilesDeps>) -> Router {
    let thumbnails = match deps.config().string("app.ister.server.tmp-dir") {
        Ok(tmp_dir) => Some(ThumbnailCache::new(tmp_dir)),
        Err(error) => {
            tracing::warn!("Artwork is not scaled down: {error}");
            None
        }
    };
    Router::new().route("/images/{id}/download", get(download)).with_state(Arc::new(Images { deps, thumbnails }))
}

/// The width to scale to, or `None` for the picture as it is: no width asked, or one above the
/// widest step, where scaling costs a decode and saves little.
pub fn bucket_width(width: Option<i32>) -> Option<u32> {
    let width = u32::try_from(width?).ok().filter(|width| *width > 0)?;
    WIDTH_BUCKETS.into_iter().find(|bucket| width <= *bucket)
}

/// `?width=`: a whole number, or not there.
pub(crate) fn width_of(query: &HashMap<String, String>) -> FilesResult<Option<i32>> {
    match query.get("width").map(String::as_str) {
        None | Some("") => Ok(None),
        Some(value) => value
            .parse()
            .map(Some)
            .map_err(|_| FilesError::BadRequest(format!("Failed to convert 'width' with value: '{value}'"))),
    }
}

async fn download(
    State(images): State<Arc<Images>>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> FilesResult<Response> {
    let id = uuid_of("id", &id)?;
    let bucket = bucket_width(width_of(&query)?);
    let image: Image =
        sqlx::query_as(ister_db::sql(format!("select {} from image_entity where id = $1", Image::COLUMNS)))
            .bind(id)
            .fetch_optional(images.deps.pool())
            .await?
            .ok_or(FilesError::NotFound)?;
    let if_none_match = headers.get(IF_NONE_MATCH).and_then(|value| value.to_str().ok());
    if ObjectRef::is_s3_uri(&image.path) {
        return images.from_bucket(&image, bucket, if_none_match).await;
    }
    images.from_disk(&image, bucket, if_none_match).await
}

impl Images {
    async fn from_disk(
        &self,
        image: &Image,
        bucket: Option<u32>,
        if_none_match: Option<&str>,
    ) -> FilesResult<Response> {
        let path = PathBuf::from(&image.path);
        let Ok(metadata) = tokio::fs::metadata(&path).await else { return Ok(bare(StatusCode::NOT_FOUND)) };
        // The conditional request is answered before anything is opened or scaled: asking
        // whether a picture changed never costs a decode.
        let modified = metadata.modified().ok().and_then(|at| at.duration_since(UNIX_EPOCH).ok());
        let identity = format!("{:x}-{}", modified.map_or(0, |since| since.as_millis()), metadata.len());
        let etag = etag_of(&identity, bucket);
        if if_none_match == Some(etag.as_str()) {
            return Ok(not_modified(&etag));
        }
        if let (Some(bucket), Some(thumbnails)) = (bucket, &self.thumbnails) {
            let source = || async { Ok(tokio::fs::read(&path).await?) };
            if let Some(thumbnail) = thumbnails.thumbnail(image.id, &identity, bucket, source).await? {
                return file_answer(&thumbnail.path, thumbnail.content_type, &etag).await;
            }
        }
        file_answer(&path, content_type_of(&path), &etag).await
    }

    /// Artwork in an S3 directory: a cover next to the media, or, with a shared S3 cache, a
    /// downloaded poster. The thumbnails are still made in the tmp dir of this node, named
    /// after the ETag of the object.
    async fn from_bucket(
        &self,
        image: &Image,
        bucket: Option<u32>,
        if_none_match: Option<&str>,
    ) -> FilesResult<Response> {
        let directory =
            store::find_directory(self.deps.pool(), image.directory_entity_id).await?.ok_or(FilesError::NotFound)?;
        let objects = self.deps.disk.registry.for_directory(&directory).map_err(storage_error)?;
        let key = ObjectRef::parse(&image.path).map_err(storage_error)?.key;
        let Some(stat) = objects.stat(&key).await.map_err(storage_error)? else {
            return Ok(bare(StatusCode::NOT_FOUND));
        };
        let identity = match &stat.etag {
            Some(etag) => etag.replace('"', ""),
            None => format!("{:x}-{}", stat.last_modified.map_or(0, |at| at.timestamp_millis()), stat.size),
        };
        let etag = etag_of(&identity, bucket);
        if if_none_match == Some(etag.as_str()) {
            return Ok(not_modified(&etag));
        }
        if let (Some(bucket), Some(thumbnails)) = (bucket, &self.thumbnails) {
            let source = || read_object(objects.as_ref(), &key);
            if let Some(thumbnail) = thumbnails.thumbnail(image.id, &identity, bucket, source).await? {
                return file_answer(&thumbnail.path, thumbnail.content_type, &etag).await;
            }
        }
        let content_type = match stat.content_type.as_deref() {
            Some(known) if known != "application/octet-stream" => known,
            _ if key.to_lowercase().ends_with(".png") => scaler::PNG,
            _ => scaler::JPEG,
        };
        let body = range::body_of(objects.open(&key).await.map_err(storage_error)?, stat.size);
        Ok(answer(body, stat.size, content_type, &etag))
    }
}

async fn read_object(objects: &dyn ObjectStore, key: &str) -> FilesResult<Vec<u8>> {
    let mut bytes = Vec::new();
    objects.open(key).await.map_err(storage_error)?.read_to_end(&mut bytes).await?;
    Ok(bytes)
}

fn etag_of(identity: &str, bucket: Option<u32>) -> String {
    match bucket {
        Some(bucket) => format!("\"{identity}-w{bucket}\""),
        None => format!("\"{identity}\""),
    }
}

fn not_modified(etag: &str) -> Response {
    let mut response = bare(StatusCode::NOT_MODIFIED);
    caching(response.headers_mut(), etag);
    response
}

async fn file_answer(path: &FsPath, content_type: &str, etag: &str) -> FilesResult<Response> {
    let file = tokio::fs::File::open(path).await?;
    let size = file.metadata().await?.len();
    Ok(answer(range::body_of(file, size), size, content_type, etag))
}

fn answer(body: Body, size: u64, content_type: &str, etag: &str) -> Response {
    let mut response = body.into_response();
    let headers = response.headers_mut();
    caching(headers, etag);
    headers.insert(CONTENT_LENGTH, HeaderValue::from(size));
    if let Ok(value) = HeaderValue::from_str(content_type) {
        headers.insert(CONTENT_TYPE, value);
    }
    response
}

fn caching(headers: &mut HeaderMap, etag: &str) {
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(CACHE_CONTROL_REVALIDATE));
    if let Ok(value) = HeaderValue::from_str(etag) {
        headers.insert(ETAG, value);
    }
}

/// What a picture file is, by its name; a name that does not say is just bytes.
fn content_type_of(path: &FsPath) -> &'static str {
    let extension = path.extension().and_then(|extension| extension.to_str()).unwrap_or_default().to_lowercase();
    match extension.as_str() {
        "jpg" | "jpeg" | "jpe" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        "tif" | "tiff" => "image/tiff",
        "ico" => "image/vnd.microsoft.icon",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_width_becomes_the_step_that_covers_it() {
        assert_eq!(bucket_width(None), None);
        assert_eq!(bucket_width(Some(0)), None);
        assert_eq!(bucket_width(Some(-5)), None);
        assert_eq!(bucket_width(Some(1)), Some(160));
        assert_eq!(bucket_width(Some(160)), Some(160));
        assert_eq!(bucket_width(Some(161)), Some(240));
        assert_eq!(bucket_width(Some(300)), Some(320));
        assert_eq!(bucket_width(Some(1280)), Some(1280));
        assert_eq!(bucket_width(Some(1281)), None);
    }

    #[test]
    fn the_name_says_what_a_picture_is() {
        assert_eq!(content_type_of(FsPath::new("/a/poster.JPG")), "image/jpeg");
        assert_eq!(content_type_of(FsPath::new("/a/logo.png")), "image/png");
        assert_eq!(content_type_of(FsPath::new("/a/cover.unknownext")), "application/octet-stream");
        assert_eq!(content_type_of(FsPath::new("/a/cover")), "application/octet-stream");
    }
}
