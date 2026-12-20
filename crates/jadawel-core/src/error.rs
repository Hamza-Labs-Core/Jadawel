use thiserror::Error;

/// Unified error type for all Jadawel core operations.
#[derive(Debug, Error)]
pub enum JadawelError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("unsupported or unrecognized spreadsheet format")]
    UnsupportedFormat,

    #[error("malformed archive: {0}")]
    MalformedArchive(String),

    #[error("malformed XML in {part}: {message}")]
    MalformedXml { part: String, message: String },

    #[error("security limit exceeded: {0}")]
    SecurityLimit(String),

    #[error("malformed spreadsheet content: {0}")]
    MalformedContent(String),

    #[error("formula parse error: {0}")]
    FormulaParse(String),

    #[error("formula evaluation error: {0}")]
    FormulaEval(String),

    #[error("invalid calculation clock: {0}")]
    InvalidClock(#[from] crate::clock::ClockError),
}

pub type Result<T> = std::result::Result<T, JadawelError>;
