use ister_config::ConfigError;

pub type Result<T> = std::result::Result<T, StorageError>;

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    /// The object does not exist; the message is its `s3://` uri. A missing local file is an
    /// [`StorageError::Io`] of kind `NotFound`: ask [`StorageError::is_not_found`] for either.
    #[error("{0}")]
    NotFound(String),
    /// The target of a write exists and may not be replaced; the message is its path.
    #[error("{0}")]
    AlreadyExists(String),
    #[error("{path}: {reason}")]
    AccessDenied { path: String, reason: String },
    /// The requested byte range starts past the end of the object.
    #[error("Range {range} not satisfiable for {uri}")]
    RangeNotSatisfiable { uri: String, range: String },
    /// What the caller handed in cannot be right: not an `s3://` uri, an unsafe path, a
    /// directory of the wrong kind.
    #[error("{0}")]
    InvalidArgument(String),
    /// This node is not set up for what was asked: a connection it does not configure, a
    /// directory another node has to write.
    #[error("{0}")]
    State(String),
    /// The bytes are not what they should be: a chunk that broke off, a size that does not add up.
    #[error("{0}")]
    Failed(String),
    #[error("{message}")]
    S3 {
        message: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

impl StorageError {
    pub fn is_not_found(&self) -> bool {
        match self {
            StorageError::NotFound(_) => true,
            StorageError::Io(error) => error.kind() == std::io::ErrorKind::NotFound,
            _ => false,
        }
    }

    pub(crate) fn s3(message: String, source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        StorageError::S3 { message, source: source.into() }
    }
}
