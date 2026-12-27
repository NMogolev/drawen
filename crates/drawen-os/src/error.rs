//! Error types for `drawen-os`.

use std::{fmt, io};

/// Error returned by desktop OS service operations.
#[derive(Debug)]
pub enum OsError {
    /// Underlying operating-system I/O failure.
    Io(io::Error),
    /// Caller supplied an invalid path, identifier, URL, or parameter.
    InvalidInput(String),
    /// Requested service or action is not supported on the current platform.
    Unsupported(String),
    /// Requested file, entry, or secret was not found.
    NotFound(String),
    /// Operation was denied by the operating system or credential store.
    PermissionDenied(String),
    /// A platform backend crate returned an error.
    Backend(String),
    /// The operation or process was cancelled.
    Cancelled,
}

impl fmt::Display for OsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "OS I/O error: {err}"),
            Self::InvalidInput(msg) => write!(f, "invalid OS service input: {msg}"),
            Self::Unsupported(msg) => write!(f, "unsupported OS operation: {msg}"),
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
            Self::PermissionDenied(msg) => write!(f, "permission denied: {msg}"),
            Self::Backend(msg) => write!(f, "OS backend error: {msg}"),
            Self::Cancelled => f.write_str("operation cancelled"),
        }
    }
}

impl std::error::Error for OsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for OsError {
    fn from(err: io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::NotFound => Self::NotFound(err.to_string()),
            io::ErrorKind::PermissionDenied => Self::PermissionDenied(err.to_string()),
            _ => Self::Io(err),
        }
    }
}
