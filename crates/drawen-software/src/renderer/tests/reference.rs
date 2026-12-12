//! A per-pixel reference for the tests, transcribed from the GPU executors'
//! fragment shaders.
//!
//! It evaluates every pixel on its own, with no span, cache, or table, so the
//! renderer's fast paths are checked against the plain arithmetic of the
//! shaders rather than against another of the renderer's own paths.

use drawen_core::{Affine, Color, CornerRadii, Point, Rect, ShapeCorners, Size};
use drawen_render::{Gradient, GradientKind};

use crate::{Pixel, PixelBuffer};

/// A half-open rectangle of physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ReferenceClip {
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
}

impl ReferenceClip {
    /// Every pixel the transformed rectangle touches, as the GPU scissor does.
    pub(super) fn from_rect(
        rect: Rect,
        transform: Affine,
        scale_factor: f32,
        width: u32,
        height: u32,
    ) -> Self {
        let corners = [
            transform.transform_point(rect.origin),
            transform.transform_point(Point::new(rect.right(), rect.origin.y)),
            transform.transform_point(Point::new(rect.origin.x, rect.bottom())),
            transform.transform_point(Point::new(rect.right(), rect.bottom())),
        ];
        let xs = corners.map(|corner| corner.x * scale_factor);
        let ys = corners.map(|corner| corner.y * scale_factor);
        Self {
            left: clamp(
                xs.iter().fold(f32::INFINITY, |low, x| low.min(*x)).floor(),
                width,
            ),
            right: clamp(
                xs.iter()
                    .fold(f32::NEG_INFINITY, |high, x| high.max(*x))
                    .ceil(),
                width,
            ),
            top: clamp(
                ys.iter().fold(f32::INFINITY, |low, y| low.min(*y)).floor(),
                height,
            ),
            bottom: clamp(
                ys.iter()
                    .fold(f32::NEG_INFINITY, |high, y| high.max(*y))
                    .ceil(),
                height,
            ),
        }
    }

    pub(super) fn contains(self, x: u32, y: u32) -> bool {
        self.left <= x && x < self.right && self.top <= y && y < self.bottom
    }
}

fn clamp(value: f32, limit: u32) -> u32 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    {
        value.clamp(0.0, limit as f32) as u32
    }
}

/// The renderer state a reference draw reads.
#[derive(Clone)]
pub(super) struct View {
    pub(super) transform: Affine,
    pub(super) opacity: f32,
    /// Every pushed clip; a pixel is visible through all of them.
    pub(super) clips: Vec<ReferenceClip>,
}

impl View {
    pub(super) fn new() -> Self {
        Self {
            transform: Affine::IDENTITY,
            opacity: 1.0,
            clips: Vec::new(),
        }
    }

    fn visible(&self, x: u32, y: u32) -> bool {
        self.clips.iter().all(|clip| clip.contains(x, y))
    }

    pub(super) fn push_clip(&mut self, rect: Rect, scale_factor: f32, width: u32, height: u32) {
        self.clips.push(ReferenceClip::from_rect(
            rect,
            self.transform,
            scale_factor,
            width,
            height,
        ));
    }
}

/// A shape as the GPU executors record it: the rectangle a stroke expands to,
/// its corner geometry, the stroke width (`0.0` for a fill), and the shadow
/// blur.
#[derive(Clone, Copy, Debug)]
pub(super) struct ReferenceShape {
    pub(super) rect: Rect,
    pub(super) corners: ShapeCorners,
    pub(super) stroke: f32,
    pub(super) blur: f32,
}

impl ReferenceShape {
    pub(super) fn fill(rect: Rect, corners: impl Into<ShapeCorners>) -> Self {
        Self {
            rect,
            corners: corners.into(),
            stroke: 0.0,
            blur: 0.0,
        }
    }

    pub(super) fn stroke(rect: Rect, corners: impl Into<ShapeCorners>, width: f32) -> Self {
        Self {
            rect,
            corners: corners.into(),
            stroke: width,
            blur: 0.0,
        }
    }

    pub(super) fn shadow(rect: Rect, corners: impl Into<ShapeCorners>, blur: f32) -> Self {
        Self {
            rect,
            corners: corners.into(),
            stroke: 0.0,
            blur,
        }
    }
}

/// Paints a shape with one color, the way `shape.wgsl` does.
pub(super) fn draw_shape(
    target: &mut PixelBuffer,
    view: &View,
    scale_factor: f32,
    shape: ReferenceShape,
    color: Color,
) {
    if shape.rect.size.width() == 0.0 || shape.rect.size.height() == 0.0 {
        return;
    }
    let (rect, radii) = recorded_box(shape.rect, shape.corners.radii, shape.stroke);
    let quad = outset(rect, shape.blur);
    let inverse = view
        .transform
        .inverse()
        .expect("reference transforms invert");
    let distance = |x: u32, y: u32| {
        rounded_box_distance(
            inverse.transform_point(centre(x, y, scale_factor)),
            rect,
            radii,
            shape.corners.squircle,
        )
    };
    let source = linear_color(color);
    for y in 0..target.height() {
        for x in 0..target.width() {
            if !view.visible(x, y) {
                continue;
            }
            if !quad.contains(inverse.transform_point(centre(x, y, scale_factor))) {
                continue;
            }
            let Some(coverage) = coverage(distance, x, y, shape) else {
                continue;
            };
            let alpha = color.alpha.clamp(0.0, 1.0) * view.opacity * coverage;
            blend(target, x, y, source, alpha);
        }
    }
}

/// Paints a gradient, the way `gradient.wgsl` does: the same ramp, filtered
/// between neighbouring texels, then dithered.
pub(super) fn draw_gradient(
    target: &mut PixelBuffer,
    view: &View,
    scale_factor: f32,
    rect: Rect,
    corners: ShapeCorners,
    gradient: &Gradient,
) {
    let width = rect.size.width();
    let height = rect.size.height();
    if width == 0.0 || height == 0.0 {
        return;
    }
    let limit = width.min(height) * 0.5;
    let (rect, radii) = recorded_box(rect, corners.radii.clamped(limit), 0.0);
    let shape = ReferenceShape::fill(rect, corners);
    let inverse = view
        .transform
        .inverse()
        .expect("reference transforms invert");
    let distance = |x: u32, y: u32| {
        rounded_box_distance(
            inverse.transform_point(centre(x, y, scale_factor)),
            rect,
            radii,
            corners.squircle,
        )
    };
    let ramp = gradient.ramp(256);
    let ramp = ramp.pixels();
    let (axis, radial) = match gradient.kind() {
        GradientKind::Linear { angle } => {
            let theta = angle.to_radians();
            let (dx, dy) = (theta.cos(), theta.sin());
            (
                [dx, dy, (width * 0.5) * dx.abs() + (height * 0.5) * dy.abs()],
                [0.0; 3],
            )
        }
        GradientKind::Radial {
            center,
            radius: fraction,
        } => (
            [0.0; 3],
            [
                center.0 * width,
                center.1 * height,
                (fraction * width.max(height)).max(1.0),
            ],
        ),
    };
    for y in 0..target.height() {
        for x in 0..target.width() {
            if !view.visible(x, y) {
                continue;
            }
            let local = inverse.transform_point(centre(x, y, scale_factor));
            if !rect.contains(local) {
                continue;
            }
            let Some(coverage) = coverage(distance, x, y, shape) else {
                continue;
            };
            let (on_x, on_y) = (local.x - rect.origin.x, local.y - rect.origin.y);
            let position = if radial[2] > 0.0 {
                ((on_x - radial[0]).powi(2) + (on_y - radial[1]).powi(2)).sqrt() / radial[2]
            } else if axis[2] > 0.000_001 {
                ((on_x - width * 0.5) * axis[0] + (on_y - height * 0.5) * axis[1] + axis[2])
                    / (2.0 * axis[2])
            } else {
                0.0
            }
            .clamp(0.0, 1.0);
            let position = position * 255.0;
            let floored = position.floor().clamp(0.0, 255.0);
            let fraction = position - floored;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let first = floored as usize;
            let next = (first + 1).min(255);
            let mut sampled = [0.0; 4];
            for (channel, value) in sampled.iter_mut().enumerate() {
                let start = f32::from(ramp[first * 4 + channel]);
                let end = f32::from(ramp[next * 4 + channel]);
                *value = (start * (1.0 - fraction) + end * fraction) / 255.0;
            }
            let dither = (f32::from(bayer(x, y)) + 0.5) / 16.0 - 0.5;
            let source = [
                to_linear((sampled[0] + dither / 255.0).clamp(0.0, 1.0)),
                to_linear((sampled[1] + dither / 255.0).clamp(0.0, 1.0)),
                to_linear((sampled[2] + dither / 255.0).clamp(0.0, 1.0)),
            ];
            let alpha = sampled[3].clamp(0.0, 1.0) * coverage * view.opacity;
            blend(target, x, y, source, alpha);
        }
    }
}

/// The coverage of a pixel, or `None` when the shader discards it.
fn coverage(
    distance: impl Fn(u32, u32) -> f32,
    x: u32,
    y: u32,
    shape: ReferenceShape,
) -> Option<f32> {
    let value = distance(x, y);
    let coverage = if shape.blur > 0.0 {
        1.0 - smoothstep(0.0, shape.blur, value)
    } else {
        let (block_x, block_y) = (x & !1, y & !1);
        let base = distance(block_x, block_y);
        let width = ((distance(block_x + 1, block_y) - base).abs()
            + (distance(block_x, block_y + 1) - base).abs())
        .max(0.001);
        let outer = 1.0 - smoothstep(-width, width, value);
        let inner = if shape.stroke > 0.0 {
            smoothstep(-width, width, value + shape.stroke)
        } else {
            1.0
        };
        outer * inner
    };
    (coverage > 0.0).then_some(coverage)
}

/// The rounded box a shape's distance is measured from.
fn recorded_box(rect: Rect, radii: CornerRadii, stroke: f32) -> (Rect, CornerRadii) {
    if stroke > 0.0 {
        let expanded = outset(rect, stroke * 0.5);
        let longest = expanded.size.width().min(expanded.size.height());
        (
            expanded,
            radii.expanded(stroke * 0.5).clamped(longest * 0.5),
        )
    } else {
        (
            rect,
            radii.clamped(rect.size.width().min(rect.size.height()) * 0.5),
        )
    }
}

fn outset(rect: Rect, amount: f32) -> Rect {
    Rect::new(
        Point::new(rect.origin.x - amount, rect.origin.y - amount),
        Size::new(
            rect.size.width() + amount * 2.0,
            rect.size.height() + amount * 2.0,
        )
        .expect("a finite rectangle stays finite when outset"),
    )
}

fn rounded_box_distance(local: Point, rect: Rect, radii: CornerRadii, squircle: f32) -> f32 {
    let half_x = rect.size.width() * 0.5;
    let half_y = rect.size.height() * 0.5;
    let x = local.x - rect.origin.x - half_x;
    let y = local.y - rect.origin.y - half_y;
    let radius = radii.quadrant(x > 0.0, y > 0.0);
    let offset_x = x.abs() - (half_x - radius).max(0.0);
    let offset_y = y.abs() - (half_y - radius).max(0.0);
    let legs_x = offset_x.max(0.0);
    let legs_y = offset_y.max(0.0);
    let outside = if squircle > 2.0 && legs_x > 0.0 && legs_y > 0.0 {
        (legs_x.powf(squircle) + legs_y.powf(squircle)).powf(squircle.recip())
    } else {
        legs_x.hypot(legs_y)
    };
    outside + offset_x.max(offset_y).min(0.0) - radius
}

fn centre(x: u32, y: u32, scale_factor: f32) -> Point {
    #[allow(clippy::cast_precision_loss)]
    {
        Point::new(
            (x as f32 + 0.5) / scale_factor,
            (y as f32 + 0.5) / scale_factor,
        )
    }
}

fn smoothstep(edge_start: f32, edge_end: f32, value: f32) -> f32 {
    let t = ((value - edge_start) / (edge_end - edge_start)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The 4×4 Bayer matrix of the gradient shaders, by row and column.
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// The Bayer index of the framebuffer pixel `(x, y)`.
fn bayer(x: u32, y: u32) -> u8 {
    BAYER[(y & 0b11) as usize][(x & 0b11) as usize]
}

fn linear_color(color: Color) -> [f32; 3] {
    [
        to_linear(color.red.clamp(0.0, 1.0)),
        to_linear(color.green.clamp(0.0, 1.0)),
        to_linear(color.blue.clamp(0.0, 1.0)),
    ]
}

/// The sRGB transfer function of the shaders.
pub(super) fn to_linear(component: f32) -> f32 {
    if component <= 0.040_45 {
        component / 12.92
    } else {
        ((component + 0.055) / 1.055).powf(2.4)
    }
}

/// Source-over in linear light over the pixel at `(x, y)`.
fn blend(target: &mut PixelBuffer, x: u32, y: u32, source: [f32; 3], alpha: f32) {
    let Some(pixel) = target.get_mut(x, y) else {
        return;
    };
    let destination_alpha = f32::from(pixel.alpha) / 255.0;
    let keep = destination_alpha * (1.0 - alpha);
    let output_alpha = alpha + keep;
    if output_alpha <= 0.0 {
        *pixel = Pixel::TRANSPARENT;
        return;
    }
    let channel = |source: f32, byte: u8| {
        (source * alpha + to_linear(f32::from(byte) / 255.0) * keep) / output_alpha
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let output_alpha_byte = (output_alpha * 255.0 + 0.5) as u8;
    *pixel = Pixel::rgba(
        to_encoded(channel(source[0], pixel.red)),
        to_encoded(channel(source[1], pixel.green)),
        to_encoded(channel(source[2], pixel.blue)),
        output_alpha_byte,
    );
}

/// The inverse sRGB transfer function, rounded to the nearest byte.
pub(super) fn to_encoded(linear: f32) -> u8 {
    let value = if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        (value.clamp(0.0, 1.0) * 255.0).round() as u8
    }
}
