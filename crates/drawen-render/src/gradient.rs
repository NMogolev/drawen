//! Backend-neutral gradient paint: linear and radial color ramps with stops.

use drawen_core::{Color, Point, Rect};

use crate::RasterImage;

/// One color stop in a gradient, at a normalized `offset` in `0.0..=1.0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    /// Position along the gradient, clamped to `0.0..=1.0`.
    pub offset: f32,
    /// Color at this position; alpha is honored.
    pub color: Color,
}

impl GradientStop {
    /// Creates a stop at `offset` with `color`. Non-finite offsets become zero;
    /// color components are clamped into `0.0..=1.0`.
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

/// The geometry of a [`Gradient`], in coordinates relative to the painted rect.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum GradientKind {
    /// A linear ramp along `angle`, degrees clockwise from the positive x-axis
    /// (0 is left-to-right, 90 top-to-bottom). The ramp spans the rect's full
    /// extent along the axis, so the first and last stops touch opposite edges.
    Linear {
        /// Direction of the ramp in degrees, normalized into `0.0..360.0`.
        angle: f32,
    },
    /// A radial ramp spreading from `center` (normalized `0.0..=1.0` rect
    /// coordinates) out to `radius`, a fraction of the rect's longer side.
    Radial {
        /// Center in normalized rect coordinates.
        center: (f32, f32),
        /// Radius as a fraction of the longer side, clamped to `0.01..=4.0`.
        radius: f32,
    },
}

/// The color space a [`Gradient`] interpolates its stops in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum GradientSpace {
    /// Interpolate the stored sRGB values, as CSS gradients do. The default.
    #[default]
    Srgb,
    /// Interpolate in [`Oklab`](drawen_core::Oklab), which is perceptually
    /// uniform: the midpoint of two colors looks halfway between them, and a
    /// saturated color fading to white keeps its hue instead of passing
    /// through a duller one.
    Oklab,
}

/// A backend-neutral gradient: a geometry plus a sorted list of color stops.
///
/// Gradients are first-class paint, like [`crate::DisplayCommand::Shadow`]:
/// the software renderer shades every pixel analytically at full resolution,
/// and GPU renderers sample a small one-dimensional ramp texture while
/// computing the gradient coordinate per fragment. No widget-side raster cache
/// is needed, and a gradient stays sharp at any window size or scale factor.
///
/// Constructors normalize their inputs: angles wrap into `0.0..360.0`, centers
/// clamp into the unit square, radii clamp into `0.01..=4.0`, and stops are
/// clamped, sorted by offset, and a lone stop is duplicated so sampling always
/// has a segment. An empty stop list samples as fully transparent.
///
/// Stops interpolate in sRGB by default; [`Gradient::with_space`] selects
/// [`GradientSpace::Oklab`] instead. The space changes only the ramp values,
/// so every renderer honors it with the same texture.
#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    kind: GradientKind,
    stops: Vec<GradientStop>,
    space: GradientSpace,
}

impl Gradient {
    /// Creates a linear gradient along `angle` (degrees clockwise from the
    /// positive x-axis) sampling `stops`.
    #[must_use]
    pub fn linear(angle: f32, stops: Vec<GradientStop>) -> Self {
        Self {
            kind: GradientKind::Linear {
                angle: if angle.is_finite() {
                    angle.rem_euclid(360.0)
                } else {
                    0.0
                },
            },
            stops: normalize_stops(stops),
            space: GradientSpace::Srgb,
        }
    }

    /// Creates a radial gradient centered at `(0.5, 0.5)` with radius `0.6`,
    /// sampling `stops`.
    #[must_use]
    pub fn radial(stops: Vec<GradientStop>) -> Self {
        Self {
            kind: GradientKind::Radial {
                center: (0.5, 0.5),
                radius: 0.6,
            },
            stops: normalize_stops(stops),
            space: GradientSpace::Srgb,
        }
    }

    /// Returns this gradient interpolating its stops in `space`.
    #[must_use]
    pub const fn with_space(mut self, space: GradientSpace) -> Self {
        self.space = space;
        self
    }

    /// Returns the color space the stops interpolate in.
    #[must_use]
    pub const fn space(&self) -> GradientSpace {
        self.space
    }

    /// Returns this gradient with an explicit radial center in normalized
    /// `0.0..=1.0` rect coordinates. Only affects radial gradients.
    #[must_use]
    pub fn with_center(mut self, x: f32, y: f32) -> Self {
        if let GradientKind::Radial { radius, .. } = self.kind {
            self.kind = GradientKind::Radial {
                center: (clamp01_or_half(x), clamp01_or_half(y)),
                radius,
            };
        }
        self
    }

    /// Returns this gradient with an explicit radial radius as a fraction of
    /// the longer side. Only affects radial gradients.
    #[must_use]
    pub fn with_radius(mut self, radius: f32) -> Self {
        if let GradientKind::Radial { center, .. } = self.kind {
            self.kind = GradientKind::Radial {
                center,
                radius: if radius.is_finite() {
                    radius.clamp(0.01, 4.0)
                } else {
                    0.6
                },
            };
        }
        self
    }

    /// Returns the gradient geometry.
    #[must_use]
    pub const fn kind(&self) -> GradientKind {
        self.kind
    }

    /// Returns the normalized stops, sorted by offset.
    #[must_use]
    pub fn stops(&self) -> &[GradientStop] {
        &self.stops
    }

    /// Samples the gradient at `point`, expressed in the same coordinate space
    /// as `rect` (logical pixels before any paint transform).
    ///
    /// This is a one-shot convenience; shading many pixels should prepare a
    /// [`GradientSampler`] once so the geometry math is not repeated per pixel.
    #[must_use]
    pub fn sample(&self, rect: Rect, point: Point) -> Color {
        self.sampler(rect).sample(point)
    }

    /// Prepares a sampler that shades points against `rect` with the geometry
    /// math hoisted out of the per-pixel path.
    #[must_use]
    pub fn sampler(&self, rect: Rect) -> GradientSampler<'_> {
        let width = rect.size.width();
        let height = rect.size.height();
        let geometry = match self.kind {
            GradientKind::Linear { angle } => {
                let theta = angle.to_radians();
                let (dx, dy) = (theta.cos(), theta.sin());
                PreparedGeometry::Linear {
                    dx,
                    dy,
                    half_extent: (width * 0.5) * dx.abs() + (height * 0.5) * dy.abs(),
                }
            }
            GradientKind::Radial { center, radius } => PreparedGeometry::Radial {
                cx: center.0 * width,
                cy: center.1 * height,
                radius_px: (radius * width.max(height)).max(1.0),
            },
        };
        GradientSampler {
            gradient: self,
            origin: rect.origin,
            width,
            height,
            geometry,
        }
    }

    /// Samples the stop list at `t` in `0.0..=1.0`, interpolating between the
    /// surrounding stops in this gradient's [`GradientSpace`]. Values outside
    /// the first and last offsets clamp to the end colors; an empty list is
    /// transparent.
    #[must_use]
    pub fn sample_at(&self, t: f32) -> Color {
        sample_stops(&self.stops, t, self.space)
    }

    /// Renders the stop list into a `samples`×1 ramp image for GPU renderers
    /// that sample the gradient coordinate per fragment. The first texel holds
    /// `sample_at(0)` and the last holds `sample_at(1)`.
    ///
    /// # Panics
    ///
    /// Panics when the ramp allocation cannot represent its pixel count, which
    /// the clamped sample count prevents.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn ramp(&self, samples: u32) -> RasterImage {
        let samples = samples.clamp(2, 1024);
        let mut pixels = Vec::with_capacity(samples as usize * 4);
        for index in 0..samples {
            let t = index as f32 / (samples - 1) as f32;
            push_color(&mut pixels, self.sample_at(t));
        }
        RasterImage::new(samples, 1, pixels).expect("ramp has a matching pixel count")
    }
}

/// A [`Gradient`] prepared against one rect, shading points with the geometry
/// math hoisted out of the per-pixel path.
pub struct GradientSampler<'a> {
    gradient: &'a Gradient,
    origin: Point,
    width: f32,
    height: f32,
    geometry: PreparedGeometry,
}

enum PreparedGeometry {
    Linear { dx: f32, dy: f32, half_extent: f32 },
    Radial { cx: f32, cy: f32, radius_px: f32 },
}

impl GradientSampler<'_> {
    /// Samples the gradient at `point`, in the same coordinate space as the
    /// rect the sampler was prepared against.
    #[must_use]
    pub fn sample(&self, point: Point) -> Color {
        let local_x = point.x - self.origin.x;
        let local_y = point.y - self.origin.y;
        let t = match self.geometry {
            PreparedGeometry::Linear {
                dx,
                dy,
                half_extent,
            } => {
                if half_extent > f32::EPSILON {
                    let projection =
                        (local_x - self.width * 0.5) * dx + (local_y - self.height * 0.5) * dy;
                    ((projection + half_extent) / (2.0 * half_extent)).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            }
            PreparedGeometry::Radial { cx, cy, radius_px } => {
                let distance = ((local_x - cx).powi(2) + (local_y - cy).powi(2)).sqrt();
                (distance / radius_px).clamp(0.0, 1.0)
            }
        };
        self.gradient.sample_at(t)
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

/// Samples a sorted stop list at `t` in `space`, clamping outside the end
/// offsets.
fn sample_stops(stops: &[GradientStop], t: f32, space: GradientSpace) -> Color {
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
            return match space {
                GradientSpace::Srgb => a.color.mix(b.color, amount),
                GradientSpace::Oklab => a.color.mix_oklab(b.color, amount),
            };
        }
    }
    stops[last].color
}

/// Clamps color components into `0.0..=1.0`; non-finite components become zero.
fn normalize_color(color: Color) -> Color {
    Color::rgba(
        clamp01(color.red),
        clamp01(color.green),
        clamp01(color.blue),
        clamp01(color.alpha),
    )
}

fn clamp01(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Normalized-coordinate clamp whose non-finite fallback is the center, so a
/// NaN radial center does not collapse the gradient into a corner.
fn clamp01_or_half(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.5
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn push_color(pixels: &mut Vec<u8>, color: Color) {
    pixels.extend_from_slice(&[
        (color.red * 255.0).round() as u8,
        (color.green * 255.0).round() as u8,
        (color.blue * 255.0).round() as u8,
        (color.alpha * 255.0).round() as u8,
    ]);
}

#[cfg(test)]
mod tests {
    use drawen_core::{Point, Rect, Size};

    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect::new(
            Point::new(x, y),
            Size::new(width, height),
        )
    }

    fn red_blue() -> Vec<GradientStop> {
        vec![
            GradientStop::new(0.0, Color::rgb(1.0, 0.0, 0.0)),
            GradientStop::new(1.0, Color::rgb(0.0, 0.0, 1.0)),
        ]
    }

    #[test]
    fn stops_clamp_offsets_and_colors() {
        let stop = GradientStop::new(2.0, Color::rgba(1.5, -0.2, f32::NAN, 0.5));
        assert!((stop.offset - 1.0).abs() < f32::EPSILON);
        assert!((stop.color.red - 1.0).abs() < f32::EPSILON);
        assert!(stop.color.green.abs() < f32::EPSILON);
        assert!(stop.color.blue.abs() < f32::EPSILON);
        assert!((stop.color.alpha - 0.5).abs() < f32::EPSILON);
        assert!(GradientStop::new(f32::NAN, Color::BLACK).offset.abs() < f32::EPSILON);
    }

    #[test]
    fn even_distributes_offsets() {
        let stops = GradientStop::even(&[Color::BLACK, Color::WHITE, Color::BLACK]);
        assert_eq!(stops.len(), 3);
        assert!(stops[0].offset.abs() < f32::EPSILON);
        assert!((stops[1].offset - 0.5).abs() < f32::EPSILON);
        assert!((stops[2].offset - 1.0).abs() < f32::EPSILON);
        assert_eq!(GradientStop::even(&[Color::BLACK]).len(), 1);
        assert_eq!(GradientStop::even(&[]).len(), 0);
    }

    #[test]
    fn constructors_normalize_geometry() {
        let linear = Gradient::linear(405.0, red_blue());
        let GradientKind::Linear { angle } = linear.kind() else {
            panic!("linear kind");
        };
        assert!((angle - 45.0).abs() < 0.001);
        let GradientKind::Linear { angle } = Gradient::linear(f32::NAN, red_blue()).kind() else {
            panic!("linear kind");
        };
        assert!(angle.abs() < f32::EPSILON);

        let radial = Gradient::radial(red_blue())
            .with_center(f32::NAN, 2.0)
            .with_radius(9.0);
        let GradientKind::Radial { center, radius } = radial.kind() else {
            panic!("radial kind");
        };
        assert!((center.0 - 0.5).abs() < f32::EPSILON);
        assert!((center.1 - 1.0).abs() < f32::EPSILON);
        assert!((radius - 4.0).abs() < f32::EPSILON);
    }

    #[test]
    fn stops_are_sorted_and_a_lone_stop_is_duplicated() {
        let gradient = Gradient::linear(
            0.0,
            vec![
                GradientStop::new(1.0, Color::WHITE),
                GradientStop::new(0.0, Color::BLACK),
            ],
        );
        assert!(gradient.stops()[0].offset < gradient.stops()[1].offset);
        let lone = Gradient::linear(0.0, vec![GradientStop::new(0.3, Color::WHITE)]);
        assert_eq!(lone.stops().len(), 2);
        assert_eq!(lone.sample_at(0.9), Color::WHITE);
    }

    #[test]
    fn sample_at_interpolates_and_clamps() {
        let gradient = Gradient::linear(
            0.0,
            vec![
                GradientStop::new(0.0, Color::BLACK),
                GradientStop::new(1.0, Color::WHITE),
            ],
        );
        let mid = gradient.sample_at(0.5);
        assert!((mid.red - 0.5).abs() < 0.02);
        assert_eq!(gradient.sample_at(-1.0), Color::BLACK);
        assert_eq!(gradient.sample_at(2.0), Color::WHITE);
        assert_eq!(
            Gradient::linear(0.0, Vec::new()).sample_at(0.5),
            Color::TRANSPARENT
        );
    }

    #[test]
    fn linear_sample_spans_the_rect_along_the_axis() {
        let gradient = Gradient::linear(0.0, red_blue());
        let bounds = rect(0.0, 0.0, 64.0, 16.0);
        let left = gradient.sample(bounds, Point::new(0.5, 8.0));
        let right = gradient.sample(bounds, Point::new(63.5, 8.0));
        assert!(left.red > 0.95 && left.blue < 0.05, "left is red: {left:?}");
        assert!(
            right.blue > 0.95 && right.red < 0.05,
            "right is blue: {right:?}"
        );

        let vertical = Gradient::linear(90.0, red_blue());
        let top = vertical.sample(bounds, Point::new(32.0, 0.5));
        let bottom = vertical.sample(bounds, Point::new(32.0, 15.5));
        assert!(top.red > 0.95, "top is red: {top:?}");
        assert!(bottom.blue > 0.95, "bottom is blue: {bottom:?}");
    }

    #[test]
    fn sample_respects_the_rect_origin() {
        let gradient = Gradient::linear(0.0, red_blue());
        let moved = gradient.sample(rect(100.0, 50.0, 64.0, 16.0), Point::new(100.5, 58.0));
        let local = gradient.sample(rect(0.0, 0.0, 64.0, 16.0), Point::new(0.5, 8.0));
        assert_eq!(moved, local);
    }

    #[test]
    fn radial_sample_is_bright_at_the_center_and_dark_at_the_edge() {
        let gradient = Gradient::radial(vec![
            GradientStop::new(0.0, Color::WHITE),
            GradientStop::new(1.0, Color::BLACK),
        ])
        .with_radius(0.5);
        let bounds = rect(0.0, 0.0, 32.0, 32.0);
        let center = gradient.sample(bounds, Point::new(16.0, 16.0));
        let corner = gradient.sample(bounds, Point::new(0.0, 0.0));
        assert!(center.red > 0.95, "center is bright: {center:?}");
        assert!(corner.red < 0.1, "corner is dark: {corner:?}");
    }

    #[test]
    fn alpha_interpolates_between_stops() {
        let gradient = Gradient::linear(
            0.0,
            vec![
                GradientStop::new(0.0, Color::rgba(1.0, 0.0, 0.0, 0.0)),
                GradientStop::new(1.0, Color::rgba(1.0, 0.0, 0.0, 1.0)),
            ],
        );
        let mid = gradient.sample_at(0.5);
        assert!((mid.alpha - 0.5).abs() < 0.02);
    }

    #[test]
    fn prepared_sampler_matches_one_shot_sampling() {
        let gradient = Gradient::linear(33.0, red_blue());
        let bounds = rect(10.0, 20.0, 64.0, 48.0);
        let sampler = gradient.sampler(bounds);
        for point in [
            Point::new(10.0, 20.0),
            Point::new(42.0, 44.0),
            Point::new(74.0, 68.0),
        ] {
            assert_eq!(sampler.sample(point), gradient.sample(bounds, point));
        }
        let radial = Gradient::radial(red_blue()).with_center(0.3, 0.7);
        let sampler = radial.sampler(bounds);
        assert_eq!(
            sampler.sample(Point::new(30.0, 50.0)),
            radial.sample(bounds, Point::new(30.0, 50.0))
        );
    }

    #[test]
    fn ramp_holds_the_end_colors_and_clamps_its_size() {
        let gradient = Gradient::linear(0.0, red_blue());
        let ramp = gradient.ramp(256);
        assert_eq!((ramp.width(), ramp.height()), (256, 1));
        let pixels = ramp.pixels();
        assert!(pixels[0] > 250 && pixels[2] < 5, "first texel is red");
        let last = (255 * 4) as usize;
        assert!(
            pixels[last + 2] > 250 && pixels[last] < 5,
            "last texel is blue"
        );
        assert_eq!(gradient.ramp(0).width(), 2);
        assert_eq!(gradient.ramp(9999).width(), 1024);
    }

    #[test]
    fn oklab_space_keeps_the_end_colors_and_the_hue_between_them() {
        let blue = Color::rgb(0.0, 0.0, 1.0);
        let srgb = Gradient::linear(0.0, GradientStop::even(&[blue, Color::WHITE]));
        let oklab = srgb.clone().with_space(GradientSpace::Oklab);
        assert_eq!(srgb.space(), GradientSpace::Srgb);
        assert_eq!(oklab.space(), GradientSpace::Oklab);
        assert_eq!(oklab.sample_at(0.0), blue);
        assert_eq!(oklab.sample_at(1.0), Color::WHITE);
        assert_eq!(oklab.sample_at(-1.0), blue);
        assert_eq!(oklab.sample_at(2.0), Color::WHITE);

        let srgb_mid = srgb.sample_at(0.5);
        let oklab_mid = oklab.sample_at(0.5);
        assert!((srgb_mid.red - 0.5).abs() < 1e-5, "{srgb_mid:?}");
        assert!(
            oklab_mid.green > oklab_mid.red + 0.1 && oklab_mid.blue > 0.99,
            "blue fades to white through blue, not violet: {oklab_mid:?}"
        );
        assert_eq!(
            oklab_mid,
            blue.mix_oklab(Color::WHITE, 0.5),
            "the stops mix exactly as Color::mix_oklab does"
        );

        // The ramp GPU renderers sample carries the same interpolated values.
        let ramp = oklab.ramp(256);
        let texel = &ramp.pixels()[128 * 4..128 * 4 + 4];
        let mut expected = Vec::new();
        push_color(&mut expected, oklab.sample_at(128.0 / 255.0));
        assert_eq!(texel, expected.as_slice());
    }

    #[test]
    fn oklab_space_interpolates_alpha_like_srgb() {
        let stops = vec![
            GradientStop::new(0.0, Color::rgba(1.0, 0.0, 0.0, 0.0)),
            GradientStop::new(1.0, Color::rgba(0.0, 0.0, 1.0, 1.0)),
        ];
        let oklab = Gradient::linear(0.0, stops.clone()).with_space(GradientSpace::Oklab);
        let srgb = Gradient::linear(0.0, stops);
        assert_eq!(oklab.sample_at(0.5).alpha, srgb.sample_at(0.5).alpha);
        assert!((oklab.sample_at(0.5).alpha - 0.5).abs() < 1e-5);
        assert_eq!(
            Gradient::linear(0.0, Vec::new())
                .with_space(GradientSpace::Oklab)
                .sample_at(0.5),
            Color::TRANSPARENT
        );
    }
}
