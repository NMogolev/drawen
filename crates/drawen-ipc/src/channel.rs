//! Typed messaging: one-way events, correlated request-response RPC, and
//! bounded pub-sub.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use crate::{error::IpcError, transport::IpcConnection};

/// Wire message kind for [`Envelope`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EnvelopeKind {
    /// One-way fire-and-forget event.
    Event = 0,
    /// Correlated request expecting a [`Self::ResponseOk`] or
    /// [`Self::ResponseErr`] with the same correlation ID.
    Request = 1,
    /// Successful response to a [`Self::Request`].
    ResponseOk = 2,
    /// Error response to a [`Self::Request`]; payload is UTF-8 error text.
    ResponseErr = 3,
}

impl EnvelopeKind {
    fn from_u8(byte: u8) -> Result<Self, IpcError> {
        match byte {
            0 => Ok(Self::Event),
            1 => Ok(Self::Request),
            2 => Ok(Self::ResponseOk),
            3 => Ok(Self::ResponseErr),
            other => Err(IpcError::Protocol(format!("unknown envelope kind {other}"))),
        }
    }
}

/// Binary wire envelope carrying a kind, correlation ID, topic/method name, and
/// payload bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    /// Message kind.
    pub kind: EnvelopeKind,
    /// Correlation identifier (`0` for one-way events).
    pub correlation_id: u64,
    /// Topic (for events) or method name (for requests/responses).
    pub name: String,
    /// Raw payload bytes.
    pub payload: Vec<u8>,
}

impl Envelope {
    /// Serializes this envelope into a binary frame payload.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Protocol`] if `self.name` exceeds `u16::MAX` bytes.
    pub fn encode(&self) -> Result<Vec<u8>, IpcError> {
        let name_bytes = self.name.as_bytes();
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| IpcError::Protocol("envelope name exceeds 65535 bytes".into()))?;
        let mut out = Vec::with_capacity(1 + 8 + 2 + name_bytes.len() + self.payload.len());
        out.push(self.kind as u8);
        out.extend_from_slice(&self.correlation_id.to_be_bytes());
        out.extend_from_slice(&name_len.to_be_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&self.payload);
        Ok(out)
    }

    /// Deserializes a binary frame payload into an [`Envelope`].
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Protocol`] if the header is truncated, the kind byte
    /// is unrecognized, or the name is not valid UTF-8.
    pub fn decode(bytes: &[u8]) -> Result<Self, IpcError> {
        if bytes.len() < 11 {
            return Err(IpcError::Protocol("truncated envelope header".into()));
        }
        let kind = EnvelopeKind::from_u8(bytes[0])?;
        let correlation_id = u64::from_be_bytes(
            bytes[1..9]
                .try_into()
                .map_err(|_| IpcError::Protocol("invalid correlation id".into()))?,
        );
        let name_len = u16::from_be_bytes(
            bytes[9..11]
                .try_into()
                .map_err(|_| IpcError::Protocol("invalid name length".into()))?,
        ) as usize;
        let name_end = 11 + name_len;
        if bytes.len() < name_end {
            return Err(IpcError::Protocol("truncated envelope name".into()));
        }
        let name = String::from_utf8(bytes[11..name_end].to_vec())
            .map_err(|err| IpcError::Protocol(format!("non-UTF-8 envelope name: {err}")))?;
        let payload = bytes[name_end..].to_vec();
        Ok(Self {
            kind,
            correlation_id,
            name,
            payload,
        })
    }
}

/// Synchronous RPC and event client over an [`IpcConnection`].
#[derive(Debug)]
pub struct RpcClient {
    conn: IpcConnection,
    next_id: AtomicU64,
}

impl RpcClient {
    /// Wraps an established [`IpcConnection`].
    #[must_use]
    pub const fn new(conn: IpcConnection) -> Self {
        Self {
            conn,
            next_id: AtomicU64::new(1),
        }
    }

    /// Consumes the client and returns the underlying [`IpcConnection`].
    #[must_use]
    pub fn into_inner(self) -> IpcConnection {
        self.conn
    }

    /// Sends a one-way event on `topic`.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Protocol`] if `topic` is too long, or any transport
    /// error from [`IpcConnection::send_frame`].
    pub fn send_event(&mut self, topic: &str, payload: &[u8]) -> Result<(), IpcError> {
        let env = Envelope {
            kind: EnvelopeKind::Event,
            correlation_id: 0,
            name: topic.to_owned(),
            payload: payload.to_vec(),
        };
        let bytes = env.encode()?;
        self.conn.send_frame(&bytes)
    }

    /// Sends a correlated request for `method` and waits up to `timeout` for
    /// the matching response.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Timeout`], [`IpcError::Remote`],
    /// [`IpcError::Protocol`], or transport errors.
    pub fn request(
        &mut self,
        method: &str,
        payload: &[u8],
        timeout: Duration,
    ) -> Result<Vec<u8>, IpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let env = Envelope {
            kind: EnvelopeKind::Request,
            correlation_id: id,
            name: method.to_owned(),
            payload: payload.to_vec(),
        };
        let wire = env.encode()?;
        self.conn.send_frame(&wire)?;

        let reply_bytes = self.conn.recv_frame_timeout(timeout)?;
        let reply = Envelope::decode(&reply_bytes)?;
        if reply.correlation_id != id {
            return Err(IpcError::Protocol(format!(
                "mismatched correlation id: expected {id}, got {}",
                reply.correlation_id
            )));
        }
        match reply.kind {
            EnvelopeKind::ResponseOk => Ok(reply.payload),
            EnvelopeKind::ResponseErr => {
                let message = String::from_utf8_lossy(&reply.payload).into_owned();
                Err(IpcError::Remote(message))
            }
            _ => Err(IpcError::Protocol(
                "expected ResponseOk or ResponseErr envelope".into(),
            )),
        }
    }

    /// Sends a JSON-encoded one-way event on `topic`.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Codec`] or any error from [`Self::send_event`].
    #[cfg(feature = "json")]
    pub fn send_json<T: serde::Serialize>(
        &mut self,
        topic: &str,
        value: &T,
    ) -> Result<(), IpcError> {
        let bytes =
            serde_json::to_vec(value).map_err(|err| IpcError::Codec(err.to_string()))?;
        self.send_event(topic, &bytes)
    }

    /// Sends a JSON-encoded request and decodes the JSON response.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Codec`] or any error from [`Self::request`].
    #[cfg(feature = "json")]
    pub fn request_json<Req, Resp>(
        &mut self,
        method: &str,
        value: &Req,
        timeout: Duration,
    ) -> Result<Resp, IpcError>
    where
        Req: serde::Serialize,
        Resp: serde::de::DeserializeOwned,
    {
        let req_bytes =
            serde_json::to_vec(value).map_err(|err| IpcError::Codec(err.to_string()))?;
        let resp_bytes = self.request(method, &req_bytes, timeout)?;
        serde_json::from_slice(&resp_bytes).map_err(|err| IpcError::Codec(err.to_string()))
    }
}

type RequestHandler = Box<dyn Fn(&[u8]) -> Result<Vec<u8>, String> + Send + Sync>;
type EventHandler = Box<dyn Fn(&[u8]) + Send + Sync>;

/// Routes incoming [`Envelope`]s on server connections to registered request
/// and event handlers.
#[derive(Default)]
pub struct RpcRouter {
    requests: HashMap<String, RequestHandler>,
    events: HashMap<String, EventHandler>,
}

impl std::fmt::Debug for RpcRouter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RpcRouter")
            .field("request_methods", &self.requests.len())
            .field("event_topics", &self.events.len())
            .finish()
    }
}

impl RpcRouter {
    /// Creates an empty router.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a handler for correlated requests targeting `method`.
    pub fn on_request<F>(&mut self, method: impl Into<String>, handler: F) -> &mut Self
    where
        F: Fn(&[u8]) -> Result<Vec<u8>, String> + Send + Sync + 'static,
    {
        self.requests.insert(method.into(), Box::new(handler));
        self
    }

    /// Registers a handler for one-way events targeting `topic`.
    pub fn on_event<F>(&mut self, topic: impl Into<String>, handler: F) -> &mut Self
    where
        F: Fn(&[u8]) + Send + Sync + 'static,
    {
        self.events.insert(topic.into(), Box::new(handler));
        self
    }

    /// Serves envelopes on `conn` until the peer disconnects or an unrecoverable
    /// transport error occurs.
    pub fn handle_connection(&self, mut conn: IpcConnection) {
        while let Ok(bytes) = conn.recv_frame() {
            let Ok(env) = Envelope::decode(&bytes) else {
                break;
            };
            match env.kind {
                EnvelopeKind::Event => {
                    if let Some(handler) = self.events.get(&env.name) {
                        handler(&env.payload);
                    }
                }
                EnvelopeKind::Request => {
                    let reply = match self.requests.get(&env.name) {
                        Some(handler) => match handler(&env.payload) {
                            Ok(payload) => Envelope {
                                kind: EnvelopeKind::ResponseOk,
                                correlation_id: env.correlation_id,
                                name: env.name,
                                payload,
                            },
                            Err(message) => Envelope {
                                kind: EnvelopeKind::ResponseErr,
                                correlation_id: env.correlation_id,
                                name: env.name,
                                payload: message.into_bytes(),
                            },
                        },
                        None => Envelope {
                            kind: EnvelopeKind::ResponseErr,
                            correlation_id: env.correlation_id,
                            name: env.name.clone(),
                            payload: format!("unknown method `{}`", env.name).into_bytes(),
                        },
                    };
                    let Ok(wire) = reply.encode() else {
                        break;
                    };
                    if conn.send_frame(&wire).is_err() {
                        break;
                    }
                }
                EnvelopeKind::ResponseOk | EnvelopeKind::ResponseErr => {}
            }
        }
    }
}

/// Default per-subscriber queue capacity for [`PubSubBroker`].
pub const DEFAULT_PUBSUB_QUEUE_CAPACITY: usize = 128;

/// Bounded topic pub-sub broker for fan-out messaging.
///
/// Each subscriber has a bounded queue (`max_queue_len`); when full, the oldest
/// unread message is evicted and `dropped` is incremented so slow consumers
/// never cause unbounded memory growth.
#[derive(Clone, Debug)]
pub struct PubSubBroker {
    inner: Arc<PubSubInner>,
}

#[derive(Debug)]
struct PubSubInner {
    max_queue_len: usize,
    next_sub_id: AtomicU64,
    topics: Mutex<HashMap<String, Vec<Arc<SubscriberQueue>>>>,
}

#[derive(Debug)]
struct SubscriberQueue {
    id: u64,
    max_len: usize,
    state: Mutex<QueueState>,
    available: Condvar,
}

#[derive(Debug)]
struct QueueState {
    items: VecDeque<Vec<u8>>,
    dropped: usize,
    closed: bool,
}

/// Receiving end of a [`PubSubBroker`] topic subscription.
#[derive(Debug)]
pub struct SubscriptionReceiver {
    topic: String,
    queue: Arc<SubscriberQueue>,
    broker: Arc<PubSubInner>,
}

impl Default for PubSubBroker {
    fn default() -> Self {
        Self::new(DEFAULT_PUBSUB_QUEUE_CAPACITY)
    }
}

impl PubSubBroker {
    /// Creates a new broker with the given per-subscriber queue capacity
    /// (clamped to at least `1`).
    #[must_use]
    pub fn new(max_queue_len: usize) -> Self {
        Self {
            inner: Arc::new(PubSubInner {
                max_queue_len: max_queue_len.max(1),
                next_sub_id: AtomicU64::new(1),
                topics: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Subscribes to `topic` and returns a bounded [`SubscriptionReceiver`].
    #[must_use]
    pub fn subscribe(&self, topic: impl Into<String>) -> SubscriptionReceiver {
        let topic = topic.into();
        let id = self.inner.next_sub_id.fetch_add(1, Ordering::Relaxed);
        let queue = Arc::new(SubscriberQueue {
            id,
            max_len: self.inner.max_queue_len,
            state: Mutex::new(QueueState {
                items: VecDeque::new(),
                dropped: 0,
                closed: false,
            }),
            available: Condvar::new(),
        });
        if let Ok(mut topics) = self.inner.topics.lock() {
            topics
                .entry(topic.clone())
                .or_default()
                .push(Arc::clone(&queue));
        }
        SubscriptionReceiver {
            topic,
            queue,
            broker: Arc::clone(&self.inner),
        }
    }

    /// Publishes `payload` to all current subscribers of `topic`, returning the
    /// number of subscribers notified.
    #[must_use]
    pub fn publish(&self, topic: &str, payload: &[u8]) -> usize {
        let subscribers: Vec<Arc<SubscriberQueue>> = self
            .inner
            .topics
            .lock()
            .ok()
            .and_then(|topics| topics.get(topic).cloned())
            .unwrap_or_default();

        let mut delivered = 0;
        for sub in subscribers {
            if let Ok(mut state) = sub.state.lock()
                && !state.closed
            {
                if state.items.len() >= sub.max_len {
                    let _ = state.items.pop_front();
                    state.dropped += 1;
                }
                state.items.push_back(payload.to_vec());
                sub.available.notify_one();
                delivered += 1;
            }
        }
        delivered
    }
}

impl SubscriptionReceiver {
    /// Returns the topic name this receiver is subscribed to.
    #[must_use]
    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// Returns the number of oldest messages evicted because this subscriber's
    /// queue reached capacity.
    #[must_use]
    pub fn dropped_count(&self) -> usize {
        self.queue
            .state
            .lock()
            .map_or(0, |state| state.dropped)
    }

    /// Returns the next queued message without blocking.
    #[must_use]
    pub fn try_recv(&self) -> Option<Vec<u8>> {
        self.queue
            .state
            .lock()
            .ok()
            .and_then(|mut state| state.items.pop_front())
    }

    /// Waits up to `timeout` for the next message on this topic.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Timeout`] if no message arrives before `timeout`, or
    /// [`IpcError::ChannelClosed`] if the queue is closed.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Vec<u8>, IpcError> {
        let mut state = self
            .queue
            .state
            .lock()
            .map_err(|_| IpcError::ChannelClosed)?;
        if let Some(msg) = state.items.pop_front() {
            return Ok(msg);
        }
        if state.closed {
            return Err(IpcError::ChannelClosed);
        }
        let (mut state, _) = self
            .queue
            .available
            .wait_timeout(state, timeout)
            .map_err(|_| IpcError::ChannelClosed)?;
        if let Some(msg) = state.items.pop_front() {
            Ok(msg)
        } else if state.closed {
            Err(IpcError::ChannelClosed)
        } else {
            Err(IpcError::Timeout)
        }
    }
}

impl Drop for SubscriptionReceiver {
    fn drop(&mut self) {
        if let Ok(mut state) = self.queue.state.lock() {
            state.closed = true;
            self.queue.available.notify_all();
        }
        if let Ok(mut topics) = self.broker.topics.lock()
            && let Some(list) = topics.get_mut(&self.topic)
        {
            list.retain(|q| q.id != self.queue.id);
            if list.is_empty() {
                topics.remove(&self.topic);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::{
        address::IpcEndpoint,
        transport::{IpcClient, IpcServer, ServerConfig},
    };

    #[test]
    fn rpc_request_response_and_events_over_in_memory_transport() {
        let endpoint = IpcEndpoint::in_memory();
        let events_seen = Arc::new(AtomicUsize::new(0));
        let events_ref = Arc::clone(&events_seen);

        let mut router = RpcRouter::new();
        router.on_request("double", |payload| {
            let text = std::str::from_utf8(payload).map_err(|e| e.to_string())?;
            let value: i64 = text.parse().map_err(|e: std::num::ParseIntError| e.to_string())?;
            Ok((value * 2).to_string().into_bytes())
        });
        router.on_event("ping", move |_| {
            events_ref.fetch_add(1, Ordering::SeqCst);
        });
        let router = Arc::new(router);

        let server = IpcServer::bind(
            &endpoint,
            ServerConfig::default().with_accept_poll_interval(Duration::from_millis(5)),
        )
        .expect("binds");
        let _handle = server.serve(move |conn| router.handle_connection(conn));

        let mut client = RpcClient::new(IpcClient::connect(&endpoint).expect("connects"));
        client.send_event("ping", b"hi").expect("event");
        let reply = client
            .request("double", b"21", Duration::from_secs(1))
            .expect("request");
        assert_eq!(reply, b"42");

        let err = client
            .request("missing", b"", Duration::from_secs(1))
            .unwrap_err();
        assert!(matches!(err, IpcError::Remote(_)));
        assert_eq!(events_seen.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn pubsub_broker_enforces_bounded_queue() {
        let broker = PubSubBroker::new(2);
        let sub = broker.subscribe("docs");
        assert_eq!(broker.publish("docs", b"a"), 1);
        assert_eq!(broker.publish("docs", b"b"), 1);
        assert_eq!(broker.publish("docs", b"c"), 1);

        assert_eq!(sub.dropped_count(), 1);
        assert_eq!(sub.try_recv().as_deref(), Some(b"b".as_slice()));
        assert_eq!(sub.try_recv().as_deref(), Some(b"c".as_slice()));
        assert_eq!(sub.try_recv(), None);
    }
}
