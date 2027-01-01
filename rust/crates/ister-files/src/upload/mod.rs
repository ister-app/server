//! Admin upload of media into a library directory: pick a directory, preview how the scanner
//! will see the files, then send them in resumable chunks.
//!
//! Everything but the first two calls must go to the node that can write the directory
//! ([`DirectoryOption::node_url`]): a chunk is written where it arrives, never forwarded. Only
//! GET and POST, and no custom headers: the web player calls this cross-origin.
//!
//! The login only. A stream token is not accepted here on purpose: a token in a URL that can
//! write into the libraries is a worse thing to leak than one that can read a segment.

pub mod dto;
pub mod error;
pub mod preview;
pub mod properties;
pub mod publisher;
pub mod session;

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use futures_util::TryStreamExt;
use ister_db::rows::{Directory, Library};
use ister_disk::ScanDirectory;
use ister_disk::store::{self, DirectoryContext};
use ister_disk::upload::{PlanRequest, PreviewResponse};
use ister_domain::users::{self, Caller, JwtClaims};
use ister_storage::directories::TYPE_LIBRARY;
use ister_web::Principal;
use sqlx::PgPool;
use uuid::Uuid;

pub use dto::{ChunkResponse, DirectoryOption, FileState, SessionResponse};
pub use error::{UploadError, UploadResult};
pub use properties::UploadProperties;
pub use session::UploadSessions;

use crate::error::require_admin;
use crate::{FilesDeps, FilesError, FilesResult};

/// A plan of 100k files is some tens of megabytes of JSON.
const MAX_PLAN_BYTES: usize = 256 * 1024 * 1024;

pub fn routes(deps: Arc<FilesDeps>) -> Router {
    let properties = UploadProperties::from_config(deps.config()).unwrap_or_else(|error| {
        tracing::error!("The upload settings cannot be read ({error}); the defaults apply");
        UploadProperties::default()
    });
    routes_of(Arc::new(UploadSessions::new(deps, properties)))
}

/// The routes over a service that already exists.
pub fn routes_of(sessions: Arc<UploadSessions>) -> Router {
    Router::new()
        .route("/library-upload/directories", get(directories))
        .route("/library-upload/preview", post(preview_plan))
        .route("/library-upload/sessions", post(create))
        .route("/library-upload/sessions/{session_id}", get(state))
        .route("/library-upload/sessions/{session_id}/files/{file_id}/chunk", post(chunk))
        .route("/library-upload/sessions/{session_id}/files/{file_id}/complete", post(complete))
        .route("/library-upload/sessions/{session_id}/abort", post(abort))
        .with_state(sessions)
}

type Caller_ = Option<Extension<Principal>>;

/// An admin who presented the login itself.
fn admin(principal: &Caller_) -> FilesResult<&Principal> {
    admin_login(principal.as_ref().map(|Extension(principal)| principal))
}

/// For every route of this crate that writes into a library or the cache on an admin's say:
/// the admin role, and the login rather than a stream token.
pub(crate) fn admin_login(principal: Option<&Principal>) -> FilesResult<&Principal> {
    match principal {
        Some(principal) if !principal.bearer => Err(FilesError::Unauthorized),
        other => require_admin(other),
    }
}

/// The row that stands for the caller, made if this is their first request.
pub(crate) async fn user_id(pool: &PgPool, principal: &Principal) -> FilesResult<Uuid> {
    let claims = JwtClaims { name: principal.name.clone(), email: principal.email.clone() };
    let caller = Caller::jwt(principal.subject.clone(), claims, principal.is_admin());
    let mut conn = pool.acquire().await?;
    Ok(users::get_or_create(&mut conn, &caller).await.map_err(FilesError::internal)?.id)
}

/// A directory with its library and what the path grammar needs of both.
pub(crate) async fn directory_context(pool: &PgPool, directory: Directory) -> FilesResult<DirectoryContext> {
    let library = match directory.library_entity_id {
        Some(library_id) => store::find_library(pool, library_id).await?,
        None => None,
    };
    let scan = ScanDirectory::from_rows(&directory, library.as_ref()).map_err(FilesError::internal)?;
    Ok(DirectoryContext { directory, library, scan })
}

/// The parameters of a query string, the last of a name winning.
pub(crate) fn query_parameters(query: Option<&str>) -> HashMap<String, String> {
    let Some(query) = query else { return HashMap::new() };
    let decode = |text: &str| {
        let text = text.replace('+', " ");
        percent_decode(&text)
    };
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (decode(name), decode(value))
        })
        .collect()
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = (bytes[at] == b'%').then(|| text.get(at + 1..at + 3)).flatten();
        match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
            Some(byte) => {
                decoded.push(byte);
                at += 3;
            }
            None => {
                decoded.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// An id in a path or a parameter; anything else is a bad request.
pub(crate) fn parse_id(name: &str, value: &str) -> FilesResult<Uuid> {
    Uuid::parse_str(value.trim()).map_err(|_| FilesError::bad_request(format!("{name} is not an id: {value}")))
}

async fn plan_of(body: Body) -> FilesResult<PlanRequest> {
    let bytes = axum::body::to_bytes(body, MAX_PLAN_BYTES)
        .await
        .map_err(|_| FilesError::bad_request("Failed to read request"))?;
    serde_json::from_slice(&bytes).map_err(|_| FilesError::bad_request("Failed to read request"))
}

/// The directories an upload can go to, optionally of one library.
async fn directories(
    State(sessions): State<Arc<UploadSessions>>,
    principal: Caller_,
    RawQuery(query): RawQuery,
) -> FilesResult<Json<Vec<DirectoryOption>>> {
    admin(&principal)?;
    let deps = sessions.deps();
    let library_id = match query_parameters(query.as_deref()).get("libraryId").filter(|id| !id.is_empty()) {
        Some(id) => Some(parse_id("libraryId", id)?),
        None => None,
    };
    let rows: Vec<Directory> = sqlx::query_as(ister_db::sql(format!(
        "select {} from directory_entity
         where directory_type = $1 and ($2::uuid is null or library_entity_id = $2) order by name",
        Directory::COLUMNS
    )))
    .bind(TYPE_LIBRARY)
    .bind(library_id)
    .fetch_all(deps.pool())
    .await?;
    let mut options = Vec::with_capacity(rows.len());
    for directory in rows {
        let Some(library_id) = directory.library_entity_id else { continue };
        let Some(library) = store::find_library(deps.pool(), library_id).await? else { continue };
        if library.library_type == "PODCAST" {
            continue;
        }
        options.push(option(deps, directory, library).await?);
    }
    Ok(Json(options))
}

async fn option(deps: &FilesDeps, directory: Directory, library: Library) -> FilesResult<DirectoryOption> {
    let write_stores = &deps.disk.write_stores;
    // Unknown counts as writable: the session creation on the serving node has the last word.
    let (mut free_bytes, mut writable) = (None, true);
    if write_stores.can_write(&directory).await.map_err(FilesError::internal)? {
        let store = write_stores.store_for(&directory).await.map_err(FilesError::internal)?;
        writable = store.writable().await;
        free_bytes = store.usable_space().await.map(|bytes| i64::try_from(bytes).unwrap_or(i64::MAX));
    }
    let serving = write_stores.serving_node(&directory).await.ok();
    Ok(DirectoryOption {
        id: directory.id,
        name: directory.name,
        library_id: library.id,
        library_name: library.name,
        library_type: library.library_type,
        storage_kind: directory.storage_kind,
        path: directory.path,
        node_name: serving.as_ref().map(|node| node.name.clone()),
        node_url: serving.map(|node| node.url),
        free_bytes,
        writable,
    })
}

async fn preview_plan(
    State(sessions): State<Arc<UploadSessions>>,
    principal: Caller_,
    body: Body,
) -> UploadResult<Json<PreviewResponse>> {
    admin(&principal)?;
    let request = plan_of(body).await?;
    Ok(Json(sessions.preview(&request).await?))
}

async fn create(
    State(sessions): State<Arc<UploadSessions>>,
    principal: Caller_,
    body: Body,
) -> UploadResult<Json<SessionResponse>> {
    let principal = admin(&principal)?;
    let request = plan_of(body).await?;
    let user = user_id(sessions.deps().pool(), principal).await?;
    Ok(Json(sessions.create(&request, Some(user)).await?))
}

/// The state a client resumes from.
async fn state(
    State(sessions): State<Arc<UploadSessions>>,
    principal: Caller_,
    Path(session_id): Path<String>,
) -> UploadResult<Json<SessionResponse>> {
    admin(&principal)?;
    Ok(Json(sessions.get(parse_id("sessionId", &session_id)?).await?))
}

/// One chunk, as the raw request body. `Content-Length` is required: the bytes are streamed
/// straight to where they are stored, and the writer must know how many to expect to tell a
/// complete chunk from a connection that broke off.
async fn chunk(
    State(sessions): State<Arc<UploadSessions>>,
    principal: Caller_,
    Path((session_id, file_id)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> UploadResult<Json<ChunkResponse>> {
    admin(&principal)?;
    let (session_id, file_id) = (parse_id("sessionId", &session_id)?, parse_id("fileId", &file_id)?);
    let parameters = query_parameters(query.as_deref());
    let offset: i64 = parameters
        .get("offset")
        .ok_or_else(|| FilesError::bad_request("Required parameter 'offset' is not present."))?
        .trim()
        .parse()
        .map_err(|_| FilesError::bad_request("offset is not a number"))?;
    let length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|length| *length >= 0)
        .ok_or_else(|| UploadError::refused(StatusCode::LENGTH_REQUIRED, "Content-Length is required"))?;
    let bytes = body.into_data_stream().map_err(std::io::Error::other);
    let reader: ister_storage::Body = Box::pin(tokio_util::io::StreamReader::new(bytes));
    Ok(Json(sessions.chunk(session_id, file_id, offset, length, reader).await?))
}

async fn complete(
    State(sessions): State<Arc<UploadSessions>>,
    principal: Caller_,
    Path((session_id, file_id)): Path<(String, String)>,
) -> UploadResult<Json<ChunkResponse>> {
    admin(&principal)?;
    let (session_id, file_id) = (parse_id("sessionId", &session_id)?, parse_id("fileId", &file_id)?);
    Ok(Json(sessions.complete(session_id, file_id).await?))
}

async fn abort(
    State(sessions): State<Arc<UploadSessions>>,
    principal: Caller_,
    Path(session_id): Path<String>,
) -> UploadResult<Json<SessionResponse>> {
    admin(&principal)?;
    Ok(Json(sessions.abort(parse_id("sessionId", &session_id)?).await?))
}
