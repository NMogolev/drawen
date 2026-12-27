//! Child process execution with background stdout/stderr streaming into
//! [`UiSender`] and cooperative/hard cancellation.

use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

use drawen_tasks::{CancellationToken, UiSender};

use crate::error::OsError;

/// Default maximum byte length of a single streamed line before splitting
/// (64 KiB) to guard against unbounded allocations.
pub const DEFAULT_MAX_LINE_BYTES: usize = 64 * 1024;

/// Default chunk size when streaming in [`StreamMode::Chunks`] mode (8 KiB).
pub const DEFAULT_CHUNK_BYTES: usize = 8 * 1024;

/// How child stdout/stderr streams are delivered as [`ProcessEvent`] values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamMode {
    /// Split output on `\n` (trimming trailing `\r`), capping each line at
    /// `max_line_bytes`.
    Lines {
        /// Maximum bytes buffered for a single line before emitting a chunk.
        max_line_bytes: usize,
    },
    /// Deliver raw byte chunks up to `max_chunk_bytes`.
    Chunks {
        /// Maximum bytes per emitted chunk.
        max_chunk_bytes: usize,
    },
}

impl Default for StreamMode {
    fn default() -> Self {
        Self::Lines {
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
        }
    }
}

/// Specification for launching a child process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessSpec {
    /// Executable name or path.
    pub program: PathBuf,
    /// Command-line arguments.
    pub args: Vec<String>,
    /// Optional working directory.
    pub cwd: Option<PathBuf>,
    /// Environment variable overrides.
    pub env: BTreeMap<String, String>,
    /// When `true`, clears inherited environment variables before applying
    /// `env`.
    pub clear_env: bool,
    /// Output streaming mode.
    pub stream_mode: StreamMode,
    /// When `true`, dropping [`ProcessHandle`] kills a still-running child.
    pub kill_on_drop: bool,
}

impl ProcessSpec {
    /// Creates a new specification for `program`.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
            clear_env: false,
            stream_mode: StreamMode::default(),
            kill_on_drop: true,
        }
    }

    /// Appends a single command-line argument.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Appends multiple command-line arguments.
    #[must_use]
    pub fn args(mut self, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Sets the working directory for the child process.
    #[must_use]
    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    /// Inserts an environment variable for the child process.
    #[must_use]
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(key.into(), value.into());
        self
    }

    /// Controls whether inherited environment variables are cleared.
    #[must_use]
    pub const fn clear_env(mut self, clear: bool) -> Self {
        self.clear_env = clear;
        self
    }

    /// Sets the output streaming mode.
    #[must_use]
    pub const fn stream_mode(mut self, mode: StreamMode) -> Self {
        self.stream_mode = mode;
        self
    }

    /// Sets whether dropping [`ProcessHandle`] terminates a running child.
    #[must_use]
    pub const fn kill_on_drop(mut self, kill: bool) -> Self {
        self.kill_on_drop = kill;
        self
    }
}

/// Plain-data snapshot of a child process exit status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExitStatusSnapshot {
    /// Numeric exit code if the process exited normally.
    pub code: Option<i32>,
    /// `true` when the process exited with status `0`.
    pub success: bool,
}

impl ExitStatusSnapshot {
    /// Convenience constructor for a normal exit code.
    #[must_use]
    pub const fn from_code(code: i32) -> Self {
        Self {
            code: Some(code),
            success: code == 0,
        }
    }
}

/// Plain-data event streamed from a running child process to the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProcessEvent {
    /// A line read from stdout (when using [`StreamMode::Lines`]).
    StdoutLine(String),
    /// A line read from stderr (when using [`StreamMode::Lines`]).
    StderrLine(String),
    /// A raw chunk read from stdout (when using [`StreamMode::Chunks`]).
    StdoutChunk(Vec<u8>),
    /// A raw chunk read from stderr (when using [`StreamMode::Chunks`]).
    StderrChunk(Vec<u8>),
    /// The child process terminated with the given exit status.
    Exited(ExitStatusSnapshot),
    /// An error occurred while reading output or waiting for the child.
    Error(String),
}

/// Handle to a running (or simulated) child process.
///
/// Never call [`Self::wait`] on the UI thread; instead let [`ProcessEvent`]
/// values arrive through `UiDispatcher` and poll [`Self::is_finished`] or call
/// [`Self::kill`] / [`Self::cancel`].
pub struct ProcessHandle {
    pid: Option<u32>,
    token: CancellationToken,
    finished: Arc<AtomicBool>,
    kill_on_drop: bool,
    child: Option<Arc<Mutex<Child>>>,
    wait_thread: Option<JoinHandle<Result<ExitStatusSnapshot, OsError>>>,
}

impl std::fmt::Debug for ProcessHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessHandle")
            .field("pid", &self.pid)
            .field("is_finished", &self.is_finished())
            .field("kill_on_drop", &self.kill_on_drop)
            .finish_non_exhaustive()
    }
}

impl ProcessHandle {
    /// Returns the OS process identifier, if available (`None` for in-memory
    /// test processes).
    #[must_use]
    pub const fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Returns the [`CancellationToken`] associated with this process.
    #[must_use]
    pub fn cancellation_token(&self) -> CancellationToken {
        self.token.clone()
    }

    /// Returns `true` once the child process has exited and its reader threads
    /// have finished.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    /// Requests cancellation and attempts to terminate the child process.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::Io`] if terminating the OS child fails for a reason
    /// other than it having already exited.
    pub fn kill(&self) -> Result<(), OsError> {
        self.token.cancel();
        if let Some(child) = &self.child
            && let Ok(mut guard) = child.lock()
        {
            match guard.kill() {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::InvalidInput => {}
                Err(err) => return Err(OsError::from(err)),
            }
        }
        Ok(())
    }

    /// Requests cancellation (alias for ignoring [`Self::kill`] errors).
    pub fn cancel(&self) {
        let _ = self.kill();
    }

    /// Blocks until the child process exits and all output has been delivered.
    ///
    /// Do **not** call this on Drawen's UI thread.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::Io`] or [`OsError::Backend`] if waiting fails.
    pub fn wait(mut self) -> Result<ExitStatusSnapshot, OsError> {
        if let Some(join) = self.wait_thread.take() {
            join.join()
                .map_err(|_| OsError::Backend("process waiter thread panicked".into()))?
        } else {
            Ok(ExitStatusSnapshot::from_code(0))
        }
    }
}

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        if self.kill_on_drop && !self.is_finished() {
            let _ = self.kill();
        }
        if let Some(join) = self.wait_thread.take() {
            let _ = join.join();
        }
    }
}

/// Trait for spawning child processes that stream [`ProcessEvent`] values to a
/// [`UiSender`].
pub trait ProcessRunner: Send + Sync {
    /// Starts `spec` on background threads and delivers output and exit events
    /// to `sender`.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::Io`], [`OsError::NotFound`], or
    /// [`OsError::PermissionDenied`] if the process cannot be spawned.
    fn spawn(
        &self,
        spec: &ProcessSpec,
        sender: UiSender<ProcessEvent>,
    ) -> Result<ProcessHandle, OsError>;
}

/// Native OS [`ProcessRunner`] backed by [`std::process::Command`].
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemProcessRunner;

impl SystemProcessRunner {
    /// Creates a new native process runner.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl ProcessRunner for SystemProcessRunner {
    fn spawn(
        &self,
        spec: &ProcessSpec,
        sender: UiSender<ProcessEvent>,
    ) -> Result<ProcessHandle, OsError> {
        if spec.program.as_os_str().is_empty() {
            return Err(OsError::InvalidInput("program path cannot be empty".into()));
        }
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(cwd) = &spec.cwd {
            cmd.current_dir(cwd);
        }
        if spec.clear_env {
            cmd.env_clear();
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }

        let mut child = cmd.spawn()?;
        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let child = Arc::new(Mutex::new(child));
        let token = CancellationToken::new();
        let finished = Arc::new(AtomicBool::new(false));
        let mode = spec.stream_mode;

        let out_handle = stdout.map(|pipe| {
            let sender = sender.clone();
            let token = token.clone();
            thread::Builder::new()
                .name(format!("drawen-proc-out-{pid}"))
                .spawn(move || pump_stream(pipe, true, mode, &sender, &token))
                .ok()
        });
        let err_handle = stderr.map(|pipe| {
            let sender = sender.clone();
            let token = token.clone();
            thread::Builder::new()
                .name(format!("drawen-proc-err-{pid}"))
                .spawn(move || pump_stream(pipe, false, mode, &sender, &token))
                .ok()
        });

        let wait_child = Arc::clone(&child);
        let wait_finished = Arc::clone(&finished);
        let wait_thread = thread::Builder::new()
            .name(format!("drawen-proc-wait-{pid}"))
            .spawn(move || {
                if let Some(Some(h)) = out_handle {
                    let _ = h.join();
                }
                if let Some(Some(h)) = err_handle {
                    let _ = h.join();
                }
                let result = wait_child
                    .lock()
                    .map_err(|_| OsError::Backend("child process lock poisoned".into()))
                    .and_then(|mut guard| {
                        let status = guard.wait()?;
                        Ok(ExitStatusSnapshot {
                            code: status.code(),
                            success: status.success(),
                        })
                    });
                wait_finished.store(true, Ordering::Release);
                match &result {
                    Ok(snapshot) => {
                        let _ = sender.send(ProcessEvent::Exited(*snapshot));
                    }
                    Err(err) => {
                        let _ = sender.send(ProcessEvent::Error(err.to_string()));
                    }
                }
                result
            })?;

        Ok(ProcessHandle {
            pid: Some(pid),
            token,
            finished,
            kill_on_drop: spec.kill_on_drop,
            child: Some(child),
            wait_thread: Some(wait_thread),
        })
    }
}

fn pump_stream<R: Read>(
    reader: R,
    is_stdout: bool,
    mode: StreamMode,
    sender: &UiSender<ProcessEvent>,
    token: &CancellationToken,
) {
    match mode {
        StreamMode::Lines { max_line_bytes } => {
            let cap = max_line_bytes.max(64);
            let mut buf_reader = BufReader::new(reader);
            let mut line_bytes = Vec::new();
            loop {
                if token.is_cancelled() {
                    break;
                }
                line_bytes.clear();
                let mut total = 0usize;
                let mut eof = false;
                loop {
                    let available = match buf_reader.fill_buf() {
                        Ok([]) => {
                            eof = true;
                            break;
                        }
                        Ok(buf) => buf,
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(err) => {
                            let _ = sender.send(ProcessEvent::Error(err.to_string()));
                            return;
                        }
                    };
                    if let Some(pos) = available.iter().position(|&b| b == b'\n') {
                        let take = pos.min(cap.saturating_sub(total));
                        line_bytes.extend_from_slice(&available[..take]);
                        buf_reader.consume(pos + 1);
                        break;
                    }
                    let remaining = cap.saturating_sub(total);
                    let take = available.len().min(remaining);
                    line_bytes.extend_from_slice(&available[..take]);
                    buf_reader.consume(take);
                    total += take;
                    if total >= cap {
                        break;
                    }
                }
                if eof && line_bytes.is_empty() {
                    break;
                }
                if line_bytes.last() == Some(&b'\r') {
                    line_bytes.pop();
                }
                let text = String::from_utf8_lossy(&line_bytes).into_owned();
                let event = if is_stdout {
                    ProcessEvent::StdoutLine(text)
                } else {
                    ProcessEvent::StderrLine(text)
                };
                if sender.send(event).is_err() {
                    break;
                }
                if eof {
                    break;
                }
            }
        }
        StreamMode::Chunks { max_chunk_bytes } => {
            let cap = max_chunk_bytes.max(64);
            let mut reader = reader;
            let mut buf = vec![0u8; cap];
            loop {
                if token.is_cancelled() {
                    break;
                }
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let chunk = buf[..n].to_vec();
                        let event = if is_stdout {
                            ProcessEvent::StdoutChunk(chunk)
                        } else {
                            ProcessEvent::StderrChunk(chunk)
                        };
                        if sender.send(event).is_err() {
                            break;
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(err) => {
                        let _ = sender.send(ProcessEvent::Error(err.to_string()));
                        break;
                    }
                }
            }
        }
    }
}

/// Deterministic in-memory [`ProcessRunner`] for headless tests.
///
/// Records every spawned [`ProcessSpec`] and replays preconfigured
/// [`ProcessEvent`] sequences directly into the provided [`UiSender`].
#[derive(Clone, Debug, Default)]
pub struct MemoryProcessRunner {
    inner: Arc<Mutex<MemoryProcessState>>,
}

#[derive(Debug, Default)]
struct MemoryProcessState {
    spawned: Vec<ProcessSpec>,
    scripted: Vec<ProcessEvent>,
    exit_status: Option<ExitStatusSnapshot>,
}

impl MemoryProcessRunner {
    /// Creates an empty in-memory process runner that exits with code `0`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures the events emitted whenever [`ProcessRunner::spawn`] is
    /// called.
    pub fn set_script(&self, events: Vec<ProcessEvent>, exit_status: ExitStatusSnapshot) {
        if let Ok(mut state) = self.inner.lock() {
            state.scripted = events;
            state.exit_status = Some(exit_status);
        }
    }

    /// Returns all [`ProcessSpec`] values passed to [`ProcessRunner::spawn`].
    #[must_use]
    pub fn spawned_specs(&self) -> Vec<ProcessSpec> {
        self.inner
            .lock()
            .map_or_else(|_| Vec::new(), |state| state.spawned.clone())
    }
}

impl ProcessRunner for MemoryProcessRunner {
    fn spawn(
        &self,
        spec: &ProcessSpec,
        sender: UiSender<ProcessEvent>,
    ) -> Result<ProcessHandle, OsError> {
        let (events, exit_status) = {
            let mut state = self
                .inner
                .lock()
                .map_err(|_| OsError::Backend("memory process runner lock poisoned".into()))?;
            state.spawned.push(spec.clone());
            (
                state.scripted.clone(),
                state
                    .exit_status
                    .unwrap_or_else(|| ExitStatusSnapshot::from_code(0)),
            )
        };

        for event in events {
            let _ = sender.send(event);
        }
        let _ = sender.send(ProcessEvent::Exited(exit_status));

        let finished = Arc::new(AtomicBool::new(true));
        Ok(ProcessHandle {
            pid: None,
            token: CancellationToken::new(),
            finished,
            kill_on_drop: false,
            child: None,
            wait_thread: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use drawen_tasks::UiDispatcher;

    use super::*;

    #[test]
    fn memory_process_runner_replays_events_to_dispatcher() {
        let runner = MemoryProcessRunner::new();
        runner.set_script(
            vec![
                ProcessEvent::StdoutLine("building...".into()),
                ProcessEvent::StderrLine("warning: unused".into()),
            ],
            ExitStatusSnapshot::from_code(0),
        );

        let (dispatcher, sender) = UiDispatcher::unbound();
        let spec = ProcessSpec::new("cargo").args(["build", "--release"]);
        let handle = runner.spawn(&spec, sender).expect("spawns");
        assert!(handle.is_finished());
        assert_eq!(runner.spawned_specs(), vec![spec]);
        assert_eq!(
            dispatcher.drain(),
            vec![
                ProcessEvent::StdoutLine("building...".into()),
                ProcessEvent::StderrLine("warning: unused".into()),
                ProcessEvent::Exited(ExitStatusSnapshot::from_code(0)),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn system_process_runner_streams_lines_and_exit_code() {
        let (dispatcher, sender) = UiDispatcher::unbound();
        let spec = ProcessSpec::new("sh").args(["-c", "printf 'hello\\nworld\\n'; exit 0"]);
        let handle = SystemProcessRunner::new()
            .spawn(&spec, sender)
            .expect("spawns sh");
        let status = handle.wait().expect("waits");
        assert!(status.success);
        assert_eq!(status.code, Some(0));

        let events = dispatcher.drain();
        assert!(events.contains(&ProcessEvent::StdoutLine("hello".into())));
        assert!(events.contains(&ProcessEvent::StdoutLine("world".into())));
        assert_eq!(
            events.last(),
            Some(&ProcessEvent::Exited(ExitStatusSnapshot::from_code(0)))
        );
    }
}
