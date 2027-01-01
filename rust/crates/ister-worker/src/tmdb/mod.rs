//! The Movie Database: the client, how a scanned title is matched to a TMDB entry, and what
//! is taken from its answers.

pub mod artwork;
pub mod client;
pub mod credits;
pub mod extras;
pub mod fallback;
pub mod metadata;
pub mod model;
pub mod rate_limit;
pub mod search;
pub mod selector;

pub use client::TmdbClient;
pub use metadata::{TmdbMetadata, TmdbResult};
pub use rate_limit::TmdbRateLimiter;
pub use search::TmdbSearch;

/// The base URL of TMDB's image host, at the size the server stores (`…/t/p/original`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmdbImageBase {
    base: String,
}

impl TmdbImageBase {
    pub fn new(base: impl Into<String>) -> Self {
        Self { base: base.into() }
    }

    /// The absolute download URL for a TMDB image path like `/abc.jpg`.
    pub fn url(&self, image_path: &str) -> String {
        format!("{}{}", self.base, image_path)
    }
}
