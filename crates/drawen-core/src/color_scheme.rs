//! Desktop color-scheme contracts shared by applications and platform adapters.
//!
//! These types describe the color scheme the desktop environment prefers —
//! the light/dark appearance and the accent color a user picks in system
//! settings. They are plain data: a platform adapter observes the desktop and
//! delivers a [`SystemColorScheme`] through
//! `WindowApplication::color_scheme_changed`, and the application decides how
//! to theme itself from it. Widgets never query the operating system.

use crate::Color;

/// The appearance a desktop environment prefers.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ColorSchemePreference {
    /// The desktop expresses no preference; applications keep their own default.
    #[default]
    NoPreference,
    /// The desktop prefers a dark appearance.
    Dark,
    /// The desktop prefers a light appearance.
    Light,
}

/// The color scheme reported by the desktop environment.
///
/// Plain data: the adapter reads it from the desktop (on Linux through the
/// XDG Settings portal's `org.freedesktop.appearance` namespace) and delivers
/// it once at startup and again whenever the user changes the system scheme.
/// The accent is optional — many desktops report only a light/dark preference.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SystemColorScheme {
    preference: ColorSchemePreference,
    accent: Option<Color>,
}

impl SystemColorScheme {
    /// Creates a scheme with a preference and no accent color.
    #[must_use]
    pub const fn new(preference: ColorSchemePreference) -> Self {
        Self {
            preference,
            accent: None,
        }
    }

    /// Returns this scheme with the desktop's accent color.
    #[must_use]
    pub const fn with_accent(mut self, accent: Color) -> Self {
        self.accent = Some(accent);
        self
    }

    /// Returns the desktop's light/dark preference.
    #[must_use]
    pub const fn preference(&self) -> ColorSchemePreference {
        self.preference
    }

    /// Returns the desktop's accent color, if it reports one.
    #[must_use]
    pub const fn accent(&self) -> Option<Color> {
        self.accent
    }
}

#[cfg(test)]
mod tests {
    use super::{ColorSchemePreference, SystemColorScheme};
    use crate::Color;

    #[test]
    fn a_default_scheme_expresses_no_preference() {
        let scheme = SystemColorScheme::default();
        assert_eq!(scheme.preference(), ColorSchemePreference::NoPreference);
        assert_eq!(scheme.accent(), None);
    }

    #[test]
    fn builders_round_trip_the_preference_and_accent() {
        let accent = Color::rgb(0.2, 0.4, 0.8);
        let scheme = SystemColorScheme::new(ColorSchemePreference::Light).with_accent(accent);
        assert_eq!(scheme.preference(), ColorSchemePreference::Light);
        assert_eq!(scheme.accent(), Some(accent));
        assert_eq!(
            SystemColorScheme::new(ColorSchemePreference::Dark),
            SystemColorScheme::new(ColorSchemePreference::Dark)
        );
        assert_ne!(scheme, SystemColorScheme::new(ColorSchemePreference::Light));
    }
}
