//! OS-level reduced-motion preference queries.
//!
//! The adapter reads the preference once at window creation and re-reads it
//! when the window regains focus, then delivers changes through
//! `WindowApplication::motion_preference_changed`. There is no polling: the
//! query runs only on those two event-driven moments.

/// Returns whether the operating system asks applications to reduce motion.
///
/// Windows reports the "animation effects" accessibility setting through
/// `SPI_GETCLIENTAREAANIMATION`; macOS reports "reduce motion" through
/// `NSWorkspace`. Platforms without a portable setting (Linux desktops keep
/// it per toolkit) report `false`, leaving the preference to the application.
#[cfg(target_os = "windows")]
pub(crate) fn reduced_motion() -> bool {
    // Windows persists SPI_SETCLIENTAREAANIMATION (Settings > Accessibility >
    // Visual effects > "Animation effects") into the UserPreferencesMask
    // binary under Control Panel\Desktop: byte 4, bit 0x02, the same layout
    // Wine's win32u uses. Reading the persisted mask through the safe
    // registry wrapper keeps the adapter free of unsafe FFI; a missing or
    // short value keeps animations on rather than guessing.
    let Ok(key) = windows_registry::CURRENT_USER.open(r"Control Panel\Desktop") else {
        return false;
    };
    let Ok(mask) = key.get_value("UserPreferencesMask") else {
        return false;
    };
    mask.get(4).is_some_and(|byte| byte & 0x02 == 0)
}

/// Returns whether the operating system asks applications to reduce motion.
#[cfg(target_os = "macos")]
pub(crate) fn reduced_motion() -> bool {
    use objc2_app_kit::NSWorkspace;

    // The event loop runs on the main thread, the only thread allowed to
    // touch NSWorkspace.
    let workspace = NSWorkspace::sharedWorkspace();
    workspace.accessibilityDisplayShouldReduceMotion()
}

/// Returns whether the operating system asks applications to reduce motion.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub(crate) const fn reduced_motion() -> bool {
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_preference_query_is_safe_without_a_window() {
        // The query must work before any window exists; the adapter calls it
        // during startup. The value itself depends on the host OS setting.
        let _ = super::reduced_motion();
    }
}
