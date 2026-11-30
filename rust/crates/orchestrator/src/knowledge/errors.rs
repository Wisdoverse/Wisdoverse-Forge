use thiserror::Error;

pub type Result<T> = std::result::Result<T, KnowledgeError>;

#[derive(Debug, Error)]
pub enum KnowledgeError {
    #[error("knowledge entry not found")]
    NotFound,

    #[error("invalid knowledge request: {0}")]
    InvalidInput(String),

    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),

    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),

    /// The embedding provider answered with a non-success HTTP status. Only the
    /// status and a delta-seconds `Retry-After` are kept, never the response body.
    #[error("embedding provider returned HTTP {status}")]
    EmbeddingProviderStatus { status: u16, retry_after_secs: Option<u64> },

    /// The embedding provider could not be reached (connect, TLS, timeout). The
    /// error is stored without its URL, which may carry credentials.
    #[error("embedding provider unreachable: {0}")]
    EmbeddingProviderUnreachable(reqwest::Error),

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("{0}")]
    Other(String),
}

impl KnowledgeError {
    pub fn not_found() -> Self {
        Self::NotFound
    }
}
