//! Move files and directories to the operating system trash / recycle bin.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use crate::error::OsError;

/// Contract for moving files and folders into the OS trash.
pub trait Trash: Send + Sync {
    /// Moves a single path to the trash.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidInput`] if `path` is empty, or
    /// [`OsError::Backend`] if the OS trash operation fails.
    fn move_to_trash(&self, path: &Path) -> Result<(), OsError>;

    /// Moves multiple paths to the trash in one operation.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidInput`] or [`OsError::Backend`] on failure.
    fn move_all_to_trash(&self, paths: &[&Path]) -> Result<(), OsError> {
        for path in paths {
            self.move_to_trash(path)?;
        }
        Ok(())
    }
}

/// Native [`Trash`] implementation backed by the `trash` crate.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemTrash;

impl SystemTrash {
    /// Creates a native system trash adapter.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Trash for SystemTrash {
    fn move_to_trash(&self, path: &Path) -> Result<(), OsError> {
        if path.as_os_str().is_empty() {
            return Err(OsError::InvalidInput("path cannot be empty".into()));
        }
        trash::delete(path).map_err(|err| OsError::Backend(err.to_string()))
    }

    fn move_all_to_trash(&self, paths: &[&Path]) -> Result<(), OsError> {
        if paths.iter().any(|p| p.as_os_str().is_empty()) {
            return Err(OsError::InvalidInput("path cannot be empty".into()));
        }
        trash::delete_all(paths).map_err(|err| OsError::Backend(err.to_string()))
    }
}

/// Headless in-memory [`Trash`] double that records trashed paths.
#[derive(Clone, Debug, Default)]
pub struct MemoryTrash {
    trashed: Arc<Mutex<Vec<PathBuf>>>,
}

impl MemoryTrash {
    /// Creates an empty recording trash double.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns all paths passed to [`Trash::move_to_trash`].
    #[must_use]
    pub fn trashed_paths(&self) -> Vec<PathBuf> {
        self.trashed
            .lock()
            .map_or_else(|_| Vec::new(), |guard| guard.clone())
    }
}

impl Trash for MemoryTrash {
    fn move_to_trash(&self, path: &Path) -> Result<(), OsError> {
        if path.as_os_str().is_empty() {
            return Err(OsError::InvalidInput("path cannot be empty".into()));
        }
        if let Ok(mut guard) = self.trashed.lock() {
            guard.push(path.to_path_buf());
        }
        Ok(())
    }
}

/// No-op [`Trash`] implementation.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopTrash;

impl Trash for NoopTrash {
    fn move_to_trash(&self, path: &Path) -> Result<(), OsError> {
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
    fn memory_trash_records_paths() {
        let trash = MemoryTrash::new();
        trash
            .move_all_to_trash(&[Path::new("/a"), Path::new("/b")])
            .expect("trashes");
        assert_eq!(
            trash.trashed_paths(),
            vec![PathBuf::from("/a"), PathBuf::from("/b")]
        );
    }
}
