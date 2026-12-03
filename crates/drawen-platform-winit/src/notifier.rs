//! OS-backed system notifications for the winit adapter.
//!
//! [`NativeNotifier`] implements [`drawen_core::Notifier`] on top of
//! `notify-rust`: `WinRT` toasts on Windows, `NSUserNotificationCenter` on macOS,
//! and the XDG D-Bus notification service on Linux/BSD. Showing is cheap on
//! the UI thread: each notification gets one short-lived worker thread that
//! performs the blocking platform call and waits for the user's response, then
//! delivers a [`NotificationEvent`] through the closure the adapter provided.
//! The thread exits as soon as the notification resolves, so an idle
//! application keeps no notification threads at all.
//!
//! On Windows the notifier attributes toasts to the application itself, the
//! way Qt does for unpackaged apps: it registers an `AppUserModelID` derived
//! from the executable under `HKCU\SOFTWARE\Classes\AppUserModelId` with the
//! window title as `DisplayName`, once per id, before the first toast that
//! uses it. No Start-menu shortcut or installer is required.

use std::sync::Arc;

use drawen_core::{NotificationEvent, Notifier, SystemNotification};

/// A notifier backed by the operating system's notification service.
///
/// [`run`](crate::run) delivers one to the application through
/// `WindowApplication::attach_notifier`. Construction is infallible; when the
/// platform service is unavailable, shows degrade to no-ops, mirroring
/// [`ArboardClipboard`](crate::ArboardClipboard).
pub struct NativeNotifier {
    deliver: Arc<dyn Fn(NotificationEvent) + Send + Sync>,
    #[cfg(target_os = "windows")]
    app_id: String,
    #[cfg(target_os = "windows")]
    display_name: String,
    #[cfg(target_os = "windows")]
    registered: std::sync::Mutex<std::collections::HashSet<String>>,
}

impl NativeNotifier {
    /// Creates a notifier that hands resolved notification events to `deliver`.
    ///
    /// The closure runs on a notification worker thread, so it must only nudge
    /// the event loop (for example by sending a user event through a winit
    /// proxy); it must not touch the widget tree.
    pub fn new(deliver: impl Fn(NotificationEvent) + Send + Sync + 'static) -> Self {
        Self {
            deliver: Arc::new(deliver),
            #[cfg(target_os = "windows")]
            app_id: default_app_id(),
            #[cfg(target_os = "windows")]
            display_name: exe_stem(),
            #[cfg(target_os = "windows")]
            registered: std::sync::Mutex::new(std::collections::HashSet::new()),
        }
    }

    /// Returns this notifier with the name Windows shows for the application
    /// in toasts and the Action Center.
    ///
    /// The winit adapter sets the window title. Other platforms attribute
    /// notifications to the running process on their own and ignore this.
    #[must_use]
    pub fn with_display_name(self, name: impl Into<String>) -> Self {
        #[cfg(target_os = "windows")]
        {
            let mut notifier = self;
            notifier.display_name = name.into();
            notifier
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = name;
            self
        }
    }
}

impl Notifier for NativeNotifier {
    fn show(&mut self, notification: SystemNotification) {
        #[cfg(target_os = "windows")]
        let app_id = self.registered_app_id(&notification);
        let deliver = Arc::clone(&self.deliver);
        // One demand-sized thread per shown notification: it performs the
        // blocking show, waits for activation or dismissal, and exits. The
        // UI thread never blocks on the platform notification service.
        let _ = std::thread::Builder::new()
            .name("drawen-notification".to_owned())
            .spawn(move || {
                show_and_wait(
                    &notification,
                    deliver.as_ref(),
                    #[cfg(target_os = "windows")]
                    app_id.as_deref(),
                );
            });
    }
}

#[cfg(target_os = "windows")]
impl NativeNotifier {
    /// Resolves the AUMID for this notification, registering it on first use.
    ///
    /// Returns `None` when the registry is unavailable, so the toast falls
    /// back to the generic host and still appears.
    fn registered_app_id(&self, notification: &SystemNotification) -> Option<String> {
        let app_id = notification.app_id().unwrap_or(&self.app_id);
        let Ok(mut registered) = self.registered.lock() else {
            return None;
        };
        if registered.contains(app_id) {
            return Some(app_id.to_owned());
        }
        match register_app_id(app_id, &self.display_name) {
            Ok(()) => {
                registered.insert(app_id.to_owned());
                Some(app_id.to_owned())
            }
            // Restricted session or registry policy: degrade to the generic
            // host instead of dropping the notification.
            Err(_) => None,
        }
    }
}

/// Registers `app_id` under `HKCU\SOFTWARE\Classes\AppUserModelId` so Windows
/// attributes its toasts to `display_name` — the unpackaged-app mechanism Qt
/// and Tauri use. Writes only when the value is missing or stale.
#[cfg(target_os = "windows")]
fn register_app_id(app_id: &str, display_name: &str) -> windows_registry::Result<()> {
    let key = windows_registry::CURRENT_USER
        .create(format!(r"SOFTWARE\Classes\AppUserModelId\{app_id}"))?;
    if key.get_string("DisplayName").ok().as_deref() != Some(display_name) {
        key.set_string("DisplayName", display_name)?;
    }
    Ok(())
}

/// The executable's file stem, the fallback display name and AUMID source.
#[cfg(target_os = "windows")]
fn exe_stem() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|path| {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| "drawen".to_owned())
}

/// The default AUMID: the executable stem under a `Drawen.` prefix.
#[cfg(target_os = "windows")]
fn default_app_id() -> String {
    sanitize_app_id(&format!("Drawen.{}", exe_stem()))
}

/// Makes `raw` a valid AUMID: Windows allows at most 128 characters and no
/// spaces; keep ASCII letters, digits, `.`, `_`, and `-`, map the rest to `_`.
#[cfg(target_os = "windows")]
fn sanitize_app_id(raw: &str) -> String {
    let mut id: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    id.truncate(128);
    if id.is_empty() {
        "drawen".to_owned()
    } else {
        id
    }
}

fn show_and_wait(
    notification: &SystemNotification,
    deliver: &(dyn Fn(NotificationEvent) + Send + Sync),
    #[cfg(target_os = "windows")] app_id: Option<&str>,
) {
    let id = notification.id().map(str::to_owned);
    let mut native = notify_rust::Notification::new();
    native
        .summary(notification.title())
        .body(notification.body());
    if let Some(icon) = notification.icon() {
        native.image_path(&icon.to_string_lossy());
    }
    #[cfg(target_os = "windows")]
    if let Some(app_id) = app_id {
        native.app_id(app_id);
    }
    let Ok(handle) = native.show() else {
        // No notification service (headless session, missing D-Bus, denied
        // permission): degrade silently like the clipboard adapter.
        return;
    };
    let _ = handle.wait_for_response(|response: &notify_rust::NotificationResponse| {
        deliver(event_for(id.clone(), response));
    });
}

/// Maps a platform response to the normalized Drawen event.
fn event_for(
    id: Option<String>,
    response: &notify_rust::NotificationResponse,
) -> NotificationEvent {
    match response {
        notify_rust::NotificationResponse::Default
        | notify_rust::NotificationResponse::Action(_)
        | notify_rust::NotificationResponse::Reply(_) => NotificationEvent::Activated { id },
        notify_rust::NotificationResponse::Closed(_) => NotificationEvent::Closed { id },
    }
}

#[cfg(test)]
mod tests {
    use drawen_core::NotificationEvent;
    use notify_rust::{CloseReason, NotificationResponse};

    use super::event_for;

    #[test]
    fn body_clicks_and_actions_activate() {
        let id = Some("chat:alice".to_owned());
        for response in [
            NotificationResponse::Default,
            NotificationResponse::Action("open".to_owned()),
            NotificationResponse::Reply("see you".to_owned()),
        ] {
            assert_eq!(
                event_for(id.clone(), &response),
                NotificationEvent::Activated { id: id.clone() }
            );
        }
    }

    #[test]
    fn every_close_reason_closes() {
        for reason in [
            CloseReason::Expired,
            CloseReason::Dismissed,
            CloseReason::CloseAction,
            CloseReason::Other(7),
        ] {
            assert_eq!(
                event_for(None, &NotificationResponse::Closed(reason)),
                NotificationEvent::Closed { id: None }
            );
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn app_ids_stay_within_windows_restrictions() {
        use super::sanitize_app_id;

        assert_eq!(sanitize_app_id("Drawen.my-app_1.0"), "Drawen.my-app_1.0");
        assert_eq!(sanitize_app_id("My App (2026)"), "My_App__2026_");
        assert_eq!(sanitize_app_id("Приложение"), "__________");
        assert_eq!(sanitize_app_id(""), "drawen");
        let long = sanitize_app_id(&"a".repeat(300));
        assert_eq!(long.len(), 128);
    }

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "writes to the current user's registry"]
    fn registers_a_display_name_under_appusermodelid() {
        use super::register_app_id;

        let app_id = "Drawen.NotificationRegistrationTest";
        let path = format!(r"SOFTWARE\Classes\AppUserModelId\{app_id}");
        register_app_id(app_id, "Drawen test").expect("registry write succeeds");
        let key = windows_registry::CURRENT_USER
            .open(&path)
            .expect("key exists");
        assert_eq!(
            key.get_string("DisplayName").expect("value exists"),
            "Drawen test"
        );
        register_app_id(app_id, "Drawen test renamed").expect("update succeeds");
        assert_eq!(
            key.get_string("DisplayName").expect("value exists"),
            "Drawen test renamed"
        );
        windows_registry::CURRENT_USER
            .remove_tree(&path)
            .expect("cleanup succeeds");
    }
}
