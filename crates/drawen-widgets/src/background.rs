//! A decorative background layer: gradients and patterns painted behind a child.

use std::sync::Arc;

use drawen_core::{Color, Constraints, Point, Rect, Size};
use drawen_render::{Gradient, GradientKind, GradientSpace, PaintContext, RasterImage};
use drawen_ui::{
    Accessibility, AccessibilityRole, ChildLayout, DssStyle, LayoutContext, LayoutResult,
    StyleTarget, UiEnvironment, Widget,
};

use crate::color_swatch::normalize_color;

/// Gradients record native paint commands, so only patterns use a raster.
pub use drawen_render::GradientStop;

/// The longest side of the cached pattern raster. Capping the resolution keeps
/// one entry inside [`Background`]'s byte budget; patterns keep their logical
/// spacing approximately when scaled.
const MAX_SIDE: u32 = 256;
/// Byte budget for the single cached raster: `MAX_SIDE * MAX_SIDE * 4`.
const BUDGET: usize = MAX_SIDE as usize * MAX_SIDE as usize * 4;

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

/// Statistics for the background's pattern raster cache. Gradients are native
/// paint and never touch this cache.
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
    Gradient(Arc<Gradient>),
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
/// Gradients are first-class paint: the widget records a
/// [`drawen_render::DisplayCommand::FillGradient`] with a shared [`Gradient`],
/// and every backend shades it at full resolution (the software renderer
/// analytically, GPU renderers through a small ramp texture). A gradient stays
/// sharp at any size, honors the DSS/theme corner radius, and costs no widget
/// raster. Patterns still render into a single cached [`RasterImage`] capped at
/// 256 pixels per side, evicted by replacement when the pattern or size changes;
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

    /// Returns this background interpolating its gradient stops in `space`,
    /// such as [`GradientSpace::Oklab`]. Only affects gradients.
    #[must_use]
    pub fn with_space(mut self, space: GradientSpace) -> Self {
        self.set_space(space);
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

    /// Replaces the decoration with a linear gradient, keeping the current
    /// interpolation space. Stops are clamped and sorted by offset.
    pub fn set_linear_gradient(&mut self, angle: f32, stops: Vec<GradientStop>) {
        let space = self.gradient_space();
        self.decoration =
            Decoration::Gradient(Arc::new(Gradient::linear(angle, stops).with_space(space)));
        self.cache_key = None;
    }

    /// Replaces the decoration with a radial gradient, keeping the current
    /// center, radius, and interpolation space.
    pub fn set_radial_gradient(&mut self, stops: Vec<GradientStop>) {
        let (center, radius) = self.radial_params();
        let space = self.gradient_space();
        self.decoration = Decoration::Gradient(Arc::new(
            Gradient::radial(stops)
                .with_center(center.0, center.1)
                .with_radius(radius)
                .with_space(space),
        ));
        self.cache_key = None;
    }

    /// Sets the radial center in normalized coordinates.
    pub fn set_center(&mut self, x: f32, y: f32) {
        if let Decoration::Gradient(gradient) = &self.decoration
            && matches!(gradient.kind(), GradientKind::Radial { .. })
        {
            self.decoration =
                Decoration::Gradient(Arc::new(Gradient::clone(gradient).with_center(x, y)));
            self.cache_key = None;
        }
    }

    /// Sets the radial radius as a fraction of the longer side.
    pub fn set_radius(&mut self, radius: f32) {
        if let Decoration::Gradient(gradient) = &self.decoration
            && matches!(gradient.kind(), GradientKind::Radial { .. })
        {
            self.decoration =
                Decoration::Gradient(Arc::new(Gradient::clone(gradient).with_radius(radius)));
            self.cache_key = None;
        }
    }

    /// Sets the color space the gradient stops interpolate in.
    pub fn set_space(&mut self, space: GradientSpace) {
        if let Decoration::Gradient(gradient) = &self.decoration {
            self.decoration =
                Decoration::Gradient(Arc::new(Gradient::clone(gradient).with_space(space)));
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

    /// Returns statistics for the pattern raster cache.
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
            Decoration::Gradient(gradient) => match gradient.kind() {
                GradientKind::Radial { center, radius } => (center, radius),
                GradientKind::Linear { .. } => ((0.5, 0.5), 0.6),
            },
            _ => ((0.5, 0.5), 0.6),
        }
    }

    /// The interpolation space new gradients inherit; sRGB for anything that is
    /// not already a gradient.
    fn gradient_space(&self) -> GradientSpace {
        match &self.decoration {
            Decoration::Gradient(gradient) => gradient.space(),
            _ => GradientSpace::Srgb,
        }
    }

    /// Regenerates the cached pattern raster when the pattern key or size
    /// changes. Solids and gradients use no raster.
    #[allow(clippy::cast_precision_loss)]
    fn render_at(&mut self, width: f32, height: f32) {
        if !matches!(self.decoration, Decoration::Pattern { .. }) || width <= 0.0 || height <= 0.0 {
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
        self.image = Some(Arc::new(render_pattern(&self.decoration, rw, rh, scale)));
        self.cache_misses += 1;
    }

    /// A deterministic key over the quantized pattern and raster size, so float
    /// noise does not force regeneration and moving the widget (which changes
    /// only its origin) reuses the raster.
    fn decoration_key(&self, rw: u32, rh: u32) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        hash_u32(&mut hash, rw);
        hash_u32(&mut hash, rh);
        if let Decoration::Pattern {
            kind,
            foreground,
            background,
            spacing,
        } = &self.decoration
        {
            hash_u8(&mut hash, *kind as u8);
            hash_color(&mut hash, *foreground);
            hash_color(&mut hash, *background);
            hash_u32(&mut hash, quantize(*spacing / 512.0, 65535.0));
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
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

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
        let radius = style.corner_radius_or(environment.theme().corner_radius());
        match &self.decoration {
            Decoration::Solid(color) => {
                context.fill_rounded_rect(bounds, radius, *color);
            }
            Decoration::Gradient(gradient) => {
                context.fill_rounded_gradient(bounds, radius, Arc::clone(gradient));
            }
            Decoration::Pattern { .. } => {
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

/// Renders the pattern into an `rw`×`rh` raster. `scale` maps logical pixels to
/// raster pixels so patterns keep their logical spacing approximately.
#[allow(clippy::cast_precision_loss)]
fn render_pattern(decoration: &Decoration, rw: u32, rh: u32, scale: f32) -> RasterImage {
    debug_assert!(rw as usize * rh as usize * 4 <= BUDGET);
    let Decoration::Pattern {
        kind,
        foreground,
        background,
        spacing,
    } = decoration
    else {
        unreachable!("only patterns render into a raster");
    };
    let mut pixels = Vec::with_capacity(rw as usize * rh as usize * 4);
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
    RasterImage::new(rw, rh, pixels).expect("pattern raster has a matching pixel count")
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

    fn painted_commands(background: Background, width: f32, height: f32) -> DisplayList {
        let mut runtime = UiRuntime::new(background);
        runtime
            .layout(tight(width, height))
            .expect("layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        list
    }

    #[test]
    fn solid_paints_without_a_raster() {
        let list = painted_commands(
            Background::new().with_solid(Color::rgb(0.2, 0.4, 0.6)),
            40.0,
            30.0,
        );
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
    fn linear_gradient_paints_a_native_command() {
        let list = painted_commands(
            Background::new().with_linear_gradient(
                90.0,
                GradientStop::even(&[Color::rgb(1.0, 0.0, 0.0), Color::rgb(0.0, 0.0, 1.0)]),
            ),
            64.0,
            16.0,
        );
        let gradients: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::FillGradient { gradient, .. } => Some(gradient),
                _ => None,
            })
            .collect();
        assert_eq!(gradients.len(), 1);
        let GradientKind::Linear { angle } = gradients[0].kind() else {
            panic!("linear kind");
        };
        assert!((angle - 90.0).abs() < 0.001);
        assert_eq!(gradients[0].stops().len(), 2);
        assert!(
            !list
                .commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::DrawImage { .. }))
        );
    }

    #[test]
    fn radial_gradient_keeps_center_and_radius_across_setters() {
        let mut background = Background::new()
            .with_radial_gradient(GradientStop::even(&[Color::WHITE, Color::BLACK]))
            .with_center(0.25, 0.75)
            .with_radius(0.4);
        // Replacing the stops keeps the geometry.
        background.set_radial_gradient(GradientStop::even(&[Color::BLACK, Color::WHITE]));
        let list = painted_commands(background, 50.0, 50.0);
        let DisplayCommand::FillGradient { gradient, .. } = &list.commands()[0] else {
            panic!("expected a gradient command");
        };
        let GradientKind::Radial { center, radius } = gradient.kind() else {
            panic!("radial kind");
        };
        assert!((center.0 - 0.25).abs() < 0.001);
        assert!((center.1 - 0.75).abs() < 0.001);
        assert!((radius - 0.4).abs() < 0.001);
        assert_eq!(gradient.stops()[0].color, Color::BLACK);
    }

    #[test]
    fn gradient_space_reaches_the_painted_gradient() {
        let background = Background::new()
            .with_linear_gradient(
                0.0,
                GradientStop::even(&[Color::rgb(0.0, 0.0, 1.0), Color::WHITE]),
            )
            .with_space(GradientSpace::Oklab);
        let list = painted_commands(background, 64.0, 16.0);
        let DisplayCommand::FillGradient { gradient, .. } = &list.commands()[0] else {
            panic!("expected a gradient command");
        };
        assert_eq!(gradient.space(), GradientSpace::Oklab);
        let mid = gradient.sample_at(0.5);
        assert!(mid.green > mid.red + 0.1, "blue stays blue: {mid:?}");

        // Replacing the stops keeps the space, like the center and radius.
        let mut background = Background::new()
            .with_linear_gradient(0.0, GradientStop::even(&[Color::BLACK, Color::WHITE]))
            .with_space(GradientSpace::Oklab);
        background.set_radial_gradient(GradientStop::even(&[Color::BLACK, Color::WHITE]));
        let list = painted_commands(background, 64.0, 16.0);
        let DisplayCommand::FillGradient { gradient, .. } = &list.commands()[0] else {
            panic!("expected a gradient command");
        };
        assert_eq!(gradient.space(), GradientSpace::Oklab);
        assert!(matches!(gradient.kind(), GradientKind::Radial { .. }));

        // A solid background has no space to keep.
        let mut background = Background::new().with_space(GradientSpace::Oklab);
        background.set_linear_gradient(0.0, GradientStop::even(&[Color::BLACK, Color::WHITE]));
        let list = painted_commands(background, 64.0, 16.0);
        let DisplayCommand::FillGradient { gradient, .. } = &list.commands()[0] else {
            panic!("expected a gradient command");
        };
        assert_eq!(gradient.space(), GradientSpace::Srgb);
    }

    #[test]
    fn gradient_honors_the_styled_corner_radius() {
        let background = Background::new()
            .with_linear_gradient(0.0, GradientStop::even(&[Color::BLACK, Color::WHITE]));
        let bounds = Rect::new(Point::ZERO, size(40.0, 20.0));
        let environment = UiEnvironment::default();
        let style = DssStyle {
            corner_radius: Some(drawen_core::CornerRadii::all(6.0)),
            ..DssStyle::default()
        };
        let mut list = DisplayList::new();
        background.paint_styled(
            &mut PaintContext::new(&mut list),
            &environment,
            bounds,
            &style,
        );
        let DisplayCommand::FillGradient { corners, .. } = &list.commands()[0] else {
            panic!("expected a gradient command");
        };
        assert!((corners.radii.top_left - 6.0).abs() < f32::EPSILON);
    }

    #[test]
    fn gradients_never_touch_the_raster_cache() {
        let mut background = Background::new().with_linear_gradient(
            45.0,
            GradientStop::even(&[Color::rgb(1.0, 0.0, 0.0), Color::rgb(0.0, 0.0, 1.0)]),
        );
        background.render_at(60.0, 40.0);
        background.render_at(4000.0, 3000.0);
        assert_eq!(background.cache_stats(), BackgroundCacheStats::default());
        assert!(background.image.is_none());
    }

    #[test]
    fn checkerboard_alternates_two_colors() {
        let image = render_pattern(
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
            let image = render_pattern(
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
    fn cache_reuses_the_raster_until_the_pattern_or_size_changes() {
        let mut background =
            Background::new().with_pattern(PatternKind::Dots, Color::WHITE, Color::BLACK, 8.0);
        assert_eq!(background.cache_stats(), BackgroundCacheStats::default());

        background.render_at(60.0, 40.0);
        let first = background.cache_stats();
        assert_eq!(first.misses, 1);
        assert_eq!(first.hits, 0);
        assert!(first.bytes > 0 && first.bytes <= BUDGET);

        // Same pattern and size: a hit, no regeneration.
        background.render_at(60.0, 40.0);
        assert_eq!(background.cache_stats().hits, 1);
        assert_eq!(background.cache_stats().misses, 1);

        // A new size regenerates.
        background.render_at(80.0, 40.0);
        assert_eq!(background.cache_stats().misses, 2);

        // A new pattern regenerates at the same size.
        background.set_pattern(PatternKind::Grid, Color::WHITE, Color::BLACK, 8.0);
        background.render_at(80.0, 40.0);
        assert_eq!(background.cache_stats().misses, 3);

        // Switching to a gradient drops the raster entirely.
        background.set_linear_gradient(0.0, GradientStop::even(&[Color::BLACK, Color::WHITE]));
        background.render_at(80.0, 40.0);
        assert!(background.image.is_none());
        assert_eq!(background.cache_stats().bytes, 0);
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
    fn pattern_paint_records_one_scaled_image() {
        let list = painted_commands(
            Background::new().with_pattern(PatternKind::Dots, Color::WHITE, Color::BLACK, 8.0),
            50.0,
            50.0,
        );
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
}
