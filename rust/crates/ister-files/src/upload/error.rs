//! What an upload is refused with. The status is what the client acts on: 409 resync or give
//! up, 429 back off, 507 free up space, 421 go to the serving node.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use ister_storage::StorageError;

use super::dto::ChunkResponse;
use crate::FilesError;
use crate::error::problem;

pub type UploadResult<T> = Result<T, UploadError>;

#[derive(Debug)]
pub enum UploadError {
    /// A request the server understood and refuses.
    Refused(StatusCode, String),
    /// As `Refused`, with where the file continues in place of the problem document: the client
    /// needs the offset to recover.
    Resync(StatusCode, ChunkResponse),
    Files(FilesError),
}

impl UploadError {
    pub fn refused(status: StatusCode, message: impl Into<String>) -> Self {
        Self::Refused(status, message.into())
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::Files(FilesError::BadRequest(message.into()))
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Refused(StatusCode::CONFLICT, message.into())
    }

    pub fn too_many(message: impl Into<String>) -> Self {
        Self::Refused(StatusCode::TOO_MANY_REQUESTS, message.into())
    }

    /// A storage that cannot be reached for something the upload needs first.
    pub fn unavailable(what: &str, error: &StorageError) -> Self {
        Self::Refused(StatusCode::SERVICE_UNAVAILABLE, format!("{what}: {error}"))
    }

    /// The server process may not write a file or folder it needs. Not transient (retrying does
    /// not change who owns a file), so a 409 the client gives up on at once, with a message an
    /// admin can act on.
    pub fn not_writable(path: &str) -> Self {
        Self::conflict(format!(
            "The server has no permission to write {path}{}. Fix the ownership or permissions of that folder on \
             the server.",
            owner_of(path)
        ))
    }

    /// A failure of the storage while a file was being written to `target_path`.
    pub fn storage(error: StorageError, target_path: &str) -> Self {
        match error {
            StorageError::AccessDenied { path, .. } => Self::not_writable(&path),
            StorageError::Io(io) if io.kind() == std::io::ErrorKind::PermissionDenied => {
                Self::not_writable(target_path)
            }
            // A request that reached a node that cannot write the directory: the client has to
            // go to its serving node.
            StorageError::State(message) => Self::Refused(StatusCode::MISDIRECTED_REQUEST, message),
            StorageError::InvalidArgument(message) => Self::bad_request(message),
            StorageError::Database(error) => Self::Files(error.into()),
            StorageError::Config(error) => Self::Files(FilesError::internal(error)),
            other => {
                tracing::warn!("Upload of {target_path} failed on the storage: {other}");
                Self::Files(FilesError::Unavailable)
            }
        }
    }

    pub fn status(&self) -> StatusCode {
        match self {
            Self::Refused(status, _) | Self::Resync(status, _) => *status,
            Self::Files(error) => error.status(),
        }
    }
}

/// ` (owned by <user>)`, or nothing when that cannot be told.
#[cfg(unix)]
fn owner_of(path: &str) -> String {
    use std::os::unix::fs::MetadataExt;

    let Ok(metadata) = std::fs::metadata(path) else { return String::new() };
    let uid = metadata.uid();
    let name = std::fs::read_to_string("/etc/passwd").ok().and_then(|passwd| {
        passwd.lines().find_map(|line| {
            let mut fields = line.split(':');
            let name = fields.next()?;
            (fields.nth(1)?.parse::<u32>().ok()? == uid).then(|| name.to_string())
        })
    });
    format!(" (owned by {})", name.unwrap_or_else(|| uid.to_string()))
}

/// Who owns a folder is not a number and a name here, and the message does without it.
#[cfg(not(unix))]
fn owner_of(_path: &str) -> String {
    String::new()
}

impl From<FilesError> for UploadError {
    fn from(error: FilesError) -> Self {
        Self::Files(error)
    }
}

impl From<sqlx::Error> for UploadError {
    fn from(error: sqlx::Error) -> Self {
        Self::Files(error.into())
    }
}

impl IntoResponse for UploadError {
    fn into_response(self) -> Response {
        match self {
            Self::Files(error) => error.into_response(),
            Self::Resync(status, body) => (status, axum::Json(body)).into_response(),
            Self::Refused(status, message) => {
                let mut response = problem(status, &message);
                if status == StatusCode::TOO_MANY_REQUESTS {
                    response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
                }
                response
            }
        }
    }
}
