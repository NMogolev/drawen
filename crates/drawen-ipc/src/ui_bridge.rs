//! UI-thread bridge integrating `drawen-ipc` with `drawen-tasks`
//! ([`UiDispatcher`](drawen_tasks::UiDispatcher) /
//! [`UiSender`]).

use std::sync::Arc;

use drawen_tasks::UiSender;

use crate::{
    address::IpcEndpoint,
    error::IpcError,
    framing::Codec,
    single_instance::{HandoffMessage, SecondaryInstance},
    transport::{IpcClient, IpcServer, IpcServerHandle, ServerConfig},
};

/// Bridges incoming IPC messages onto Drawen's UI thread via [`UiSender`].
///
/// Sending through [`Self::deliver`] queues the owned message in the paired
/// `UiDispatcher` and invokes its attached `WindowWaker`, waking the event loop
/// immediately so the UI thread can drain messages in `window_event`.
#[derive(Clone, Debug)]
pub struct IpcBridge<T> {
    sender: UiSender<T>,
}

impl<T> IpcBridge<T> {
    /// Creates a new bridge targeting `sender`.
    #[must_use]
    pub const fn new(sender: UiSender<T>) -> Self {
        Self { sender }
    }

    /// Delivers `message` to the UI thread and wakes the window event loop.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::ChannelClosed`] if the receiving `UiDispatcher` has
    /// been dropped.
    pub fn deliver(&self, message: T) -> Result<(), IpcError> {
        self.sender
            .send(message)
            .map_err(|_| IpcError::ChannelClosed)
    }

    /// Starts serving `server`, decoding each incoming frame with `codec` on
    /// connection worker threads and delivering decoded messages onto the UI
    /// thread through this bridge.
    #[must_use]
    pub fn serve_frames<C>(self, server: IpcServer, codec: C) -> IpcServerHandle
    where
        T: Send + 'static,
        C: Codec<T> + Send + Sync + 'static,
    {
        let codec = Arc::new(codec);
        server.serve(move |mut conn| {
            while let Ok(bytes) = conn.recv_frame() {
                let Ok(value) = codec.decode(&bytes) else {
                    break;
                };
                if self.deliver(value).is_err() {
                    break;
                }
            }
        })
    }
}

/// Acquires a single-instance guard on `endpoint` and, when this process is the
/// primary instance, forwards every incoming [`HandoffMessage`] directly into
/// `sender` (waking the UI loop).
///
/// Returns `Ok(Ok(server_handle))` for the primary instance or
/// `Ok(Err(secondary))` when another instance is already running.
///
/// # Errors
///
/// Returns transport or endpoint errors if neither binding nor connecting
/// succeeds.
pub fn acquire_single_instance_for_ui(
    endpoint: &IpcEndpoint,
    config: ServerConfig,
    sender: UiSender<HandoffMessage>,
) -> Result<Result<IpcServerHandle, SecondaryInstance>, IpcError> {
    match IpcServer::bind(endpoint, config) {
        Ok(server) => {
            let bridge = IpcBridge::new(sender);
            let handle = server.serve(move |mut conn| {
                if let Ok(bytes) = conn.recv_frame()
                    && let Ok(msg) = HandoffMessage::decode(&bytes)
                {
                    let _ = bridge.deliver(msg);
                    let _ = conn.send_frame(b"OK");
                }
            });
            Ok(Ok(handle))
        }
        Err(IpcError::AlreadyBound) => {
            let conn = IpcClient::connect_with_config(endpoint, config.frame)?;
            Ok(Err(SecondaryInstance::from_connection(conn)))
        }
        Err(err) => Err(err),
    }
}

impl SecondaryInstance {
    pub(crate) const fn from_connection(conn: crate::transport::IpcConnection) -> Self {
        // Construct through crate-internal helper.
        Self::new_internal(conn)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use drawen_tasks::UiDispatcher;

    use super::*;
    use crate::framing::Utf8Codec;

    #[test]
    fn bridge_forwards_decoded_frames_to_ui_dispatcher_and_wakes() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_ref = Arc::clone(&wakes);
        let (dispatcher, sender) = UiDispatcher::<String>::new(move || {
            wakes_ref.fetch_add(1, Ordering::SeqCst);
        });

        let endpoint = IpcEndpoint::in_memory();
        let server = IpcServer::bind(
            &endpoint,
            ServerConfig::default().with_accept_poll_interval(Duration::from_millis(5)),
        )
        .expect("binds");

        let _handle = IpcBridge::new(sender).serve_frames(server, Utf8Codec);

        let mut client = IpcClient::connect(&endpoint).expect("connects");
        client
            .send_with(&Utf8Codec, &String::from("open:readme.md"))
            .expect("sends");

        // Wait briefly for the worker thread to deliver the frame.
        let mut received = Vec::new();
        for _ in 0..50 {
            received.extend(dispatcher.drain());
            if !received.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(received, vec![String::from("open:readme.md")]);
        assert!(wakes.load(Ordering::SeqCst) >= 1);
    }
}
