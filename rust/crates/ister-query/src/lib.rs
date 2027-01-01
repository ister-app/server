//! Lists that are put together at run time: the filter engine behind saved views, filtered
//! library grids and filter play queues ([`filter`]), and the photo listings with the access
//! rules that are part of their SQL ([`photos`]).
//!
//! Every statement here is assembled from constant fragments; whatever a caller supplies is a
//! bound parameter.

pub mod filter;
pub mod photos;
mod sql;
mod text;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The request cannot be carried out as asked; the text is meant for the client.
    #[error("{0}")]
    InvalidArgument(String),
    /// The thing asked about does not exist.
    #[error("{0}")]
    NotFound(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error::InvalidArgument(message.into())
}

impl From<Error> for ister_playback::Error {
    fn from(error: Error) -> Self {
        match error {
            Error::InvalidArgument(message) => Self::InvalidArgument(message),
            Error::NotFound(message) => Self::NotFound(message),
            Error::Database(error) => Self::Database(error),
        }
    }
}
