//! Clipboard contracts shared by editable widgets and platform adapters.

use std::{collections::BTreeMap, path::PathBuf};

/// An RGBA8 image stored in or retrieved from the clipboard.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClipboardImage {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Tightly packed row-major RGBA8 pixels (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
}

impl ClipboardImage {
    /// Creates a clipboard image from tightly packed RGBA8 pixel data.
    ///
    /// Returns `None` when either dimension is zero or `rgba.len()` does not
    /// equal `width * height * 4`.
    #[must_use]
    pub fn from_rgba(rgba: Vec<u8>, width: u32, height: u32) -> Option<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if width == 0 || height == 0 || rgba.len() != expected {
            return None;
        }
        Some(Self {
            width,
            height,
            rgba,
        })
    }
}

/// A data format available in or requested from the clipboard.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum ClipboardFormat {
    /// Plain UTF-8 text.
    Text,
    /// An RGBA8 image bitmap.
    Image,
    /// A list of local filesystem paths.
    Files,
    /// An arbitrary MIME-typed binary payload (for example `"text/html"` or `"application/json"`).
    Mime(String),
}

/// A source and sink for clipboard contents.
///
/// Editable controls use this trait instead of depending on a native windowing
/// backend. Applications pass an adapter backed by the operating system
/// clipboard; headless tests and embedded scenes can use [`MemoryClipboard`].
pub trait Clipboard {
    /// Returns the clipboard's current plain text, if any.
    fn read_text(&mut self) -> Option<String>;

    /// Replaces the clipboard's plain-text contents.
    fn write_text(&mut self, text: &str);

    /// Returns the clipboard's current image, if any.
    fn read_image(&mut self) -> Option<ClipboardImage> {
        None
    }

    /// Replaces the clipboard's contents with an RGBA8 image.
    fn write_image(&mut self, _image: &ClipboardImage) {}

    /// Returns the clipboard's current file path list, if any.
    fn read_files(&mut self) -> Option<Vec<PathBuf>> {
        None
    }

    /// Replaces the clipboard's contents with a list of file paths.
    fn write_files(&mut self, _files: &[PathBuf]) {}

    /// Returns raw bytes stored under an arbitrary MIME type, if any.
    fn read_mime(&mut self, mime: &str) -> Option<Vec<u8>> {
        if mime == "text/plain" {
            self.read_text().map(String::into_bytes)
        } else {
            None
        }
    }

    /// Stores raw bytes under an arbitrary MIME type.
    fn write_mime(&mut self, mime: &str, bytes: &[u8]) {
        if mime == "text/plain"
            && let Ok(text) = core::str::from_utf8(bytes)
        {
            self.write_text(text);
        }
    }

    /// Returns the formats currently available in the clipboard.
    fn available_formats(&mut self) -> Vec<ClipboardFormat> {
        let mut formats = Vec::new();
        if self.read_text().is_some() {
            formats.push(ClipboardFormat::Text);
        }
        if self.read_image().is_some() {
            formats.push(ClipboardFormat::Image);
        }
        if self.read_files().is_some() {
            formats.push(ClipboardFormat::Files);
        }
        formats
    }

    /// Returns whether the clipboard currently exposes `format`.
    fn has_format(&mut self, format: &ClipboardFormat) -> bool {
        match format {
            ClipboardFormat::Text => self.read_text().is_some(),
            ClipboardFormat::Image => self.read_image().is_some(),
            ClipboardFormat::Files => self.read_files().is_some(),
            ClipboardFormat::Mime(mime) => self.read_mime(mime).is_some(),
        }
    }
}

/// An in-memory clipboard useful for tests and applications without a native
/// clipboard service.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MemoryClipboard {
    text: String,
    image: Option<ClipboardImage>,
    files: Vec<PathBuf>,
    mimes: BTreeMap<String, Vec<u8>>,
}

impl MemoryClipboard {
    /// Creates an empty clipboard.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            text: String::new(),
            image: None,
            files: Vec::new(),
            mimes: BTreeMap::new(),
        }
    }

    /// Returns the clipboard text contents.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns the clipboard image contents, if any.
    #[must_use]
    pub const fn image(&self) -> Option<&ClipboardImage> {
        self.image.as_ref()
    }

    /// Returns the clipboard file path list.
    #[must_use]
    pub fn files(&self) -> &[PathBuf] {
        &self.files
    }
}

impl Clipboard for MemoryClipboard {
    fn read_text(&mut self) -> Option<String> {
        (!self.text.is_empty()).then(|| self.text.clone())
    }

    fn write_text(&mut self, text: &str) {
        text.clone_into(&mut self.text);
        self.image = None;
        self.files.clear();
        self.mimes.clear();
    }

    fn read_image(&mut self) -> Option<ClipboardImage> {
        self.image.clone()
    }

    fn write_image(&mut self, image: &ClipboardImage) {
        self.text.clear();
        self.image = Some(image.clone());
        self.files.clear();
        self.mimes.clear();
    }

    fn read_files(&mut self) -> Option<Vec<PathBuf>> {
        (!self.files.is_empty()).then(|| self.files.clone())
    }

    fn write_files(&mut self, files: &[PathBuf]) {
        self.text.clear();
        self.image = None;
        self.files = files.to_vec();
        self.mimes.clear();
    }

    fn read_mime(&mut self, mime: &str) -> Option<Vec<u8>> {
        if let Some(bytes) = self.mimes.get(mime) {
            return Some(bytes.clone());
        }
        if mime == "text/plain" {
            return self.read_text().map(String::into_bytes);
        }
        None
    }

    fn write_mime(&mut self, mime: &str, bytes: &[u8]) {
        if mime == "text/plain"
            && let Ok(text) = core::str::from_utf8(bytes)
        {
            text.clone_into(&mut self.text);
        }
        self.mimes.insert(mime.to_owned(), bytes.to_vec());
    }

    fn available_formats(&mut self) -> Vec<ClipboardFormat> {
        let mut formats = Vec::new();
        if !self.text.is_empty() {
            formats.push(ClipboardFormat::Text);
        }
        if self.image.is_some() {
            formats.push(ClipboardFormat::Image);
        }
        if !self.files.is_empty() {
            formats.push(ClipboardFormat::Files);
        }
        for mime in self.mimes.keys() {
            formats.push(ClipboardFormat::Mime(mime.clone()));
        }
        formats
    }

    fn has_format(&mut self, format: &ClipboardFormat) -> bool {
        match format {
            ClipboardFormat::Text => !self.text.is_empty(),
            ClipboardFormat::Image => self.image.is_some(),
            ClipboardFormat::Files => !self.files.is_empty(),
            ClipboardFormat::Mime(mime) => {
                self.mimes.contains_key(mime) || (mime == "text/plain" && !self.text.is_empty())
            }
        }
    }
}

impl Clipboard for Box<dyn Clipboard> {
    fn read_text(&mut self) -> Option<String> {
        (**self).read_text()
    }

    fn write_text(&mut self, text: &str) {
        (**self).write_text(text);
    }

    fn read_image(&mut self) -> Option<ClipboardImage> {
        (**self).read_image()
    }

    fn write_image(&mut self, image: &ClipboardImage) {
        (**self).write_image(image);
    }

    fn read_files(&mut self) -> Option<Vec<PathBuf>> {
        (**self).read_files()
    }

    fn write_files(&mut self, files: &[PathBuf]) {
        (**self).write_files(files);
    }

    fn read_mime(&mut self, mime: &str) -> Option<Vec<u8>> {
        (**self).read_mime(mime)
    }

    fn write_mime(&mut self, mime: &str, bytes: &[u8]) {
        (**self).write_mime(mime, bytes);
    }

    fn available_formats(&mut self) -> Vec<ClipboardFormat> {
        (**self).available_formats()
    }

    fn has_format(&mut self, format: &ClipboardFormat) -> bool {
        (**self).has_format(format)
    }
}

/// A clipboard that discards writes and never produces data.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NoopClipboard;

impl Clipboard for NoopClipboard {
    fn read_text(&mut self) -> Option<String> {
        None
    }

    fn write_text(&mut self, _text: &str) {}
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Clipboard, ClipboardFormat, ClipboardImage, MemoryClipboard};

    #[test]
    fn boxed_clipboard_forwards_reads_and_writes() {
        let mut clipboard: Box<dyn Clipboard> = Box::new(MemoryClipboard::new());
        assert_eq!(clipboard.read_text(), None);
        assert_eq!(clipboard.available_formats(), [] as [ClipboardFormat; 0]);

        clipboard.write_text("copied");
        assert_eq!(clipboard.read_text().as_deref(), Some("copied"));
        assert!(clipboard.has_format(&ClipboardFormat::Text));
        assert_eq!(clipboard.read_mime("text/plain"), Some(b"copied".to_vec()));

        let image = ClipboardImage::from_rgba(vec![255; 16], 2, 2).expect("valid image");
        clipboard.write_image(&image);
        assert_eq!(clipboard.read_image(), Some(image));
        assert!(clipboard.has_format(&ClipboardFormat::Image));
        assert!(!clipboard.has_format(&ClipboardFormat::Text));

        let files = vec![PathBuf::from("a.png"), PathBuf::from("b.txt")];
        clipboard.write_files(&files);
        assert_eq!(clipboard.read_files(), Some(files));
        assert!(clipboard.has_format(&ClipboardFormat::Files));
        assert!(!clipboard.has_format(&ClipboardFormat::Image));

        clipboard.write_mime("application/json", br#"{"ok":true}"#);
        assert!(clipboard.has_format(&ClipboardFormat::Mime("application/json".to_owned())));
        assert_eq!(
            clipboard.read_mime("application/json"),
            Some(br#"{"ok":true}"#.to_vec())
        );
    }

    #[test]
    fn clipboard_image_validates_dimensions_and_length() {
        assert!(ClipboardImage::from_rgba(vec![0; 4], 1, 1).is_some());
        assert!(ClipboardImage::from_rgba(vec![0; 3], 1, 1).is_none());
        assert!(ClipboardImage::from_rgba(vec![], 0, 1).is_none());
    }
}
