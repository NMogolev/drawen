//! Native file dialog adapter backed by `rfd`.

use std::path::PathBuf;

use drawen_core::{FileDialog, FileDialogOptions};

/// A [`FileDialog`] backed by the operating system's native file dialogs via `rfd`.
#[derive(Clone, Copy, Debug, Default)]
pub struct NativeFileDialog;

impl NativeFileDialog {
    /// Creates a native file dialog service.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl FileDialog for NativeFileDialog {
    fn pick_file(&mut self, options: &FileDialogOptions) -> Option<PathBuf> {
        build_dialog(options).pick_file()
    }

    fn pick_files(&mut self, options: &FileDialogOptions) -> Vec<PathBuf> {
        build_dialog(options).pick_files().unwrap_or_default()
    }

    fn pick_folder(&mut self, options: &FileDialogOptions) -> Option<PathBuf> {
        build_dialog(options).pick_folder()
    }

    fn save_file(&mut self, options: &FileDialogOptions) -> Option<PathBuf> {
        build_dialog(options).save_file()
    }
}

fn build_dialog(options: &FileDialogOptions) -> rfd::FileDialog {
    let mut dialog = rfd::FileDialog::new();
    if let Some(title) = &options.title {
        dialog = dialog.set_title(title);
    }
    if let Some(directory) = &options.directory {
        dialog = dialog.set_directory(directory);
    }
    if let Some(file_name) = &options.file_name {
        dialog = dialog.set_file_name(file_name);
    }
    for filter in &options.filters {
        let extensions: Vec<&str> = filter.extensions.iter().map(String::as_str).collect();
        dialog = dialog.add_filter(&filter.name, &extensions);
    }
    dialog
}
