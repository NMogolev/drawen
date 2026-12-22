//! Dependency-free geometry, identity, color, and input types for Drawen.
//!
//! This crate intentionally contains only data contracts shared by higher-level
//! Drawen crates. It has no platform, rendering, or widget-runtime dependency.

mod clipboard;
mod color;
mod color_scheme;
mod constraints;
mod diagnostic;
mod file_dialog;
mod geometry;
mod id;
mod input;
mod notification;
mod tray;

pub use clipboard::{Clipboard, ClipboardFormat, ClipboardImage, MemoryClipboard, NoopClipboard};
pub use color::{Color, Oklab, linear_to_srgb, srgb_to_linear};
pub use color_scheme::{ColorSchemePreference, SystemColorScheme, SystemPalette};
pub use constraints::{ConstraintError, Constraints};
pub use diagnostic::{Diagnostic, DiagnosticReporter, DiagnosticSeverity, PanicOnDiagnostic};
pub use file_dialog::{
    FileDialog, FileDialogOptions, FileFilter, MemoryFileDialog, NoopFileDialog,
};
pub use geometry::{Affine, CornerRadii, Insets, Point, Rect, ShapeCorners, Size, SizeError};
pub use id::WidgetId;
pub use input::{
    CursorIcon, FocusChanged, GesturePhase, InputEvent, Key, KeyCode, KeyEvent, Modifiers,
    NamedKey, PinchEvent, PointerButton, PointerButtons, PointerEvent, PointerId, PointerType,
    RotationEvent, TextPreedit, WheelDelta, WheelEvent,
};
pub use notification::{
    MemoryNotifier, NoopNotifier, NotificationEvent, Notifier, SystemNotification,
};
pub use tray::{
    AppMenu, AppMenuItem, MemoryTrayIcon, NoopTrayIcon, TrayEvent, TrayIcon, TrayIconSpec,
};
