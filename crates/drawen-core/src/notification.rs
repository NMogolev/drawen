//! System-notification contracts shared by applications and platform adapters.
//!
//! These types describe OS-level notifications — the banners the operating
//! system shows outside any application window. They are deliberately separate
//! from the in-app `ToastHost` widget: widgets never call platform APIs, so an
//! application shows system notifications through a [`Notifier`] installed by
//! the native adapter (`WindowApplication::attach_notifier`), and receives
//! user interaction back as a platform [`NotificationEvent`].

use std::path::{Path, PathBuf};

/// A notification the operating system shows outside the application window.
///
/// Plain data: the application builds it from its own state and hands it to a
/// [`Notifier`]. The optional `id` correlates the notification with application
/// data (a chat, a document, a task); it travels back unchanged inside
/// [`NotificationEvent`] when the user interacts with the notification.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SystemNotification {
    title: String,
    body: String,
    id: Option<String>,
    icon: Option<PathBuf>,
    app_id: Option<String>,
}

impl SystemNotification {
    /// Creates a notification with a title and a body text.
    #[must_use]
    pub fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
            id: None,
            icon: None,
            app_id: None,
        }
    }

    /// Returns this notification with an application-defined correlation id.
    ///
    /// The id is returned inside [`NotificationEvent`] when the user activates
    /// or closes the notification, so the application can open the exact chat
    /// or document the notification referred to.
    #[must_use]
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Returns this notification with an image file shown beside the text.
    ///
    /// The path is passed to the platform notification API directly; support
    /// for formats and remote paths depends on the operating system.
    #[must_use]
    pub fn with_icon(mut self, icon: impl Into<PathBuf>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Returns this notification with an explicit Windows application id.
    ///
    /// This is the `System.AppUserModel.ID` the toast is attributed to in the
    /// Action Center. It has no effect on other platforms. Without it the
    /// winit adapter attributes toasts to an id derived from the executable,
    /// which it registers automatically with the window title as the display
    /// name; set this to the application's own registered id to control
    /// attribution explicitly.
    #[must_use]
    pub fn with_app_id(mut self, app_id: impl Into<String>) -> Self {
        self.app_id = Some(app_id.into());
        self
    }

    /// Returns the notification title.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Returns the notification body text.
    #[must_use]
    pub fn body(&self) -> &str {
        &self.body
    }

    /// Returns the application-defined correlation id, if any.
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// Returns the image file path, if any.
    #[must_use]
    pub fn icon(&self) -> Option<&Path> {
        self.icon.as_deref()
    }

    /// Returns the Windows application id, if any.
    #[must_use]
    pub fn app_id(&self) -> Option<&str> {
        self.app_id.as_deref()
    }
}

/// The outcome of a shown system notification, delivered on the UI thread.
///
/// Native adapters translate the platform response into this value and deliver
/// it through `WindowEvent::Notification`. The `id` is the correlation id the
/// application attached with [`SystemNotification::with_id`].
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum NotificationEvent {
    /// The user activated the notification (clicked or tapped its body).
    ///
    /// The winit adapter restores and focuses the application window before
    /// delivering this event, so the application only needs to navigate to the
    /// content the id refers to.
    Activated {
        /// The correlation id of the shown notification, if one was set.
        id: Option<String>,
    },
    /// The notification closed without activation: it expired, the user
    /// dismissed it, or the platform hid it.
    Closed {
        /// The correlation id of the shown notification, if one was set.
        id: Option<String>,
    },
}

impl NotificationEvent {
    /// Returns the correlation id of the notification this event refers to.
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Activated { id } | Self::Closed { id } => id.as_deref(),
        }
    }

    /// Returns whether the user activated the notification.
    #[must_use]
    pub const fn is_activated(&self) -> bool {
        matches!(self, Self::Activated { .. })
    }
}

/// A sink for OS-level system notifications.
///
/// Applications receive an adapter-backed implementation through
/// `WindowApplication::attach_notifier` and call [`Self::show`] from the UI
/// thread — typically from a signal handler when new content arrives. The
/// call itself is cheap: native adapters hand the blocking platform work to
/// their own threads and deliver interaction back as
/// `WindowEvent::Notification`. Headless tests can use [`MemoryNotifier`].
pub trait Notifier {
    /// Shows a system notification outside the application window.
    ///
    /// Implementations degrade gracefully when the platform notification
    /// service is unavailable; showing is fire-and-forget.
    fn show(&mut self, notification: SystemNotification);
}

impl Notifier for Box<dyn Notifier> {
    fn show(&mut self, notification: SystemNotification) {
        (**self).show(notification);
    }
}

/// A notifier that records shown notifications instead of displaying them.
///
/// Useful for headless tests and applications without a native notification
/// service: assertions read [`Self::shown`] while the application code stays
/// unchanged.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MemoryNotifier {
    shown: Vec<SystemNotification>,
}

impl MemoryNotifier {
    /// Creates an empty recorder.
    #[must_use]
    pub const fn new() -> Self {
        Self { shown: Vec::new() }
    }

    /// Returns the notifications shown so far, in order.
    #[must_use]
    pub fn shown(&self) -> &[SystemNotification] {
        &self.shown
    }

    /// Discards the recorded notifications.
    pub fn clear(&mut self) {
        self.shown.clear();
    }
}

impl Notifier for MemoryNotifier {
    fn show(&mut self, notification: SystemNotification) {
        self.shown.push(notification);
    }
}

/// A notifier that discards every notification.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NoopNotifier;

impl Notifier for NoopNotifier {
    fn show(&mut self, _notification: SystemNotification) {}
}

#[cfg(test)]
mod tests {
    use super::{MemoryNotifier, NoopNotifier, NotificationEvent, Notifier, SystemNotification};

    #[test]
    fn builders_configure_the_notification() {
        let plain = SystemNotification::new("Alice", "Hey!");
        assert_eq!(plain.title(), "Alice");
        assert_eq!(plain.body(), "Hey!");
        assert_eq!(plain.id(), None);
        assert_eq!(plain.icon(), None);
        assert_eq!(plain.app_id(), None);

        let full = plain
            .clone()
            .with_id("chat:alice")
            .with_icon("avatar.png")
            .with_app_id("Drawen.Example");
        assert_eq!(full.id(), Some("chat:alice"));
        assert_eq!(
            full.icon().map(|path| path.to_str()),
            Some(Some("avatar.png"))
        );
        assert_eq!(full.app_id(), Some("Drawen.Example"));
    }

    #[test]
    fn events_carry_the_correlation_id() {
        let activated = NotificationEvent::Activated {
            id: Some("chat:alice".to_owned()),
        };
        assert!(activated.is_activated());
        assert_eq!(activated.id(), Some("chat:alice"));

        let closed = NotificationEvent::Closed { id: None };
        assert!(!closed.is_activated());
        assert_eq!(closed.id(), None);
    }

    #[test]
    fn memory_notifier_records_shows_in_order() {
        let mut memory = MemoryNotifier::new();
        memory.show(SystemNotification::new("Alice", "Hey!").with_id("chat:alice"));
        memory.show(SystemNotification::new("Bob", "Ping"));
        assert_eq!(memory.shown().len(), 2);
        assert_eq!(memory.shown()[0].id(), Some("chat:alice"));
        memory.clear();
        assert_eq!(memory.shown(), []);
    }

    #[test]
    fn boxed_notifier_forwards_shows() {
        use std::{cell::RefCell, rc::Rc};

        struct Recorder(Rc<RefCell<Vec<SystemNotification>>>);
        impl Notifier for Recorder {
            fn show(&mut self, notification: SystemNotification) {
                self.0.borrow_mut().push(notification);
            }
        }

        let shown = Rc::new(RefCell::new(Vec::new()));
        let mut notifier: Box<dyn Notifier> = Box::new(Recorder(Rc::clone(&shown)));
        notifier.show(SystemNotification::new("Alice", "Hey!").with_id("chat:alice"));
        assert_eq!(shown.borrow().len(), 1);
        assert_eq!(shown.borrow()[0].id(), Some("chat:alice"));
    }

    #[test]
    fn noop_notifier_discards_writes() {
        let mut notifier = NoopNotifier;
        notifier.show(SystemNotification::new("Alice", "Hey!"));
    }
}
