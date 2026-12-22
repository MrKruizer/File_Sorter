use std::path::PathBuf;

/// Errors returned by the Sorter core.
///
/// UI code maps these variants (or stable codes) to localized messages.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("configuration error: {0}")]
    Config(String),

    #[error("path is blocked: {path} ({reason})")]
    BlockedPath { path: PathBuf, reason: String },

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("journal error: {0}")]
    Journal(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("integrity check failed: {0}")]
    Integrity(String),

    #[error("operation cancelled")]
    Cancelled,

    #[error("unsupported operation: {0}")]
    Unsupported(String),

    #[error("search index error: {0}")]
    Search(String),
}
