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
#[non_exhaustive]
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
/// XDG Settings portal's `org.freedesktop.appearance` namespace, plus a full
/// environment palette when one is available) and delivers it once at startup
/// and again whenever the user changes the system scheme. The accent is
/// optional — many desktops report only a light/dark preference.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct SystemColorScheme {
    preference: ColorSchemePreference,
    accent: Option<Color>,
    palette: Option<SystemPalette>,
}

impl SystemColorScheme {
    /// Creates a scheme with a preference and no accent color.
    #[must_use]
    pub const fn new(preference: ColorSchemePreference) -> Self {
        Self {
            preference,
            accent: None,
            palette: None,
        }
    }

    /// Returns this scheme with the desktop's accent color.
    #[must_use]
    pub const fn with_accent(mut self, accent: Color) -> Self {
        self.accent = Some(accent);
        self
    }

    /// Returns this scheme with a full environment palette.
    ///
    /// The palette is the most specific source: its roles override the
    /// built-in light/dark palettes, and its accent wins over [`Self::accent`].
    #[must_use]
    pub const fn with_palette(mut self, palette: SystemPalette) -> Self {
        self.palette = Some(palette);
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

    /// Returns the full environment palette, if one is available.
    #[must_use]
    pub const fn palette(&self) -> Option<SystemPalette> {
        self.palette
    }
}

/// A full color palette observed from the desktop environment.
///
/// Plain data with one optional field per semantic role, in the vocabulary of
/// the `Theme` trait. A platform adapter fills the roles its desktop actually
/// reports (on Linux: Omarchy's `colors.toml` or KDE's `kdeglobals`); every
/// `None` keeps the built-in palette's value or its derivation, so a partial
/// palette still themes the whole app. Public fields like `WindowOptions`:
/// the bag is filled by parsers, not built through twenty setters.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct SystemPalette {
    /// Main application background.
    pub background: Option<Color>,
    /// Panel and card surface.
    pub surface: Option<Color>,
    /// Surface raised above [`Self::surface`], such as a menu.
    pub raised_surface: Option<Color>,
    /// Default text and icon color.
    pub foreground: Option<Color>,
    /// Highlight color for focused and selected controls.
    pub accent: Option<Color>,
    /// Text and icon color on an accent fill.
    pub accent_foreground: Option<Color>,
    /// Outline color for dividers and inputs.
    pub border: Option<Color>,
    /// Neutral interactive control surface.
    pub control_background: Option<Color>,
    /// Background tint behind selected text or rows.
    pub selection: Option<Color>,
    /// Secondary label and hint color.
    pub muted_foreground: Option<Color>,
    /// Disabled text and icon color.
    pub disabled_foreground: Option<Color>,
    /// Positive status color.
    pub success: Option<Color>,
    /// Caution status color.
    pub warning: Option<Color>,
    /// Destructive status color.
    pub danger: Option<Color>,
    /// Custom title-bar background.
    pub title_bar_background: Option<Color>,
}

impl SystemPalette {
    /// Creates an empty palette: every role keeps the built-in value.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            background: None,
            surface: None,
            raised_surface: None,
            foreground: None,
            accent: None,
            accent_foreground: None,
            border: None,
            control_background: None,
            selection: None,
            muted_foreground: None,
            disabled_foreground: None,
            success: None,
            warning: None,
            danger: None,
            title_bar_background: None,
        }
    }

    /// Returns whether the palette reports no role at all.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.background.is_none()
            && self.surface.is_none()
            && self.raised_surface.is_none()
            && self.foreground.is_none()
            && self.accent.is_none()
            && self.accent_foreground.is_none()
            && self.border.is_none()
            && self.control_background.is_none()
            && self.selection.is_none()
            && self.muted_foreground.is_none()
            && self.disabled_foreground.is_none()
            && self.success.is_none()
            && self.warning.is_none()
            && self.danger.is_none()
            && self.title_bar_background.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::{ColorSchemePreference, SystemColorScheme, SystemPalette};
    use crate::Color;

    #[test]
    fn a_default_scheme_expresses_no_preference() {
        let scheme = SystemColorScheme::default();
        assert_eq!(scheme.preference(), ColorSchemePreference::NoPreference);
        assert_eq!(scheme.accent(), None);
        assert_eq!(scheme.palette(), None);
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

    #[test]
    fn a_palette_rides_along_and_stays_optional() {
        let palette = SystemPalette {
            background: Some(Color::rgb(0.1, 0.1, 0.12)),
            accent: Some(Color::rgb(0.68, 0.13, 0.13)),
            ..SystemPalette::default()
        };
        let scheme = SystemColorScheme::new(ColorSchemePreference::Dark).with_palette(palette);
        assert_eq!(scheme.palette(), Some(palette));
        assert_eq!(scheme.palette().expect("palette").foreground, None);
        assert_eq!(SystemColorScheme::default().palette(), None);
    }
}
