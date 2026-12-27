//! Open URLs, files, and reveal items in the system file manager.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use crate::error::OsError;

/// Contract for delegating URLs and filesystem paths to default desktop
/// applications.
pub trait SystemOpener: Send + Sync {
    /// Opens `url` in the user's default browser or handler.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidInput`] if `url` is empty or lacks a valid
    /// scheme, or [`OsError::Backend`] if the OS launcher fails.
    fn open_url(&self, url: &str) -> Result<(), OsError>;

    /// Opens `path` with the default application registered for its file type.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidInput`] if `path` is empty, or
    /// [`OsError::Backend`] if the OS launcher fails.
    fn open_path(&self, path: &Path) -> Result<(), OsError>;

    /// Reveals `path` in the system file manager (selecting the file when
    /// supported, or opening its parent directory).
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidInput`] if `path` is empty, or
    /// [`OsError::Backend`] if the OS launcher fails.
    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), OsError>;
}

/// Native [`SystemOpener`] backed by the `open` crate.
#[derive(Clone, Copy, Debug, Default)]
pub struct NativeOpener;

impl NativeOpener {
    /// Creates a native system opener.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl SystemOpener for NativeOpener {
    fn open_url(&self, url: &str) -> Result<(), OsError> {
        validate_url(url)?;
        open::that_detached(url).map_err(|err| OsError::Backend(err.to_string()))
    }

    fn open_path(&self, path: &Path) -> Result<(), OsError> {
        if path.as_os_str().is_empty() {
            return Err(OsError::InvalidInput("path cannot be empty".into()));
        }
        open::that_detached(path).map_err(|err| OsError::Backend(err.to_string()))
    }

    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), OsError> {
        if path.as_os_str().is_empty() {
            return Err(OsError::InvalidInput("path cannot be empty".into()));
        }
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open")
                .arg("-R")
                .arg(path)
                .spawn()
                .map(|_| ())
                .map_err(|err| OsError::Backend(err.to_string()))
        }
        #[cfg(windows)]
        {
            let select = format!("/select,{}", path.display());
            std::process::Command::new("explorer.exe")
                .arg(select)
                .spawn()
                .map(|_| ())
                .map_err(|err| OsError::Backend(err.to_string()))
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let target = if path.is_dir() {
                path
            } else {
                path.parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(path)
            };
            open::that_detached(target).map_err(|err| OsError::Backend(err.to_string()))
        }
    }
}

fn validate_url(url: &str) -> Result<(), OsError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(OsError::InvalidInput("URL cannot be empty".into()));
    }
    let Some((scheme, rest)) = trimmed.split_once(':') else {
        return Err(OsError::InvalidInput(format!(
            "URL `{trimmed}` is missing a scheme"
        )));
    };
    if scheme.is_empty()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        || rest.is_empty()
    {
        return Err(OsError::InvalidInput(format!(
            "URL `{trimmed}` has an invalid scheme"
        )));
    }
    Ok(())
}

/// Recorded action captured by [`MemoryOpener`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenAction {
    /// [`SystemOpener::open_url`] was called.
    Url(String),
    /// [`SystemOpener::open_path`] was called.
    Path(PathBuf),
    /// [`SystemOpener::reveal_in_file_manager`] was called.
    Reveal(PathBuf),
}

/// Headless in-memory [`SystemOpener`] that records calls for assertions.
#[derive(Clone, Debug, Default)]
pub struct MemoryOpener {
    actions: Arc<Mutex<Vec<OpenAction>>>,
}

impl MemoryOpener {
    /// Creates an empty recording opener.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a snapshot of all recorded actions.
    #[must_use]
    pub fn actions(&self) -> Vec<OpenAction> {
        self.actions
            .lock()
            .map_or_else(|_| Vec::new(), |guard| guard.clone())
    }

    /// Clears all recorded actions.
    pub fn clear(&self) {
        if let Ok(mut guard) = self.actions.lock() {
            guard.clear();
        }
    }
}

impl SystemOpener for MemoryOpener {
    fn open_url(&self, url: &str) -> Result<(), OsError> {
        validate_url(url)?;
        if let Ok(mut guard) = self.actions.lock() {
            guard.push(OpenAction::Url(url.to_owned()));
        }
        Ok(())
    }

    fn open_path(&self, path: &Path) -> Result<(), OsError> {
        if path.as_os_str().is_empty() {
            return Err(OsError::InvalidInput("path cannot be empty".into()));
        }
        if let Ok(mut guard) = self.actions.lock() {
            guard.push(OpenAction::Path(path.to_path_buf()));
        }
        Ok(())
    }

    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), OsError> {
        if path.as_os_str().is_empty() {
            return Err(OsError::InvalidInput("path cannot be empty".into()));
        }
        if let Ok(mut guard) = self.actions.lock() {
            guard.push(OpenAction::Reveal(path.to_path_buf()));
        }
        Ok(())
    }
}

/// No-op [`SystemOpener`] that validates inputs and succeeds without launching
/// anything.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopOpener;

impl SystemOpener for NoopOpener {
    fn open_url(&self, url: &str) -> Result<(), OsError> {
        validate_url(url)
    }

    fn open_path(&self, path: &Path) -> Result<(), OsError> {
        if path.as_os_str().is_empty() {
            return Err(OsError::InvalidInput("path cannot be empty".into()));
        }
        Ok(())
    }

    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), OsError> {
        if path.as_os_str().is_empty() {
            return Err(OsError::InvalidInput("path cannot be empty".into()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_opener_validates_and_records() {
        let opener = MemoryOpener::new();
        assert!(opener.open_url("not-a-url").is_err());
        opener.open_url("https://example.com").expect("valid url");
        opener
            .open_path(Path::new("/tmp/a.txt"))
            .expect("valid path");
        opener
            .reveal_in_file_manager(Path::new("/tmp/a.txt"))
            .expect("valid reveal");

        assert_eq!(
            opener.actions(),
            vec![
                OpenAction::Url("https://example.com".into()),
                OpenAction::Path(PathBuf::from("/tmp/a.txt")),
                OpenAction::Reveal(PathBuf::from("/tmp/a.txt")),
            ]
        );
    }
}
