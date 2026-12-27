//! Local inter-process communication for Drawen applications.
//!
//! `drawen-ipc` provides synchronous, thread-based local IPC without requiring
//! an async runtime:
//!
//! - [`address`]: safe [`IpcEndpoint`] resolution (Unix domain sockets under
//!   `$XDG_RUNTIME_DIR` or per-user temp directory, Windows named pipes) and
//!   [`InMemoryBus`] for deterministic headless tests.
//! - [`framing`]: big-endian `u32` length-prefixed framing with an enforced
//!   `max_frame_bytes` cap (checked before allocation) plus [`BytesCodec`],
//!   [`Utf8Codec`], and optional [`JsonCodec`] (`json` feature).
//! - [`transport`]: [`IpcServer`], [`IpcServerHandle`], [`IpcClient`], and
//!   [`IpcConnection`] with bounded concurrency and graceful shutdown on drop.
//! - [`channel`]: one-way events, correlated request-response [`RpcClient`] /
//!   [`RpcRouter`], and bounded [`PubSubBroker`].
//! - [`single_instance`]: [`SingleInstance`] primary/secondary guard with
//!   command-line argument handoff.
//! - [`ui_bridge`] (`ui` feature): [`IpcBridge`] forwarding decoded IPC
//!   messages to Drawen's `UiDispatcher` and waking the window event loop.

pub mod address;
pub mod channel;
pub mod error;
pub mod framing;
pub mod single_instance;
pub mod transport;
#[cfg(feature = "ui")]
pub mod ui_bridge;

pub use address::{InMemoryBus, IpcEndpoint};
pub use channel::{
    DEFAULT_PUBSUB_QUEUE_CAPACITY, Envelope, EnvelopeKind, PubSubBroker, RpcClient, RpcRouter,
    SubscriptionReceiver,
};
pub use error::IpcError;
#[cfg(feature = "json")]
pub use framing::JsonCodec;
pub use framing::{
    BytesCodec, Codec, DEFAULT_MAX_FRAME_BYTES, FrameConfig, Utf8Codec, read_frame, write_frame,
};
pub use single_instance::{
    DEFAULT_MAX_PENDING_HANDOFFS, HandoffMessage, PrimaryInstance, SecondaryInstance,
    SingleInstance,
};
pub use transport::{
    DEFAULT_ACCEPT_POLL_INTERVAL, DEFAULT_MAX_CONNECTIONS, IpcClient, IpcConnection, IpcServer,
    IpcServerHandle, ServerConfig, ShutdownHandle,
};
#[cfg(feature = "ui")]
pub use ui_bridge::{IpcBridge, acquire_single_instance_for_ui};
