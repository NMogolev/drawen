//! Standard per-application directories (XDG on Linux, Application Support on
//! macOS, Known Folders on Windows) plus [`MemoryAppPaths`] for headless tests.

use std::path::{Path, PathBuf};

use crate::error::OsError;

/// Identifies an application for directory resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppId {
    qualifier: Option<String>,
    organization: Option<String>,
    application: String,
}

impl AppId {
    /// Creates a validated application identifier.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidInput`] if `application` is empty or contains
    /// path separators or `..`.
    pub fn new(application: impl Into<String>) -> Result<Self, OsError> {
        let application = application.into();
        validate_segment(&application, "application")?;
        Ok(Self {
            qualifier: None,
            organization: None,
            application,
        })
    }

    /// Attaches an organization segment (used on Windows and optionally macOS).
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidInput`] if `organization` is empty or invalid.
    pub fn with_organization(mut self, organization: impl Into<String>) -> Result<Self, OsError> {
        let organization = organization.into();
        validate_segment(&organization, "organization")?;
        self.organization = Some(organization);
        Ok(self)
    }

    /// Attaches a reverse-DNS qualifier (for example `"org"` or `"com"`).
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidInput`] if `qualifier` is empty or invalid.
    pub fn with_qualifier(mut self, qualifier: impl Into<String>) -> Result<Self, OsError> {
        let qualifier = qualifier.into();
        validate_segment(&qualifier, "qualifier")?;
        self.qualifier = Some(qualifier);
        Ok(self)
    }

    /// Returns the application name.
    #[must_use]
    pub fn application(&self) -> &str {
        &self.application
    }

    /// Returns the optional organization name.
    #[must_use]
    pub fn organization(&self) -> Option<&str> {
        self.organization.as_deref()
    }

    /// Returns the optional reverse-DNS qualifier.
    #[must_use]
    pub fn qualifier(&self) -> Option<&str> {
        self.qualifier.as_deref()
    }
}

fn validate_segment(value: &str, label: &str) -> Result<(), OsError> {
    if value.is_empty() {
        return Err(OsError::InvalidInput(format!("{label} cannot be empty")));
    }
    if value.contains("..") || value.contains('/') || value.contains('\\') || value.contains('\0') {
        return Err(OsError::InvalidInput(format!(
            "{label} `{value}` contains disallowed path characters"
        )));
    }
    Ok(())
}

/// Standard application directory contract.
pub trait AppPaths: Send + Sync {
    /// Directory for user-editable configuration files.
    fn config_dir(&self) -> PathBuf;
    /// Directory for persistent application data.
    fn data_dir(&self) -> PathBuf;
    /// Directory for non-essential, regenerable cache files.
    fn cache_dir(&self) -> PathBuf;
    /// Directory for persistent UI/session state (window layout, history).
    fn state_dir(&self) -> PathBuf;
    /// Directory for ephemeral runtime files (sockets, locks), if available.
    fn runtime_dir(&self) -> Option<PathBuf>;
    /// Directory for application log files.
    fn logs_dir(&self) -> PathBuf;

    /// Ensures that every standard directory exists on disk.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::Io`] or [`OsError::PermissionDenied`] if directory
    /// creation fails.
    fn ensure_all(&self) -> Result<(), OsError> {
        for dir in [
            self.config_dir(),
            self.data_dir(),
            self.cache_dir(),
            self.state_dir(),
            self.logs_dir(),
        ] {
            std::fs::create_dir_all(&dir)?;
        }
        if let Some(runtime) = self.runtime_dir() {
            std::fs::create_dir_all(&runtime)?;
        }
        Ok(())
    }
}

/// Native platform directory resolver.
///
/// - Linux / BSD: XDG Base Directory Specification (`XDG_CONFIG_HOME`,
///   `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `XDG_STATE_HOME`, `XDG_RUNTIME_DIR`).
/// - macOS: `~/Library/Application Support`, `~/Library/Caches`,
///   `~/Library/Logs`.
/// - Windows: `%APPDATA%` and `%LOCALAPPDATA%`.
#[derive(Clone, Debug)]
pub struct SystemAppPaths {
    config: PathBuf,
    data: PathBuf,
    cache: PathBuf,
    state: PathBuf,
    runtime: Option<PathBuf>,
    logs: PathBuf,
}

impl SystemAppPaths {
    /// Resolves standard directories for `id` from the current OS environment.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::NotFound`] if the user's home / profile directory
    /// cannot be determined.
    pub fn resolve(id: &AppId) -> Result<Self, OsError> {
        #[cfg(target_os = "macos")]
        {
            Self::resolve_macos(id)
        }
        #[cfg(windows)]
        {
            Self::resolve_windows(id)
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            Self::resolve_xdg(id)
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn resolve_xdg(id: &AppId) -> Result<Self, OsError> {
        let home = env_path("HOME")
            .ok_or_else(|| OsError::NotFound("HOME environment variable is not set".into()))?;
        let app = id.application();
        let config_base = env_abs_path("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        let data_base =
            env_abs_path("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local").join("share"));
        let cache_base = env_abs_path("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache"));
        let state_base =
            env_abs_path("XDG_STATE_HOME").unwrap_or_else(|| home.join(".local").join("state"));
        let runtime = env_abs_path("XDG_RUNTIME_DIR").map(|dir| dir.join(app));

        let state = state_base.join(app);
        let logs = state.join("logs");

        Ok(Self {
            config: config_base.join(app),
            data: data_base.join(app),
            cache: cache_base.join(app),
            state,
            runtime,
            logs,
        })
    }

    #[cfg(target_os = "macos")]
    fn resolve_macos(id: &AppId) -> Result<Self, OsError> {
        let home = env_path("HOME")
            .ok_or_else(|| OsError::NotFound("HOME environment variable is not set".into()))?;
        let library = home.join("Library");
        let app_dir = match (id.qualifier(), id.organization()) {
            (Some(q), Some(o)) => format!("{q}.{o}.{}", id.application()),
            (None, Some(o)) => format!("{o}.{}", id.application()),
            _ => id.application().to_owned(),
        };
        let support = library.join("Application Support").join(&app_dir);
        let cache = library.join("Caches").join(&app_dir);
        let logs = library.join("Logs").join(&app_dir);
        Ok(Self {
            config: support.clone(),
            data: support.clone(),
            cache,
            state: support.join("State"),
            runtime: Some(std::env::temp_dir().join(&app_dir)),
            logs,
        })
    }

    #[cfg(windows)]
    fn resolve_windows(id: &AppId) -> Result<Self, OsError> {
        let roaming = env_path("APPDATA")
            .or_else(|| env_path("USERPROFILE").map(|p| p.join("AppData").join("Roaming")))
            .ok_or_else(|| OsError::NotFound("APPDATA environment variable is not set".into()))?;
        let local = env_path("LOCALAPPDATA")
            .or_else(|| env_path("USERPROFILE").map(|p| p.join("AppData").join("Local")))
            .unwrap_or_else(|| roaming.clone());

        let rel = match id.organization() {
            Some(org) => PathBuf::from(org).join(id.application()),
            None => PathBuf::from(id.application()),
        };
        let roaming_app = roaming.join(&rel);
        let local_app = local.join(&rel);
        Ok(Self {
            config: roaming_app.join("config"),
            data: roaming_app.join("data"),
            cache: local_app.join("cache"),
            state: local_app.join("state"),
            runtime: Some(std::env::temp_dir().join(&rel)),
            logs: local_app.join("logs"),
        })
    }
}

impl AppPaths for SystemAppPaths {
    fn config_dir(&self) -> PathBuf {
        self.config.clone()
    }

    fn data_dir(&self) -> PathBuf {
        self.data.clone()
    }

    fn cache_dir(&self) -> PathBuf {
        self.cache.clone()
    }

    fn state_dir(&self) -> PathBuf {
        self.state.clone()
    }

    fn runtime_dir(&self) -> Option<PathBuf> {
        self.runtime.clone()
    }

    fn logs_dir(&self) -> PathBuf {
        self.logs.clone()
    }
}

/// Deterministic, environment-independent [`AppPaths`] rooted under a caller-
/// supplied directory for headless tests.
#[derive(Clone, Debug)]
pub struct MemoryAppPaths {
    root: PathBuf,
    with_runtime: bool,
}

impl MemoryAppPaths {
    /// Creates virtual application directories under `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            with_runtime: true,
        }
    }

    /// Configures whether [`AppPaths::runtime_dir`] returns `Some` or `None`.
    #[must_use]
    pub const fn with_runtime(mut self, enabled: bool) -> Self {
        self.with_runtime = enabled;
        self
    }

    /// Returns the root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl AppPaths for MemoryAppPaths {
    fn config_dir(&self) -> PathBuf {
        self.root.join("config")
    }

    fn data_dir(&self) -> PathBuf {
        self.root.join("data")
    }

    fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }

    fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }

    fn runtime_dir(&self) -> Option<PathBuf> {
        self.with_runtime.then(|| self.root.join("runtime"))
    }

    fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
}

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn env_abs_path(key: &str) -> Option<PathBuf> {
    env_path(key).filter(|p| p.is_absolute())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_id_rejects_traversal() {
        assert!(AppId::new("drawen-studio").is_ok());
        assert!(AppId::new("").is_err());
        assert!(AppId::new("../bad").is_err());
        assert!(AppId::new("a/b").is_err());
    }

    #[test]
    fn memory_app_paths_are_deterministic() {
        let paths = MemoryAppPaths::new("/virtual/app");
        assert_eq!(paths.config_dir(), PathBuf::from("/virtual/app/config"));
        assert_eq!(paths.data_dir(), PathBuf::from("/virtual/app/data"));
        assert_eq!(paths.cache_dir(), PathBuf::from("/virtual/app/cache"));
        assert_eq!(paths.state_dir(), PathBuf::from("/virtual/app/state"));
        assert_eq!(
            paths.runtime_dir(),
            Some(PathBuf::from("/virtual/app/runtime"))
        );
        assert_eq!(paths.logs_dir(), PathBuf::from("/virtual/app/logs"));
    }

    #[test]
    fn system_app_paths_resolve_for_current_host() {
        let id = AppId::new("drawen-test-app").expect("valid id");
        let paths = SystemAppPaths::resolve(&id).expect("resolves on host");
        assert!(
            paths.config_dir().ends_with("drawen-test-app")
                || paths.config_dir().ends_with("config")
        );
        assert!(
            paths.logs_dir().ends_with("logs") || paths.logs_dir().ends_with("drawen-test-app")
        );
    }
}
