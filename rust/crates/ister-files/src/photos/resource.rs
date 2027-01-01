//! The bytes of a photo, on a node that can read its directory:
//!
//! - `/photo/{id}/thumb?width=` — a JPEG cut from the stored preview, snapped to a width
//!   bucket; what grids and the first paint of the viewer use.
//! - `/photo/{id}/full` — the picture at full resolution in a format every client decodes: the
//!   file itself for JPEG/PNG/WebP/GIF, a rendered JPEG for HEIC, RAW and TIFF.
//! - `/photo/{id}/original` — the untouched file, as a download, with `Range`.
//! - `/photo/{id}/motion` — the clip of a live photo (the second file next to the still, or
//!   the clip embedded in a motion photo), with `Range`.
//!
//! A video itself streams through `/hls/{mediaFileId}`.
//!
//! A photo somebody may not see does not exist for them: 404. Everything is immutable by id —
//! a photo's bytes never change — so answers may be kept for a year.
//!
//! A `Range` that cannot be served is answered with the whole, not with a 416.

use std::io::SeekFrom;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, RawQuery, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_TYPE, ETAG, IF_NONE_MATCH, RANGE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Router};
use ister_db::rows::{Directory, PhotoAsset};
use ister_disk::photos::paths;
use ister_disk::store;
use ister_query::photos::access::{self, Viewer};
use ister_query::photos::store as photo_store;
use ister_storage::object_store::{Body as Stored, ObjectStat};
use ister_storage::{ObjectRef, StorageError};
use ister_web::Principal;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use uuid::Uuid;

use super::{Photos, caller_of};
use crate::error::require_caller;
use crate::images::thumbnails::touch;
use crate::{FilesError, FilesResult, range};

/// The artwork buckets plus two for full-screen viewing; the players size their requests by them.
const WIDTH_BUCKETS: [u32; 8] = [160, 240, 320, 480, 640, 960, 1280, 1920];
const CACHE_IMMUTABLE: &str = "private, max-age=31536000, immutable";
const JPEG: &str = "image/jpeg";
const KIND_VIDEO: &str = "VIDEO";

pub(super) fn routes() -> Router<Arc<Photos>> {
    Router::new()
        .route("/photo/{id}/thumb", get(thumb))
        .route("/photo/{id}/full", get(full))
        .route("/photo/{id}/original", get(original))
        .route("/photo/{id}/motion", get(motion))
}

type Caller = Option<Extension<Principal>>;

/// A photo with the directory it is in and what the storage says of its file.
struct Located {
    asset: PhotoAsset,
    directory: Directory,
    stat: ObjectStat,
}

fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

/// The photo with this id when the caller may see it. Another node is not judged.
async fn visible(photos: &Photos, caller: &Caller, id: Uuid) -> FilesResult<Option<PhotoAsset>> {
    let principal = require_caller(caller.as_ref().map(|Extension(principal)| principal))?;
    let mut conn = photos.deps.pool().acquire().await?;
    let Some(asset) = photo_store::asset(&mut conn, id).await? else { return Ok(None) };
    if principal.is_node() {
        return Ok(Some(asset));
    }
    let caller = caller_of(principal);
    let viewer = Viewer { access: &photos.deps.library_access, caller: &caller };
    let seen = access::can_view_asset(&mut conn, viewer, &asset).await.map_err(FilesError::internal)?;
    Ok(seen.then_some(asset))
}

async fn locate(photos: &Photos, asset: PhotoAsset) -> FilesResult<Option<Located>> {
    let Some(directory) = store::find_directory(photos.deps.pool(), asset.directory_entity_id).await? else {
        return Ok(None);
    };
    let stat = photos.deps.disk.files.stat(&directory, &asset.path).await.map_err(storage)?;
    Ok(stat.map(|stat| Located { asset, directory, stat }))
}

async fn located(photos: &Photos, caller: &Caller, id: Uuid) -> FilesResult<Option<Located>> {
    match visible(photos, caller, id).await? {
        Some(asset) => locate(photos, asset).await,
        None => Ok(None),
    }
}

/// A storage failure while answering: what is gone is a 404 further up, the rest is "not now".
fn storage(error: StorageError) -> FilesError {
    match error {
        StorageError::Io(error) => FilesError::from(error),
        StorageError::Database(error) => FilesError::from(error),
        other => {
            tracing::warn!("Request failed on the storage: {other}");
            FilesError::Unavailable
        }
    }
}

/// Changes whenever the bytes do; part of every ETag and derived file name.
fn signature(asset: &PhotoAsset) -> String {
    match &asset.sha256 {
        Some(sha256) => sha256.chars().take(16).collect(),
        None => format!("{:x}", asset.size),
    }
}

/// The bucket a width asked for is served from; `None` for no width and for one beyond the largest.
fn bucket_for(width: Option<i32>) -> Option<u32> {
    let width = u32::try_from(width?).ok().filter(|width| *width > 0)?;
    WIDTH_BUCKETS.into_iter().find(|bucket| width <= *bucket)
}

/// `?width=`; a value that is no number is a bad request.
fn width_of(query: Option<&str>) -> FilesResult<Option<i32>> {
    let value = query.and_then(|query| {
        query.split('&').find_map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (name == "width").then_some(value)
        })
    });
    match value {
        None | Some("") => Ok(None),
        Some(value) => value.parse().map(Some).map_err(|_| FilesError::bad_request("width must be a number")),
    }
}

fn set(headers: &mut HeaderMap, name: HeaderName, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.insert(name, value);
    }
}

fn not_modified(etag: &str) -> Response {
    let mut response = StatusCode::NOT_MODIFIED.into_response();
    set(response.headers_mut(), ETAG, etag);
    response.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static(CACHE_IMMUTABLE));
    response
}

fn matches(request: &HeaderMap, etag: &str) -> bool {
    request.get(IF_NONE_MATCH).and_then(|value| value.to_str().ok()) == Some(etag)
}

/// A picture of `size` bytes that may be kept for good.
fn image(etag: &str, content_type: &str, size: u64, body: Body) -> Response {
    let mut response = body.into_response();
    let headers = response.headers_mut();
    set(headers, ETAG, etag);
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(CACHE_IMMUTABLE));
    set(headers, CONTENT_TYPE, content_type);
    headers.insert(CONTENT_LENGTH, HeaderValue::from(size));
    response
}

async fn image_file(etag: &str, content_type: &str, file: &std::path::Path) -> FilesResult<Response> {
    let opened = tokio::fs::File::open(file).await?;
    let size = opened.metadata().await?.len();
    Ok(image(etag, content_type, size, range::body_of(opened, size)))
}

async fn thumb(
    State(photos): State<Arc<Photos>>,
    caller: Caller,
    Path(id): Path<Uuid>,
    RawQuery(query): RawQuery,
    request: HeaderMap,
) -> FilesResult<Response> {
    let width = width_of(query.as_deref())?;
    let Some(asset) = visible(&photos, &caller, id).await? else { return Ok(not_found()) };
    let (Some(preview_path), Some(preview_directory)) = (&asset.preview_path, asset.preview_directory_entity_id) else {
        return Ok(not_found());
    };
    let bucket = bucket_for(width);
    let signature = signature(&asset);
    let etag = format!("\"{signature}-w{}\"", bucket.map_or("p".to_string(), |bucket| bucket.to_string()));
    if matches(&request, &etag) {
        return Ok(not_modified(&etag));
    }
    let Some(directory) = store::find_directory(photos.deps.pool(), preview_directory).await? else {
        return Ok(not_found());
    };
    let files = &photos.deps.disk.files;
    if let Some(bucket) = bucket {
        let source = || async {
            let mut bytes = Vec::new();
            files.open(&directory, preview_path).await.map_err(storage)?.read_to_end(&mut bytes).await?;
            Ok(bytes)
        };
        if let Some(thumbnail) = photos.thumbnails.thumbnail(asset.id, &signature, bucket, source).await? {
            return image_file(&etag, thumbnail.content_type, &thumbnail.path).await;
        }
    }
    // No bucket asked for, or the preview is already that narrow: the preview itself.
    let Some(stat) = files.stat(&directory, preview_path).await.map_err(storage)? else { return Ok(not_found()) };
    let body = files.open(&directory, preview_path).await.map_err(storage)?;
    Ok(image(&etag, JPEG, stat.size, range::body_of(body, stat.size)))
}

async fn full(
    State(photos): State<Arc<Photos>>,
    caller: Caller,
    Path(id): Path<Uuid>,
    request: HeaderMap,
) -> FilesResult<Response> {
    let Some(located) = located(&photos, &caller, id).await? else { return Ok(not_found()) };
    let asset = &located.asset;
    if asset.kind == KIND_VIDEO {
        return Ok(not_found());
    }
    let etag = format!("\"{}-full\"", signature(asset));
    if matches(&request, &etag) {
        return Ok(not_modified(&etag));
    }
    if paths::browser_decodable(&asset.path) {
        // The still of a motion photo ends where its embedded clip begins.
        let size = asset.motion_offset.map_or(located.stat.size, i64::unsigned_abs);
        let body = photos.deps.disk.files.open(&located.directory, &asset.path).await.map_err(storage)?;
        return Ok(image(&etag, paths::mime_type_of(&asset.path), size, range::body_of(body, size)));
    }
    match rendered_full(&photos, &located).await {
        Some(file) => image_file(&etag, JPEG, &file).await,
        None => Ok(not_found()),
    }
}

/// The rendered full-size JPEG of a format clients cannot decode, made once and kept while it
/// is used: it lies with the thumbnails, so their idle sweep takes it as well.
async fn rendered_full(photos: &Photos, located: &Located) -> Option<PathBuf> {
    let asset = &located.asset;
    let id = asset.id.to_string();
    let target = photos.full_dir.join(&id[..2]).join(format!("{id}-{}-full.jpg", signature(asset)));
    if exists_touched(&target).await {
        return Some(target);
    }
    let _rendering = photos.rendering.hold(&target).await;
    if exists_touched(&target).await {
        return Some(target);
    }
    let rendered = async {
        let local = photos.deps.disk.local_copy.of(&located.directory, &asset.path).await?;
        let rendered = photos.previews.full_size_jpeg(local.path()).await?;
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        if tokio::fs::rename(&rendered, &target).await.is_err() {
            // The tmp dir of the renderer and the thumbnails need not be one filesystem.
            tokio::fs::copy(&rendered, &target).await?;
            ister_disk::photo_library::delete_quietly(&rendered).await;
        }
        anyhow::Ok(())
    }
    .await;
    match rendered {
        Ok(()) => Some(target),
        Err(error) => {
            tracing::warn!("Cannot render {} at full size: {error}", asset.path);
            None
        }
    }
}

/// Whether the file is there; one that is was asked for just now, which the idle sweep goes by.
async fn exists_touched(file: &std::path::Path) -> bool {
    if !tokio::fs::try_exists(file).await.unwrap_or(false) {
        return false;
    }
    touch(file).await;
    true
}

async fn original(
    State(photos): State<Arc<Photos>>,
    caller: Caller,
    Path(id): Path<Uuid>,
    request: HeaderMap,
) -> FilesResult<Response> {
    let Some(located) = located(&photos, &caller, id).await? else { return Ok(not_found()) };
    let asset = &located.asset;
    let window = Window { base: 0, length: located.stat.size, content_type: paths::mime_type_of(&asset.path) };
    ranged(&photos, &located.directory, &asset.path, window, &request, Some(&asset.file_name)).await
}

async fn motion(
    State(photos): State<Arc<Photos>>,
    caller: Caller,
    Path(id): Path<Uuid>,
    request: HeaderMap,
) -> FilesResult<Response> {
    let Some(located) = located(&photos, &caller, id).await? else { return Ok(not_found()) };
    let asset = &located.asset;
    if let (Some(offset), Some(length)) = (asset.motion_offset, asset.motion_length) {
        let window = Window { base: offset.unsigned_abs(), length: length.unsigned_abs(), content_type: "video/mp4" };
        return ranged(&photos, &located.directory, &asset.path, window, &request, None).await;
    }
    let clip: Option<PhotoAsset> = sqlx::query_as(ister_db::sql(format!(
        "select {} from photo_asset_entity where live_parent_id = $1 order by date_created, id limit 1",
        PhotoAsset::COLUMNS
    )))
    .bind(asset.id)
    .fetch_optional(photos.deps.pool())
    .await?;
    let Some(clip) = clip else { return Ok(not_found()) };
    // Whoever sees the still sees its clip.
    let Some(clip) = locate(&photos, clip).await? else { return Ok(not_found()) };
    let window = Window { base: 0, length: clip.stat.size, content_type: paths::mime_type_of(&clip.asset.path) };
    ranged(&photos, &clip.directory, &clip.asset.path, window, &request, None).await
}

/// `length` bytes of a file from `base` on: the whole file, or the clip inside a motion photo.
struct Window {
    base: u64,
    length: u64,
    content_type: &'static str,
}

/// The window of a file, or the one range of it that is asked for.
async fn ranged(
    photos: &Photos,
    directory: &Directory,
    path: &str,
    window: Window,
    request: &HeaderMap,
    download_name: Option<&str>,
) -> FilesResult<Response> {
    let asked = request.get(RANGE).and_then(|value| value.to_str().ok());
    let part = asked.and_then(|header| range::parse_range(header, window.length));
    let start = window.base + part.map_or(0, |part| part.start);
    let count = part.map_or(window.length, |part| part.length());
    let body = match count {
        0 => Body::empty(),
        _ => range::body_of(open_at(photos, directory, path, start, count).await?, count),
    };
    let mut response = range::answer(part, window.length, window.content_type, body);
    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(CACHE_IMMUTABLE));
    if let Some(name) = download_name {
        set(headers, CONTENT_DISPOSITION, &attachment(name));
    }
    Ok(response)
}

/// The file, standing at `start`. An object is asked for from there on, never read through.
async fn open_at(photos: &Photos, directory: &Directory, path: &str, start: u64, count: u64) -> FilesResult<Stored> {
    if ObjectRef::is_s3_uri(path) {
        let store = photos.deps.disk.registry.for_directory(directory).map_err(storage)?;
        let key = ObjectRef::parse(path).map_err(storage)?.key;
        return Ok(store.open_range(&key, start, Some(start + count - 1)).await.map_err(storage)?.body);
    }
    let mut file = tokio::fs::File::open(path).await?;
    if start > 0 {
        file.seek(SeekFrom::Start(start)).await?;
    }
    Ok(Box::pin(file))
}

/// `Content-Disposition` of a download under this name: once in the form every client reads
/// (RFC 2047) and once in the one that carries any name exactly (RFC 5987).
fn attachment(file_name: &str) -> String {
    let mut quoted = String::new();
    let mut extended = String::new();
    for byte in file_name.bytes() {
        match byte {
            b' ' => quoted.push('_'),
            33..=126 if !matches!(byte, b'"' | b'=' | b'?' | b'_') => quoted.push(char::from(byte)),
            _ => quoted.push_str(&format!("={byte:02X}")),
        }
        let plain = byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte);
        if plain {
            extended.push(char::from(byte));
        } else {
            extended.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename=\"=?UTF-8?Q?{quoted}?=\"; filename*=UTF-8''{extended}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_width_snaps_to_the_next_bucket() {
        assert_eq!(bucket_for(None), None);
        assert_eq!(bucket_for(Some(0)), None);
        assert_eq!(bucket_for(Some(-5)), None);
        assert_eq!(bucket_for(Some(1)), Some(160));
        assert_eq!(bucket_for(Some(160)), Some(160));
        assert_eq!(bucket_for(Some(161)), Some(240));
        assert_eq!(bucket_for(Some(1000)), Some(1280));
        assert_eq!(bucket_for(Some(1920)), Some(1920));
        assert_eq!(bucket_for(Some(1921)), None);
    }

    #[test]
    fn the_width_is_a_number_or_absent() {
        assert_eq!(width_of(None).unwrap(), None);
        assert_eq!(width_of(Some("token=abc")).unwrap(), None);
        assert_eq!(width_of(Some("token=abc&width=320")).unwrap(), Some(320));
        assert!(matches!(width_of(Some("width=wide")), Err(FilesError::BadRequest(_))));
    }

    #[test]
    fn a_download_carries_its_name_in_both_forms() {
        assert_eq!(
            attachment("IMG_1 (2).jpg"),
            "attachment; filename=\"=?UTF-8?Q?IMG=5F1_(2).jpg?=\"; filename*=UTF-8''IMG_1%20%282%29.jpg"
        );
        assert_eq!(
            attachment("é.jpg"),
            "attachment; filename=\"=?UTF-8?Q?=C3=A9.jpg?=\"; filename*=UTF-8''%C3%A9.jpg"
        );
    }
}
