//! What can go wrong in a request, as the client gets to see it: the problem document the Java
//! server answered with (`RestExceptionHandler`), without Spring's `instance`.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use ister_web::Principal;

pub type FilesResult<T> = Result<T, FilesError>;

#[derive(Debug, thiserror::Error)]
pub enum FilesError {
    /// Not there, or not there for this caller.
    #[error("Not found")]
    NotFound,
    /// The request itself is wrong; the message is for the client.
    #[error("{0}")]
    BadRequest(String),
    #[error("Unauthorized")]
    Unauthorized,
    #[error("Forbidden")]
    Forbidden,
    /// The state of the thing does not allow this.
    #[error("{0}")]
    Conflict(String),
    /// A status of its own with its own words (413, 416, 422, ...).
    #[error("{1}")]
    Status(StatusCode, String),
    /// Media that cannot be had right now: an I/O failure.
    #[error("Media not available, try again")]
    Unavailable,
    /// Anything else. The cause is logged, never shown.
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

impl FilesError {
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::BadRequest(message.into())
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict(message.into())
    }

    pub fn internal(error: impl Into<anyhow::Error>) -> Self {
        Self::Internal(error.into())
    }

    pub fn status(&self) -> StatusCode {
        match self {
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::Status(status, _) => *status,
            Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl From<sqlx::Error> for FilesError {
    fn from(error: sqlx::Error) -> Self {
        match error {
            sqlx::Error::RowNotFound => Self::NotFound,
            other => Self::Internal(other.into()),
        }
    }
}

impl From<std::io::Error> for FilesError {
    fn from(error: std::io::Error) -> Self {
        tracing::warn!("Request failed with I/O error: {error}");
        Self::Unavailable
    }
}

impl IntoResponse for FilesError {
    fn into_response(self) -> Response {
        let detail = match &self {
            Self::Internal(cause) => {
                tracing::error!("Request failed: {cause:#}");
                "INTERNAL_ERROR".to_string()
            }
            other => other.to_string(),
        };
        problem(self.status(), &detail)
    }
}

/// The problem document of a status.
pub fn problem(status: StatusCode, detail: &str) -> Response {
    let body = serde_json::json!({
        "type": "about:blank",
        "title": status.canonical_reason().unwrap_or(""),
        "status": status.as_u16(),
        "detail": detail,
    });
    let mut response = (status, body.to_string()).into_response();
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/problem+json"),
    );
    response
}

/// For a handler that needs a caller (`isAuthenticated()`).
pub fn require_caller(principal: Option<&Principal>) -> FilesResult<&Principal> {
    principal.ok_or(FilesError::Unauthorized)
}

/// For a handler only an admin may reach (`hasRole('admin')`).
pub fn require_admin(principal: Option<&Principal>) -> FilesResult<&Principal> {
    match principal {
        None => Err(FilesError::Unauthorized),
        Some(principal) if principal.is_admin() => Ok(principal),
        Some(_) => Err(FilesError::Forbidden),
    }
}
