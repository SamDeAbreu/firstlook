//! Shared by the native and browser sessions.

use firstlook_core::Error;
use firstlook_protocol::ErrorKind;

/// What the agent told us about itself.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentInfo {
    pub version: String,
    pub hostname: String,
    pub cpus: usize,
    pub home: String,
    pub cache_bytes: u64,
    pub slurm_job: Option<String>,
}

pub(crate) fn remote_error(kind: ErrorKind, message: String) -> Error {
    match kind {
        ErrorKind::Cancelled => Error::Cancelled,
        ErrorKind::NotFound => Error::Open {
            path: String::new(),
            reason: message,
        },
        ErrorKind::BadRequest => Error::InvalidSelection(message),
        ErrorKind::Version | ErrorKind::Other => Error::Other(message),
    }
}
