//! Platform-independent native file dialog contracts.
//!
//! Applications store a [`FileDialog`] supplied by the platform adapter through
//! `WindowApplication::attach_file_dialog` instead of calling a native dialog
//! crate directly. Headless tests can use [`MemoryFileDialog`] or
//! [`NoopFileDialog`].

use std::{collections::VecDeque, path::PathBuf};

/// A named file extension filter shown by a file dialog.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileFilter {
    /// Human-readable filter label (for example `"Images"`).
    pub name: String,
    /// Allowed extensions without a leading dot (for example `["png", "jpg"]`).
    pub extensions: Vec<String>,
}

impl FileFilter {
    /// Creates a filter, normalizing extensions by stripping leading dots and
    /// lowercasing.
    #[must_use]
    pub fn new<I, S>(name: impl Into<String>, extensions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            name: name.into(),
            extensions: extensions
                .into_iter()
                .map(|ext| ext.into().trim_start_matches('.').to_ascii_lowercase())
                .filter(|ext| !ext.is_empty())
                .collect(),
        }
    }
}

/// Configuration for a native open/save/folder dialog request.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct FileDialogOptions {
    /// Optional window title for the dialog.
    pub title: Option<String>,
    /// Optional initial directory.
    pub directory: Option<PathBuf>,
    /// Optional default file name (primarily for save dialogs).
    pub file_name: Option<String>,
    /// Optional extension filters.
    pub filters: Vec<FileFilter>,
}

impl FileDialogOptions {
    /// Creates empty dialog options.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the dialog window title.
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Sets the initial directory shown when the dialog opens.
    #[must_use]
    pub fn with_directory(mut self, directory: impl Into<PathBuf>) -> Self {
        self.directory = Some(directory.into());
        self
    }

    /// Sets the default file name shown in save dialogs.
    #[must_use]
    pub fn with_file_name(mut self, file_name: impl Into<String>) -> Self {
        self.file_name = Some(file_name.into());
        self
    }

    /// Appends an extension filter.
    #[must_use]
    pub fn with_filter<I, S>(mut self, name: impl Into<String>, extensions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.filters.push(FileFilter::new(name, extensions));
        self
    }
}

/// A capability for presenting native file and folder selection dialogs.
pub trait FileDialog {
    /// Opens a single-file picker and returns the chosen path, if any.
    fn pick_file(&mut self, options: &FileDialogOptions) -> Option<PathBuf>;

    /// Opens a multi-file picker and returns the chosen paths.
    fn pick_files(&mut self, options: &FileDialogOptions) -> Vec<PathBuf>;

    /// Opens a folder picker and returns the chosen directory, if any.
    fn pick_folder(&mut self, options: &FileDialogOptions) -> Option<PathBuf>;

    /// Opens a save-file dialog and returns the chosen path, if any.
    fn save_file(&mut self, options: &FileDialogOptions) -> Option<PathBuf>;
}

impl FileDialog for Box<dyn FileDialog> {
    fn pick_file(&mut self, options: &FileDialogOptions) -> Option<PathBuf> {
        (**self).pick_file(options)
    }

    fn pick_files(&mut self, options: &FileDialogOptions) -> Vec<PathBuf> {
        (**self).pick_files(options)
    }

    fn pick_folder(&mut self, options: &FileDialogOptions) -> Option<PathBuf> {
        (**self).pick_folder(options)
    }

    fn save_file(&mut self, options: &FileDialogOptions) -> Option<PathBuf> {
        (**self).save_file(options)
    }
}

/// A file dialog that never selects any path.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NoopFileDialog;

impl FileDialog for NoopFileDialog {
    fn pick_file(&mut self, _options: &FileDialogOptions) -> Option<PathBuf> {
        None
    }

    fn pick_files(&mut self, _options: &FileDialogOptions) -> Vec<PathBuf> {
        Vec::new()
    }

    fn pick_folder(&mut self, _options: &FileDialogOptions) -> Option<PathBuf> {
        None
    }

    fn save_file(&mut self, _options: &FileDialogOptions) -> Option<PathBuf> {
        None
    }
}

/// A scripted, in-memory file dialog for headless tests.
#[derive(Clone, Debug, Default)]
pub struct MemoryFileDialog {
    pick_file_queue: VecDeque<Option<PathBuf>>,
    pick_files_queue: VecDeque<Vec<PathBuf>>,
    pick_folder_queue: VecDeque<Option<PathBuf>>,
    save_file_queue: VecDeque<Option<PathBuf>>,
    requests: Vec<FileDialogOptions>,
}

impl MemoryFileDialog {
    /// Creates an empty scripted dialog.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues a response for the next [`FileDialog::pick_file`] call.
    pub fn push_pick_file(&mut self, result: Option<PathBuf>) {
        self.pick_file_queue.push_back(result);
    }

    /// Queues a response for the next [`FileDialog::pick_files`] call.
    pub fn push_pick_files(&mut self, result: Vec<PathBuf>) {
        self.pick_files_queue.push_back(result);
    }

    /// Queues a response for the next [`FileDialog::pick_folder`] call.
    pub fn push_pick_folder(&mut self, result: Option<PathBuf>) {
        self.pick_folder_queue.push_back(result);
    }

    /// Queues a response for the next [`FileDialog::save_file`] call.
    pub fn push_save_file(&mut self, result: Option<PathBuf>) {
        self.save_file_queue.push_back(result);
    }

    /// Returns the options passed to every dialog call so far, in order.
    #[must_use]
    pub fn requests(&self) -> &[FileDialogOptions] {
        &self.requests
    }
}

impl FileDialog for MemoryFileDialog {
    fn pick_file(&mut self, options: &FileDialogOptions) -> Option<PathBuf> {
        self.requests.push(options.clone());
        self.pick_file_queue.pop_front().flatten()
    }

    fn pick_files(&mut self, options: &FileDialogOptions) -> Vec<PathBuf> {
        self.requests.push(options.clone());
        self.pick_files_queue.pop_front().unwrap_or_default()
    }

    fn pick_folder(&mut self, options: &FileDialogOptions) -> Option<PathBuf> {
        self.requests.push(options.clone());
        self.pick_folder_queue.pop_front().flatten()
    }

    fn save_file(&mut self, options: &FileDialogOptions) -> Option<PathBuf> {
        self.requests.push(options.clone());
        self.save_file_queue.pop_front().flatten()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{FileDialog, FileDialogOptions, FileFilter, MemoryFileDialog, NoopFileDialog};

    #[test]
    fn filter_normalizes_extensions() {
        let filter = FileFilter::new("Images", [".PNG", "jpg", "", "."]);
        assert_eq!(filter.name, "Images");
        assert_eq!(filter.extensions, vec!["png", "jpg"]);
    }

    #[test]
    fn memory_file_dialog_records_requests_and_pops_responses() {
        let mut memory = MemoryFileDialog::new();
        memory.push_pick_file(Some(PathBuf::from("photo.png")));
        memory.push_pick_files(vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")]);
        memory.push_pick_folder(Some(PathBuf::from("/tmp")));
        memory.push_save_file(Some(PathBuf::from("out.png")));

        let mut dialog: Box<dyn FileDialog> = Box::new(memory);
        let options = FileDialogOptions::new()
            .with_title("Open")
            .with_filter("Images", ["png"]);
        assert_eq!(dialog.pick_file(&options), Some(PathBuf::from("photo.png")));
        assert_eq!(
            dialog.pick_files(&options),
            vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")]
        );
        assert_eq!(dialog.pick_folder(&options), Some(PathBuf::from("/tmp")));
        assert_eq!(dialog.save_file(&options), Some(PathBuf::from("out.png")));
        assert_eq!(dialog.pick_file(&options), None);
    }

    #[test]
    fn noop_file_dialog_returns_empty_results() {
        let mut dialog = NoopFileDialog;
        let options = FileDialogOptions::new();
        assert_eq!(dialog.pick_file(&options), None);
        assert_eq!(dialog.pick_files(&options), [] as [PathBuf; 0]);
        assert_eq!(dialog.pick_folder(&options), None);
        assert_eq!(dialog.save_file(&options), None);
    }
}
