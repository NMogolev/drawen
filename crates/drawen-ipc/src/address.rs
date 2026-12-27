//! Safe local IPC endpoint addressing and in-memory test bus.

use std::{
    collections::VecDeque,
    fmt,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use crate::error::IpcError;

/// In-memory duplex stream pair used by [`IpcEndpoint::InMemory`].
#[derive(Debug)]
pub(crate) struct MemoryStream {
    rx: Arc<MemoryPipe>,
    tx: Arc<MemoryPipe>,
    read_timeout: Option<Duration>,
}

#[derive(Debug)]
struct MemoryPipe {
    state: Mutex<PipeState>,
    readable: Condvar,
}

#[derive(Debug)]
struct PipeState {
    buf: VecDeque<u8>,
    closed: bool,
}

impl MemoryPipe {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(PipeState {
                buf: VecDeque::new(),
                closed: false,
            }),
            readable: Condvar::new(),
        })
    }

    fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
            self.readable.notify_all();
        }
    }
}

impl MemoryStream {
    pub(crate) fn pair() -> (Self, Self) {
        let a_to_b = MemoryPipe::new();
        let b_to_a = MemoryPipe::new();
        let a = Self {
            rx: Arc::clone(&b_to_a),
            tx: Arc::clone(&a_to_b),
            read_timeout: None,
        };
        let b = Self {
            rx: a_to_b,
            tx: b_to_a,
            read_timeout: None,
        };
        (a, b)
    }

    pub(crate) const fn set_read_timeout(&mut self, timeout: Option<Duration>) {
        self.read_timeout = timeout;
    }
}

impl Drop for MemoryStream {
    fn drop(&mut self) {
        self.tx.close();
    }
}

impl std::io::Read for MemoryStream {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let mut state = self
            .rx
            .state
            .lock()
            .map_err(|_| std::io::Error::other("in-memory IPC pipe lock poisoned"))?;
        let deadline = self.read_timeout.map(|d| std::time::Instant::now() + d);
        while state.buf.is_empty() {
            if state.closed {
                return Ok(0);
            }
            if let Some(deadline) = deadline {
                let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now())
                else {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "in-memory IPC read timed out",
                    ));
                };
                let (next, wait_res) = self
                    .rx
                    .readable
                    .wait_timeout(state, remaining)
                    .map_err(|_| std::io::Error::other("in-memory IPC pipe lock poisoned"))?;
                state = next;
                if wait_res.timed_out() && state.buf.is_empty() {
                    if state.closed {
                        return Ok(0);
                    }
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "in-memory IPC read timed out",
                    ));
                }
            } else {
                state = self
                    .rx
                    .readable
                    .wait(state)
                    .map_err(|_| std::io::Error::other("in-memory IPC pipe lock poisoned"))?;
            }
        }
        let count = out.len().min(state.buf.len());
        for slot in out.iter_mut().take(count) {
            if let Some(byte) = state.buf.pop_front() {
                *slot = byte;
            }
        }
        Ok(count)
    }
}

impl std::io::Write for MemoryStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut state = self
            .tx
            .state
            .lock()
            .map_err(|_| std::io::Error::other("in-memory IPC pipe lock poisoned"))?;
        if state.closed {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "in-memory IPC peer closed",
            ));
        }
        state.buf.extend(buf);
        self.tx.readable.notify_one();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Shared in-memory rendez-vous bus backing [`IpcEndpoint::InMemory`].
///
/// Clone the bus and pass it to both a server and clients in headless tests to
/// exercise framing, RPC, pub-sub, and single-instance handoff without touching
/// the filesystem or OS sockets.
#[derive(Clone, Debug)]
pub struct InMemoryBus {
    inner: Arc<InMemoryBusInner>,
}

#[derive(Debug)]
struct InMemoryBusInner {
    id: u64,
    bound: AtomicBool,
    pending: Mutex<VecDeque<MemoryStream>>,
    available: Condvar,
}

static NEXT_BUS_ID: AtomicU64 = AtomicU64::new(1);

impl Default for InMemoryBus {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryBus {
    /// Creates a new unbound in-memory IPC bus.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(InMemoryBusInner {
                id: NEXT_BUS_ID.fetch_add(1, Ordering::Relaxed),
                bound: AtomicBool::new(false),
                pending: Mutex::new(VecDeque::new()),
                available: Condvar::new(),
            }),
        }
    }

    /// Returns a unique process-local identifier for this bus.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.inner.id
    }

    /// Returns `true` if a server is currently bound to this bus.
    #[must_use]
    pub fn is_bound(&self) -> bool {
        self.inner.bound.load(Ordering::Acquire)
    }

    pub(crate) fn try_bind(&self) -> Result<(), IpcError> {
        if self
            .inner
            .bound
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            Ok(())
        } else {
            Err(IpcError::AlreadyBound)
        }
    }

    pub(crate) fn unbind(&self) {
        self.inner.bound.store(false, Ordering::Release);
        if let Ok(mut pending) = self.inner.pending.lock() {
            pending.clear();
        }
        self.inner.available.notify_all();
    }

    pub(crate) fn connect(&self) -> Result<MemoryStream, IpcError> {
        if !self.is_bound() {
            return Err(IpcError::Io(std::io::Error::new(
                std::io::ErrorKind::ConnectionRefused,
                "no server bound to in-memory IPC bus",
            )));
        }
        let (client, server) = MemoryStream::pair();
        let mut pending = self
            .inner
            .pending
            .lock()
            .map_err(|_| IpcError::Protocol("in-memory bus lock poisoned".into()))?;
        if !self.is_bound() {
            return Err(IpcError::ConnectionClosed);
        }
        pending.push_back(server);
        self.inner.available.notify_one();
        Ok(client)
    }

    pub(crate) fn accept_timeout(
        &self,
        timeout: Duration,
    ) -> Result<Option<MemoryStream>, IpcError> {
        let mut pending = self
            .inner
            .pending
            .lock()
            .map_err(|_| IpcError::Protocol("in-memory bus lock poisoned".into()))?;
        if let Some(stream) = pending.pop_front() {
            return Ok(Some(stream));
        }
        if !self.is_bound() {
            return Err(IpcError::Shutdown);
        }
        let (mut guard, _) = self
            .inner
            .available
            .wait_timeout(pending, timeout)
            .map_err(|_| IpcError::Protocol("in-memory bus lock poisoned".into()))?;
        Ok(guard.pop_front())
    }
}

/// Identifies a local IPC channel.
#[derive(Clone, Debug)]
pub enum IpcEndpoint {
    /// Logical channel name resolved into a per-user runtime directory on Unix
    /// (`$XDG_RUNTIME_DIR/drawen-ipc/<name>.sock` or temp fallback) or a named
    /// pipe (`\\.\pipe\drawen-ipc-<name>`) on Windows.
    Named(String),
    /// Explicit filesystem socket path (Unix) or pipe path (Windows).
    Path(PathBuf),
    /// Pure in-memory bus for deterministic headless tests.
    InMemory(InMemoryBus),
}

impl IpcEndpoint {
    /// Creates a validated named endpoint.
    ///
    /// Allowed characters are ASCII alphanumerics, `.`, `-`, and `_`. Names
    /// must be non-empty, at most 64 bytes, and cannot contain `..`.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::InvalidEndpoint`] if `name` is empty, too long, or
    /// contains disallowed characters.
    pub fn named(name: impl Into<String>) -> Result<Self, IpcError> {
        let name = name.into();
        validate_name(&name)?;
        Ok(Self::Named(name))
    }

    /// Creates an explicit path endpoint.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::InvalidEndpoint`] if `path` is empty.
    pub fn path(path: impl Into<PathBuf>) -> Result<Self, IpcError> {
        let path = path.into();
        if path.as_os_str().is_empty() {
            return Err(IpcError::InvalidEndpoint(
                "endpoint path cannot be empty".into(),
            ));
        }
        Ok(Self::Path(path))
    }

    /// Creates a fresh in-memory endpoint backed by a new [`InMemoryBus`].
    #[must_use]
    pub fn in_memory() -> Self {
        Self::InMemory(InMemoryBus::new())
    }

    /// Creates an in-memory endpoint backed by an existing [`InMemoryBus`].
    #[must_use]
    pub const fn from_bus(bus: InMemoryBus) -> Self {
        Self::InMemory(bus)
    }

    /// Resolves the filesystem socket path on Unix platforms.
    ///
    /// Returns `Ok(None)` for [`Self::InMemory`] or on Windows named pipes.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::InvalidEndpoint`] if a [`Self::Named`] variant was
    /// constructed directly with an invalid name.
    pub fn resolve_socket_path(&self) -> Result<Option<PathBuf>, IpcError> {
        match self {
            Self::InMemory(_) => Ok(None),
            Self::Path(path) => {
                if path.as_os_str().is_empty() {
                    return Err(IpcError::InvalidEndpoint(
                        "endpoint path cannot be empty".into(),
                    ));
                }
                Ok(Some(path.clone()))
            }
            Self::Named(name) => {
                validate_name(name)?;
                if cfg!(windows) {
                    Ok(None)
                } else {
                    Ok(Some(unix_runtime_dir().join(format!("{name}.sock"))))
                }
            }
        }
    }

    /// Resolves the Windows named pipe identifier (`drawen-ipc-<name>`).
    ///
    /// Returns `Ok(None)` for [`Self::InMemory`].
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::InvalidEndpoint`] if the endpoint name or path is
    /// invalid.
    pub fn resolve_pipe_name(&self) -> Result<Option<String>, IpcError> {
        match self {
            Self::InMemory(_) => Ok(None),
            Self::Named(name) => {
                validate_name(name)?;
                Ok(Some(format!("drawen-ipc-{name}")))
            }
            Self::Path(path) => {
                if path.as_os_str().is_empty() {
                    return Err(IpcError::InvalidEndpoint(
                        "endpoint path cannot be empty".into(),
                    ));
                }
                Ok(Some(path.to_string_lossy().into_owned()))
            }
        }
    }
}

impl fmt::Display for IpcEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Named(name) => write!(f, "named:{name}"),
            Self::Path(path) => write!(f, "path:{}", path.display()),
            Self::InMemory(bus) => write!(f, "memory:{}", bus.id()),
        }
    }
}

fn validate_name(name: &str) -> Result<(), IpcError> {
    if name.is_empty() {
        return Err(IpcError::InvalidEndpoint(
            "endpoint name cannot be empty".into(),
        ));
    }
    if name.len() > 64 {
        return Err(IpcError::InvalidEndpoint(
            "endpoint name exceeds 64 bytes".into(),
        ));
    }
    if name.contains("..") {
        return Err(IpcError::InvalidEndpoint(
            "endpoint name cannot contain `..`".into(),
        ));
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(IpcError::InvalidEndpoint(format!(
            "endpoint name `{name}` contains disallowed characters"
        )));
    }
    Ok(())
}

fn unix_runtime_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
        let p = Path::new(&xdg);
        if p.is_absolute() {
            return p.join("drawen-ipc");
        }
    }
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| String::from("user"));
    let safe_user: String = user
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    let suffix = if safe_user.is_empty() {
        "user"
    } else {
        safe_user.as_str()
    };
    std::env::temp_dir().join(format!("drawen-ipc-{suffix}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_endpoint_validates_characters() {
        assert!(IpcEndpoint::named("com.example.drawen-app_1").is_ok());
        assert!(IpcEndpoint::named("").is_err());
        assert!(IpcEndpoint::named("../escape").is_err());
        assert!(IpcEndpoint::named("a/b").is_err());
        assert!(IpcEndpoint::named("a b").is_err());
        assert!(IpcEndpoint::named("a".repeat(65)).is_err());
    }

    #[test]
    fn named_endpoint_resolves_socket_and_pipe() {
        let endpoint = IpcEndpoint::named("demo").expect("valid");
        let pipe = endpoint
            .resolve_pipe_name()
            .expect("valid")
            .expect("pipe name");
        assert_eq!(pipe, "drawen-ipc-demo");

        if !cfg!(windows) {
            let sock = endpoint
                .resolve_socket_path()
                .expect("valid")
                .expect("socket path");
            assert!(sock.ends_with("demo.sock"));
        }
    }
}
