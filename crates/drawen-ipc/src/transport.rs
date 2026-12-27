//! Local IPC transport: [`IpcServer`], [`IpcServerHandle`], [`IpcClient`], and
//! [`IpcConnection`].

#[cfg(feature = "local")]
use std::path::PathBuf;
use std::{
    io::{Read, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[cfg(feature = "local")]
use interprocess::local_socket::{
    GenericFilePath, GenericNamespaced, Listener, ListenerNonblockingMode, ListenerOptions, Name,
    Stream as LocalStream, ToFsName, ToNsName,
    traits::{Listener as _, Stream as _},
};

use crate::{
    address::{InMemoryBus, IpcEndpoint, MemoryStream},
    error::IpcError,
    framing::{Codec, FrameConfig, read_frame, write_frame},
};

/// Default maximum number of concurrent client connections accepted by an
/// [`IpcServer`].
pub const DEFAULT_MAX_CONNECTIONS: usize = 32;

/// Default poll interval for checking shutdown on non-blocking accept loops.
pub const DEFAULT_ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Configuration for [`IpcServer`].
#[derive(Clone, Copy, Debug)]
pub struct ServerConfig {
    /// Maximum number of simultaneous active connections.
    pub max_connections: usize,
    /// Framing limits applied to every accepted connection.
    pub frame: FrameConfig,
    /// Interval between shutdown checks while waiting for new connections.
    pub accept_poll_interval: Duration,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            max_connections: DEFAULT_MAX_CONNECTIONS,
            frame: FrameConfig::default(),
            accept_poll_interval: DEFAULT_ACCEPT_POLL_INTERVAL,
        }
    }
}

impl ServerConfig {
    /// Sets the maximum number of concurrent client connections (clamped to at
    /// least `1`).
    #[must_use]
    pub const fn with_max_connections(mut self, max_connections: usize) -> Self {
        self.max_connections = if max_connections == 0 {
            1
        } else {
            max_connections
        };
        self
    }

    /// Sets the frame configuration for accepted connections.
    #[must_use]
    pub const fn with_frame_config(mut self, frame: FrameConfig) -> Self {
        self.frame = frame;
        self
    }

    /// Sets the accept-loop poll interval used to observe graceful shutdown.
    #[must_use]
    pub const fn with_accept_poll_interval(mut self, interval: Duration) -> Self {
        self.accept_poll_interval = interval;
        self
    }
}

/// Cloneable handle that signals an [`IpcServerHandle`] to stop accepting new
/// connections.
#[derive(Clone, Debug)]
pub struct ShutdownHandle {
    flag: Arc<AtomicBool>,
}

impl ShutdownHandle {
    pub(crate) fn new() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Signals the associated server to stop accepting connections.
    pub fn shutdown(&self) {
        self.flag.store(true, Ordering::Release);
    }

    /// Returns `true` after [`Self::shutdown`] has been called.
    #[must_use]
    pub fn is_shutdown(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

static NEXT_CONN_ID: AtomicU64 = AtomicU64::new(1);

enum StreamKind {
    Memory(MemoryStream),
    #[cfg(feature = "local")]
    Local(LocalStream),
}

impl Read for StreamKind {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Memory(stream) => stream.read(buf),
            #[cfg(feature = "local")]
            Self::Local(stream) => stream.read(buf),
        }
    }
}

impl Write for StreamKind {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Memory(stream) => stream.write(buf),
            #[cfg(feature = "local")]
            Self::Local(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Memory(stream) => stream.flush(),
            #[cfg(feature = "local")]
            Self::Local(stream) => stream.flush(),
        }
    }
}

/// One framed, full-duplex IPC connection.
pub struct IpcConnection {
    id: u64,
    stream: StreamKind,
    frame: FrameConfig,
}

impl std::fmt::Debug for IpcConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IpcConnection")
            .field("id", &self.id)
            .field("frame", &self.frame)
            .finish_non_exhaustive()
    }
}

impl IpcConnection {
    fn from_memory(stream: MemoryStream, frame: FrameConfig) -> Self {
        Self {
            id: NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed),
            stream: StreamKind::Memory(stream),
            frame,
        }
    }

    #[cfg(feature = "local")]
    fn from_local(stream: LocalStream, frame: FrameConfig) -> Self {
        Self {
            id: NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed),
            stream: StreamKind::Local(stream),
            frame,
        }
    }

    /// Returns a unique process-local identifier for this connection.
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Returns the framing limits configured for this connection.
    #[must_use]
    pub const fn frame_config(&self) -> FrameConfig {
        self.frame
    }

    /// Updates the framing limits for subsequent reads and writes.
    pub const fn set_frame_config(&mut self, frame: FrameConfig) {
        self.frame = frame;
    }

    /// Sends one length-prefixed binary frame.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::FrameTooLarge`] if `payload` exceeds the configured
    /// limit, or [`IpcError::ConnectionClosed`] / [`IpcError::Io`] on write
    /// failure.
    pub fn send_frame(&mut self, payload: &[u8]) -> Result<(), IpcError> {
        write_frame(&mut self.stream, payload, self.frame)
    }

    /// Receives one length-prefixed binary frame, blocking until a complete
    /// frame arrives or the peer closes the connection.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::ConnectionClosed`] on EOF,
    /// [`IpcError::FrameTooLarge`] if the peer declares an oversized frame, or
    /// [`IpcError::Io`] on read failure.
    pub fn recv_frame(&mut self) -> Result<Vec<u8>, IpcError> {
        read_frame(&mut self.stream, self.frame)
    }

    /// Receives one length-prefixed binary frame, returning
    /// [`IpcError::Timeout`] if no complete frame arrives within `timeout`.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Timeout`] on deadline expiry, or the same errors as
    /// [`Self::recv_frame`].
    pub fn recv_frame_timeout(&mut self, timeout: Duration) -> Result<Vec<u8>, IpcError> {
        match &mut self.stream {
            StreamKind::Memory(mem) => {
                mem.set_read_timeout(Some(timeout));
                let result = read_frame(mem, self.frame);
                mem.set_read_timeout(None);
                result
            }
            #[cfg(feature = "local")]
            StreamKind::Local(local) => {
                let deadline = Instant::now() + timeout;
                set_nonblocking_until(local, true, deadline)?;
                let result = read_frame_nonblocking_until(local, self.frame, deadline);
                let _ = local.set_nonblocking(false);
                result
            }
        }
    }

    /// Encodes `value` with `codec` and sends it as a single frame.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Codec`] if encoding fails, or any error from
    /// [`Self::send_frame`].
    pub fn send_with<T, C: Codec<T>>(&mut self, codec: &C, value: &T) -> Result<(), IpcError> {
        let bytes = codec.encode(value)?;
        self.send_frame(&bytes)
    }

    /// Receives a single frame and decodes it with `codec`.
    ///
    /// # Errors
    ///
    /// Returns any error from [`Self::recv_frame`] or [`IpcError::Codec`] if
    /// decoding fails.
    pub fn recv_with<T, C: Codec<T>>(&mut self, codec: &C) -> Result<T, IpcError> {
        let bytes = self.recv_frame()?;
        codec.decode(&bytes)
    }
}

#[cfg(feature = "local")]
fn read_frame_nonblocking_until(
    stream: &mut LocalStream,
    config: FrameConfig,
    deadline: Instant,
) -> Result<Vec<u8>, IpcError> {
    let mut header = [0u8; 4];
    read_exact_until(stream, &mut header, deadline)?;
    let len = u32::from_be_bytes(header) as usize;
    if len > config.max_frame_bytes {
        return Err(IpcError::FrameTooLarge {
            size: len,
            max: config.max_frame_bytes,
        });
    }
    let mut buf = vec![0u8; len];
    read_exact_until(stream, &mut buf, deadline)?;
    Ok(buf)
}

#[cfg(feature = "local")]
fn is_would_block_or_pipe_busy(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::WouldBlock {
        return true;
    }
    #[cfg(windows)]
    if err.raw_os_error() == Some(231) {
        // ERROR_PIPE_BUSY: transient on Windows named pipes while the peer
        // accepts or transitions pipe state in PIPE_NOWAIT mode.
        return true;
    }
    false
}

#[cfg(feature = "local")]
fn set_nonblocking_until(
    stream: &mut LocalStream,
    nonblocking: bool,
    deadline: Instant,
) -> Result<(), IpcError> {
    loop {
        match stream.set_nonblocking(nonblocking) {
            Ok(()) => return Ok(()),
            Err(err) if is_would_block_or_pipe_busy(&err) => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(IpcError::Timeout);
                }
                let sleep_for = (deadline - now).min(Duration::from_millis(5));
                thread::sleep(sleep_for);
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return Err(IpcError::from(err)),
        }
    }
}

#[cfg(feature = "local")]
fn read_exact_until(
    stream: &mut LocalStream,
    mut buf: &mut [u8],
    deadline: Instant,
) -> Result<(), IpcError> {
    while !buf.is_empty() {
        match stream.read(buf) {
            Ok(0) => return Err(IpcError::ConnectionClosed),
            Ok(n) => buf = &mut buf[n..],
            Err(err) if is_would_block_or_pipe_busy(&err) => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(IpcError::Timeout);
                }
                let sleep_for = (deadline - now).min(Duration::from_millis(5));
                thread::sleep(sleep_for);
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return Err(IpcError::from(err)),
        }
    }
    Ok(())
}

/// Connects to an [`IpcEndpoint`] as a client.
#[derive(Clone, Copy, Debug, Default)]
pub struct IpcClient;

impl IpcClient {
    /// Connects to `endpoint` using [`FrameConfig::default`].
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::InvalidEndpoint`], [`IpcError::LocalTransportDisabled`],
    /// or [`IpcError::Io`] if no server is listening.
    pub fn connect(endpoint: &IpcEndpoint) -> Result<IpcConnection, IpcError> {
        Self::connect_with_config(endpoint, FrameConfig::default())
    }

    /// Connects to `endpoint` with custom framing limits.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::InvalidEndpoint`], [`IpcError::LocalTransportDisabled`],
    /// or [`IpcError::Io`] if no server is listening.
    pub fn connect_with_config(
        endpoint: &IpcEndpoint,
        frame: FrameConfig,
    ) -> Result<IpcConnection, IpcError> {
        match endpoint {
            IpcEndpoint::InMemory(bus) => {
                let stream = bus.connect()?;
                Ok(IpcConnection::from_memory(stream, frame))
            }
            IpcEndpoint::Named(_) | IpcEndpoint::Path(_) => connect_local(endpoint, frame),
        }
    }
}

#[cfg(feature = "local")]
fn connect_local(endpoint: &IpcEndpoint, frame: FrameConfig) -> Result<IpcConnection, IpcError> {
    let name = local_socket_name(endpoint)?;
    let stream = LocalStream::connect(name)?;
    Ok(IpcConnection::from_local(stream, frame))
}

#[cfg(not(feature = "local"))]
fn connect_local(_endpoint: &IpcEndpoint, _frame: FrameConfig) -> Result<IpcConnection, IpcError> {
    Err(IpcError::LocalTransportDisabled)
}

#[cfg(feature = "local")]
fn local_socket_name(endpoint: &IpcEndpoint) -> Result<Name<'static>, IpcError> {
    if cfg!(windows) {
        let pipe = endpoint
            .resolve_pipe_name()?
            .ok_or_else(|| IpcError::InvalidEndpoint("missing pipe name".into()))?;
        pipe.to_ns_name::<GenericNamespaced>()
            .map_err(|err| IpcError::InvalidEndpoint(err.to_string()))
    } else {
        let path = endpoint
            .resolve_socket_path()?
            .ok_or_else(|| IpcError::InvalidEndpoint("missing socket path".into()))?;
        path.to_fs_name::<GenericFilePath>()
            .map_err(|err| IpcError::InvalidEndpoint(err.to_string()))
    }
}

enum ListenerKind {
    Memory(InMemoryBus),
    #[cfg(feature = "local")]
    Local {
        listener: Listener,
        cleanup_path: Option<PathBuf>,
    },
}

impl Drop for ListenerKind {
    fn drop(&mut self) {
        match self {
            Self::Memory(bus) => bus.unbind(),
            #[cfg(feature = "local")]
            Self::Local { cleanup_path, .. } => {
                if let Some(path) = cleanup_path {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }
}

/// Bound local IPC server ready to accept connections synchronously or on a
/// background accept thread via [`Self::serve`].
pub struct IpcServer {
    endpoint: IpcEndpoint,
    config: ServerConfig,
    listener: ListenerKind,
}

impl std::fmt::Debug for IpcServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IpcServer")
            .field("endpoint", &self.endpoint)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl IpcServer {
    /// Binds a new IPC server to `endpoint`.
    ///
    /// On Unix, if a stale socket file exists at the target path and nothing is
    /// listening on it, the stale file is removed before binding. If another
    /// active server is listening, [`IpcError::AlreadyBound`] is returned.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::AlreadyBound`], [`IpcError::InvalidEndpoint`],
    /// [`IpcError::LocalTransportDisabled`], or [`IpcError::Io`].
    pub fn bind(endpoint: &IpcEndpoint, config: ServerConfig) -> Result<Self, IpcError> {
        let listener = match endpoint {
            IpcEndpoint::InMemory(bus) => {
                bus.try_bind()?;
                ListenerKind::Memory(bus.clone())
            }
            IpcEndpoint::Named(_) | IpcEndpoint::Path(_) => bind_local(endpoint)?,
        };
        Ok(Self {
            endpoint: endpoint.clone(),
            config,
            listener,
        })
    }

    /// Returns the endpoint this server is bound to.
    #[must_use]
    pub const fn endpoint(&self) -> &IpcEndpoint {
        &self.endpoint
    }

    /// Returns the server configuration.
    #[must_use]
    pub const fn config(&self) -> ServerConfig {
        self.config
    }

    /// Accepts a single incoming connection, waiting up to `timeout`.
    ///
    /// Useful for deterministic tests or single-shot handoffs without spawning
    /// a background thread.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Timeout`] if no client connects before `timeout`, or
    /// [`IpcError::Io`] / [`IpcError::Shutdown`] on failure.
    pub fn accept_timeout(&self, timeout: Duration) -> Result<IpcConnection, IpcError> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.try_accept_step(self.config.accept_poll_interval)? {
                Some(conn) => return Ok(conn),
                None => {
                    if Instant::now() >= deadline {
                        return Err(IpcError::Timeout);
                    }
                }
            }
        }
    }

    fn try_accept_step(&self, wait: Duration) -> Result<Option<IpcConnection>, IpcError> {
        match &self.listener {
            ListenerKind::Memory(bus) => {
                let stream = bus.accept_timeout(wait)?;
                Ok(stream.map(|s| IpcConnection::from_memory(s, self.config.frame)))
            }
            #[cfg(feature = "local")]
            ListenerKind::Local { listener, .. } => match listener.accept() {
                Ok(stream) => Ok(Some(IpcConnection::from_local(stream, self.config.frame))),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(wait);
                    Ok(None)
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => Ok(None),
                Err(err) => Err(IpcError::Io(err)),
            },
        }
    }

    /// Starts the accept loop on a dedicated background thread and invokes
    /// `handler` on a worker thread for each accepted connection, enforcing
    /// `config.max_connections`.
    ///
    /// Dropping the returned [`IpcServerHandle`] triggers graceful shutdown and
    /// joins the accept thread.
    #[must_use]
    pub fn serve<F>(self, handler: F) -> IpcServerHandle
    where
        F: Fn(IpcConnection) + Send + Sync + 'static,
    {
        let shutdown = ShutdownHandle::new();
        let active = Arc::new(AtomicUsize::new(0));
        let endpoint = self.endpoint.clone();
        let handler = Arc::new(handler);

        let shutdown_thread = shutdown.clone();
        let active_thread = Arc::clone(&active);
        let max_connections = self.config.max_connections;
        let poll_interval = self.config.accept_poll_interval;

        let join = thread::Builder::new()
            .name(String::from("drawen-ipc-accept"))
            .spawn(move || {
                while !shutdown_thread.is_shutdown() {
                    match self.try_accept_step(poll_interval) {
                        Ok(Some(conn)) => {
                            let prev = active_thread.fetch_add(1, Ordering::AcqRel);
                            if prev >= max_connections {
                                active_thread.fetch_sub(1, Ordering::AcqRel);
                                // Drop connection immediately when over capacity.
                                drop(conn);
                                continue;
                            }
                            let handler = Arc::clone(&handler);
                            let counter = Arc::clone(&active_thread);
                            let spawn_res = thread::Builder::new()
                                .name(format!("drawen-ipc-conn-{}", conn.id()))
                                .spawn(move || {
                                    let _guard = ActiveConnectionGuard(counter);
                                    handler(conn);
                                });
                            if spawn_res.is_err() {
                                active_thread.fetch_sub(1, Ordering::AcqRel);
                            }
                        }
                        Ok(None) => {}
                        Err(_) => break,
                    }
                }
                // `self` drops here, unbinding the bus or removing the Unix socket.
            })
            .ok();

        IpcServerHandle {
            endpoint,
            shutdown,
            active,
            join,
        }
    }
}

struct ActiveConnectionGuard(Arc<AtomicUsize>);

impl Drop for ActiveConnectionGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(feature = "local")]
fn bind_local(endpoint: &IpcEndpoint) -> Result<ListenerKind, IpcError> {
    let cleanup_path = if cfg!(windows) {
        None
    } else {
        let path = endpoint
            .resolve_socket_path()?
            .ok_or_else(|| IpcError::InvalidEndpoint("missing socket path".into()))?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        if path.exists() {
            // Check whether an active server is listening on this socket.
            let name = local_socket_name(endpoint)?;
            match LocalStream::connect(name) {
                Ok(_stream) => return Err(IpcError::AlreadyBound),
                Err(_) => {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        Some(path)
    };

    let name = local_socket_name(endpoint)?;
    let listener = ListenerOptions::new()
        .name(name)
        .nonblocking(ListenerNonblockingMode::Accept)
        .create_sync()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::AddrInUse {
                IpcError::AlreadyBound
            } else {
                IpcError::Io(err)
            }
        })?;

    Ok(ListenerKind::Local {
        listener,
        cleanup_path,
    })
}

#[cfg(not(feature = "local"))]
fn bind_local(_endpoint: &IpcEndpoint) -> Result<ListenerKind, IpcError> {
    Err(IpcError::LocalTransportDisabled)
}

/// Handle to a running background [`IpcServer`].
///
/// Dropping the handle signals shutdown and joins the accept thread so no
/// background threads leak.
pub struct IpcServerHandle {
    endpoint: IpcEndpoint,
    shutdown: ShutdownHandle,
    active: Arc<AtomicUsize>,
    join: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for IpcServerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IpcServerHandle")
            .field("endpoint", &self.endpoint)
            .field("active_connections", &self.active_connections())
            .field("is_shutdown", &self.shutdown.is_shutdown())
            .finish_non_exhaustive()
    }
}

impl IpcServerHandle {
    /// Returns the endpoint the server is bound to.
    #[must_use]
    pub const fn endpoint(&self) -> &IpcEndpoint {
        &self.endpoint
    }

    /// Returns a cloneable [`ShutdownHandle`] that stops the server from
    /// anywhere.
    #[must_use]
    pub fn shutdown_handle(&self) -> ShutdownHandle {
        self.shutdown.clone()
    }

    /// Returns the number of currently active client connection handlers.
    #[must_use]
    pub fn active_connections(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }

    /// Stops accepting new connections and waits for the accept thread to exit.
    pub fn shutdown(&mut self) {
        self.shutdown.shutdown();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for IpcServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_memory_server_and_client_exchange_frames() {
        let endpoint = IpcEndpoint::in_memory();
        let server = IpcServer::bind(
            &endpoint,
            ServerConfig::default().with_accept_poll_interval(Duration::from_millis(5)),
        )
        .expect("binds");

        let handle = server.serve(|mut conn| {
            while let Ok(frame) = conn.recv_frame() {
                let mut reply = b"echo:".to_vec();
                reply.extend_from_slice(&frame);
                if conn.send_frame(&reply).is_err() {
                    break;
                }
            }
        });

        let mut client = IpcClient::connect(&endpoint).expect("connects");
        client.send_frame(b"ping").expect("sends");
        assert_eq!(client.recv_frame().expect("receives"), b"echo:ping");
        drop(client);
        drop(handle);
    }

    #[test]
    fn second_bind_returns_already_bound() {
        let endpoint = IpcEndpoint::in_memory();
        let _server = IpcServer::bind(&endpoint, ServerConfig::default()).expect("first bind");
        let err = IpcServer::bind(&endpoint, ServerConfig::default()).unwrap_err();
        assert!(matches!(err, IpcError::AlreadyBound));
    }

    #[cfg(feature = "local")]
    #[test]
    fn local_socket_round_trip() {
        let dir = std::env::temp_dir().join(format!("drawen-ipc-test-{}", std::process::id()));
        let sock_path = dir.join("round_trip.sock");
        let endpoint = IpcEndpoint::path(&sock_path).expect("valid path");
        let server = IpcServer::bind(
            &endpoint,
            ServerConfig::default().with_accept_poll_interval(Duration::from_millis(5)),
        )
        .expect("local bind");

        let mut handle = server.serve(|mut conn| {
            if let Ok(msg) = conn.recv_frame() {
                let _ = conn.send_frame(&msg);
            }
        });

        let mut client = IpcClient::connect(&endpoint).expect("local connect");
        client.send_frame(b"local-hello").expect("send");
        assert_eq!(
            client
                .recv_frame_timeout(Duration::from_secs(2))
                .expect("recv"),
            b"local-hello"
        );
        handle.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
