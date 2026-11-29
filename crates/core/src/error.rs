use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("cannot open {path}: {reason}")]
    Open { path: String, reason: String },
    #[error("unsupported format: {0}")]
    UnsupportedFormat(String),
    #[error("no variable named {0}")]
    NoSuchVariable(String),
    #[error("variable {0} is not numeric")]
    NotNumeric(String),
    #[error("invalid selection: {0}")]
    InvalidSelection(String),
    #[error("request too large: {0}")]
    TooLarge(String),
    #[error("cancelled")]
    Cancelled,
    #[error("connection lost: {0}")]
    Disconnected(String),
    #[error("{backend} error: {message}")]
    Backend {
        backend: &'static str,
        message: String,
    },
    #[error("{0}")]
    Other(String),
    /// In the browser: the answer is not here yet; the job that asked is
    /// run again when it arrives (see [`crate::resume`]).
    #[error("waiting for the server")]
    Pending,
}

impl Error {
    pub fn backend(backend: &'static str, message: impl Into<String>) -> Self {
        Error::Backend {
            backend,
            message: message.into(),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, Error::Cancelled)
    }
}

pub type Result<T> = std::result::Result<T, Error>;
