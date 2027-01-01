//! The files inside an epub, one at a time: `GET /epub/{mediaFileId}/resource/{entry}`.
//!
//! The reader loads a book as it goes (the container, the package, a chapter, a picture, the
//! audio of a read-aloud book) instead of fetching the whole file. The audio plays through
//! here too, which is why a range can be asked for.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, ETAG, IF_NONE_MATCH, RANGE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::get;

use super::{CACHE_CONTROL_IMMUTABLE, archive, book_file, extension_of, local_file};
use crate::download::{bare, uuid_of};
use crate::range;
use crate::{FilesDeps, FilesError, FilesResult};

pub(super) fn routes(deps: Arc<FilesDeps>) -> Router {
    Router::new()
        .route("/epub/{mediaFileId}/resource/", get(nameless))
        .route("/epub/{mediaFileId}/resource/{*entryPath}", get(resource))
        .with_state(deps)
}

/// A resource without a name is asked for wrongly.
async fn nameless() -> StatusCode {
    StatusCode::BAD_REQUEST
}

async fn resource(
    State(deps): State<Arc<FilesDeps>>,
    Path((media_file_id, entry_path)): Path<(String, String)>,
    headers: HeaderMap,
) -> FilesResult<Response> {
    let media_file_id = uuid_of("mediaFileId", &media_file_id)?;
    let Some(file) = book_file(&deps, media_file_id).await?.filter(|file| file.path.to_lowercase().ends_with(".epub"))
    else {
        return Ok(bare(StatusCode::NOT_FOUND));
    };
    let Some(entry_name) = entry_name(&entry_path) else { return Ok(bare(StatusCode::BAD_REQUEST)) };
    let Some(epub) = local_file(&deps, &file).await? else { return Ok(bare(StatusCode::NOT_FOUND)) };

    let found = {
        let (epub, entry_name) = (epub.clone(), entry_name.to_string());
        tokio::task::spawn_blocking(move || archive::find(&epub, &entry_name)).await.map_err(FilesError::internal)??
    };
    let Some(entry) = found else { return Ok(bare(StatusCode::NOT_FOUND)) };

    let etag = format!("\"{}\"", entry.identity());
    if headers.get(IF_NONE_MATCH).and_then(|value| value.to_str().ok()) == Some(etag.as_str()) {
        let mut response = bare(StatusCode::NOT_MODIFIED);
        set(response.headers_mut(), ETAG, &etag);
        return Ok(response);
    }
    // A range that cannot be served is not an error here: the whole entry is the answer.
    let asked = headers.get(RANGE).and_then(|value| value.to_str().ok());
    let range = asked.and_then(|asked| range::parse_range(asked, entry.size));
    let body = archive::body(&epub, &entry, range).await?;
    let mut response = range::answer(range, entry.size, content_type_of(entry_name), body);
    set(response.headers_mut(), ETAG, &etag);
    set(response.headers_mut(), CACHE_CONTROL, CACHE_CONTROL_IMMUTABLE);
    Ok(response)
}

fn set(headers: &mut HeaderMap, name: axum::http::HeaderName, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.insert(name, value);
    }
}

/// The name of the entry a path asks for; `None` for one that is empty or tries to leave the
/// archive.
fn entry_name(entry_path: &str) -> Option<&str> {
    let name = entry_path.strip_prefix('/').unwrap_or(entry_path);
    (!name.trim().is_empty() && !name.contains("..") && !name.contains('\\')).then_some(name)
}

fn content_type_of(entry_name: &str) -> &'static str {
    if entry_name == "mimetype" {
        return "text/plain";
    }
    match extension_of(entry_name).as_str() {
        "xhtml" => "application/xhtml+xml",
        "html" => "text/html",
        "xml" => "application/xml",
        "opf" => "application/oebps-package+xml",
        "ncx" => "application/x-dtbncx+xml",
        "smil" => "application/smil+xml",
        "css" => "text/css",
        "js" => "application/javascript",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "mp3" => "audio/mpeg",
        "m4a" | "m4b" => "audio/mp4",
        "ogg" | "opus" => "audio/ogg",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_stays_inside_the_archive() {
        assert_eq!(entry_name("OEBPS/ch1.xhtml"), Some("OEBPS/ch1.xhtml"));
        assert_eq!(entry_name("/OEBPS/ch1.xhtml"), Some("OEBPS/ch1.xhtml"));
        for wrong in ["", "/", "  ", "../../etc/passwd", "OEBPS/../../x", "a\\b"] {
            assert_eq!(entry_name(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_name_says_what_an_entry_is() {
        assert_eq!(content_type_of("mimetype"), "text/plain");
        assert_eq!(content_type_of("OEBPS/ch1.XHTML"), "application/xhtml+xml");
        assert_eq!(content_type_of("audio/ch1.mp3"), "audio/mpeg");
        assert_eq!(content_type_of("META-INF/thing.bin"), "application/octet-stream");
        assert_eq!(content_type_of("noextension"), "application/octet-stream");
    }
}
