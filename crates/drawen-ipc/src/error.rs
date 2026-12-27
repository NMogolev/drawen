//! Error types for `drawen-ipc`.

use std::{fmt, io};

/// Error returned by IPC endpoint resolution, framing, transport, RPC, and
/// single-instance operations.
#[derive(Debug)]
pub enum IpcError {
    /// Underlying operating-system or stream I/O failure.
    Io(io::Error),
    /// A frame exceeded the configured `max_frame_bytes` limit.
    FrameTooLarge {
        /// Actual or declared frame size in bytes.
        size: usize,
        /// Configured maximum frame size in bytes.
        max: usize,
    },
    /// The remote peer closed the connection cleanly or unexpectedly.
    ConnectionClosed,
    /// The server reached its configured `max_connections` limit.
    ConnectionLimitReached {
        /// Configured connection cap.
        max: usize,
    },
    /// An operation did not complete before its deadline.
    Timeout,
    /// Encoding or decoding a payload failed.
    Codec(String),
    /// Endpoint name or path is empty or contains invalid characters.
    InvalidEndpoint(String),
    /// The server or channel has already been shut down.
    Shutdown,
    /// Another active server is already bound to this endpoint.
    AlreadyBound,
    /// Wire protocol violation (unknown envelope kind, malformed header, or
    /// mismatched correlation identifier).
    Protocol(String),
    /// The local transport feature (`local`) was not enabled for an OS endpoint.
    LocalTransportDisabled,
    /// A remote RPC handler returned an application error.
    Remote(String),
    /// The receiving UI dispatcher or subscriber channel has been dropped.
    ChannelClosed,
}

impl IpcError {
    /// Returns `true` when the error indicates a closed connection or channel.
    #[must_use]
    pub const fn is_closed(&self) -> bool {
        matches!(
            self,
            Self::ConnectionClosed | Self::Shutdown | Self::ChannelClosed
        )
    }

    /// Returns `true` when the error is a timeout.
    #[must_use]
    pub const fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout)
    }
}

impl fmt::Display for IpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "IPC I/O error: {err}"),
            Self::FrameTooLarge { size, max } => {
                write!(f, "IPC frame size {size} exceeds maximum {max} bytes")
            }
            Self::ConnectionClosed => f.write_str("IPC connection closed"),
            Self::ConnectionLimitReached { max } => {
                write!(f, "IPC server connection limit ({max}) reached")
            }
            Self::Timeout => f.write_str("IPC operation timed out"),
            Self::Codec(msg) => write!(f, "IPC codec error: {msg}"),
            Self::InvalidEndpoint(msg) => write!(f, "invalid IPC endpoint: {msg}"),
            Self::Shutdown => f.write_str("IPC server has shut down"),
            Self::AlreadyBound => f.write_str("IPC endpoint is already bound"),
            Self::Protocol(msg) => write!(f, "IPC protocol error: {msg}"),
            Self::LocalTransportDisabled => {
                f.write_str("local OS IPC transport requires the `local` feature")
            }
            Self::Remote(msg) => write!(f, "remote IPC error: {msg}"),
            Self::ChannelClosed => f.write_str("IPC receiver channel closed"),
        }
    }
}

impl std::error::Error for IpcError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for IpcError {
    fn from(err: io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::TimedOut => Self::Timeout,
            io::ErrorKind::UnexpectedEof
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted => Self::ConnectionClosed,
            _ => Self::Io(err),
        }
    }
}
