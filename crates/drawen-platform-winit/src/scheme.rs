//! Desktop color scheme from the operating system and environment palettes.
//!
//! Every source is read once at startup and delivered through
//! `WindowApplication::color_scheme_changed` before the first layout, and
//! re-read when the window regains focus; there is no polling, so an idle
//! application schedules no frames and spends no CPU on the scheme.
//!
//! - **Linux**: the XDG Settings portal (`org.freedesktop.appearance`) plus
//!   the first available full palette — Omarchy's `colors.toml`, a Qt color
//!   scheme (qtengine, qt6ct/qt5ct), or KDE's `kdeglobals`. The portal's
//!   `SettingChanged` signal is watched on one dedicated thread and pushes
//!   every change; without a session bus the read degrades to no preference
//!   and the watcher exits quietly, mirroring the `NativeNotifier`
//!   degradation.
//! - **macOS**: the effective appearance, the control accent, and the system
//!   colors (backgrounds, labels, selection, separator, status colors) as a
//!   full palette. Queries run on the main thread, like the reduced-motion
//!   query; focus regain picks up changes.
//! - **Windows**: the apps light/dark preference and the DWM accent color
//!   from the registry. The OS exposes no full UI palette through safe
//!   queries, so the built-in palettes supply the remaining roles.
//! - Other platforms report no preference; the contract stays available so
//!   applications can forward it unconditionally.

#[cfg(target_os = "linux")]
mod palette;

mod decode;

#[cfg(target_os = "linux")]
mod imp {
    use drawen_core::{Color, ColorSchemePreference, SystemColorScheme};
    use futures_lite::StreamExt;
    use zbus::wire::{OwnedVariant, Variant};

    const APPEARANCE: &str = "org.freedesktop.appearance";

    #[zbus::proxy(
        interface = "org.freedesktop.portal.Settings",
        default_service = "org.freedesktop.portal.Desktop",
        default_path = "/org/freedesktop/portal/desktop"
    )]
    trait Settings {
        /// Reads one setting. The deprecated `Read` is implemented by every
        /// portal version and returns the value inside two variant layers;
        /// [`peeled`] normalizes both wrappings.
        fn read(&self, namespace: &str, key: &str) -> zbus::Result<OwnedVariant>;

        #[zbus(signal)]
        fn setting_changed(
            &self,
            namespace: &str,
            key: &str,
            value: Variant<'_>,
        ) -> zbus::Result<()>;
    }

    /// Reads the current appearance scheme, degrading to no preference when
    /// the session bus or the Settings portal is unavailable.
    pub(crate) fn current() -> SystemColorScheme {
        zbus::block_on(async {
            let Ok(connection) = zbus::Connection::session().await else {
                return SystemColorScheme::default();
            };
            let Ok(proxy) = settings_proxy(&connection).await else {
                return SystemColorScheme::default();
            };
            read_scheme(&proxy).await
        })
    }

    /// Watches the portal for appearance changes on a dedicated thread.
    ///
    /// `initial` is the scheme the adapter already delivered at startup; the
    /// watcher re-reads after subscribing (so a change between the startup
    /// read and the subscription is not lost) and delivers only values that
    /// differ from the last delivered scheme. The closure runs on the watcher
    /// thread and must only nudge the event loop.
    // The scheme is a Copy value bag moved into the watcher thread once at
    // startup; by-value keeps the delivery contract simple.
    #[allow(clippy::large_types_passed_by_value)]
    pub(crate) fn watch(
        initial: SystemColorScheme,
        deliver: impl Fn(SystemColorScheme) + Send + 'static,
    ) {
        let _ = std::thread::Builder::new()
            .name("drawen-color-scheme".to_owned())
            .spawn(move || {
                zbus::block_on(async move {
                    let Ok(connection) = zbus::Connection::session().await else {
                        return;
                    };
                    let Ok(proxy) = settings_proxy(&connection).await else {
                        return;
                    };
                    let Ok(mut signals) = proxy.receive_setting_changed().await else {
                        return;
                    };
                    let mut preference = initial.preference();
                    let mut accent = initial.accent();
                    let mut last = initial;
                    // Subscribe-then-read: a change landing between the
                    // startup read and the subscription still arrives here.
                    let observed = read_scheme(&proxy).await;
                    if observed != last {
                        preference = observed.preference();
                        accent = observed.accent();
                        last = observed;
                        deliver(observed);
                    }
                    while let Some(signal) = signals.next().await {
                        let Ok(args) = signal.args() else {
                            continue;
                        };
                        if *args.namespace() != APPEARANCE {
                            continue;
                        }
                        let value = peeled(args.value());
                        match *args.key() {
                            "color-scheme" => preference = preference_from(value),
                            "accent-color" => accent = accent_from(value),
                            _ => continue,
                        }
                        let next = scheme_from(preference, accent);
                        if next != last {
                            last = next;
                            deliver(next);
                        }
                    }
                });
            });
    }

    async fn settings_proxy(connection: &zbus::Connection) -> zbus::Result<SettingsProxy<'_>> {
        SettingsProxy::builder(connection)
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
    }

    async fn read_scheme(proxy: &SettingsProxy<'_>) -> SystemColorScheme {
        let preference = proxy
            .read(APPEARANCE, "color-scheme")
            .await
            .map_or(ColorSchemePreference::NoPreference, |value| {
                preference_from(peeled(&value))
            });
        let accent = proxy
            .read(APPEARANCE, "accent-color")
            .await
            .ok()
            .and_then(|value| accent_from(peeled(&value)));
        // The environment palette is the most specific source: when the
        // desktop ships a full theme, its mode defines the appearance and its
        // roles override the built-in palettes. The portal accent stays the
        // fallback accent for palettes that report none.
        if let Some((palette, mode)) = super::palette::read() {
            return scheme_from(mode, accent).with_palette(palette);
        }
        scheme_from(preference, accent)
    }

    fn scheme_from(preference: ColorSchemePreference, accent: Option<Color>) -> SystemColorScheme {
        let scheme = SystemColorScheme::new(preference);
        match accent {
            Some(accent) => scheme.with_accent(accent),
            None => scheme,
        }
    }

    /// Unwraps nested variant layers: `Read` double-wraps its value,
    /// `SettingChanged` wraps it once, and some backends wrap inconsistently.
    fn peeled<'a>(value: &'a Variant<'a>) -> &'a Variant<'a> {
        match value {
            Variant::Variant(inner) => peeled(inner),
            _ => value,
        }
    }

    fn preference_from(value: &Variant<'_>) -> ColorSchemePreference {
        match value.downcast_ref::<u32>() {
            Ok(1) => ColorSchemePreference::Dark,
            Ok(2) => ColorSchemePreference::Light,
            // Unknown values are no preference, per the portal specification.
            _ => ColorSchemePreference::NoPreference,
        }
    }

    fn accent_from(value: &Variant<'_>) -> Option<Color> {
        let (red, green, blue) = value.downcast_ref::<(f64, f64, f64)>().ok()?;
        // Out-of-range components mean the desktop reports no usable accent.
        if !(0.0..=1.0).contains(&red)
            || !(0.0..=1.0).contains(&green)
            || !(0.0..=1.0).contains(&blue)
        {
            return None;
        }
        // The components are validated to 0.0..=1.0, so the narrowing cast
        // only rounds within the normalized color range.
        #[allow(clippy::cast_possible_truncation)]
        Some(Color::rgb(red as f32, green as f32, blue as f32))
    }

    #[cfg(test)]
    mod tests {
        use super::{accent_from, peeled, preference_from};
        use drawen_core::{Color, ColorSchemePreference};
        use zbus::wire::Variant;

        #[test]
        fn preference_decodes_the_portal_values() {
            assert_eq!(
                preference_from(&Variant::from(1u32)),
                ColorSchemePreference::Dark
            );
            assert_eq!(
                preference_from(&Variant::from(2u32)),
                ColorSchemePreference::Light
            );
            assert_eq!(
                preference_from(&Variant::from(0u32)),
                ColorSchemePreference::NoPreference
            );
            // Unknown values and wrong types are no preference.
            assert_eq!(
                preference_from(&Variant::from(7u32)),
                ColorSchemePreference::NoPreference
            );
            assert_eq!(
                preference_from(&Variant::from("dark")),
                ColorSchemePreference::NoPreference
            );
        }

        #[test]
        fn peeled_unwraps_the_deprecated_read_double_variant() {
            let double =
                Variant::Variant(Box::new(Variant::Variant(Box::new(Variant::from(2u32)))));
            assert_eq!(
                preference_from(peeled(&double)),
                ColorSchemePreference::Light
            );
            let single = Variant::Variant(Box::new(Variant::from(1u32)));
            assert_eq!(
                preference_from(peeled(&single)),
                ColorSchemePreference::Dark
            );
        }

        #[test]
        fn accent_decodes_an_srgb_triple() {
            let value = Variant::from((0.2f64, 0.4f64, 0.8f64));
            assert_eq!(accent_from(&value), Some(Color::rgb(0.2, 0.4, 0.8)));
            let wrapped = Variant::Variant(Box::new(value));
            assert_eq!(
                accent_from(peeled(&wrapped)),
                Some(Color::rgb(0.2, 0.4, 0.8))
            );
        }

        #[test]
        fn accent_rejects_out_of_range_and_wrong_types() {
            assert_eq!(accent_from(&Variant::from((1.5f64, 0.0, 0.0))), None);
            assert_eq!(accent_from(&Variant::from((-0.1f64, 0.0, 0.0))), None);
            assert_eq!(accent_from(&Variant::from((f64::NAN, 0.0, 0.0))), None);
            assert_eq!(accent_from(&Variant::from(1u32)), None);
        }

        #[test]
        fn the_startup_read_is_safe_without_a_portal() {
            // The read must work before any window exists and degrade to no
            // preference without a session bus. The value itself depends on
            // the host desktop.
            let _ = super::current();
        }
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use drawen_core::{ColorSchemePreference, SystemColorScheme};

    use super::decode;

    /// Reads the apps light/dark preference and the DWM accent color.
    pub(crate) fn current() -> SystemColorScheme {
        let mut scheme = SystemColorScheme::new(apps_use_light_theme());
        if let Some(accent) = dwm_accent() {
            scheme = scheme.with_accent(accent);
        }
        scheme
    }

    /// No push source: the registry has no change notification a safe query
    /// can subscribe to, so focus regain re-reads (the reduced-motion
    /// pattern).
    #[allow(clippy::large_types_passed_by_value)]
    pub(crate) fn watch(
        _initial: SystemColorScheme,
        _deliver: impl Fn(SystemColorScheme) + Send + 'static,
    ) {
    }

    fn apps_use_light_theme() -> ColorSchemePreference {
        let Ok(key) = windows_registry::CURRENT_USER
            .open(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        else {
            return ColorSchemePreference::NoPreference;
        };
        match key.get_u32("AppsUseLightTheme") {
            Ok(0) => ColorSchemePreference::Dark,
            Ok(1) => ColorSchemePreference::Light,
            _ => ColorSchemePreference::NoPreference,
        }
    }

    fn dwm_accent() -> Option<drawen_core::Color> {
        let key = windows_registry::CURRENT_USER
            .open(r"Software\Microsoft\Windows\DWM")
            .ok()?;
        // AccentColor (Win10+) is ABGR; the older ColorizationColor is ARGB.
        if let Ok(value) = key.get_u32("AccentColor") {
            return Some(decode::accent_from_abgr(value));
        }
        key.get_u32("ColorizationColor")
            .ok()
            .map(decode::accent_from_argb)
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn the_startup_read_is_safe_without_a_window() {
            // The query must work before any window exists; the value itself
            // depends on the host OS settings.
            let _ = super::current();
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;

    use drawen_core::{Color, ColorSchemePreference, SystemColorScheme, SystemPalette};
    use objc2::{MainThreadMarker, rc::Retained};
    use objc2_app_kit::{NSApplication, NSColor, NSColorSpace};

    use super::decode;

    /// Reads the effective appearance, accent, and system colors.
    ///
    /// Main-thread only, like the reduced-motion query: the adapter calls
    /// this at startup and on focus regain, both on the event-loop thread.
    /// The dynamic system colors resolve inside the app's effective
    /// appearance, and the resolved background implies the light/dark mode.
    pub(crate) fn current() -> SystemColorScheme {
        let Some(marker) = MainThreadMarker::new() else {
            return SystemColorScheme::default();
        };
        let application = NSApplication::sharedApplication(marker);
        let appearance = application.effectiveAppearance();
        let palette = {
            let cell = RefCell::new(SystemPalette::new());
            let resolve = block2::StackBlock::new(|| {
                *cell.borrow_mut() = read_palette();
            });
            appearance.performAsCurrentDrawingAppearance(&resolve);
            cell.into_inner()
        };
        let preference = palette
            .background
            .map_or(ColorSchemePreference::NoPreference, |background| {
                decode::mode_for_background(background)
            });
        let mut scheme = SystemColorScheme::new(preference);
        if let Some(accent) = palette.accent {
            scheme = scheme.with_accent(accent);
        }
        if !palette.is_empty() {
            scheme = scheme.with_palette(palette);
        }
        scheme
    }

    /// No push source wired yet: focus regain re-reads the system colors
    /// (the reduced-motion pattern).
    #[allow(clippy::large_types_passed_by_value)]
    pub(crate) fn watch(
        _initial: SystemColorScheme,
        _deliver: impl Fn(SystemColorScheme) + Send + 'static,
    ) {
    }

    /// The system colors in the vocabulary of the `Theme` trait.
    fn read_palette() -> SystemPalette {
        let mut palette = SystemPalette::new();
        palette.background = system_color(&NSColor::windowBackgroundColor());
        palette.surface = system_color(&NSColor::underPageBackgroundColor());
        palette.foreground = system_color(&NSColor::labelColor());
        palette.accent = system_color(&NSColor::controlAccentColor());
        palette.accent_foreground = system_color(&NSColor::selectedControlTextColor());
        palette.border = system_color(&NSColor::separatorColor());
        palette.control_background = system_color(&NSColor::controlBackgroundColor());
        palette.selection = system_color(&NSColor::selectedContentBackgroundColor());
        palette.muted_foreground = system_color(&NSColor::secondaryLabelColor());
        palette.disabled_foreground = system_color(&NSColor::tertiaryLabelColor());
        palette.success = system_color(&NSColor::systemGreenColor());
        palette.warning = system_color(&NSColor::systemYellowColor());
        palette.danger = system_color(&NSColor::systemRedColor());
        palette
    }

    /// Resolves a dynamic system color into sRGBA components.
    fn system_color(color: &Retained<NSColor>) -> Option<Color> {
        let space = NSColorSpace::sRGBColorSpace();
        let rgb = color.colorUsingColorSpace(&space)?;
        decode::color_from_components(
            rgb.redComponent(),
            rgb.greenComponent(),
            rgb.blueComponent(),
            rgb.alphaComponent(),
        )
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn the_startup_read_is_safe_on_the_main_thread() {
            // Test harnesses run on the main thread, the only thread allowed
            // to touch AppKit. The value depends on the host OS settings.
            let _ = super::current();
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod imp {
    use drawen_core::SystemColorScheme;

    /// Platforms without a portable scheme query report no preference.
    pub(crate) fn current() -> SystemColorScheme {
        SystemColorScheme::default()
    }

    /// No scheme source to watch yet; the startup value is the only delivery.
    #[allow(clippy::large_types_passed_by_value)]
    pub(crate) fn watch(
        _initial: SystemColorScheme,
        _deliver: impl Fn(SystemColorScheme) + Send + 'static,
    ) {
    }
}

pub(crate) use imp::{current, watch};
