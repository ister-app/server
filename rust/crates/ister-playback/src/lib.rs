//! Play queues, playlists, playback history and who may see or steer whose playback.
//!
//! Each module holds its own SQL. What belongs to another part of the server (library access,
//! the filter engine, watch statuses, the continue-watching list) is asked for through the
//! traits in [`seams`], inside the transaction the work runs in.

pub mod enums;
pub mod filter;
pub mod gap;
pub mod history;
mod media;
pub mod play_queue;
pub mod playlist;
pub mod seams;
pub mod sharing;
pub mod watch_status;

use chrono::{DateTime, Utc};
use uuid::Uuid;

pub use media::{FileRef, playing_file};

/// Who is asking: the user row the login resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub user_id: Uuid,
    /// The subject of the login, `user_entity.external_id`.
    pub external_id: String,
    /// Holds the admin role: the token's authority, or the snapshot on the user row for a
    /// request that carries no such token.
    pub admin: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The request cannot be carried out as asked; the text is meant for the client. Also what
    /// a caller gets for something it may not know exists.
    #[error("{0}")]
    InvalidArgument(String),
    /// The caller is known not to be allowed.
    #[error("{0}")]
    AccessDenied(String),
    /// The thing asked about does not exist.
    #[error("{0}")]
    NotFound(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    /// A failure of one of the [`seams`].
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error::InvalidArgument(message.into())
}

/// The moment a row is stamped with. To the microsecond, which is what the database keeps: a
/// value compared against a stored one later must not be a fraction ahead of it.
pub(crate) fn now() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::from_timestamp_micros(now.timestamp_micros()).unwrap_or(now)
}

/// `columns` of a table that is known as `alias` in the query.
pub(crate) fn prefixed(columns: &str, alias: &str) -> String {
    columns.split(", ").map(|column| format!("{alias}.{column}")).collect::<Vec<_>>().join(", ")
}
