use std::time::Duration;

use drawen_core::{Color, CornerRadii, Insets};
use drawen_render::{DEFAULT_DPI, Easing, FontFamily, FontStyle, FontWeight};

use crate::{
    FocusStyle, Theme,
    dss::StyleSheet,
    dss::StyleTarget,
    dss::style::{DssStyle, DssTokens},
};

/// A [`Theme`] whose values are resolved from a [`StyleSheet`].
///
/// The stylesheet remains the source of truth at construction time. Values not
/// supplied by DSS continue to come from `T`, preserving custom themes and the
/// appearance of existing applications.
#[derive(Clone, Debug)]
pub struct DssTheme<T> {
    fallback: T,
    root: DssStyle,
}

impl<T> DssTheme<T> {
    /// Returns the semantic theme used for properties absent from DSS.
    #[must_use]
    pub const fn fallback(&self) -> &T {
        &self.fallback
    }

    fn tokens(&self) -> Option<&DssTokens> {
        self.root.tokens.as_deref()
    }
}

impl<T: Theme> DssTheme<T> {
    /// Resolves `stylesheet` against the standard theme targets.
    #[must_use]
    pub fn new(fallback: T, stylesheet: &StyleSheet) -> Self {
        let color_scheme = if fallback.background().relative_luminance() > 0.5 {
            crate::dss::MediaColorScheme::Light
        } else {
            crate::dss::MediaColorScheme::Dark
        };
        let media = crate::dss::MediaContext {
            color_scheme,
            reduced_motion: false,
            viewport_width: None,
        };
        Self::with_media(fallback, stylesheet, media)
    }

    /// Resolves `stylesheet` against `:root` under an explicit [`MediaContext`].
    #[must_use]
    pub fn with_media(
        fallback: T,
        stylesheet: &StyleSheet,
        media: crate::dss::MediaContext,
    ) -> Self {
        Self {
            fallback,
            root: stylesheet.resolve_with_media(&StyleTarget::root(), &media),
        }
    }
}

impl<T: Theme> Theme for DssTheme<T> {
    fn background(&self) -> Color {
        self.root
            .background
            .unwrap_or_else(|| self.fallback.background())
    }

    fn foreground(&self) -> Color {
        self.root
            .foreground
            .unwrap_or_else(|| self.fallback.foreground())
    }

    fn accent(&self) -> Color {
        self.root.accent.unwrap_or_else(|| self.fallback.accent())
    }

    fn surface(&self) -> Color {
        self.tokens()
            .and_then(|tokens| tokens.surface)
            .or(self.root.background)
            .unwrap_or_else(|| self.fallback.surface())
    }

    fn raised_surface(&self) -> Color {
        self.tokens()
            .and_then(|tokens| tokens.raised_surface)
            .unwrap_or_else(|| self.fallback.raised_surface())
    }

    fn border(&self) -> Color {
        self.root
            .border
            .map_or_else(|| self.fallback.border(), |border| border.color)
    }

    fn focus_ring(&self) -> Color {
        self.tokens()
            .and_then(|tokens| tokens.focus_ring)
            .or(self.root.accent)
            .unwrap_or_else(|| self.fallback.focus_ring())
    }

    fn focus_style(&self) -> FocusStyle {
        self.root
            .focus_style
            .unwrap_or_else(|| self.fallback.focus_style())
    }

    fn shadow(&self) -> Color {
        self.tokens()
            .and_then(|tokens| tokens.shadow)
            .unwrap_or_else(|| self.fallback.shadow())
    }

    fn shadow_color(&self) -> Color {
        self.tokens()
            .and_then(|tokens| tokens.shadow)
            .unwrap_or_else(|| self.fallback.shadow_color())
    }

    fn elevation_tint(&self, elevation: f32) -> Color {
        self.fallback.elevation_tint(elevation)
    }

    fn scrim(&self) -> Color {
        self.tokens()
            .and_then(|tokens| tokens.scrim)
            .unwrap_or_else(|| self.fallback.scrim())
    }

    fn backdrop_blur(&self) -> f32 {
        self.root
            .backdrop_blur
            .unwrap_or_else(|| self.fallback.backdrop_blur())
    }

    fn surface_alpha(&self) -> f32 {
        self.fallback.surface_alpha()
    }

    fn glass_material(&self) -> crate::GlassSpec {
        let Some(blur) = self.root.backdrop_blur else {
            return self.fallback.glass_material();
        };
        let fallback = self.fallback.glass_material();
        if blur > 0.0 && fallback == crate::GlassSpec::SOLID {
            crate::GlassSpec::new(blur, self.surface_alpha())
                .with_border_highlight(0.18)
                .with_specular_alpha(0.08)
                .with_squircle(3.2)
        } else {
            fallback.with_blur_radius(blur)
        }
    }

    fn accent_foreground(&self) -> Color {
        self.tokens()
            .and_then(|tokens| tokens.accent_foreground)
            .unwrap_or_else(|| self.fallback.accent_foreground())
    }

    fn selection(&self) -> Color {
        self.tokens()
            .and_then(|tokens| tokens.selection)
            .or_else(|| self.root.accent.map(|accent| accent.with_alpha(0.24)))
            .unwrap_or_else(|| self.fallback.selection())
    }

    fn muted_foreground(&self) -> Color {
        if let Some(color) = self.tokens().and_then(|tokens| tokens.muted_foreground) {
            return color;
        }
        // A DSS `color` keeps driving the derived muted tint, matching the
        // trait default; without it the fallback theme's own value applies.
        if let Some(foreground) = self.root.foreground {
            return Color::rgba(
                foreground.red,
                foreground.green,
                foreground.blue,
                foreground.alpha * 0.7,
            );
        }
        self.fallback.muted_foreground()
    }

    fn disabled_foreground(&self) -> Color {
        if let Some(color) = self.tokens().and_then(|tokens| tokens.disabled_foreground) {
            return color;
        }
        if self.root.foreground.is_some() {
            return self.muted_foreground();
        }
        self.fallback.disabled_foreground()
    }

    fn success(&self) -> Color {
        self.tokens()
            .and_then(|tokens| tokens.success)
            .unwrap_or_else(|| self.fallback.success())
    }

    fn warning(&self) -> Color {
        self.tokens()
            .and_then(|tokens| tokens.warning)
            .unwrap_or_else(|| self.fallback.warning())
    }

    fn danger(&self) -> Color {
        self.tokens()
            .and_then(|tokens| tokens.danger)
            .unwrap_or_else(|| self.fallback.danger())
    }

    fn control_background(&self) -> Color {
        self.tokens()
            .and_then(|tokens| tokens.control_background)
            .unwrap_or_else(|| self.fallback.control_background())
    }

    fn control_pressed_background(&self) -> Color {
        self.tokens()
            .and_then(|tokens| tokens.control_pressed_background)
            .unwrap_or_else(|| self.fallback.control_pressed_background())
    }

    fn control_hover_background(&self) -> Color {
        self.tokens()
            .and_then(|tokens| tokens.control_hover_background)
            .unwrap_or_else(|| self.fallback.control_hover_background())
    }

    fn control_padding(&self) -> Insets {
        self.tokens()
            .and_then(|tokens| tokens.control_padding)
            .unwrap_or_else(|| self.fallback.control_padding())
    }

    fn spacing(&self) -> f32 {
        self.root.spacing.unwrap_or_else(|| self.fallback.spacing())
    }

    fn font_size(&self) -> f32 {
        self.root
            .font_size_pixels(DEFAULT_DPI)
            .unwrap_or_else(|| self.fallback.font_size())
    }

    fn font_family(&self) -> Option<&str> {
        self.root
            .font_families
            .as_ref()
            .and_then(|families| families.first())
            .map(FontFamily::as_str)
            .or_else(|| self.fallback.font_family())
    }

    fn font_weight(&self) -> FontWeight {
        self.root
            .font_weight
            .unwrap_or_else(|| self.fallback.font_weight())
    }

    fn font_style(&self) -> FontStyle {
        self.root
            .font_style
            .unwrap_or_else(|| self.fallback.font_style())
    }

    fn corner_radius(&self) -> f32 {
        // The theme token is scalar; a per-corner `:root` radius collapses to
        // its largest corner. Widgets that consume DSS directly still read
        // all four radii through `DssStyle::corner_radius_or`.
        self.root
            .corner_radius
            .map_or_else(|| self.fallback.corner_radius(), CornerRadii::max)
    }

    fn animation_duration(&self) -> Duration {
        self.tokens()
            .and_then(|tokens| tokens.animation_duration)
            .unwrap_or_else(|| self.fallback.animation_duration())
    }

    fn motion_curve(&self) -> Easing {
        self.fallback.motion_curve()
    }
}
