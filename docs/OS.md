# Desktop OS services (`drawen-os`)

`drawen-os` provides cross-platform desktop system services that live outside
the window event loop: standard application directories, streaming child
processes, host environment metadata, and opt-in integrations for opening
URLs/files, filesystem watching, OS trash, system secrets, autostart, sleep
inhibition / power status, and on-demand system resource snapshots.

Every heavy platform integration is gated behind its own Cargo feature so
minimal and headless applications keep a lean dependency graph.

```text
cargo add drawen-os
# or through the drawen facade (opt-in, not in default features):
drawen = { version = "0.7", features = ["os", "os-watch", "os-open"] }
```

## Features

| Feature | Facade feature | Default | Module | What it provides |
| --- | --- | --- | --- | --- |
| *(base)* | `os` | always | `paths`, `process`, `env` | Zero external deps beyond `drawen-tasks` |
| `open` | `os-open` | no | `open` | Open URLs/files, reveal in file manager |
| `fs-watch` | `os-watch` | no | `fs_watch` | Native FS watcher (`notify`) with debouncing & `UiDispatcher` batches |
| `trash` | `os-trash` | no | `trash` | Move files/folders to the OS trash |
| `secrets` | `os-secrets` | no | `secrets` | Secret Service / Keychain / Credential Manager |
| `autostart` | `os-autostart` | no | `autostart` | `.desktop` / `LaunchAgent` / Registry `Run` |
| `power` | `os-power` | no | `power` | RAII `SleepInhibitor` + on-demand `PowerStatus` |
| `system-info` | `os-system-info` | no | `system_info` | On-demand CPU, memory, and disk snapshots |
| `all` | `os-all` | no | all above | Convenience umbrella feature |

## Headless testability

Every service defines a trait alongside a deterministic `Memory*` (and where
appropriate `Noop*`) implementation so application logic can be tested without
touching the real filesystem, keyring, browser, or OS power daemon:

| Contract | Native implementation | Test double |
| --- | --- | --- |
| `AppPaths` | `SystemAppPaths` | `MemoryAppPaths` |
| `ProcessRunner` | `SystemProcessRunner` | `MemoryProcessRunner` |
| `SystemEnv` | `NativeSystemEnv` | `MemorySystemEnv` |
| `SystemOpener` | `NativeOpener` | `MemoryOpener`, `NoopOpener` |
| *(watcher)* | `FsWatcher` | `MemoryFsWatcher` |
| `Trash` | `SystemTrash` | `MemoryTrash`, `NoopTrash` |
| `SecretStore` | `SystemSecretStore` | `MemorySecretStore`, `NoopSecretStore` |
| `AutostartManager` | `SystemAutostart` | `MemoryAutostart` |
| `PowerService` | `SystemPowerService` | `MemoryPowerService` |
| `SystemInfoProvider` | `NativeSystemInfo` | `MemorySystemInfo` |

## Standard application paths

```rust
use drawen_os::{AppId, AppPaths, SystemAppPaths};

let id = AppId::new("drawen-studio")?.with_organization("Drawen")?;
let paths = SystemAppPaths::resolve(&id)?;
let config_file = paths.config_dir().join("settings.toml");
let cache_dir = paths.cache_dir();
```

`SystemAppPaths` follows XDG Base Directory variables on Linux/BSD,
`~/Library/{Application Support,Caches,Logs}` on macOS, and `%APPDATA%` /
`%LOCALAPPDATA%` on Windows.

## Streaming child processes to the UI thread

Never call `ProcessHandle::wait` on the UI thread. Spawn through
`SystemProcessRunner` with a `UiSender<ProcessEvent>` and drain events in
`window_event` (or via `RuntimeApp::with_dispatcher`):

```rust
use drawen::tasks::UiDispatcher;
use drawen_os::{ProcessEvent, ProcessRunner, ProcessSpec, SystemProcessRunner};

let (dispatcher, sender) = UiDispatcher::<ProcessEvent>::unbound();
let spec = ProcessSpec::new("cargo")
    .args(["test", "--workspace"])
    .kill_on_drop(true);

let handle = SystemProcessRunner::new().spawn(&spec, sender)?;
// Later, from a Cancel button on the UI thread:
handle.cancel();
```

Line mode caps each line at `DEFAULT_MAX_LINE_BYTES` (64 KiB) so a noisy child
cannot cause unbounded memory growth. Dropping `ProcessHandle` terminates a
running child when `kill_on_drop` is enabled and joins its reader threads.

## Debounced filesystem watching

```rust
use std::{path::Path, time::Duration};
use drawen::tasks::UiDispatcher;
use drawen_os::{FsWatchBatch, FsWatchConfig, FsWatcher};

let (dispatcher, sender) = UiDispatcher::<FsWatchBatch>::unbound();
let mut watcher = FsWatcher::start(
    FsWatchConfig::default()
        .with_debounce(Duration::from_millis(120))
        .with_max_batch_events(512),
    sender,
)?;
watcher.watch(Path::new("./project"), true)?;
```

`FsWatcher` uses OS-native notifications (`inotify`, `FSEvents`,
`ReadDirectoryChangesW`) with zero polling. Its single debounce thread sleeps
on a channel when idle, coalesces bursts into a bounded `FsWatchBatch`
(reporting any overflow in `batch.dropped`), and exits cleanly when `FsWatcher`
is dropped. See `crates/drawen-os/examples/file_watcher.rs`.

## Sleep inhibition, secrets, and on-demand snapshots

- **Sleep inhibition**: `PowerService::inhibit` returns an RAII
  `SleepInhibitor` (for example while a `VideoPlayer` is playing). Dropping the
  token immediately releases the OS lock. `power_status()` reads battery/AC
  state on demand with no background polling.
- **Secrets**: `SecretStore` (`set_secret`, `get_secret`, `delete_secret`) is
  blocking I/O — run calls on a `drawen::tasks::TaskPool` worker and deliver
  results via `UiDispatcher`.
- **System info**: `NativeSystemInfo::snapshot()` queries CPU, memory, and
  mounted disks only when asked; it spawns no background threads.
