//! Native filesystem watching with built-in debouncing, bounded batching, and
//! delivery to [`UiSender`].

use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use drawen_tasks::UiSender;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::error::OsError;

/// Default debounce window for coalescing bursts of filesystem notifications.
pub const DEFAULT_FS_DEBOUNCE: Duration = Duration::from_millis(100);

/// Default maximum number of events retained in a single [`FsWatchBatch`].
pub const DEFAULT_MAX_BATCH_EVENTS: usize = 512;

/// Normalized filesystem change category.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsEventKind {
    /// A file or directory was created.
    Created,
    /// File contents or metadata were modified.
    Modified,
    /// A file or directory was removed.
    Removed,
    /// A file or directory was renamed or moved.
    Renamed,
    /// Any other platform event.
    Other,
}

impl From<EventKind> for FsEventKind {
    fn from(kind: EventKind) -> Self {
        match kind {
            EventKind::Create(_) => Self::Created,
            EventKind::Modify(notify::event::ModifyKind::Name(_)) => Self::Renamed,
            EventKind::Modify(_) => Self::Modified,
            EventKind::Remove(_) => Self::Removed,
            EventKind::Any | EventKind::Access(_) | EventKind::Other => Self::Other,
        }
    }
}

/// One plain-data filesystem notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FsEvent {
    /// Normalized event kind.
    pub kind: FsEventKind,
    /// Affected paths reported by the OS watcher.
    pub paths: Vec<PathBuf>,
}

/// Debounced batch of filesystem events delivered to the UI thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FsWatchBatch {
    /// Coalesced events up to `max_batch_events`.
    pub events: Vec<FsEvent>,
    /// Number of events dropped because the batch reached `max_batch_events`.
    pub dropped: usize,
}

/// Configuration for [`FsWatcher`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FsWatchConfig {
    /// Quiet period after the last raw notification before flushing a batch.
    pub debounce: Duration,
    /// Maximum number of events kept per debounced batch (queue budget).
    pub max_batch_events: usize,
}

impl Default for FsWatchConfig {
    fn default() -> Self {
        Self {
            debounce: DEFAULT_FS_DEBOUNCE,
            max_batch_events: DEFAULT_MAX_BATCH_EVENTS,
        }
    }
}

impl FsWatchConfig {
    /// Sets the debounce quiet period.
    #[must_use]
    pub const fn with_debounce(mut self, debounce: Duration) -> Self {
        self.debounce = debounce;
        self
    }

    /// Sets the maximum number of events kept per batch (clamped to at least
    /// `1`).
    #[must_use]
    pub const fn with_max_batch_events(mut self, max_batch_events: usize) -> Self {
        self.max_batch_events = if max_batch_events == 0 {
            1
        } else {
            max_batch_events
        };
        self
    }
}

enum ControlMsg {
    Event(FsEvent),
    Stop,
}

/// OS-native filesystem watcher (`inotify`, `FSEvents`, `ReadDirectoryChangesW`)
/// with a single idle-sleeping debounce thread that delivers [`FsWatchBatch`]
/// values into a [`UiSender`].
///
/// Dropping `FsWatcher` stops the OS watcher and joins the debounce thread.
pub struct FsWatcher {
    watcher: Option<RecommendedWatcher>,
    tx: mpsc::Sender<ControlMsg>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for FsWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FsWatcher")
            .field("active", &self.watcher.is_some())
            .finish_non_exhaustive()
    }
}

impl FsWatcher {
    /// Starts a new native filesystem watcher with `config`, delivering
    /// debounced [`FsWatchBatch`]es to `sender`.
    ///
    /// No paths are watched until [`Self::watch`] is called.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::Backend`] if the platform watcher cannot be created,
    /// or [`OsError::Io`] if the debounce thread fails to spawn.
    pub fn start(
        config: FsWatchConfig,
        sender: UiSender<FsWatchBatch>,
    ) -> Result<Self, OsError> {
        let (tx, rx) = mpsc::channel::<ControlMsg>();
        let cb_tx = tx.clone();

        let watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if let Ok(event) = res {
                if event.paths.is_empty() {
                    return;
                }
                let converted = FsEvent {
                    kind: FsEventKind::from(event.kind),
                    paths: event.paths,
                };
                let _ = cb_tx.send(ControlMsg::Event(converted));
            }
        })
        .map_err(|err| OsError::Backend(err.to_string()))?;

        let debounce = config.debounce;
        let max_batch = config.max_batch_events.max(1);
        let thread = thread::Builder::new()
            .name(String::from("drawen-os-fswatch"))
            .spawn(move || run_debounce_loop(&rx, &sender, debounce, max_batch))?;

        Ok(Self {
            watcher: Some(watcher),
            tx,
            thread: Some(thread),
        })
    }

    /// Starts watching `path` (recursively when `recursive` is `true`).
    ///
    /// # Errors
    ///
    /// Returns [`OsError::Backend`] if the path does not exist or cannot be
    /// watched.
    pub fn watch(&mut self, path: &Path, recursive: bool) -> Result<(), OsError> {
        let Some(watcher) = self.watcher.as_mut() else {
            return Err(OsError::Cancelled);
        };
        let mode = if recursive {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        watcher
            .watch(path, mode)
            .map_err(|err| OsError::Backend(err.to_string()))
    }

    /// Stops watching `path`.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::Backend`] if `path` is not currently watched.
    pub fn unwatch(&mut self, path: &Path) -> Result<(), OsError> {
        let Some(watcher) = self.watcher.as_mut() else {
            return Err(OsError::Cancelled);
        };
        watcher
            .unwatch(path)
            .map_err(|err| OsError::Backend(err.to_string()))
    }

    /// Stops the watcher and joins the background debounce thread.
    pub fn stop(&mut self) {
        self.watcher.take();
        let _ = self.tx.send(ControlMsg::Stop);
        if let Some(join) = self.thread.take() {
            let _ = join.join();
        }
    }
}

impl Drop for FsWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_debounce_loop(
    rx: &mpsc::Receiver<ControlMsg>,
    sender: &UiSender<FsWatchBatch>,
    debounce: Duration,
    max_batch: usize,
) {
    let mut pending = FsWatchBatch::default();
    let mut flush_at: Option<Instant> = None;

    loop {
        let msg = match flush_at {
            None => match rx.recv() {
                Ok(msg) => Some(msg),
                Err(_) => break,
            },
            Some(deadline) => {
                let now = Instant::now();
                if now >= deadline {
                    if !pending.events.is_empty() {
                        let batch = std::mem::take(&mut pending);
                        if sender.send(batch).is_err() {
                            break;
                        }
                    }
                    flush_at = None;
                    continue;
                }
                match rx.recv_timeout(deadline - now) {
                    Ok(msg) => Some(msg),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        };

        match msg {
            Some(ControlMsg::Stop) => break,
            Some(ControlMsg::Event(event)) => {
                if pending.events.len() < max_batch {
                    // Coalesce identical consecutive events.
                    if pending.events.last() != Some(&event) {
                        pending.events.push(event);
                    }
                } else {
                    pending.dropped += 1;
                }
                flush_at = Some(Instant::now() + debounce);
            }
            None => {
                if !pending.events.is_empty() {
                    let batch = std::mem::take(&mut pending);
                    if sender.send(batch).is_err() {
                        break;
                    }
                }
                flush_at = None;
            }
        }
    }
}

/// Headless test double for filesystem watching.
///
/// Injects synthetic [`FsEvent`]s directly into a [`UiSender`] without touching
/// the real filesystem or spawning threads.
#[derive(Clone, Debug)]
pub struct MemoryFsWatcher {
    sender: UiSender<FsWatchBatch>,
    max_batch_events: usize,
}

impl MemoryFsWatcher {
    /// Creates an in-memory watcher bound to `sender`.
    #[must_use]
    pub const fn new(sender: UiSender<FsWatchBatch>, max_batch_events: usize) -> Self {
        Self {
            sender,
            max_batch_events: if max_batch_events == 0 {
                1
            } else {
                max_batch_events
            },
        }
    }

    /// Emits a synthetic batch of events, enforcing `max_batch_events`.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::Cancelled`] if the receiving `UiDispatcher` has been
    /// dropped.
    pub fn emit(&self, events: Vec<FsEvent>) -> Result<(), OsError> {
        let total = events.len();
        let kept: Vec<FsEvent> = events.into_iter().take(self.max_batch_events).collect();
        let dropped = total.saturating_sub(kept.len());
        self.sender
            .send(FsWatchBatch {
                events: kept,
                dropped,
            })
            .map_err(|_| OsError::Cancelled)
    }
}

#[cfg(test)]
mod tests {
    use drawen_tasks::UiDispatcher;

    use super::*;

    #[test]
    fn memory_fs_watcher_enforces_batch_budget() {
        let (dispatcher, sender) = UiDispatcher::unbound();
        let watcher = MemoryFsWatcher::new(sender, 2);
        watcher
            .emit(vec![
                FsEvent {
                    kind: FsEventKind::Created,
                    paths: vec![PathBuf::from("a.txt")],
                },
                FsEvent {
                    kind: FsEventKind::Modified,
                    paths: vec![PathBuf::from("b.txt")],
                },
                FsEvent {
                    kind: FsEventKind::Removed,
                    paths: vec![PathBuf::from("c.txt")],
                },
            ])
            .expect("emits");

        let batches = dispatcher.drain();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].events.len(), 2);
        assert_eq!(batches[0].dropped, 1);
    }

    #[test]
    fn native_fs_watcher_detects_file_creation_and_debounces() {
        let dir = std::env::temp_dir().join(format!(
            "drawen-os-fswatch-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

        let (dispatcher, sender) = UiDispatcher::unbound();
        let mut watcher = FsWatcher::start(
            FsWatchConfig::default().with_debounce(Duration::from_millis(30)),
            sender,
        )
        .expect("starts watcher");
        watcher.watch(&dir, false).expect("watches dir");

        let file = dir.join("hello.txt");
        std::fs::write(&file, b"hello").expect("writes file");

        let mut saw_file = false;
        for _ in 0..40 {
            for batch in dispatcher.drain() {
                if batch
                    .events
                    .iter()
                    .any(|e| e.paths.iter().any(|p| p.ends_with("hello.txt")))
                {
                    saw_file = true;
                }
            }
            if saw_file {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }

        watcher.stop();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(saw_file, "expected watcher to report hello.txt");
    }
}
