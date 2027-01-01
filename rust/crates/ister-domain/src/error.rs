//! What a service of this crate can fail with.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum DomainError {
    /// The database said no. A unique-constraint race is in here too: the second attempt
    /// finds the row the first one lost to.
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    /// The thing asked for does not exist.
    #[error("{0}")]
    NotFound(String),
    /// What the caller gave cannot be used.
    #[error("{0}")]
    Invalid(String),
    /// The data is not in a state the operation can work with.
    #[error("{0}")]
    State(String),
}

impl DomainError {
    pub(crate) fn not_found(kind: &str, id: uuid::Uuid) -> Self {
        Self::NotFound(format!("{kind} not found: {id}"))
    }
}

pub type Result<T> = std::result::Result<T, DomainError>;

impl From<DomainError> for ister_core::HandlerError {
    fn from(error: DomainError) -> Self {
        match error {
            DomainError::Database(error) => Self::from(error),
            // The same input gives the same refusal on the next attempt.
            DomainError::NotFound(_) | DomainError::Invalid(_) => Self::permanent(error),
            DomainError::State(_) => Self::Other(anyhow::Error::new(error)),
        }
    }
}
