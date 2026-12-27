//! Login autostart registration (`.desktop` under `~/.config/autostart` on
//! Linux, `LaunchAgent` `.plist` on macOS, `HKCU\...\Run` on Windows) plus
//! [`MemoryAutostart`] for headless tests.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use crate::error::OsError;

/// Specification for a login autostart entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutostartEntry {
    /// Stable identifier (used as filename stem or registry value name).
    pub app_id: String,
    /// Human-readable application name.
    pub name: String,
    /// Absolute path to the executable to launch at login.
    pub executable: PathBuf,
    /// Optional command-line arguments passed at login.
    pub args: Vec<String>,
    /// Optional short description.
    pub comment: Option<String>,
    /// When `true`, requests a hidden/background launch if supported.
    pub hidden: bool,
}

impl AutostartEntry {
    /// Creates a new autostart entry.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidInput`] if `app_id`, `name`, or `executable`
    /// is empty or `app_id` contains path separators.
    pub fn new(
        app_id: impl Into<String>,
        name: impl Into<String>,
        executable: impl Into<PathBuf>,
    ) -> Result<Self, OsError> {
        let app_id = app_id.into();
        let name = name.into();
        let executable = executable.into();
        validate_app_id(&app_id)?;
        if name.is_empty() {
            return Err(OsError::InvalidInput(
                "autostart name cannot be empty".into(),
            ));
        }
        if executable.as_os_str().is_empty() {
            return Err(OsError::InvalidInput(
                "autostart executable cannot be empty".into(),
            ));
        }
        Ok(Self {
            app_id,
            name,
            executable,
            args: Vec::new(),
            comment: None,
            hidden: false,
        })
    }

    /// Attaches command-line arguments.
    #[must_use]
    pub fn with_args(mut self, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    /// Attaches a short comment/description.
    #[must_use]
    pub fn with_comment(mut self, comment: impl Into<String>) -> Self {
        self.comment = Some(comment.into());
        self
    }

    /// Marks whether the entry should be launched hidden.
    #[must_use]
    pub const fn with_hidden(mut self, hidden: bool) -> Self {
        self.hidden = hidden;
        self
    }
}

fn validate_app_id(app_id: &str) -> Result<(), OsError> {
    if app_id.is_empty()
        || app_id.contains("..")
        || app_id.contains('/')
        || app_id.contains('\\')
        || app_id.contains('\0')
    {
        return Err(OsError::InvalidInput(format!(
            "invalid autostart app_id `{app_id}`"
        )));
    }
    Ok(())
}

/// Contract for managing login autostart entries.
pub trait AutostartManager: Send + Sync {
    /// Registers or updates an autostart entry.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidInput`], [`OsError::Io`], or
    /// [`OsError::Backend`].
    fn enable(&self, entry: &AutostartEntry) -> Result<(), OsError>;

    /// Removes the autostart entry for `app_id` if present.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidInput`], [`OsError::Io`], or
    /// [`OsError::Backend`].
    fn disable(&self, app_id: &str) -> Result<(), OsError>;

    /// Returns `true` if an autostart entry for `app_id` is currently enabled.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidInput`], [`OsError::Io`], or
    /// [`OsError::Backend`].
    fn is_enabled(&self, app_id: &str) -> Result<bool, OsError>;
}

/// Native platform [`AutostartManager`].
#[derive(Clone, Debug, Default)]
pub struct SystemAutostart {
    custom_dir: Option<PathBuf>,
}

impl SystemAutostart {
    /// Creates a native autostart manager using the standard OS location.
    #[must_use]
    pub const fn new() -> Self {
        Self { custom_dir: None }
    }

    /// Creates a manager writing `.desktop` / `.plist` files into `dir` instead
    /// of the user's real autostart directory (useful for integration tests).
    #[must_use]
    pub fn with_directory(dir: impl Into<PathBuf>) -> Self {
        Self {
            custom_dir: Some(dir.into()),
        }
    }

    #[cfg(unix)]
    fn target_dir(&self) -> Result<PathBuf, OsError> {
        if let Some(dir) = &self.custom_dir {
            return Ok(dir.clone());
        }
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| OsError::NotFound("HOME environment variable is not set".into()))?;
        #[cfg(target_os = "macos")]
        {
            Ok(home.join("Library").join("LaunchAgents"))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let config = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(".config"));
            Ok(config.join("autostart"))
        }
    }
}

impl AutostartManager for SystemAutostart {
    fn enable(&self, entry: &AutostartEntry) -> Result<(), OsError> {
        validate_app_id(&entry.app_id)?;
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let dir = self.target_dir()?;
            std::fs::create_dir_all(&dir)?;
            let path = dir.join(format!("{}.desktop", entry.app_id));
            let content = render_desktop_entry(entry);
            std::fs::write(path, content)?;
            Ok(())
        }
        #[cfg(target_os = "macos")]
        {
            let dir = self.target_dir()?;
            std::fs::create_dir_all(&dir)?;
            let path = dir.join(format!("{}.plist", entry.app_id));
            let content = render_launch_agent_plist(entry);
            std::fs::write(path, content)?;
            Ok(())
        }
        #[cfg(windows)]
        {
            let mut cmd_line = format!("\"{}\"", entry.executable.display());
            for arg in &entry.args {
                cmd_line.push(' ');
                cmd_line.push_str(arg);
            }
            let status = std::process::Command::new("reg.exe")
                .args([
                    "add",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                    &entry.app_id,
                    "/t",
                    "REG_SZ",
                    "/d",
                    &cmd_line,
                    "/f",
                ])
                .status()?;
            if status.success() {
                Ok(())
            } else {
                Err(OsError::Backend("reg.exe add failed".into()))
            }
        }
    }

    fn disable(&self, app_id: &str) -> Result<(), OsError> {
        validate_app_id(app_id)?;
        #[cfg(unix)]
        {
            let dir = self.target_dir()?;
            let ext = if cfg!(target_os = "macos") {
                "plist"
            } else {
                "desktop"
            };
            let path = dir.join(format!("{app_id}.{ext}"));
            match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(OsError::from(err)),
            }
        }
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("reg.exe")
                .args([
                    "delete",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                    app_id,
                    "/f",
                ])
                .status()?;
            Ok(())
        }
    }

    fn is_enabled(&self, app_id: &str) -> Result<bool, OsError> {
        validate_app_id(app_id)?;
        #[cfg(unix)]
        {
            let dir = self.target_dir()?;
            let ext = if cfg!(target_os = "macos") {
                "plist"
            } else {
                "desktop"
            };
            Ok(dir.join(format!("{app_id}.{ext}")).exists())
        }
        #[cfg(windows)]
        {
            let status = std::process::Command::new("reg.exe")
                .args([
                    "query",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                    app_id,
                ])
                .status()?;
            Ok(status.success())
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn render_desktop_entry(entry: &AutostartEntry) -> String {
    use std::fmt::Write as _;

    let mut exec = escape_desktop_arg(&entry.executable.to_string_lossy());
    for arg in &entry.args {
        exec.push(' ');
        exec.push_str(&escape_desktop_arg(arg));
    }

    let mut out = String::new();
    out.push_str("[Desktop Entry]\nType=Application\nVersion=1.0\n");
    let _ = writeln!(out, "Name={}", sanitize_line(&entry.name));
    let _ = writeln!(out, "Exec={exec}");
    if let Some(comment) = &entry.comment {
        let _ = writeln!(out, "Comment={}", sanitize_line(comment));
    }
    if entry.hidden {
        out.push_str("X-GNOME-Autostart-enabled=true\nNoDisplay=true\n");
    } else {
        out.push_str("X-GNOME-Autostart-enabled=true\n");
    }
    out
}

#[cfg(all(unix, not(target_os = "macos")))]
fn sanitize_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}

#[cfg(all(unix, not(target_os = "macos")))]
fn escape_desktop_arg(arg: &str) -> String {
    if arg.is_empty()
        || arg
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '\\' | '$' | '`'))
    {
        let mut out = String::from("\"");
        for ch in arg.chars() {
            if matches!(ch, '"' | '\\' | '$' | '`') {
                out.push('\\');
            }
            out.push(ch);
        }
        out.push('"');
        out
    } else {
        arg.to_owned()
    }
}

#[cfg(target_os = "macos")]
fn render_launch_agent_plist(entry: &AutostartEntry) -> String {
    use std::fmt::Write as _;

    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n",
    );
    let _ = writeln!(
        out,
        "  <key>Label</key>\n  <string>{}</string>",
        xml_escape(&entry.app_id)
    );
    out.push_str("  <key>ProgramArguments</key>\n  <array>\n");
    let _ = writeln!(
        out,
        "    <string>{}</string>",
        xml_escape(&entry.executable.to_string_lossy())
    );
    for arg in &entry.args {
        let _ = writeln!(out, "    <string>{}</string>", xml_escape(arg));
    }
    out.push_str("  </array>\n  <key>RunAtLoad</key>\n  <true/>\n</dict>\n</plist>\n");
    out
}

#[cfg(target_os = "macos")]
fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Headless in-memory [`AutostartManager`] for tests.
#[derive(Clone, Debug, Default)]
pub struct MemoryAutostart {
    entries: Arc<Mutex<BTreeMap<String, AutostartEntry>>>,
}

impl MemoryAutostart {
    /// Creates an empty in-memory autostart registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a snapshot of currently enabled entries.
    #[must_use]
    pub fn entries(&self) -> Vec<AutostartEntry> {
        self.entries
            .lock()
            .map_or_else(|_| Vec::new(), |map| map.values().cloned().collect())
    }
}

impl AutostartManager for MemoryAutostart {
    fn enable(&self, entry: &AutostartEntry) -> Result<(), OsError> {
        validate_app_id(&entry.app_id)?;
        let mut map = self
            .entries
            .lock()
            .map_err(|_| OsError::Backend("memory autostart lock poisoned".into()))?;
        map.insert(entry.app_id.clone(), entry.clone());
        Ok(())
    }

    fn disable(&self, app_id: &str) -> Result<(), OsError> {
        validate_app_id(app_id)?;
        let mut map = self
            .entries
            .lock()
            .map_err(|_| OsError::Backend("memory autostart lock poisoned".into()))?;
        map.remove(app_id);
        Ok(())
    }

    fn is_enabled(&self, app_id: &str) -> Result<bool, OsError> {
        validate_app_id(app_id)?;
        let map = self
            .entries
            .lock()
            .map_err(|_| OsError::Backend("memory autostart lock poisoned".into()))?;
        Ok(map.contains_key(app_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_autostart_toggles_entry() {
        let mgr = MemoryAutostart::new();
        let entry = AutostartEntry::new("com.example.demo", "Demo", "/usr/bin/demo")
            .expect("valid")
            .with_args(["--minimized"]);
        assert!(!mgr.is_enabled("com.example.demo").expect("query"));
        mgr.enable(&entry).expect("enable");
        assert!(mgr.is_enabled("com.example.demo").expect("query"));
        mgr.disable("com.example.demo").expect("disable");
        assert!(!mgr.is_enabled("com.example.demo").expect("query"));
    }

    #[cfg(unix)]
    #[test]
    fn system_autostart_writes_and_removes_file_in_custom_dir() {
        let dir =
            std::env::temp_dir().join(format!("drawen-os-autostart-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mgr = SystemAutostart::with_directory(&dir);
        let entry = AutostartEntry::new("drawen-demo", "Drawen Demo", "/usr/bin/drawen-demo")
            .expect("valid")
            .with_args(["--tray"])
            .with_comment("Starts Drawen Demo");

        mgr.enable(&entry).expect("enable");
        assert!(mgr.is_enabled("drawen-demo").expect("enabled"));
        mgr.disable("drawen-demo").expect("disable");
        assert!(!mgr.is_enabled("drawen-demo").expect("disabled"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
