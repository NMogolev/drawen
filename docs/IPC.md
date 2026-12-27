# Local inter-process communication (`drawen-ipc`)

`drawen-ipc` is Drawen's synchronous, thread-based local IPC crate. It provides
safe local endpoint resolution (Unix domain sockets and Windows named pipes),
bounded length-prefixed framing, one-way events and correlated request-response
RPC, bounded pub-sub, single-instance argument handoff, and a direct bridge into
Drawen's `UiDispatcher`.

```text
cargo add drawen-ipc
# or through the drawen facade (opt-in, not in default features):
drawen = { version = "0.7", features = ["ipc"] }
# with JSON codecs and JSON RPC helpers:
drawen = { version = "0.7", features = ["ipc-json"] }
```

## Features

| Feature | Default | What it enables |
| --- | --- | --- |
| `local` | yes | Unix domain sockets (Linux/macOS) and Windows named pipes via `interprocess` |
| `json` | no | `JsonCodec` and `RpcClient::send_json` / `request_json` via `serde` + `serde_json` |
| `ui` | no (`drawen`'s `ipc` enables it) | `IpcBridge` and `acquire_single_instance_for_ui` over `drawen-tasks::UiDispatcher` |

Use `--no-default-features` for pure in-memory headless builds with zero OS
socket dependencies.

## The pieces

| Module | Key types | Role |
| --- | --- | --- |
| `address` | `IpcEndpoint`, `InMemoryBus` | Safe per-user socket/pipe addressing plus in-memory test bus |
| `framing` | `FrameConfig`, `write_frame`, `read_frame`, `Codec`, `BytesCodec`, `Utf8Codec`, `JsonCodec` | Big-endian `u32` framing with pre-allocation size cap |
| `transport` | `IpcServer`, `IpcServerHandle`, `IpcClient`, `IpcConnection`, `ServerConfig`, `ShutdownHandle` | Bounded accept loop, graceful shutdown on `Drop` |
| `channel` | `Envelope`, `RpcClient`, `RpcRouter`, `PubSubBroker`, `SubscriptionReceiver` | One-way events, correlated RPC with timeout, bounded topic pub-sub |
| `single_instance` | `SingleInstance`, `PrimaryInstance`, `SecondaryInstance`, `HandoffMessage` | Single-instance guard and argv/cwd handoff |
| `ui_bridge` (`ui`) | `IpcBridge`, `acquire_single_instance_for_ui` | Delivers decoded IPC messages to `UiDispatcher` and wakes `WindowWaker` |

## Endpoints and headless testing

`IpcEndpoint::named("com.example.editor")` validates the name (ASCII
alphanumerics plus `.`, `-`, `_`, max 64 bytes, no `..`) and resolves:

- **Linux / macOS**: `$XDG_RUNTIME_DIR/drawen-ipc/<name>.sock` (falling back to
  a per-user directory inside `std::env::temp_dir()`).
- **Windows**: `\\.\pipe\drawen-ipc-<name>`.

In tests, swap in `IpcEndpoint::in_memory()` (or share an `InMemoryBus`). Every
higher-level primitive — `IpcServer`, `IpcClient`, `RpcClient`, `RpcRouter`,
`SingleInstance`, and `IpcBridge` — runs identically without touching the
filesystem or OS sockets.

## Framing and OOM protection

Every message on the wire is a 4-byte big-endian length prefix followed by the
payload. `read_frame` checks the declared length against
`FrameConfig::max_frame_bytes` (default 4 MiB) **before** allocating the buffer,
rejecting oversized or malformed frames with `IpcError::FrameTooLarge`.

## Single-instance handoff into a Drawen window

```rust
use std::time::Duration;
use drawen::{
    ipc::{HandoffMessage, IpcEndpoint, ServerConfig, acquire_single_instance_for_ui},
    tasks::UiDispatcher,
};

let endpoint = IpcEndpoint::named("com.example.notes")?;
let (dispatcher, sender) = UiDispatcher::<HandoffMessage>::unbound();

let _primary_guard = match acquire_single_instance_for_ui(
    &endpoint,
    ServerConfig::default(),
    sender,
)? {
    Ok(server_handle) => server_handle, // Primary instance: keep alive!
    Err(mut secondary) => {
        secondary.handoff(&HandoffMessage::from_current_env(), Duration::from_secs(2))?;
        return Ok(()); // Secondary instance exits after handoff.
    }
};

// Attach `dispatcher` to `RuntimeApp::with_dispatcher(dispatcher, |rt, handoff| { ... })`.
```

When a second copy of the application starts, it detects the active primary,
sends its `args` and `cwd`, waits for the `OK` acknowledgement, and exits. The
primary's `IpcBridge` pushes the `HandoffMessage` into `UiDispatcher`, which
invokes `WindowWaker` so the UI thread opens the requested files on the next
event-loop turn.

## RPC and pub-sub

```rust
use std::{sync::Arc, time::Duration};
use drawen_ipc::{IpcClient, IpcEndpoint, IpcServer, RpcClient, RpcRouter, ServerConfig};

let endpoint = IpcEndpoint::in_memory();
let mut router = RpcRouter::new();
router.on_request("ping", |payload| Ok(payload.to_vec()));
let router = Arc::new(router);

let server = IpcServer::bind(&endpoint, ServerConfig::default())?;
let _handle = server.serve(move |conn| router.handle_connection(conn));

let mut client = RpcClient::new(IpcClient::connect(&endpoint)?);
let reply = client.request("ping", b"hello", Duration::from_secs(1))?;
assert_eq!(reply, b"hello");
```

`PubSubBroker::new(max_queue_len)` bounds each subscriber's queue; when a slow
consumer falls behind, the oldest unread message is evicted and reported via
`SubscriptionReceiver::dropped_count()`.

## Threading and frugality

- No async runtime is required; listeners and connections run on standard OS
  threads and deliver plain owned data to the UI thread through `UiDispatcher`.
- No background threads exist until `IpcServer::serve` or
  `SingleInstance::acquire` is called.
- `ServerConfig::max_connections` caps concurrent connection threads (default
  32), and dropping `IpcServerHandle` signals shutdown, joins the accept thread,
  and removes the Unix socket file.
- See `crates/drawen-ipc/examples/single_instance.rs` for a runnable example.
