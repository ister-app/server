//! A volume of a comic for the reader, in three shapes:
//!
//! - `GET /comic/{mediaFileId}/manifest`: what the volume is (its format, how many pages) and,
//!   for a cbz, its pages in reading order. The client picks its reader by it.
//! - `GET /comic/{mediaFileId}/page/{index}`: one page as a picture — an entry of a cbz, or a
//!   page of a PDF drawn here.
//! - `GET /comic/{mediaFileId}/file`: the whole file, or a range of it.

use std::collections::HashMap;
use std::io::SeekFrom;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use axum::extract::{Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, ETAG, IF_NONE_MATCH, RANGE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use ister_db::rows::MediaFile;
use serde::Serialize;
use tokio::io::AsyncSeekExt;
use uuid::Uuid;

use super::pdf_pages::PdfPageCache;
use super::{CACHE_CONTROL_IMMUTABLE, archive, book_file, extension_of, local_file};
use crate::download::{bare, uuid_of};
use crate::images::scaler::{self, Alpha};
use crate::images::width_of;
use crate::range;
use crate::{FilesDeps, FilesError, FilesResult};

/// The width a page of a PDF is drawn at when none is asked for: the size to read at.
const DEFAULT_PDF_WIDTH: u32 = 1600;

/// The widths a page is scaled to, for the strip of small pages in a reader. Two of them, and
/// a wider one asked for is the widest: the answers are kept for good, so there must not be
/// many.
const WIDTH_BUCKETS: [u32; 2] = [240, 480];

struct Comics {
    deps: Arc<FilesDeps>,
    /// `None` when the tmp dir is not configured: a page of a PDF can then not be drawn.
    pdf_pages: Option<PdfPageCache>,
}

pub(super) fn routes(deps: Arc<FilesDeps>) -> Router {
    let pdf_pages = deps.config().string("app.ister.server.tmp-dir").ok().map(PdfPageCache::new);
    Router::new()
        .route("/comic/{mediaFileId}/manifest", get(manifest))
        .route("/comic/{mediaFileId}/page/{index}", get(page))
        .route("/comic/{mediaFileId}/file", get(file))
        .with_state(Arc::new(Comics { deps, pdf_pages }))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ComicManifest {
    media_file_id: Uuid,
    book_id: Option<Uuid>,
    format: String,
    page_count: Option<i32>,
    pages: Vec<PageInfo>,
}

/// A page of a cbz: its place in the reading order (from zero), the name of its entry and the
/// size of the picture.
#[derive(Debug, Serialize)]
struct PageInfo {
    index: usize,
    name: String,
    size: u64,
}

/// The media file of an id when it is a volume: attached to a book, and a cbz, a PDF or an epub.
async fn volume(deps: &FilesDeps, media_file_id: &str) -> FilesResult<Option<MediaFile>> {
    let id = uuid_of("mediaFileId", media_file_id)?;
    Ok(book_file(deps, id).await?.filter(|file| file_content_type(&extension_of(&file.path)).is_some()))
}

fn file_content_type(extension: &str) -> Option<&'static str> {
    match extension {
        "pdf" => Some("application/pdf"),
        "cbz" => Some("application/vnd.comicbook+zip"),
        "epub" => Some("application/epub+zip"),
        _ => None,
    }
}

fn page_content_type(extension: &str) -> &'static str {
    match extension {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

fn bucket_width(width: Option<i32>) -> Option<u32> {
    let width = u32::try_from(width?).ok().filter(|width| *width > 0)?;
    Some(WIDTH_BUCKETS.into_iter().find(|bucket| width <= *bucket).unwrap_or(WIDTH_BUCKETS[WIDTH_BUCKETS.len() - 1]))
}

async fn manifest(State(comics): State<Arc<Comics>>, Path(media_file_id): Path<String>) -> FilesResult<Response> {
    let Some(file) = volume(&comics.deps, &media_file_id).await? else { return Ok(bare(StatusCode::NOT_FOUND)) };
    let format = extension_of(&file.path).to_uppercase();
    let mut pages = Vec::new();
    if format == "CBZ"
        && let Some(path) = local_file(&comics.deps, &file).await?
    {
        pages = tokio::task::spawn_blocking(move || cbz_pages(&path)).await.map_err(FilesError::internal)??;
    }
    let counted = (!pages.is_empty()).then(|| i32::try_from(pages.len()).unwrap_or(i32::MAX));
    Ok(Json(ComicManifest {
        media_file_id: file.id,
        book_id: file.book_entity_id,
        format,
        page_count: file.page_count.or(counted),
        pages,
    })
    .into_response())
}

/// The pages of a cbz in reading order. Blocking.
fn cbz_pages(path: &FsPath) -> std::io::Result<Vec<PageInfo>> {
    let names = ister_disk::comic::pages(path);
    let mut pages = Vec::with_capacity(names.len());
    for (index, name) in names.into_iter().enumerate() {
        let size = archive::find(path, &name)?.map_or(0, |entry| entry.size);
        pages.push(PageInfo { index, name, size });
    }
    Ok(pages)
}

/// One page by its place in the reading order. With `?width=` it is scaled down here, for a
/// cbz as far as that goes: a page that cannot be read as a picture is served as it is. A page
/// of a PDF has no bytes of its own to fall back on, so one that cannot be drawn is a `500` —
/// a `404` would have a client remember that the page does not exist.
async fn page(
    State(comics): State<Arc<Comics>>,
    Path((media_file_id, index)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> FilesResult<Response> {
    let index: i32 = index
        .parse()
        .map_err(|_| FilesError::BadRequest(format!("Failed to convert 'index' with value: '{index}'")))?;
    let width = bucket_width(width_of(&query)?);
    let Some(file) = volume(&comics.deps, &media_file_id).await? else { return Ok(bare(StatusCode::NOT_FOUND)) };
    let Some(path) = local_file(&comics.deps, &file).await? else { return Ok(bare(StatusCode::NOT_FOUND)) };
    let if_none_match = headers.get(IF_NONE_MATCH).and_then(|value| value.to_str().ok()).map(str::to_string);
    match extension_of(&file.path).as_str() {
        "pdf" => comics.pdf_page(&file, &path, index, width, if_none_match.as_deref()).await,
        "cbz" => {
            // A page is a few megabytes at most: it is read whole, on a thread that may block.
            let answer = tokio::task::spawn_blocking(move || cbz_page(&path, index, width, if_none_match.as_deref()));
            Ok(answer.await.map_err(FilesError::internal)??)
        }
        _ => Ok(bare(StatusCode::NOT_FOUND)),
    }
}

/// A page of a cbz. Blocking.
fn cbz_page(path: &FsPath, index: i32, width: Option<u32>, if_none_match: Option<&str>) -> std::io::Result<Response> {
    let pages = ister_disk::comic::pages(path);
    let Some(entry_name) = usize::try_from(index).ok().and_then(|index| pages.get(index)) else {
        return Ok(bare(StatusCode::NOT_FOUND));
    };
    let Some(entry) = archive::find(path, entry_name)? else { return Ok(bare(StatusCode::NOT_FOUND)) };
    let etag = match width {
        Some(width) => format!("\"{}-w{width}\"", entry.identity()),
        None => format!("\"{}\"", entry.identity()),
    };
    if if_none_match == Some(etag.as_str()) {
        return Ok(not_modified(&etag));
    }
    let bytes = archive::read(path, &entry)?;
    if let Some(width) = width
        && let Some(scaled) = scaler::scale(&bytes, width, Alpha::Flatten, &format!("comic page {entry_name}"))
    {
        return Ok(picture(scaled.bytes, scaled.content_type, &etag));
    }
    Ok(picture(bytes, page_content_type(&extension_of(entry_name)), &etag))
}

impl Comics {
    /// A page of a PDF, drawn. How many pages there are is known from the scan, so a request
    /// does not open the document to find out; the `ETag` is made of what the file is known by
    /// (its size and when it was changed), there being no checksum of a page to go by.
    async fn pdf_page(
        &self,
        file: &MediaFile,
        path: &FsPath,
        index: i32,
        width: Option<u32>,
        if_none_match: Option<&str>,
    ) -> FilesResult<Response> {
        if !file.page_count.is_some_and(|count| index >= 0 && index < count) {
            return Ok(bare(StatusCode::NOT_FOUND));
        }
        let width = width.unwrap_or(DEFAULT_PDF_WIDTH);
        let metadata = tokio::fs::metadata(path).await?;
        let modified = metadata.modified().ok().and_then(|at| at.duration_since(UNIX_EPOCH).ok());
        let modified = modified.map_or(0, |since| since.as_millis());
        let etag = format!("\"pdf-{}-{modified}-p{index}-w{width}\"", metadata.len());
        if if_none_match == Some(etag.as_str()) {
            return Ok(not_modified(&etag));
        }
        let drawn = match &self.pdf_pages {
            Some(pages) => pages.page_jpeg(file.id, path, index, width).await?,
            None => None,
        };
        let Some(drawn) = drawn else { return Ok(bare(StatusCode::INTERNAL_SERVER_ERROR)) };
        Ok(picture(tokio::fs::read(&drawn).await?, scaler::JPEG, &etag))
    }
}

fn not_modified(etag: &str) -> Response {
    let mut response = bare(StatusCode::NOT_MODIFIED);
    set(response.headers_mut(), ETAG, etag);
    response
}

fn picture(bytes: Vec<u8>, content_type: &str, etag: &str) -> Response {
    let size = bytes.len();
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    set(headers, ETAG, etag);
    set(headers, CACHE_CONTROL, CACHE_CONTROL_IMMUTABLE);
    set(headers, CONTENT_TYPE, content_type);
    headers.insert(CONTENT_LENGTH, HeaderValue::from(size));
    response
}

/// The whole file of a volume, or the one range asked for: a reader that draws a PDF itself
/// reads it in pieces. A range that cannot be served is answered with the whole file.
async fn file(
    State(comics): State<Arc<Comics>>,
    Path(media_file_id): Path<String>,
    headers: HeaderMap,
) -> FilesResult<Response> {
    let Some(file) = volume(&comics.deps, &media_file_id).await? else { return Ok(bare(StatusCode::NOT_FOUND)) };
    let Some(path): Option<PathBuf> = local_file(&comics.deps, &file).await? else {
        return Ok(bare(StatusCode::NOT_FOUND));
    };
    let mut opened = tokio::fs::File::open(&path).await?;
    let size = opened.metadata().await?.len();
    let asked = headers.get(RANGE).and_then(|value| value.to_str().ok());
    let range = asked.and_then(|asked| range::parse_range(asked, size));
    if let Some(range) = range {
        opened.seek(SeekFrom::Start(range.start)).await?;
    }
    let content_type = file_content_type(&extension_of(&file.path)).unwrap_or("application/octet-stream");
    let body = range::body_of(opened, range.map_or(size, |range| range.length()));
    let mut response = range::answer(range, size, content_type, body);
    set(response.headers_mut(), CACHE_CONTROL, CACHE_CONTROL_IMMUTABLE);
    Ok(response)
}

fn set(headers: &mut HeaderMap, name: axum::http::HeaderName, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.insert(name, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_width_is_one_of_two() {
        assert_eq!(bucket_width(None), None);
        assert_eq!(bucket_width(Some(0)), None);
        assert_eq!(bucket_width(Some(-1)), None);
        assert_eq!(bucket_width(Some(100)), Some(240));
        assert_eq!(bucket_width(Some(240)), Some(240));
        assert_eq!(bucket_width(Some(241)), Some(480));
        assert_eq!(bucket_width(Some(4000)), Some(480));
    }
}
