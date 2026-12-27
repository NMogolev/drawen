//! Single-instance application guard and argument handoff over local IPC.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

use crate::{
    address::IpcEndpoint,
    error::IpcError,
    transport::{IpcClient, IpcConnection, IpcServer, IpcServerHandle, ServerConfig},
};

/// Default maximum number of buffered handoff messages in [`PrimaryInstance`].
pub const DEFAULT_MAX_PENDING_HANDOFFS: usize = 64;

/// Payload forwarded from a secondary launch to the primary running instance.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "json", derive(serde::Serialize, serde::Deserialize))]
pub struct HandoffMessage {
    /// Command-line arguments (typically file paths or URLs) from the secondary
    /// launch.
    pub args: Vec<String>,
    /// Working directory of the secondary process, if available.
    pub cwd: Option<PathBuf>,
}

impl HandoffMessage {
    /// Builds a handoff message with the given arguments and no working
    /// directory.
    #[must_use]
    pub fn new(args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            args: args.into_iter().map(Into::into).collect(),
            cwd: None,
        }
    }

    /// Captures the current process's arguments (skipping argv\[0\]) and
    /// current working directory.
    #[must_use]
    pub fn from_current_env() -> Self {
        Self {
            args: std::env::args().skip(1).collect(),
            cwd: std::env::current_dir().ok(),
        }
    }

    /// Attaches a working directory to this handoff message.
    #[must_use]
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    /// Serializes this handoff message into a self-contained binary payload.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Protocol`] if counts or lengths exceed `u32::MAX`.
    pub fn encode(&self) -> Result<Vec<u8>, IpcError> {
        let mut out = Vec::new();
        let cwd_str = self.cwd.as_ref().map(|p| p.to_string_lossy().into_owned());
        match cwd_str {
            Some(cwd) => {
                out.push(1u8);
                let len = u32::try_from(cwd.len())
                    .map_err(|_| IpcError::Protocol("cwd too long".into()))?;
                out.extend_from_slice(&len.to_be_bytes());
                out.extend_from_slice(cwd.as_bytes());
            }
            None => out.push(0u8),
        }
        let arg_count = u32::try_from(self.args.len())
            .map_err(|_| IpcError::Protocol("too many handoff arguments".into()))?;
        out.extend_from_slice(&arg_count.to_be_bytes());
        for arg in &self.args {
            let len = u32::try_from(arg.len())
                .map_err(|_| IpcError::Protocol("handoff argument too long".into()))?;
            out.extend_from_slice(&len.to_be_bytes());
            out.extend_from_slice(arg.as_bytes());
        }
        Ok(out)
    }

    /// Deserializes a binary handoff payload produced by [`Self::encode`].
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Protocol`] if the payload is truncated or invalid
    /// UTF-8.
    pub fn decode(mut bytes: &[u8]) -> Result<Self, IpcError> {
        let has_cwd = read_u8(&mut bytes)?;
        let cwd = match has_cwd {
            0 => None,
            1 => {
                let len = read_u32(&mut bytes)? as usize;
                let text = read_utf8(&mut bytes, len)?;
                Some(PathBuf::from(text))
            }
            _ => return Err(IpcError::Protocol("invalid handoff cwd flag".into())),
        };
        let arg_count = read_u32(&mut bytes)? as usize;
        if arg_count > 65_536 {
            return Err(IpcError::Protocol(
                "excessive handoff argument count".into(),
            ));
        }
        let mut args = Vec::with_capacity(arg_count);
        for _ in 0..arg_count {
            let len = read_u32(&mut bytes)? as usize;
            args.push(read_utf8(&mut bytes, len)?);
        }
        Ok(Self { args, cwd })
    }
}

fn read_u8(slice: &mut &[u8]) -> Result<u8, IpcError> {
    let (&first, rest) = slice
        .split_first()
        .ok_or_else(|| IpcError::Protocol("truncated handoff message".into()))?;
    *slice = rest;
    Ok(first)
}

fn read_u32(slice: &mut &[u8]) -> Result<u32, IpcError> {
    if slice.len() < 4 {
        return Err(IpcError::Protocol("truncated handoff length".into()));
    }
    let (head, rest) = slice.split_at(4);
    *slice = rest;
    Ok(u32::from_be_bytes(
        head.try_into()
            .map_err(|_| IpcError::Protocol("invalid u32".into()))?,
    ))
}

fn read_utf8(slice: &mut &[u8], len: usize) -> Result<String, IpcError> {
    if slice.len() < len {
        return Err(IpcError::Protocol("truncated handoff string".into()));
    }
    let (head, rest) = slice.split_at(len);
    *slice = rest;
    String::from_utf8(head.to_vec())
        .map_err(|err| IpcError::Protocol(format!("invalid UTF-8 in handoff: {err}")))
}

/// Result of [`SingleInstance::acquire`].
#[derive(Debug)]
pub enum SingleInstance {
    /// This process is the primary running instance and owns the IPC listener.
    Primary(PrimaryInstance),
    /// Another instance is already running; use [`SecondaryInstance::handoff`]
    /// to forward arguments and then exit.
    Secondary(SecondaryInstance),
}

impl SingleInstance {
    /// Acquires single-instance ownership for the named application ID.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::InvalidEndpoint`], [`IpcError::LocalTransportDisabled`],
    /// or [`IpcError::Io`].
    pub fn acquire_app(app_id: &str) -> Result<Self, IpcError> {
        let endpoint = IpcEndpoint::named(app_id)?;
        Self::acquire(&endpoint)
    }

    /// Acquires single-instance ownership on `endpoint`.
    ///
    /// If binding succeeds, this process becomes [`Self::Primary`]. If another
    /// instance is already bound, this process connects and becomes
    /// [`Self::Secondary`].
    ///
    /// # Errors
    ///
    /// Returns transport or endpoint errors if neither binding nor connecting
    /// succeeds.
    pub fn acquire(endpoint: &IpcEndpoint) -> Result<Self, IpcError> {
        Self::acquire_with_config(
            endpoint,
            ServerConfig::default(),
            DEFAULT_MAX_PENDING_HANDOFFS,
        )
    }

    /// Acquires single-instance ownership with explicit server and queue
    /// limits.
    ///
    /// # Errors
    ///
    /// Returns transport or endpoint errors if neither binding nor connecting
    /// succeeds.
    pub fn acquire_with_config(
        endpoint: &IpcEndpoint,
        config: ServerConfig,
        max_pending_handoffs: usize,
    ) -> Result<Self, IpcError> {
        match IpcServer::bind(endpoint, config) {
            Ok(server) => Ok(Self::Primary(PrimaryInstance::start(
                server,
                max_pending_handoffs.max(1),
            ))),
            Err(IpcError::AlreadyBound) => {
                let conn = IpcClient::connect_with_config(endpoint, config.frame)?;
                Ok(Self::Secondary(SecondaryInstance { conn }))
            }
            Err(err) => Err(err),
        }
    }
}

#[derive(Debug)]
struct HandoffQueue {
    max_len: usize,
    items: Mutex<VecDeque<HandoffMessage>>,
    available: Condvar,
}

/// Primary instance guard that receives [`HandoffMessage`]s from secondary
/// launches until dropped.
#[derive(Debug)]
pub struct PrimaryInstance {
    server: IpcServerHandle,
    queue: Arc<HandoffQueue>,
}

const HANDOFF_ACK: &[u8] = b"OK";

impl PrimaryInstance {
    fn start(server: IpcServer, max_pending: usize) -> Self {
        let queue = Arc::new(HandoffQueue {
            max_len: max_pending,
            items: Mutex::new(VecDeque::new()),
            available: Condvar::new(),
        });
        let queue_ref = Arc::clone(&queue);
        let handle = server.serve(move |mut conn| {
            if let Ok(bytes) = conn.recv_frame()
                && let Ok(msg) = HandoffMessage::decode(&bytes)
            {
                if let Ok(mut items) = queue_ref.items.lock() {
                    if items.len() >= queue_ref.max_len {
                        let _ = items.pop_front();
                    }
                    items.push_back(msg);
                    queue_ref.available.notify_one();
                }
                let _ = conn.send_frame(HANDOFF_ACK);
            }
        });
        Self {
            server: handle,
            queue,
        }
    }

    /// Returns the endpoint this primary instance is bound to.
    #[must_use]
    pub const fn endpoint(&self) -> &IpcEndpoint {
        self.server.endpoint()
    }

    /// Drains all currently queued handoff messages without blocking.
    #[must_use]
    pub fn drain_handoffs(&self) -> Vec<HandoffMessage> {
        self.queue
            .items
            .lock()
            .map(|mut items| items.drain(..).collect())
            .unwrap_or_default()
    }

    /// Returns the next queued handoff message without blocking.
    #[must_use]
    pub fn try_recv(&self) -> Option<HandoffMessage> {
        self.queue
            .items
            .lock()
            .ok()
            .and_then(|mut items| items.pop_front())
    }

    /// Waits up to `timeout` for a handoff message from a secondary instance.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Timeout`] if no handoff arrives before `timeout`.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<HandoffMessage, IpcError> {
        let mut items = self
            .queue
            .items
            .lock()
            .map_err(|_| IpcError::ChannelClosed)?;
        if let Some(msg) = items.pop_front() {
            return Ok(msg);
        }
        let (mut items, _) = self
            .queue
            .available
            .wait_timeout(items, timeout)
            .map_err(|_| IpcError::ChannelClosed)?;
        items.pop_front().ok_or(IpcError::Timeout)
    }

    /// Stops listening for secondary instances.
    pub fn shutdown(&mut self) {
        self.server.shutdown();
    }
}

/// Secondary instance handle connected to the running [`PrimaryInstance`].
#[derive(Debug)]
pub struct SecondaryInstance {
    conn: IpcConnection,
}

impl SecondaryInstance {
    #[cfg(feature = "ui")]
    pub(crate) const fn new_internal(conn: IpcConnection) -> Self {
        Self { conn }
    }

    /// Sends `message` to the primary instance and waits up to `timeout` for an
    /// acknowledgement.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Timeout`], [`IpcError::Protocol`], or transport
    /// errors.
    pub fn handoff(&mut self, message: &HandoffMessage, timeout: Duration) -> Result<(), IpcError> {
        let bytes = message.encode()?;
        self.conn.send_frame(&bytes)?;
        let ack = self.conn.recv_frame_timeout(timeout)?;
        if ack == HANDOFF_ACK {
            Ok(())
        } else {
            Err(IpcError::Protocol(
                "unexpected handoff acknowledgement".into(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_receives_secondary_handoff_in_memory() {
        let endpoint = IpcEndpoint::in_memory();
        let cfg = ServerConfig::default().with_accept_poll_interval(Duration::from_millis(5));

        let SingleInstance::Primary(primary) =
            SingleInstance::acquire_with_config(&endpoint, cfg, 16).expect("primary")
        else {
            panic!("expected primary instance");
        };

        let SingleInstance::Secondary(mut secondary) =
            SingleInstance::acquire_with_config(&endpoint, cfg, 16).expect("secondary")
        else {
            panic!("expected secondary instance");
        };

        let sent = HandoffMessage::new(["notes.md", "--line=12"]).with_cwd("/tmp/work");
        secondary
            .handoff(&sent, Duration::from_secs(1))
            .expect("handoff acknowledged");

        let received = primary
            .recv_timeout(Duration::from_secs(1))
            .expect("primary received handoff");
        assert_eq!(received, sent);
    }
}
