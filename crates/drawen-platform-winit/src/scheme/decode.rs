//! Pure decoders shared by the platform scheme sources.
//!
//! The operating systems report colors in their own encodings — Windows
//! registry DWORDs, macOS `CGFloat` components — and these helpers turn them
//! into Drawen colors without touching any platform API, so they are unit
//! tested on every host.

use drawen_core::{Color, ColorSchemePreference};

/// Decodes the Windows DWM `AccentColor` DWORD (`0xAABBGGRR`).
// Every component is masked to 0xFF before the narrowing cast.
#[allow(clippy::cast_possible_truncation)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(super) fn accent_from_abgr(value: u32) -> Color {
    Color::rgba8(
        (value & 0xFF) as u8,
        ((value >> 8) & 0xFF) as u8,
        ((value >> 16) & 0xFF) as u8,
        ((value >> 24) & 0xFF) as u8,
    )
}

/// Decodes the Windows `ColorizationColor` DWORD (`0xAARRGGBB`).
// Every component is masked to 0xFF before the narrowing cast.
#[allow(clippy::cast_possible_truncation)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(super) fn accent_from_argb(value: u32) -> Color {
    Color::rgba8(
        ((value >> 16) & 0xFF) as u8,
        ((value >> 8) & 0xFF) as u8,
        (value & 0xFF) as u8,
        ((value >> 24) & 0xFF) as u8,
    )
}

/// Builds a color from macOS sRGB components, clamping into the normalized
/// range. Non-finite components mean the color could not be resolved.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn color_from_components(red: f64, green: f64, blue: f64, alpha: f64) -> Option<Color> {
    if !red.is_finite() || !green.is_finite() || !blue.is_finite() || !alpha.is_finite() {
        return None;
    }
    let clamp = |value: f64| {
        // Clamped to 0.0..=1.0 first, so the cast only rounds within range.
        #[allow(clippy::cast_possible_truncation)]
        let clamped = value.clamp(0.0, 1.0) as f32;
        clamped
    };
    Some(Color::rgba(
        clamp(red),
        clamp(green),
        clamp(blue),
        clamp(alpha),
    ))
}

/// The appearance a background luminance implies, for palettes and custom
/// appearances without an explicit mode.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
pub(super) fn mode_for_background(background: Color) -> ColorSchemePreference {
    if background.relative_luminance() < 0.5 {
        ColorSchemePreference::Dark
    } else {
        ColorSchemePreference::Light
    }
}

#[cfg(test)]
mod tests {
    use drawen_core::{Color, ColorSchemePreference};

    use super::{accent_from_abgr, accent_from_argb, color_from_components, mode_for_background};

    #[test]
    fn windows_dword_encodings_decode() {
        // AccentColor is ABGR: red in the low byte.
        assert_eq!(
            accent_from_abgr(0xFF_22_22_AD),
            Color::rgba8(0xAD, 0x22, 0x22, 0xFF)
        );
        // ColorizationColor is ARGB: red in the third byte.
        assert_eq!(
            accent_from_argb(0xFF_AD_22_22),
            Color::rgba8(0xAD, 0x22, 0x22, 0xFF)
        );
        assert_eq!(accent_from_abgr(0), Color::rgba8(0, 0, 0, 0));
    }

    #[test]
    fn macos_components_clamp_and_reject_non_finite() {
        assert_eq!(
            color_from_components(0.2, 0.4, 0.8, 1.0),
            Some(Color::rgb(0.2, 0.4, 0.8))
        );
        assert_eq!(
            color_from_components(1.5, -0.2, 0.5, 2.0),
            Some(Color::rgba(1.0, 0.0, 0.5, 1.0))
        );
        assert_eq!(color_from_components(f64::NAN, 0.0, 0.0, 1.0), None);
        assert_eq!(color_from_components(0.0, 0.0, 0.0, f64::INFINITY), None);
    }

    #[test]
    fn background_luminance_implies_the_mode() {
        assert_eq!(
            mode_for_background(Color::rgb(0.094, 0.102, 0.122)),
            ColorSchemePreference::Dark
        );
        assert_eq!(
            mode_for_background(Color::rgb(0.99, 0.99, 0.94)),
            ColorSchemePreference::Light
        );
    }
}
