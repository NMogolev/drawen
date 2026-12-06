//! A decorative background layer: gradients and patterns painted behind a child.

use std::sync::Arc;

use drawen_core::{Color, Constraints, Point, Rect, Size};
use drawen_render::{PaintContext, RasterImage};
use drawen_ui::{
    Accessibility, AccessibilityRole, ChildLayout, DssStyle, LayoutContext, LayoutResult,
    StyleTarget, UiEnvironment, Widget,
};

use crate::color_swatch::normalize_color;

/// The longest side of the cached decoration raster. Capping the resolution
/// keeps one entry inside [`Background`]'s byte budget; gradients stay smooth
/// when scaled and patterns keep their logical spacing approximately.
const MAX_SIDE: u32 = 256;
/// Byte budget for the single cached raster: `MAX_SIDE * MAX_SIDE * 4`.
const BUDGET: usize = MAX_SIDE as usize * MAX_SIDE as usize * 4;

/// One color stop in a gradient, at a normalized `offset` in `0.0..=1.0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    /// Position along the gradient, clamped to `0.0..=1.0`.
    pub offset: f32,
    /// Color at this position; alpha is honored.
    pub color: Color,
}

impl GradientStop {
    /// Creates a stop at `offset` with `color`.
    #[must_use]
    pub fn new(offset: f32, color: Color) -> Self {
        Self {
            offset: if offset.is_finite() {
                offset.clamp(0.0, 1.0)
            } else {
                0.0
            },
            color: normalize_color(color),
        }
    }

    /// Distributes `colors` evenly across `0.0..=1.0`. A single color yields one
    /// stop at zero; an empty slice yields no stops.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn even(colors: &[Color]) -> Vec<Self> {
        let count = colors.len();
        colors
            .iter()
            .enumerate()
            .map(|(index, color)| {
                let offset = if count > 1 {
                    index as f32 / (count - 1) as f32
                } else {
                    0.0
                };
                Self::new(offset, *color)
            })
            .collect()
    }
}

/// The decorative patterns a [`Background`] can tile.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PatternKind {
    /// A grid of small dots.
    Dots,
    /// Diagonal stripes at 45 degrees.
    Stripes,
    /// Alternating squares, like a checkerboard.
    Checkerboard,
    /// A rectangular grid of thin lines.
    Grid,
}

/// Statistics for the background's decoration raster cache.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BackgroundCacheStats {
    /// Layouts that reused the cached raster.
    pub hits: u64,
    /// Layouts that regenerated the raster.
    pub misses: u64,
    /// Bytes currently held by the cached raster.
    pub bytes: usize,
}

/// The decoration a [`Background`] paints.
#[derive(Clone, Debug)]
enum Decoration {
    Solid(Color),
    Linear {
        angle: f32,
        stops: Vec<GradientStop>,
    },
    Radial {
        center: (f32, f32),
        radius: f32,
        stops: Vec<GradientStop>,
    },
    Pattern {
        kind: PatternKind,
        foreground: Color,
        background: Color,
        spacing: f32,
    },
}

/// A decorative surface that paints a gradient or pattern behind its child.
///
/// This is one widget for both gradients and patterns. A linear gradient runs
/// along `angle` (degrees clockwise from the positive x-axis: 0 is left-to-right,
/// 90 is top-to-bottom); a radial gradient spreads from a normalized `center`
/// out to a normalized `radius` (a fraction of the longer side). Both sample a
/// list of [`GradientStop`]s with alpha. Patterns tile dots, diagonal stripes, a
/// checkerboard, or a grid at a logical `spacing`.
///
/// The decoration is rendered into a single cached [`RasterImage`] capped at
/// [`MAX_SIDE`] pixels per side, so one entry always fits the byte budget; the
/// entry is evicted by replacement when the decoration or size changes.
/// [`Self::cache_stats`] reports hits, misses, and byte usage. A solid color is
/// painted directly without a raster.
///
/// Sizing follows the `CustomPaint` pattern: an explicit [`Self::with_size`]
/// wins; otherwise a background with a child shrink-wraps that child; otherwise
/// it fills the bounded space its parent offers and collapses on unbounded axes.
/// The child is painted on top by the runtime. The background is decorative and
/// hit-test transparent, so interactive children and ancestors keep receiving
/// events.
pub struct Background {
    decoration: Decoration,
    width: Option<f32>,
    height: Option<f32>,
    image: Option<Arc<RasterImage>>,
    cache_key: Option<u64>,
    cache_hits: u64,
    cache_misses: u64,
}

impl Background {
    /// Creates a transparent background that fills the space it is offered.
    #[must_use]
    pub fn new() -> Self {
        Self {
            decoration: Decoration::Solid(Color::TRANSPARENT),
            width: None,
            height: None,
            image: None,
            cache_key: None,
            cache_hits: 0,
            cache_misses: 0,
        }
    }

    /// Returns this background painted with a solid color.
    #[must_use]
    pub fn with_solid(mut self, color: Color) -> Self {
        self.set_solid(color);
        self
    }

    /// Returns this background painted with a linear gradient along `angle`
    /// (degrees clockwise from the positive x-axis).
    #[must_use]
    pub fn with_linear_gradient(mut self, angle: f32, stops: Vec<GradientStop>) -> Self {
        self.set_linear_gradient(angle, stops);
        self
    }

    /// Returns this background painted with a radial gradient centered at
    /// `(0.5, 0.5)` with radius `0.6`.
    #[must_use]
    pub fn with_radial_gradient(mut self, stops: Vec<GradientStop>) -> Self {
        self.set_radial_gradient(stops);
        self
    }

    /// Returns this background with an explicit radial center in normalized
    /// `0.0..=1.0` coordinates. Only affects radial gradients.
    #[must_use]
    pub fn with_center(mut self, x: f32, y: f32) -> Self {
        self.set_center(x, y);
        self
    }

    /// Returns this background with an explicit radial radius as a fraction of
    /// the longer side. Only affects radial gradients.
    #[must_use]
    pub fn with_radius(mut self, radius: f32) -> Self {
        self.set_radius(radius);
        self
    }

    /// Returns this background tiled with `pattern` at a logical `spacing`.
    #[must_use]
    pub fn with_pattern(
        mut self,
        kind: PatternKind,
        foreground: Color,
        background: Color,
        spacing: f32,
    ) -> Self {
        self.set_pattern(kind, foreground, background, spacing);
        self
    }

    /// Returns this background with an explicit logical size.
    #[must_use]
    pub fn with_size(mut self, width: f32, height: f32) -> Self {
        self.width = finite_extent(width);
        self.height = finite_extent(height);
        self
    }

    /// Replaces the decoration with a solid color, invalidating the cache.
    pub fn set_solid(&mut self, color: Color) {
        self.decoration = Decoration::Solid(normalize_color(color));
        self.cache_key = None;
    }

    /// Replaces the decoration with a linear gradient, invalidating the cache.
    /// Stops are clamped and sorted by offset.
    pub fn set_linear_gradient(&mut self, angle: f32, stops: Vec<GradientStop>) {
        self.decoration = Decoration::Linear {
            angle: if angle.is_finite() {
                angle.rem_euclid(360.0)
            } else {
                0.0
            },
            stops: normalize_stops(stops),
        };
        self.cache_key = None;
    }

    /// Replaces the decoration with a radial gradient, keeping the current
    /// center and radius, and invalidating the cache.
    pub fn set_radial_gradient(&mut self, stops: Vec<GradientStop>) {
        let (center, radius) = self.radial_params();
        self.decoration = Decoration::Radial {
            center,
            radius,
            stops: normalize_stops(stops),
        };
        self.cache_key = None;
    }

    /// Sets the radial center in normalized coordinates.
    pub fn set_center(&mut self, x: f32, y: f32) {
        let (_, radius) = self.radial_params();
        if let Decoration::Radial { stops, .. } = &self.decoration {
            let stops = stops.clone();
            self.decoration = Decoration::Radial {
                center: (clamp01(x), clamp01(y)),
                radius,
                stops,
            };
            self.cache_key = None;
        }
    }

    /// Sets the radial radius as a fraction of the longer side.
    pub fn set_radius(&mut self, radius: f32) {
        let (center, _) = self.radial_params();
        if let Decoration::Radial { stops, .. } = &self.decoration {
            let stops = stops.clone();
            self.decoration = Decoration::Radial {
                center,
                radius: if radius.is_finite() {
                    radius.clamp(0.01, 4.0)
                } else {
                    0.6
                },
                stops,
            };
            self.cache_key = None;
        }
    }

    /// Replaces the decoration with a tiled pattern, invalidating the cache.
    pub fn set_pattern(
        &mut self,
        kind: PatternKind,
        foreground: Color,
        background: Color,
        spacing: f32,
    ) {
        self.decoration = Decoration::Pattern {
            kind,
            foreground: normalize_color(foreground),
            background: normalize_color(background),
            spacing: if spacing.is_finite() {
                spacing.clamp(2.0, 512.0)
            } else {
                16.0
            },
        };
        self.cache_key = None;
    }

    /// Returns statistics for the decoration raster cache.
    #[must_use]
    pub fn cache_stats(&self) -> BackgroundCacheStats {
        BackgroundCacheStats {
            hits: self.cache_hits,
            misses: self.cache_misses,
            bytes: self.image.as_ref().map_or(0, |image| image.pixels().len()),
        }
    }

    fn radial_params(&self) -> ((f32, f32), f32) {
        match &self.decoration {
            Decoration::Radial { center, radius, .. } => (*center, *radius),
            _ => ((0.5, 0.5), 0.6),
        }
    }

    /// Regenerates the cached raster when the decoration key or size changes.
    /// Solid colors and empty bounds use no raster.
    #[allow(clippy::cast_precision_loss)]
    fn render_at(&mut self, width: f32, height: f32) {
        if matches!(self.decoration, Decoration::Solid(_)) || width <= 0.0 || height <= 0.0 {
            self.image = None;
            self.cache_key = None;
            return;
        }
        let scale = (MAX_SIDE as f32 / width.max(height)).min(1.0);
        let rw = raster_side(width * scale);
        let rh = raster_side(height * scale);
        let key = self.decoration_key(rw, rh);
        if self.cache_key == Some(key) && self.image.is_some() {
            self.cache_hits += 1;
            return;
        }
        self.cache_key = Some(key);
        self.image = Some(Arc::new(render_decoration(&self.decoration, rw, rh, scale)));
        self.cache_misses += 1;
    }

    /// A deterministic key over the quantized decoration and raster size, so
    /// float noise does not force regeneration and moving the widget (which
    /// changes only its origin) reuses the raster.
    fn decoration_key(&self, rw: u32, rh: u32) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        hash_u32(&mut hash, rw);
        hash_u32(&mut hash, rh);
        match &self.decoration {
            Decoration::Solid(color) => {
                hash_u8(&mut hash, 0);
                hash_color(&mut hash, *color);
            }
            Decoration::Linear { angle, stops } => {
                hash_u8(&mut hash, 1);
                hash_u32(&mut hash, quantize(*angle / 360.0, 65535.0));
                hash_stops(&mut hash, stops);
            }
            Decoration::Radial {
                center,
                radius,
                stops,
            } => {
                hash_u8(&mut hash, 2);
                hash_u32(&mut hash, quantize(center.0, 65535.0));
                hash_u32(&mut hash, quantize(center.1, 65535.0));
                hash_u32(&mut hash, quantize(*radius / 4.0, 65535.0));
                hash_stops(&mut hash, stops);
            }
            Decoration::Pattern {
                kind,
                foreground,
                background,
                spacing,
            } => {
                hash_u8(&mut hash, 3);
                hash_u8(&mut hash, *kind as u8);
                hash_color(&mut hash, *foreground);
                hash_color(&mut hash, *background);
                hash_u32(&mut hash, quantize(*spacing / 512.0, 65535.0));
            }
        }
        hash
    }
}

impl Default for Background {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Background {
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let max = constraints.max();
        let mut children = Vec::with_capacity(context.child_count());
        let mut child_extent = Size::ZERO;
        for index in 0..context.child_count() {
            let (id, layout) = context
                .layout_child(index, Constraints::loose(max))
                .expect("runtime child index is valid");
            let child_size = layout.size();
            child_extent = size(
                child_extent.width().max(child_size.width()),
                child_extent.height().max(child_size.height()),
            );
            children.push(ChildLayout::new(id, Point::ZERO));
        }
        let has_child = !children.is_empty();
        let width = self.width.unwrap_or_else(|| {
            if has_child {
                child_extent.width()
            } else {
                bounded(max.width())
            }
        });
        let height = self.height.unwrap_or_else(|| {
            if has_child {
                child_extent.height()
            } else {
                bounded(max.height())
            }
        });
        let viewport = constraints.constrain(size(width, height));
        self.render_at(viewport.width(), viewport.height());
        LayoutResult::with_children(viewport, children)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("background")
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        if bounds.size.width() <= 0.0 || bounds.size.height() <= 0.0 {
            return;
        }
        match &self.decoration {
            Decoration::Solid(color) => {
                let radius = style.corner_radius_or(environment.theme().corner_radius());
                context.fill_rounded_rect(bounds, radius, *color);
            }
            _ => {
                if let Some(image) = &self.image {
                    context.draw_image(Arc::clone(image), bounds);
                }
            }
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::Image);
        accessibility.hidden = true;
        accessibility
    }
}

/// Clamps and sorts stops by offset; a single stop is duplicated so sampling
/// always has a segment.
fn normalize_stops(stops: Vec<GradientStop>) -> Vec<GradientStop> {
    let mut stops: Vec<GradientStop> = stops
        .into_iter()
        .map(|stop| GradientStop::new(stop.offset, stop.color))
        .collect();
    stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    if stops.len() == 1 {
        stops.push(stops[0]);
    }
    stops
}

/// Samples a sorted, non-empty stop list at `t` in `0.0..=1.0`.
fn sample_stops(stops: &[GradientStop], t: f32) -> Color {
    if stops.is_empty() {
        return Color::TRANSPARENT;
    }
    if t <= stops[0].offset {
        return stops[0].color;
    }
    let last = stops.len() - 1;
    if t >= stops[last].offset {
        return stops[last].color;
    }
    for index in 0..last {
        let a = stops[index];
        let b = stops[index + 1];
        if t >= a.offset && t <= b.offset {
            let span = b.offset - a.offset;
            let amount = if span > f32::EPSILON {
                (t - a.offset) / span
            } else {
                0.0
            };
            return a.color.mix(b.color, amount);
        }
    }
    stops[last].color
}

/// Renders the decoration into an `rw`×`rh` raster. `scale` maps logical pixels
/// to raster pixels so patterns keep their logical spacing approximately.
#[allow(clippy::cast_precision_loss)]
fn render_decoration(decoration: &Decoration, rw: u32, rh: u32, scale: f32) -> RasterImage {
    debug_assert!(rw as usize * rh as usize * 4 <= BUDGET);
    let mut pixels = Vec::with_capacity(rw as usize * rh as usize * 4);
    let width = rw as f32;
    let height = rh as f32;
    match decoration {
        Decoration::Solid(color) => {
            // Solid colors are painted directly; this arm only keeps the match
            // exhaustive for callers that render one anyway.
            for _ in 0..(rw * rh) {
                push_color(&mut pixels, *color);
            }
        }
        Decoration::Linear { angle, stops } => {
            let theta = angle.to_radians();
            let (dx, dy) = (theta.cos(), theta.sin());
            let cx = width / 2.0;
            let cy = height / 2.0;
            let half_extent = (width / 2.0) * dx.abs() + (height / 2.0) * dy.abs();
            for y in 0..rh {
                for x in 0..rw {
                    let px = x as f32 + 0.5;
                    let py = y as f32 + 0.5;
                    let projection = (px - cx) * dx + (py - cy) * dy;
                    let t = if half_extent > f32::EPSILON {
                        ((projection + half_extent) / (2.0 * half_extent)).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    push_color(&mut pixels, sample_stops(stops, t));
                }
            }
        }
        Decoration::Radial {
            center,
            radius,
            stops,
        } => {
            let cx = center.0 * width;
            let cy = center.1 * height;
            let radius_px = (radius * width.max(height)).max(1.0);
            for y in 0..rh {
                for x in 0..rw {
                    let px = x as f32 + 0.5;
                    let py = y as f32 + 0.5;
                    let distance = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                    let t = (distance / radius_px).clamp(0.0, 1.0);
                    push_color(&mut pixels, sample_stops(stops, t));
                }
            }
        }
        Decoration::Pattern {
            kind,
            foreground,
            background,
            spacing,
        } => {
            let period = (spacing * scale).max(2.0);
            for y in 0..rh {
                for x in 0..rw {
                    let px = x as f32 + 0.5;
                    let py = y as f32 + 0.5;
                    let on = match kind {
                        PatternKind::Dots => {
                            let cell_x = (px / period).floor() * period + period / 2.0;
                            let cell_y = (py / period).floor() * period + period / 2.0;
                            let dot_radius = period * 0.2;
                            ((px - cell_x).powi(2) + (py - cell_y).powi(2)).sqrt() < dot_radius
                        }
                        PatternKind::Stripes => (px + py).rem_euclid(2.0 * period) < period,
                        PatternKind::Checkerboard => {
                            let cell = (px / period).floor() + (py / period).floor();
                            cell.rem_euclid(2.0) < 1.0
                        }
                        PatternKind::Grid => {
                            let line = (period * 0.1).max(1.0);
                            px.rem_euclid(period) < line || py.rem_euclid(period) < line
                        }
                    };
                    push_color(&mut pixels, if on { *foreground } else { *background });
                }
            }
        }
    }
    RasterImage::new(rw, rh, pixels).expect("decoration raster has a matching pixel count")
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn push_color(pixels: &mut Vec<u8>, color: Color) {
    let color = normalize_color(color);
    pixels.extend_from_slice(&[
        (color.red * 255.0).round() as u8,
        (color.green * 255.0).round() as u8,
        (color.blue * 255.0).round() as u8,
        (color.alpha * 255.0).round() as u8,
    ]);
}

fn raster_side(extent: f32) -> u32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let side = extent.round() as u32;
    side.clamp(1, MAX_SIDE)
}

fn clamp01(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.5
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn quantize(value: f32, scale: f32) -> u32 {
    (clamp01(value) * scale).round() as u32
}

fn hash_u8(hash: &mut u64, value: u8) {
    *hash ^= u64::from(value);
    *hash = hash.wrapping_mul(0x0100_0000_01b3);
}

fn hash_u32(hash: &mut u64, value: u32) {
    for byte in value.to_le_bytes() {
        hash_u8(hash, byte);
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn hash_color(hash: &mut u64, color: Color) {
    let color = normalize_color(color);
    for component in [color.red, color.green, color.blue, color.alpha] {
        hash_u8(hash, (component * 255.0).round() as u8);
    }
}

fn hash_stops(hash: &mut u64, stops: &[GradientStop]) {
    hash_u32(hash, u32::try_from(stops.len()).unwrap_or(u32::MAX));
    for stop in stops {
        hash_u32(hash, quantize(stop.offset, 65535.0));
        hash_color(hash, stop.color);
    }
}

fn bounded(extent: f32) -> f32 {
    if extent.is_finite() { extent } else { 0.0 }
}

fn finite_extent(extent: f32) -> Option<f32> {
    (extent.is_finite() && extent >= 0.0).then_some(extent)
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("background sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::UiRuntime;

    use super::*;
    use crate::SizedBox;

    fn tight(width: f32, height: f32) -> Constraints {
        Constraints::tight(size(width, height)).expect("valid constraints")
    }

    fn pixel(image: &RasterImage, x: u32, y: u32) -> [u8; 4] {
        let index = (y * image.width() + x) as usize * 4;
        [
            image.pixels()[index],
            image.pixels()[index + 1],
            image.pixels()[index + 2],
            image.pixels()[index + 3],
        ]
    }

    #[test]
    fn solid_paints_without_a_raster() {
        let background = Background::new().with_solid(Color::rgb(0.2, 0.4, 0.6));
        let mut runtime = UiRuntime::new(background);
        runtime.layout(tight(40.0, 30.0)).expect("layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(
            list.commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
        );
        assert!(
            !list
                .commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::DrawImage { .. }))
        );
    }

    #[test]
    fn linear_gradient_spans_from_first_to_last_stop() {
        let stops = vec![
            GradientStop::new(0.0, Color::rgb(1.0, 0.0, 0.0)),
            GradientStop::new(1.0, Color::rgb(0.0, 0.0, 1.0)),
        ];
        let image = render_decoration(
            &Decoration::Linear {
                angle: 0.0,
                stops: normalize_stops(stops),
            },
            64,
            16,
            1.0,
        );
        // Angle 0 runs left-to-right: the left edge is red, the right edge blue.
        let left = pixel(&image, 0, 8);
        let right = pixel(&image, 63, 8);
        assert!(left[0] > 200 && left[2] < 40, "left is red: {left:?}");
        assert!(right[2] > 200 && right[0] < 40, "right is blue: {right:?}");
    }

    #[test]
    fn radial_gradient_is_bright_at_the_center_and_dark_at_the_edge() {
        let stops = vec![
            GradientStop::new(0.0, Color::WHITE),
            GradientStop::new(1.0, Color::BLACK),
        ];
        let image = render_decoration(
            &Decoration::Radial {
                center: (0.5, 0.5),
                radius: 0.5,
                stops: normalize_stops(stops),
            },
            32,
            32,
            1.0,
        );
        let center = pixel(&image, 16, 16);
        let corner = pixel(&image, 0, 0);
        assert!(center[0] > 200, "center is bright: {center:?}");
        assert!(corner[0] < 60, "corner is dark: {corner:?}");
    }

    #[test]
    fn checkerboard_alternates_two_colors() {
        let image = render_decoration(
            &Decoration::Pattern {
                kind: PatternKind::Checkerboard,
                foreground: Color::WHITE,
                background: Color::BLACK,
                spacing: 8.0,
            },
            32,
            32,
            1.0,
        );
        // With an 8px period, (4,4) is in cell (0,0) -> foreground; (12,4) is in
        // cell (1,0) -> background.
        assert_eq!(pixel(&image, 4, 4), [255, 255, 255, 255]);
        assert_eq!(pixel(&image, 12, 4), [0, 0, 0, 255]);
    }

    #[test]
    fn every_pattern_kind_renders_both_colors() {
        for kind in [
            PatternKind::Dots,
            PatternKind::Stripes,
            PatternKind::Checkerboard,
            PatternKind::Grid,
        ] {
            let image = render_decoration(
                &Decoration::Pattern {
                    kind,
                    foreground: Color::WHITE,
                    background: Color::BLACK,
                    spacing: 8.0,
                },
                32,
                32,
                1.0,
            );
            let mut has_white = false;
            let mut has_black = false;
            for index in (0..image.pixels().len()).step_by(4) {
                let red = image.pixels()[index];
                if red > 200 {
                    has_white = true;
                }
                if red < 40 {
                    has_black = true;
                }
            }
            assert!(has_white && has_black, "{kind:?} shows both colors");
        }
    }

    #[test]
    fn cache_reuses_the_raster_until_the_decoration_or_size_changes() {
        let mut background = Background::new().with_linear_gradient(
            45.0,
            GradientStop::even(&[Color::rgb(1.0, 0.0, 0.0), Color::rgb(0.0, 0.0, 1.0)]),
        );
        assert_eq!(background.cache_stats(), BackgroundCacheStats::default());

        background.render_at(60.0, 40.0);
        let first = background.cache_stats();
        assert_eq!(first.misses, 1);
        assert_eq!(first.hits, 0);
        assert!(first.bytes > 0 && first.bytes <= BUDGET);

        // Same decoration and size: a hit, no regeneration.
        background.render_at(60.0, 40.0);
        assert_eq!(background.cache_stats().hits, 1);
        assert_eq!(background.cache_stats().misses, 1);

        // A new size regenerates.
        background.render_at(80.0, 40.0);
        assert_eq!(background.cache_stats().misses, 2);

        // A new decoration regenerates at the same size.
        background.set_pattern(PatternKind::Dots, Color::WHITE, Color::BLACK, 8.0);
        background.render_at(80.0, 40.0);
        assert_eq!(background.cache_stats().misses, 3);
    }

    #[test]
    fn large_backgrounds_stay_inside_the_byte_budget() {
        let mut background =
            Background::new().with_pattern(PatternKind::Grid, Color::WHITE, Color::BLACK, 16.0);
        background.render_at(4000.0, 3000.0);
        let stats = background.cache_stats();
        assert!(
            stats.bytes <= BUDGET,
            "bytes {} <= budget {BUDGET}",
            stats.bytes
        );
        let image = background.image.as_ref().expect("raster exists");
        assert!(image.width() <= MAX_SIDE && image.height() <= MAX_SIDE);
    }

    #[test]
    fn gradient_paint_records_one_scaled_image() {
        let background = Background::new()
            .with_radial_gradient(GradientStop::even(&[Color::WHITE, Color::BLACK]));
        let mut runtime = UiRuntime::new(background);
        runtime.layout(tight(50.0, 50.0)).expect("layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let images = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawImage { .. }))
            .count();
        assert_eq!(images, 1);
    }

    #[test]
    fn sizing_shrink_wraps_a_child_and_fills_bounded_space() {
        let mut runtime = UiRuntime::new(Background::new().with_solid(Color::rgb(1.0, 0.0, 0.0)));
        let result = runtime
            .layout(Constraints::loose(size(120.0, 80.0)))
            .expect("layout succeeds");
        assert_eq!(result.size(), size(120.0, 80.0));

        let mut runtime = UiRuntime::new(Background::new().with_solid(Color::rgb(1.0, 0.0, 0.0)));
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(20.0), Some(10.0)))
            .expect("background exists");
        let result = runtime
            .layout(Constraints::loose(size(200.0, 200.0)))
            .expect("layout succeeds");
        assert_eq!(result.size(), size(20.0, 10.0));
    }

    #[test]
    fn background_is_hit_test_transparent_and_decorative() {
        let background = Background::new().with_solid(Color::rgb(1.0, 0.0, 0.0));
        assert!(!background.participates_in_hit_test());
        assert!(background.accessibility().hidden);
    }

    #[test]
    fn stop_sampling_interpolates_and_clamps() {
        let stops = normalize_stops(vec![
            GradientStop::new(0.0, Color::BLACK),
            GradientStop::new(1.0, Color::WHITE),
        ]);
        let mid = sample_stops(&stops, 0.5);
        assert!((mid.red - 0.5).abs() < 0.02);
        assert_eq!(sample_stops(&stops, -1.0), Color::BLACK);
        assert_eq!(sample_stops(&stops, 2.0), Color::WHITE);
        assert_eq!(sample_stops(&[], 0.5), Color::TRANSPARENT);
    }
}
