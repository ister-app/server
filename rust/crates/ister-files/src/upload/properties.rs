//! Limits of the admin media upload (`app.ister.upload.*`).

use ister_config::{Config, ConfigError};

/// S3 refuses multipart parts (but the last) under 5 MiB, and a chunk is a part.
pub const MIN_CHUNK_BYTES: i64 = 5 * 1024 * 1024;
/// S3 allows 10,000 parts per upload; staying under it leaves room for a rounding chunk.
const MAX_CHUNKS_PER_FILE: i64 = 9_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadProperties {
    /// A switch read at run time.
    pub enabled: bool,
    /// Size of one chunk request. Keep it under what the reverse proxy accepts as a request body.
    pub chunk_size: i64,
    /// Sessions that may be active at once, cluster-wide.
    pub max_active_sessions: i64,
    /// A Steam or PS3 game is one session of up to ~100k small files.
    pub max_files_per_session: usize,
    /// Chunk requests this node handles at once; more get 429.
    pub max_concurrent_chunks: usize,
    /// Space a LOCAL directory must keep free after the upload.
    pub min_free_space: i64,
}

impl Default for UploadProperties {
    fn default() -> Self {
        Self {
            enabled: true,
            chunk_size: 16 * 1024 * 1024,
            max_active_sessions: 2,
            max_files_per_session: 100_000,
            max_concurrent_chunks: 4,
            min_free_space: 5 * 1024 * 1024 * 1024,
        }
    }
}

impl UploadProperties {
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let defaults = Self::default();
        let bytes = |key: &str, default: i64| -> Result<i64, ConfigError> {
            match config.non_empty(key)? {
                Some(_) => Ok(i64::try_from(config.bytes(key)?).unwrap_or(i64::MAX)),
                None => Ok(default),
            }
        };
        Ok(Self {
            enabled: config.bool_or("app.ister.upload.enabled", defaults.enabled)?,
            chunk_size: bytes("app.ister.upload.chunk-size", defaults.chunk_size)?,
            max_active_sessions: config.parse_or(
                "app.ister.upload.max-active-sessions",
                "number",
                defaults.max_active_sessions,
            )?,
            max_files_per_session: config.parse_or(
                "app.ister.upload.max-files-per-session",
                "number",
                defaults.max_files_per_session,
            )?,
            max_concurrent_chunks: config.parse_or(
                "app.ister.upload.max-concurrent-chunks",
                "number",
                defaults.max_concurrent_chunks,
            )?,
            min_free_space: bytes("app.ister.upload.min-free-space", defaults.min_free_space)?,
        })
    }

    /// The chunk size for a file: the configured one, raised for files that would otherwise
    /// need too many parts.
    pub fn chunk_size_for(&self, file_size: i64) -> i64 {
        let configured = self.chunk_size.max(MIN_CHUNK_BYTES);
        let needed = (file_size + MAX_CHUNKS_PER_FILE - 1) / MAX_CHUNKS_PER_FILE;
        configured.max(needed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_what_the_shipped_configuration_says() {
        let config = Config::with_defaults([]).unwrap();
        assert_eq!(UploadProperties::from_config(&config).unwrap(), UploadProperties::default());
    }

    #[test]
    fn a_chunk_is_never_smaller_than_a_bucket_takes_and_a_huge_file_gets_larger_ones() {
        let mut properties = UploadProperties { chunk_size: 1024, ..UploadProperties::default() };
        assert_eq!(properties.chunk_size_for(10), MIN_CHUNK_BYTES);
        properties.chunk_size = 16 * 1024 * 1024;
        assert_eq!(properties.chunk_size_for(40_000_000_000), 16 * 1024 * 1024);
        let huge = 9_000 * 16 * 1024 * 1024 + 1;
        assert_eq!(properties.chunk_size_for(huge), 16 * 1024 * 1024 + 1);
    }
}
