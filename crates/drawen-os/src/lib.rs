//! Cross-platform desktop OS services outside Drawen's window event loop.
//!
//! `drawen-os` keeps the default dependency graph minimal:
//!
//! ## Base layer (always available)
//!
//! - [`paths`]: standard per-application directories ([`AppPaths`],
//!   [`SystemAppPaths`], [`MemoryAppPaths`]).
//! - [`process`]: child process execution with background stdout/stderr
//!   streaming into `drawen-tasks::UiSender` ([`ProcessRunner`],
//!   [`SystemProcessRunner`], [`MemoryProcessRunner`]).
//! - [`mod@env`]: plain-data OS/architecture/locale/desktop snapshots
//!   ([`SystemEnv`], [`NativeSystemEnv`], [`MemorySystemEnv`]).
//!
//! ## Opt-in feature modules
//!
//! - `open` → [`open`]: open URLs, files, and reveal items in the file manager.
//! - `fs-watch` → [`fs_watch`]: native filesystem watching with debouncing and
//!   bounded [`FsWatchBatch`] delivery into `UiSender`.
//! - `trash` → [`trash`]: move files and folders to the OS trash.
//! - `secrets` → [`secrets`]: system credential store (Secret Service,
//!   Keychain, Credential Manager).
//! - `autostart` → [`autostart`]: login autostart registration (`.desktop`,
//!   `LaunchAgent`, Registry `Run`).
//! - `power` → [`power`]: RAII [`SleepInhibitor`] and on-demand [`PowerStatus`].
//! - `system-info` → [`system_info`]: on-demand CPU, memory, and disk
//!   snapshots.

#[cfg(feature = "autostart")]
pub mod autostart;
pub mod env;
pub mod error;
#[cfg(feature = "fs-watch")]
pub mod fs_watch;
#[cfg(feature = "open")]
pub mod open;
pub mod paths;
#[cfg(feature = "power")]
pub mod power;
pub mod process;
#[cfg(feature = "secrets")]
pub mod secrets;
#[cfg(feature = "system-info")]
pub mod system_info;
#[cfg(feature = "trash")]
pub mod trash;

#[cfg(feature = "autostart")]
pub use autostart::{AutostartEntry, AutostartManager, MemoryAutostart, SystemAutostart};
pub use env::{Arch, MemorySystemEnv, NativeSystemEnv, OsKind, SystemEnv, SystemEnvSnapshot};
pub use error::OsError;
#[cfg(feature = "fs-watch")]
pub use fs_watch::{
    DEFAULT_FS_DEBOUNCE, DEFAULT_MAX_BATCH_EVENTS, FsEvent, FsEventKind, FsWatchBatch,
    FsWatchConfig, FsWatcher, MemoryFsWatcher,
};
#[cfg(feature = "open")]
pub use open::{MemoryOpener, NativeOpener, NoopOpener, OpenAction, SystemOpener};
pub use paths::{AppId, AppPaths, MemoryAppPaths, SystemAppPaths};
#[cfg(feature = "power")]
pub use power::{
    BatteryState, InhibitMode, InhibitReason, MemoryPowerService, PowerService, PowerSource,
    PowerStatus, SleepInhibitor, SystemPowerService,
};
pub use process::{
    DEFAULT_CHUNK_BYTES, DEFAULT_MAX_LINE_BYTES, ExitStatusSnapshot, MemoryProcessRunner,
    ProcessEvent, ProcessHandle, ProcessRunner, ProcessSpec, StreamMode, SystemProcessRunner,
};
#[cfg(feature = "secrets")]
pub use secrets::{MemorySecretStore, NoopSecretStore, SecretStore, SystemSecretStore};
#[cfg(feature = "system-info")]
pub use system_info::{
    DiskSnapshot, MemorySystemInfo, NativeSystemInfo, SystemInfoProvider, SystemInfoSnapshot,
};
#[cfg(feature = "trash")]
pub use trash::{MemoryTrash, NoopTrash, SystemTrash, Trash};
