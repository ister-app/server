//! What can go wrong when a provider is asked something.

use ister_core::HandlerError;

/// The failure of one request to a metadata provider.
#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    /// The provider said it is too busy (HTTP 503 or 429), also after a few quick attempts.
    /// Must never pass for "nothing found": the event is tried again later.
    #[error("{0}")]
    Busy(String),
    /// Any other answer that is not a success.
    #[error("{url} answered HTTP {status}")]
    Status { status: u16, url: String },
    /// No answer at all: refused, reset, timed out.
    #[error("{url}: {source}")]
    Transport {
        url: String,
        #[source]
        source: reqwest::Error,
    },
    /// An answer that is not what the provider documents; it reads the same on a next attempt.
    #[error("{url}: unreadable answer: {message}")]
    Parse { url: String, message: String },
    /// A language tag no three-letter code exists for.
    #[error("language tag {0:?} has no ISO 639-3 code")]
    Language(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl ProviderError {
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Status { status, .. } => Some(*status),
            _ => None,
        }
    }

    pub fn is_not_found(&self) -> bool {
        self.status() == Some(404)
    }

    /// HTTP 503 and 429: how a provider sheds load.
    pub fn is_too_busy(&self) -> bool {
        matches!(self, Self::Busy(_)) || matches!(self.status(), Some(503 | 429))
    }
}

impl From<ProviderError> for HandlerError {
    fn from(error: ProviderError) -> Self {
        match error {
            ProviderError::Busy(_) => HandlerError::ProviderBusy(error.into()),
            ProviderError::Parse { .. } | ProviderError::Language(_) => HandlerError::Permanent(error.into()),
            _ => HandlerError::Other(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_provider_is_waited_for_and_an_unreadable_answer_is_not_tried_again() {
        let busy = HandlerError::from(ProviderError::Busy("MusicBrainz is too busy".into()));
        assert!(matches!(busy, HandlerError::ProviderBusy(_)));
        assert!(busy.is_worth_waiting_for());

        let parse = HandlerError::from(ProviderError::Parse { url: "http://x".into(), message: "eof".into() });
        assert!(matches!(parse, HandlerError::Permanent(_)));

        let status = HandlerError::from(ProviderError::Status { status: 500, url: "http://x".into() });
        assert!(status.is_retryable());
    }

    #[test]
    fn tells_not_found_and_too_busy_apart() {
        let not_found = ProviderError::Status { status: 404, url: "u".into() };
        assert!(not_found.is_not_found() && !not_found.is_too_busy());
        assert!(ProviderError::Status { status: 503, url: "u".into() }.is_too_busy());
        assert!(ProviderError::Status { status: 429, url: "u".into() }.is_too_busy());
    }
}
