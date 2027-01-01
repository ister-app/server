//! How a handler says what went wrong, which decides what happens to its message.

use std::fmt;

/// The failure of a handler. Returning one drives retry and dead-lettering; see
/// [`crate::messaging::RetryPolicy`].
#[derive(Debug)]
pub enum HandlerError {
    /// Looks exactly the same on the next attempt (a message that cannot be read, a required
    /// value that is missing): dead-lettered at once, without the backoff.
    Permanent(anyhow::Error),
    /// A metadata provider answered that it is too busy. Waited for in place, then dead-lettered,
    /// never treated as "nothing found".
    ProviderBusy(anyhow::Error),
    /// Anything else: retried, then dead-lettered. A database that cannot be reached is
    /// recognised in here and waited for in place.
    Other(anyhow::Error),
}

impl HandlerError {
    pub fn permanent(message: impl fmt::Display) -> Self {
        Self::Permanent(anyhow::anyhow!("{message}"))
    }

    pub fn provider_busy(message: impl fmt::Display) -> Self {
        Self::ProviderBusy(anyhow::anyhow!("{message}"))
    }

    pub fn cause(&self) -> &anyhow::Error {
        match self {
            Self::Permanent(e) | Self::ProviderBusy(e) | Self::Other(e) => e,
        }
    }

    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Other(_))
    }

    /// Whether waiting in place may cure it: a busy provider, or no usable database connection.
    pub fn is_worth_waiting_for(&self) -> bool {
        match self {
            Self::ProviderBusy(_) => true,
            Self::Other(e) => is_database_unavailable(e),
            Self::Permanent(_) => false,
        }
    }
}

impl fmt::Display for HandlerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#}", self.cause())
    }
}

impl std::error::Error for HandlerError {}

impl From<anyhow::Error> for HandlerError {
    fn from(error: anyhow::Error) -> Self {
        Self::Other(error)
    }
}

impl From<sqlx::Error> for HandlerError {
    fn from(error: sqlx::Error) -> Self {
        Self::Other(error.into())
    }
}

impl From<std::io::Error> for HandlerError {
    fn from(error: std::io::Error) -> Self {
        Self::Other(error.into())
    }
}

impl From<serde_json::Error> for HandlerError {
    fn from(error: serde_json::Error) -> Self {
        // A response or message that cannot be parsed is parsed the same way next time.
        Self::Permanent(error.into())
    }
}

/// Whether the failure, anywhere in its chain, says that there was no usable database
/// connection: none could be opened, or the one in use went away (SQLSTATE class 08, and 57P
/// for a server that is shutting down).
pub fn is_database_unavailable(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| match cause.downcast_ref::<sqlx::Error>() {
        Some(sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed | sqlx::Error::Tls(_)) => true,
        Some(sqlx::Error::Database(db)) => {
            db.code().is_some_and(|code| code.starts_with("08") || code.starts_with("57P"))
        }
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pool_that_gives_no_connection_is_waited_for() {
        let error = HandlerError::from(sqlx::Error::PoolTimedOut);
        assert!(error.is_worth_waiting_for());
        assert!(error.is_retryable());
    }

    #[test]
    fn a_wrapped_database_failure_is_still_recognised() {
        let error = anyhow::Error::from(sqlx::Error::PoolClosed).context("saving the episode");
        assert!(is_database_unavailable(&error));
        assert!(!is_database_unavailable(&anyhow::anyhow!("no such movie")));
    }

    #[test]
    fn a_parse_failure_is_not_retried_and_a_busy_provider_is_waited_for() {
        let parse = serde_json::from_str::<u32>("x").unwrap_err();
        assert!(!HandlerError::from(parse).is_retryable());
        let busy = HandlerError::provider_busy("503");
        assert!(busy.is_worth_waiting_for());
        assert!(!busy.is_retryable());
        assert!(!HandlerError::from(sqlx::Error::RowNotFound).is_worth_waiting_for());
    }
}
