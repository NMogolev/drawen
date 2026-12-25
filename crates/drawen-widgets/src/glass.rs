//! Shared helpers for wiring [`Theme::glass_material`](drawen_ui::Theme::glass_material)
//! into built-in widgets while keeping opaque themes (`GlassSpec::SOLID`)
//! byte-for-byte identical.

use drawen_core::{Color, Rect, ShapeCorners};
use drawen_render::PaintContext;
use drawen_ui::{GlassSpec, Theme, paint_glass_surface_with_tint};

/// Upgrades `corners` with the theme's glass squircle exponent when a glass
/// material is active, leaving opaque themes untouched.
#[inline]
pub(crate) fn glass_corners(corners: impl Into<ShapeCorners>, theme: &dyn Theme) -> ShapeCorners {
    let corners = corners.into();
    let material = theme.glass_material();
    if material.is_glass() && material.squircle.is_finite() && material.squircle > 2.0 {
        corners.with_squircle(material.squircle)
    } else {
        corners
    }
}

/// Scales `material` for compact interactive controls (buttons, inputs, chips,
/// tracks) so they participate in frosted and liquid-glass themes without
/// overpowering surrounding panels.
#[inline]
pub(crate) fn control_spec(material: GlassSpec) -> GlassSpec {
    material
        .with_elevation(0.0)
        .with_blur_radius(material.blur_radius * 0.5)
        .with_refraction(material.refraction * 0.65)
        .with_chromatic(material.chromatic * 0.65)
        .with_specular_alpha(material.specular_alpha * 0.85)
        .with_border_highlight(material.border_highlight * 0.9)
        .with_tint_alpha(material.tint_alpha.max(0.50))
}

/// Paints a raised/floating glass surface when `theme.glass_material().is_glass()`.
/// Returns `true` if painted, or `false` when the theme is opaque.
pub(crate) fn try_paint_glass_floating(
    context: &mut PaintContext<'_>,
    rect: Rect,
    corners: impl Into<ShapeCorners>,
    base_color: Color,
    elevation: f32,
    theme: &dyn Theme,
) -> bool {
    let material = theme.glass_material();
    if !material.is_glass() {
        return false;
    }
    let spec = material.with_elevation(elevation);
    paint_glass_surface_with_tint(context, rect, corners, base_color, spec, theme);
    true
}

/// Variant of [`try_paint_glass_floating`] that scales tint, rim, and specular
/// opacity by `alpha` for animated overlays (popovers, drawers, sheets).
#[allow(dead_code)]
pub(crate) fn try_paint_glass_floating_with_alpha(
    context: &mut PaintContext<'_>,
    rect: Rect,
    corners: impl Into<ShapeCorners>,
    base_color: Color,
    elevation: f32,
    alpha: f32,
    theme: &dyn Theme,
) -> bool {
    let material = theme.glass_material();
    if !material.is_glass() {
        return false;
    }
    let alpha = alpha.clamp(0.0, 1.0);
    let spec = material
        .with_elevation(elevation)
        .with_tint_alpha(material.tint_alpha * alpha)
        .with_border_highlight(material.border_highlight * alpha)
        .with_specular_alpha(material.specular_alpha * alpha);
    paint_glass_surface_with_tint(
        context,
        rect,
        corners,
        base_color.with_alpha(base_color.alpha * alpha),
        spec,
        theme,
    );
    true
}

/// Paints a flat structural glass panel (bars, containers, data views, charts)
/// when `theme.glass_material().is_glass()`.
pub(crate) fn try_paint_glass_panel(
    context: &mut PaintContext<'_>,
    rect: Rect,
    corners: impl Into<ShapeCorners>,
    base_color: Color,
    theme: &dyn Theme,
) -> bool {
    try_paint_glass_panel_with_blur(context, rect, corners, base_color, None, theme)
}

/// Variant of [`try_paint_glass_panel`] that honours an optional local
/// `backdrop_blur` override.
pub(crate) fn try_paint_glass_panel_with_blur(
    context: &mut PaintContext<'_>,
    rect: Rect,
    corners: impl Into<ShapeCorners>,
    base_color: Color,
    blur_override: Option<f32>,
    theme: &dyn Theme,
) -> bool {
    let material = theme.glass_material();
    if !material.is_glass() {
        return false;
    }
    let mut spec = material
        .with_elevation(0.0)
        .with_tint_alpha(theme.surface_alpha().min(material.tint_alpha));
    if let Some(blur) = blur_override {
        spec = spec.with_blur_radius(blur);
    }
    paint_glass_surface_with_tint(context, rect, corners, base_color, spec, theme);
    true
}

/// Paints an interactive glass control surface (buttons, inputs, chips, tracks)
/// when `theme.glass_material().is_glass()`.
pub(crate) fn try_paint_glass_control(
    context: &mut PaintContext<'_>,
    rect: Rect,
    corners: impl Into<ShapeCorners>,
    base_color: Color,
    theme: &dyn Theme,
) -> bool {
    try_paint_glass_control_with_blur(context, rect, corners, base_color, None, theme)
}

/// Variant of [`try_paint_glass_control`] that honours an optional local
/// `backdrop_blur` override.
pub(crate) fn try_paint_glass_control_with_blur(
    context: &mut PaintContext<'_>,
    rect: Rect,
    corners: impl Into<ShapeCorners>,
    base_color: Color,
    blur_override: Option<f32>,
    theme: &dyn Theme,
) -> bool {
    let material = theme.glass_material();
    if !material.is_glass() {
        return false;
    }
    let mut spec = control_spec(material);
    if let Some(blur) = blur_override {
        spec = spec.with_blur_radius(blur);
    }
    paint_glass_surface_with_tint(context, rect, corners, base_color, spec, theme);
    true
}
