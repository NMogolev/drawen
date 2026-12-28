use std::sync::Arc;
use std::time::Duration;

use drawen_core::{Color, CornerRadii, Insets, ShapeCorners};
use drawen_render::{
    BackdropFilter, DEFAULT_DPI, Easing, FontFamily, FontSize, FontStyle, FontWeight, Gradient,
};

use crate::{Border, BorderSides, BoxShadow, FocusStyle};

/// Timing of one node's hover, press, and focus transition.
///
/// A node declares it through DSS `transition` to replace the theme-wide
/// [`crate::Theme::animation_duration`] and [`crate::Theme::motion_curve`].
/// Like every surface property it applies to the node only and never inherits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransitionStyle {
    /// Transition length in milliseconds.
    pub duration: f32,
    /// Curve applied to the linear progress.
    pub curve: Easing,
}

/// Global theme tokens resolved from `:root` declarations.
///
/// These values feed [`crate::Theme`] through [`crate::DssTheme`]; per-node
/// widget rules do not consume them. The group lives behind one optional
/// pointer on [`DssStyle`] so styles that declare no tokens stay as small as
/// before — only rules that actually set theme tokens allocate it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DssTokens {
    /// Panel and input surface from `surface-color`.
    pub surface: Option<Color>,
    /// Card and menu surface from `raised-color`.
    pub raised_surface: Option<Color>,
    /// Drop shadow tint from `shadow-color`.
    pub shadow: Option<Color>,
    /// Modal backdrop from `scrim-color`.
    pub scrim: Option<Color>,
    /// Selected text and row tint from `selection-color`.
    pub selection: Option<Color>,
    /// Secondary label color from `muted-color`.
    pub muted_foreground: Option<Color>,
    /// Disabled label color from `disabled-color`.
    pub disabled_foreground: Option<Color>,
    /// Color on accent fills from `accent-foreground-color`.
    pub accent_foreground: Option<Color>,
    /// Keyboard focus ring from `focus-ring-color`.
    pub focus_ring: Option<Color>,
    /// Neutral control surface from `control-color`.
    pub control_background: Option<Color>,
    /// Hovered control surface from `control-hover-color`.
    pub control_hover_background: Option<Color>,
    /// Pressed control surface from `control-pressed-color`.
    pub control_pressed_background: Option<Color>,
    /// Positive state color from `success-color`.
    pub success: Option<Color>,
    /// Warning state color from `warning-color`.
    pub warning: Option<Color>,
    /// Destructive state color from `danger-color`.
    pub danger: Option<Color>,
    /// Control content inset from `control-padding`.
    pub control_padding: Option<Insets>,
    /// Interaction transition length from `animation-duration`.
    pub animation_duration: Option<Duration>,
}

impl DssTokens {
    fn apply(&mut self, tokens: &Self) {
        if tokens.surface.is_some() {
            self.surface = tokens.surface;
        }
        if tokens.raised_surface.is_some() {
            self.raised_surface = tokens.raised_surface;
        }
        if tokens.shadow.is_some() {
            self.shadow = tokens.shadow;
        }
        if tokens.scrim.is_some() {
            self.scrim = tokens.scrim;
        }
        if tokens.selection.is_some() {
            self.selection = tokens.selection;
        }
        if tokens.muted_foreground.is_some() {
            self.muted_foreground = tokens.muted_foreground;
        }
        if tokens.disabled_foreground.is_some() {
            self.disabled_foreground = tokens.disabled_foreground;
        }
        if tokens.accent_foreground.is_some() {
            self.accent_foreground = tokens.accent_foreground;
        }
        if tokens.focus_ring.is_some() {
            self.focus_ring = tokens.focus_ring;
        }
        if tokens.control_background.is_some() {
            self.control_background = tokens.control_background;
        }
        if tokens.control_hover_background.is_some() {
            self.control_hover_background = tokens.control_hover_background;
        }
        if tokens.control_pressed_background.is_some() {
            self.control_pressed_background = tokens.control_pressed_background;
        }
        if tokens.success.is_some() {
            self.success = tokens.success;
        }
        if tokens.warning.is_some() {
            self.warning = tokens.warning;
        }
        if tokens.danger.is_some() {
            self.danger = tokens.danger;
        }
        if tokens.control_padding.is_some() {
            self.control_padding = tokens.control_padding;
        }
        if tokens.animation_duration.is_some() {
            self.animation_duration = tokens.animation_duration;
        }
    }
}

/// Typed visual values produced by the DSS cascade.
///
/// Every field is optional so a rule can override exactly one property without
/// resetting values supplied by a less specific rule or a semantic theme.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DssStyle {
    /// Solid surface fill from `background` or `background-color`.
    pub background: Option<Color>,
    /// Gradient surface fill from `background: linear-gradient(...)` /
    /// `radial-gradient(...)` or `background-image`.
    pub background_gradient: Option<Arc<Gradient>>,
    /// Text and icon color from `color`.
    pub foreground: Option<Color>,
    /// Focus and selection color from `accent-color`.
    pub accent: Option<Color>,
    /// Uniform surface border from `border`.
    pub border: Option<Border>,
    /// Per-side surface borders from `border`, `border-top`, `border-right`,
    /// `border-bottom`, and `border-left`.
    pub border_sides: Option<BorderSides>,
    /// Inner surface inset from `padding`.
    pub padding: Option<Insets>,
    /// Standard sibling spacing from `gap`.
    pub spacing: Option<f32>,
    /// Ordered family preferences from `font-family`.
    pub font_families: Option<Vec<FontFamily>>,
    /// Text size from `font-size`.
    pub font_size: Option<FontSize>,
    /// Text weight from `font-weight`.
    pub font_weight: Option<FontWeight>,
    /// Text slant from `font-style`.
    pub font_style: Option<FontStyle>,
    /// Per-corner surface radii from `border-radius`, in CSS shorthand order.
    pub corner_radius: Option<CornerRadii>,
    /// Lp superellipse corner exponent from `border-squircle`, clamped to
    /// `2.0..=8.0` (`2.0` is circular, `4.0` is a classic squircle).
    pub corner_squircle: Option<f32>,
    /// Keyboard focus indicator from `focus-style`. On `:root` it also feeds
    /// [`crate::DssTheme::focus_style`] as the global default.
    pub focus_style: Option<FocusStyle>,
    /// Preferred width from `width`.
    pub width: Option<f32>,
    /// Preferred height from `height`.
    pub height: Option<f32>,
    /// Lower width bound from `min-width`.
    pub min_width: Option<f32>,
    /// Lower height bound from `min-height`.
    pub min_height: Option<f32>,
    /// Upper width bound from `max-width`.
    pub max_width: Option<f32>,
    /// Upper height bound from `max-height`.
    pub max_height: Option<f32>,
    /// Hover, press, and focus timing from `transition`.
    pub transition: Option<TransitionStyle>,
    /// Layer opacity from `opacity`, in `0.0..=1.0`.
    pub opacity: Option<f32>,
    /// Drop-shadow height from `elevation`, in logical pixels.
    pub elevation: Option<f32>,
    /// Custom outer and `inset` shadows from `box-shadow`.
    pub box_shadows: Option<Vec<BoxShadow>>,
    /// Backdrop blur radius from `backdrop-blur` or `backdrop-filter: blur()`,
    /// in logical pixels. On `:root` it also feeds
    /// [`crate::DssTheme::backdrop_blur`] as the modal scrim blur radius.
    pub backdrop_blur: Option<f32>,
    /// Backdrop saturation multiplier from `backdrop-filter: saturate(...)`
    /// (`1.0` leaves colors unchanged).
    pub backdrop_saturation: Option<f32>,
    /// Backdrop brightness multiplier from `backdrop-filter: brightness(...)`
    /// (`1.0` leaves colors unchanged).
    pub backdrop_brightness: Option<f32>,
    /// Liquid-glass edge lens refraction from `backdrop-refraction`, in
    /// logical pixels.
    pub backdrop_refraction: Option<f32>,
    /// Liquid-glass edge chromatic dispersion from `backdrop-chromatic`, in
    /// logical pixels.
    pub backdrop_chromatic: Option<f32>,
    /// Global theme tokens from `:root` declarations, allocated on demand.
    pub tokens: Option<Box<DssTokens>>,
}

impl DssStyle {
    #[allow(clippy::too_many_lines)]
    pub(super) fn apply(&mut self, style: &Self) {
        match (
            style.background.is_some(),
            style.background_gradient.is_some(),
        ) {
            (true, false) => {
                self.background = style.background;
                self.background_gradient = None;
            }
            (false, true) => {
                self.background = None;
                self.background_gradient
                    .clone_from(&style.background_gradient);
            }
            (true, true) => {
                self.background = style.background;
                self.background_gradient
                    .clone_from(&style.background_gradient);
            }
            (false, false) => {}
        }
        if style.foreground.is_some() {
            self.foreground = style.foreground;
        }
        if style.accent.is_some() {
            self.accent = style.accent;
        }
        if style.border.is_some() {
            self.border = style.border;
        }
        if let Some(sides) = &style.border_sides {
            self.border_sides.get_or_insert_default().apply(sides);
        }
        if style.padding.is_some() {
            self.padding = style.padding;
        }
        if style.spacing.is_some() {
            self.spacing = style.spacing;
        }
        if style.font_families.is_some() {
            self.font_families.clone_from(&style.font_families);
        }
        if style.font_size.is_some() {
            self.font_size = style.font_size;
        }
        if style.font_weight.is_some() {
            self.font_weight = style.font_weight;
        }
        if style.font_style.is_some() {
            self.font_style = style.font_style;
        }
        if style.corner_radius.is_some() {
            self.corner_radius = style.corner_radius;
        }
        if style.corner_squircle.is_some() {
            self.corner_squircle = style.corner_squircle;
        }
        if style.focus_style.is_some() {
            self.focus_style = style.focus_style;
        }
        if style.width.is_some() {
            self.width = style.width;
        }
        if style.height.is_some() {
            self.height = style.height;
        }
        if style.min_width.is_some() {
            self.min_width = style.min_width;
        }
        if style.min_height.is_some() {
            self.min_height = style.min_height;
        }
        if style.max_width.is_some() {
            self.max_width = style.max_width;
        }
        if style.max_height.is_some() {
            self.max_height = style.max_height;
        }
        if style.transition.is_some() {
            self.transition = style.transition;
        }
        if style.opacity.is_some() {
            self.opacity = style.opacity;
        }
        if style.elevation.is_some() {
            self.elevation = style.elevation;
        }
        if style.box_shadows.is_some() {
            self.box_shadows.clone_from(&style.box_shadows);
        }
        if style.backdrop_blur.is_some() {
            self.backdrop_blur = style.backdrop_blur;
        }
        if style.backdrop_saturation.is_some() {
            self.backdrop_saturation = style.backdrop_saturation;
        }
        if style.backdrop_brightness.is_some() {
            self.backdrop_brightness = style.backdrop_brightness;
        }
        if style.backdrop_refraction.is_some() {
            self.backdrop_refraction = style.backdrop_refraction;
        }
        if style.backdrop_chromatic.is_some() {
            self.backdrop_chromatic = style.backdrop_chromatic;
        }
        if let Some(tokens) = &style.tokens {
            self.tokens
                .get_or_insert_with(Box::<DssTokens>::default)
                .apply(tokens);
        }
    }

    /// Returns whether [`Self::inherit_from`] would copy a value from `parent`.
    ///
    /// Shared styles use this to skip the copy entirely when inheritance is a
    /// no-op, keeping the resolved cascade behind one `Arc`.
    pub(crate) fn needs_inheritance(&self, parent: &Self) -> bool {
        (self.foreground.is_none() && parent.foreground.is_some())
            || (self.font_families.is_none() && parent.font_families.is_some())
            || (self.font_size.is_none() && parent.font_size.is_some())
            || (self.font_weight.is_none() && parent.font_weight.is_some())
            || (self.font_style.is_none() && parent.font_style.is_some())
            || (self.accent.is_none() && parent.accent.is_some())
    }

    /// Fills inheritable properties that this style does not define.
    ///
    /// `color`, `font-family`, `font-size`, `font-weight`, `font-style`, and
    /// `accent-color` inherit from a parent node. Surface properties such as
    /// `background`, `border`, `padding`, `gap`, and `border-radius` do not,
    /// and neither do `transition`, `opacity`, `elevation`, and `backdrop-blur`.
    /// Theme tokens are global `:root` values and never inherit.
    pub fn inherit_from(&mut self, parent: &Self) {
        self.foreground = self.foreground.or(parent.foreground);
        if self.font_families.is_none() {
            self.font_families.clone_from(&parent.font_families);
        }
        self.font_size = self.font_size.or(parent.font_size);
        self.font_weight = self.font_weight.or(parent.font_weight);
        self.font_style = self.font_style.or(parent.font_style);
        self.accent = self.accent.or(parent.accent);
    }

    /// Returns whether no declaration produced a value.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.background.is_none()
            && self.background_gradient.is_none()
            && self.foreground.is_none()
            && self.accent.is_none()
            && self.border.is_none()
            && self.border_sides.is_none()
            && self.padding.is_none()
            && self.spacing.is_none()
            && self.font_families.is_none()
            && self.font_size.is_none()
            && self.font_weight.is_none()
            && self.font_style.is_none()
            && self.corner_radius.is_none()
            && self.corner_squircle.is_none()
            && self.focus_style.is_none()
            && self.width.is_none()
            && self.height.is_none()
            && self.min_width.is_none()
            && self.min_height.is_none()
            && self.max_width.is_none()
            && self.max_height.is_none()
            && self.transition.is_none()
            && self.opacity.is_none()
            && self.elevation.is_none()
            && self.box_shadows.is_none()
            && self.backdrop_blur.is_none()
            && self.backdrop_saturation.is_none()
            && self.backdrop_brightness.is_none()
            && self.backdrop_refraction.is_none()
            && self.backdrop_chromatic.is_none()
            && self.tokens.is_none()
    }

    /// Returns `background`, or `fallback` when DSS did not supply it.
    #[must_use]
    pub fn background_or(&self, fallback: Color) -> Color {
        self.background.unwrap_or(fallback)
    }

    /// Returns `color`, or `fallback` when DSS did not supply it.
    #[must_use]
    pub fn foreground_or(&self, fallback: Color) -> Color {
        self.foreground.unwrap_or(fallback)
    }

    /// Returns `accent-color`, or `fallback` when DSS did not supply it.
    #[must_use]
    pub fn accent_or(&self, fallback: Color) -> Color {
        self.accent.unwrap_or(fallback)
    }

    /// Returns `border`, or `fallback` when DSS did not supply it.
    #[must_use]
    pub fn border_or(&self, fallback: Option<Border>) -> Option<Border> {
        self.border.or(fallback)
    }

    /// Returns `padding`, or `fallback` when DSS did not supply it.
    #[must_use]
    pub fn padding_or(&self, fallback: Insets) -> Insets {
        self.padding.unwrap_or(fallback)
    }

    /// Returns `gap`, or `fallback` when DSS did not supply it.
    #[must_use]
    pub fn spacing_or(&self, fallback: f32) -> f32 {
        self.spacing.unwrap_or(fallback)
    }

    /// Resolves `font-size` to logical pixels at `dpi`.
    #[must_use]
    pub fn font_size_pixels(&self, dpi: f32) -> Option<f32> {
        self.font_size.map(|size| size.pixels_at(dpi))
    }

    /// Returns `font-size` in logical pixels at [`DEFAULT_DPI`], or `fallback`.
    #[must_use]
    pub fn font_size_or(&self, fallback: f32) -> f32 {
        self.font_size_pixels(DEFAULT_DPI).unwrap_or(fallback)
    }

    /// Returns `font-weight`, or `fallback` when DSS did not supply it.
    #[must_use]
    pub fn font_weight_or(&self, fallback: FontWeight) -> FontWeight {
        self.font_weight.unwrap_or(fallback)
    }

    /// Returns `font-style`, or `fallback` when DSS did not supply it.
    #[must_use]
    pub fn font_style_or(&self, fallback: FontStyle) -> FontStyle {
        self.font_style.unwrap_or(fallback)
    }

    /// Returns `border-radius`, or uniform `fallback` radii when DSS did not
    /// supply them.
    #[must_use]
    pub fn corner_radius_or(&self, fallback: f32) -> CornerRadii {
        self.corner_radius.unwrap_or(CornerRadii::all(fallback))
    }

    /// Combines `border-radius` (or `fallback`) with `border-squircle` into a
    /// [`ShapeCorners`] value.
    #[must_use]
    pub fn shape_corners_or(&self, fallback: f32) -> ShapeCorners {
        self.apply_squircle(self.corner_radius_or(fallback))
    }

    /// Wraps `radii` in [`ShapeCorners`], applying `border-squircle` when set.
    #[must_use]
    pub fn apply_squircle(&self, radii: CornerRadii) -> ShapeCorners {
        match self.corner_squircle {
            Some(exponent) => ShapeCorners::new(radii).with_squircle(exponent),
            None => ShapeCorners::new(radii),
        }
    }

    /// Returns the resolved per-side borders from `border` and
    /// `border-top/right/bottom/left`, or `None` when no border was declared.
    #[must_use]
    pub fn resolved_border_sides(&self) -> Option<BorderSides> {
        self.border_sides
            .or_else(|| self.border.map(BorderSides::all))
    }

    /// Returns the combined [`BackdropFilter`] from `backdrop-blur`,
    /// `backdrop-filter`, `backdrop-refraction`, and `backdrop-chromatic`.
    #[must_use]
    pub fn backdrop_filter(&self) -> BackdropFilter {
        BackdropFilter {
            blur: self.backdrop_blur.unwrap_or(0.0),
            saturation: self.backdrop_saturation.unwrap_or(1.0),
            brightness: self.backdrop_brightness.unwrap_or(1.0),
            refraction: self.backdrop_refraction.unwrap_or(0.0),
            chromatic: self.backdrop_chromatic.unwrap_or(0.0),
        }
    }

    /// Returns the maximum outer shadow reach (in logical pixels) across all
    /// non-inset `box-shadow` entries.
    #[must_use]
    pub fn outer_box_shadow_reach(&self) -> f32 {
        self.box_shadows
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(BoxShadow::outer_reach)
            .fold(0.0_f32, f32::max)
    }
}
