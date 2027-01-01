//! What the nodes hand each other: a media file or an external subtitle to read from, and what
//! a node made for a file of this one (an extracted subtitle for the cache, a transcoded
//! segment for the working directory of the file).
//!
//! Who may call is decided before a handler runs: these paths take a node token (a `HEAD` on a
//! media file also a person, whose access to the file the media-access check has settled).

use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::StreamExt;
use ister_db::rows::MediaFileStream;
use ister_disk::store;
use ister_storage::{ObjectRef, safe_filename};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::range::{self, storage_error};
use crate::{FilesDeps, FilesError, FilesResult};

const OCTET_STREAM: &str = "application/octet-stream";
const EXTERNAL_SUBTITLE: &str = "EXTERNAL_SUBTITLE";

pub fn routes(deps: Arc<FilesDeps>) -> Router {
    Router::new()
        .route("/mediaFile/{id}/download", get(media_file))
        .route("/mediaFileStream/{id}/download", get(media_file_stream))
        .route("/cache/upload/{fileName}", post(cache_upload))
        .route("/transcode/upload/{id}/{fileName}", post(transcode_upload))
        .with_state(deps)
}

/// The raw media file, whole or a range of it: ffmpeg on a helper seeks in it, and would
/// otherwise pull the whole file over the network for every seek. An S3 file is passed on from
/// its bucket with the same answers, so ffmpeg can seek in it without reaching S3 itself.
async fn media_file(
    State(deps): State<Arc<FilesDeps>>,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> FilesResult<Response> {
    let id = uuid_of("id", &id)?;
    let file = {
        let mut conn = deps.pool().acquire().await?;
        store::find_media_file_by_id(&mut conn, id).await?.ok_or(FilesError::NotFound)?
    };
    if !ObjectRef::is_s3_uri(&file.path) {
        return gone_is_bare(range::file(FsPath::new(&file.path), OCTET_STREAM, &headers).await);
    }
    let directory = store::find_directory(deps.pool(), file.directory_entity_id).await?.ok_or(FilesError::NotFound)?;
    let bucket = deps.disk.registry.for_directory(&directory).map_err(storage_error)?;
    let key = ObjectRef::parse(&file.path).map_err(storage_error)?.key;
    gone_is_bare(range::object(bucket.as_ref(), &key, OCTET_STREAM, &headers, method == Method::HEAD).await)
}

/// An external subtitle file (extracted, or an `.srt` next to the media). Its path is local to
/// this node, or in a bucket the asking node may not reach: a helper that transcodes the file
/// gets it here.
async fn media_file_stream(
    State(deps): State<Arc<FilesDeps>>,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> FilesResult<Response> {
    let id = uuid_of("id", &id)?;
    let stream: Option<MediaFileStream> = sqlx::query_as(ister_db::sql(format!(
        "select {} from media_file_stream_entity where id = $1 and codec_type = $2",
        MediaFileStream::COLUMNS
    )))
    .bind(id)
    .bind(EXTERNAL_SUBTITLE)
    .fetch_optional(deps.pool())
    .await?;
    let Some(stream) = stream else { return Ok(bare(StatusCode::NOT_FOUND)) };
    if !ObjectRef::is_s3_uri(&stream.path) {
        return gone_is_bare(range::file(FsPath::new(&stream.path), OCTET_STREAM, &headers).await);
    }
    // A stream row has no directory of its own: the bucket of the uri says which store.
    let Some(bucket) = deps.disk.registry.for_uri(&stream.path) else { return Ok(bare(StatusCode::NOT_FOUND)) };
    let key = ObjectRef::parse(&stream.path).map_err(storage_error)?.key;
    gone_is_bare(range::object(bucket.as_ref(), &key, OCTET_STREAM, &headers, method == Method::HEAD).await)
}

/// A helper hands over what it made for a file of this node (an extracted subtitle): it goes
/// into the cache under the name given, where the row of it already points.
async fn cache_upload(
    State(deps): State<Arc<FilesDeps>>,
    Path(file_name): Path<String>,
    body: Body,
) -> FilesResult<StatusCode> {
    let name = safe_filename::require(&file_name).map_err(storage_error)?;
    // To a file of our own first: the body has no known length, and the store wants a file it
    // can move into place (local) or send with its length (S3).
    let tmp_dir = tmp_dir(&deps)?;
    tokio::fs::create_dir_all(&tmp_dir).await?;
    let spooled = tmp_dir.join(format!("upload-{}-{name}", Uuid::new_v4()));
    let written = async {
        spool(body, &spooled).await?;
        let cache = deps.disk.cache.store().await.map_err(storage_error)?;
        cache.write_file(name, &spooled, None).await.map_err(storage_error)
    }
    .await;
    // The store takes the file; it is still there only when something failed.
    let _ = tokio::fs::remove_file(&spooled).await;
    written.map(|_| StatusCode::OK)
}

/// A segment (or playlist) another node made for a media file that is played here. A file in
/// the working directory of a media file counts as whole the moment it is there — a segment is
/// served without waiting for it to stop growing — so it appears in one step.
async fn transcode_upload(
    State(deps): State<Arc<FilesDeps>>,
    Path((id, file_name)): Path<(String, String)>,
    body: Body,
) -> FilesResult<StatusCode> {
    let id = uuid_of("id", &id)?;
    let name = safe_filename::require(&file_name).map_err(storage_error)?;
    let dir = tmp_dir(&deps)?.join(id.to_string());
    tokio::fs::create_dir_all(&dir).await?;
    let incoming = dir.join(format!(".upload-{}", Uuid::new_v4()));
    let moved = async {
        spool(body, &incoming).await?;
        tokio::fs::rename(&incoming, dir.join(name)).await
    }
    .await;
    if moved.is_err() {
        let _ = tokio::fs::remove_file(&incoming).await;
    }
    moved?;
    Ok(StatusCode::OK)
}

/// The body of a request, to a new file.
async fn spool(body: Body, target: &FsPath) -> std::io::Result<()> {
    let mut file = tokio::fs::File::create(target).await?;
    let mut chunks = body.into_data_stream();
    while let Some(chunk) = chunks.next().await {
        file.write_all(&chunk.map_err(std::io::Error::other)?).await?;
    }
    file.flush().await
}

fn tmp_dir(deps: &FilesDeps) -> FilesResult<PathBuf> {
    Ok(PathBuf::from(deps.config().string("app.ister.server.tmp-dir").map_err(FilesError::internal)?))
}

/// The id in a path; anything else is the client's mistake.
pub(crate) fn uuid_of(name: &str, value: &str) -> FilesResult<Uuid> {
    Uuid::parse_str(value)
        .map_err(|_| FilesError::BadRequest(format!("Failed to convert '{name}' with value: '{value}'")))
}

/// An answer of a status alone, for what the routes here answer without a problem document.
pub(crate) fn bare(status: StatusCode) -> Response {
    status.into_response()
}

/// A row whose file is gone is a `404` without a body; a row that is not there at all is the
/// problem document.
fn gone_is_bare(answer: FilesResult<Response>) -> FilesResult<Response> {
    match answer {
        Err(FilesError::NotFound) => Ok(bare(StatusCode::NOT_FOUND)),
        other => other,
    }
}
