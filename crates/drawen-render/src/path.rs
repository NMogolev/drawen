//! Vector path, stroke style, and image-sampling contracts for [`DisplayCommand`](crate::DisplayCommand).

use core::f32::consts::{FRAC_PI_2, TAU};

use drawen_core::{Point, Rect, ShapeCorners, Size};

/// How the open ends of a stroked line or path segment are terminated.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum LineCap {
    /// Flush squared end at the exact endpoint.
    #[default]
    Butt,
    /// Semicircular cap extending half the stroke width past the endpoint.
    Round,
    /// Rectangular cap extending half the stroke width past the endpoint.
    Square,
}

/// How two connected stroked segments meet at a vertex.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum LineJoin {
    /// Sharp corner clipped by `miter_limit`.
    #[default]
    Miter,
    /// Circular arc join.
    Round,
    /// Straight beveled corner.
    Bevel,
}

/// Fill winding rule used when filling vector paths.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum FillRule {
    /// Standard non-zero winding rule.
    #[default]
    NonZero,
    /// Alternating even-odd rule.
    EvenOdd,
}

/// Filtering mode used when scaling raster images and external textures.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum ImageFilter {
    /// Smooth bilinear interpolation (default).
    #[default]
    Linear,
    /// Crisp nearest-neighbor sampling (pixel art, sprites, zoomed inspection).
    Nearest,
    /// Anti-aliased pixel-art crisp scaling (sharp-bilinear): keeps texel
    /// interiors flat like [`Self::Nearest`] while anti-aliasing only the
    /// 1-pixel boundary between texels on non-integer scales.
    Crisp,
    /// 1-pass Contrast Adaptive Sharpening (CAS-style 5-tap sharpening) over
    /// bilinear sampling for crisp upscaling of lower-resolution game frames.
    Sharp,
}

/// Stroke parameters for lines, paths, circles, ellipses, and arcs.
#[derive(Clone, Debug, PartialEq)]
pub struct StrokeStyle {
    /// Stroke thickness in logical pixels.
    pub width: f32,
    /// End-cap style for open segments.
    pub cap: LineCap,
    /// Join style for corners between consecutive segments.
    pub join: LineJoin,
    /// Maximum miter length ratio before falling back to a bevel join.
    pub miter_limit: f32,
    /// Alternating dash and gap lengths in logical pixels; empty means solid.
    pub dash: Vec<f32>,
    /// Phase offset into `dash` in logical pixels.
    pub dash_offset: f32,
}

impl Default for StrokeStyle {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl StrokeStyle {
    /// Creates a solid stroke with the given logical-pixel `width`.
    #[must_use]
    pub fn new(width: f32) -> Self {
        Self {
            width: width.max(0.0),
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter_limit: 4.0,
            dash: Vec::new(),
            dash_offset: 0.0,
        }
    }

    /// Sets the line cap style.
    #[must_use]
    pub const fn with_cap(mut self, cap: LineCap) -> Self {
        self.cap = cap;
        self
    }

    /// Sets the line join style.
    #[must_use]
    pub const fn with_join(mut self, join: LineJoin) -> Self {
        self.join = join;
        self
    }

    /// Sets the miter limit ratio.
    #[must_use]
    pub fn with_miter_limit(mut self, miter_limit: f32) -> Self {
        self.miter_limit = miter_limit.max(1.0);
        self
    }

    /// Sets the dash pattern (alternating dash/gap lengths) and initial offset.
    #[must_use]
    pub fn with_dash(mut self, dash: impl Into<Vec<f32>>, offset: f32) -> Self {
        self.dash = dash.into();
        self.dash_offset = offset;
        self
    }
}

/// One segment command inside a vector [`Path`].
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum PathCommand {
    /// Starts a new subpath at `point`.
    MoveTo(Point),
    /// Appends a straight line segment to `point`.
    LineTo(Point),
    /// Appends a quadratic Bezier curve to `to` using `control`.
    QuadTo {
        /// Quadratic control point.
        control: Point,
        /// End point of the curve.
        to: Point,
    },
    /// Appends a cubic Bezier curve to `to` using `control1` and `control2`.
    CubicTo {
        /// First cubic control point.
        control1: Point,
        /// Second cubic control point.
        control2: Point,
        /// End point of the curve.
        to: Point,
    },
    /// Closes the current subpath back to its starting point.
    Close,
}

/// A backend-neutral 2D vector path composed of [`PathCommand`] entries.
#[derive(Clone, Debug)]
pub struct Path {
    commands: Vec<PathCommand>,
    /// Incremental FNV-1a content hash updated as commands are appended, used
    /// by [`Self::identity`] to key GPU tessellation caches in O(1).
    hash: u64,
}

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

#[inline]
const fn fnv_mix_u32(mut hash: u64, value: u32) -> u64 {
    hash ^= value as u64;
    hash.wrapping_mul(FNV_PRIME)
}

#[inline]
fn fnv_mix_point(hash: u64, point: Point) -> u64 {
    fnv_mix_u32(fnv_mix_u32(hash, point.x.to_bits()), point.y.to_bits())
}

impl Default for Path {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for Path {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash && self.commands == other.commands
    }
}

impl Path {
    /// Creates an empty path.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            commands: Vec::new(),
            hash: FNV_OFFSET_BASIS,
        }
    }

    /// Returns a fast content identity hash for this path, suitable for keying
    /// GPU tessellation caches without re-hashing every command each frame.
    #[must_use]
    pub const fn identity(&self) -> u64 {
        self.hash
    }

    /// Starts a new subpath at `point`.
    pub fn move_to(&mut self, point: Point) -> &mut Self {
        self.hash = fnv_mix_point(fnv_mix_u32(self.hash, 1), point);
        self.commands.push(PathCommand::MoveTo(point));
        self
    }

    /// Appends a straight line segment to `point`.
    pub fn line_to(&mut self, point: Point) -> &mut Self {
        self.hash = fnv_mix_point(fnv_mix_u32(self.hash, 2), point);
        self.commands.push(PathCommand::LineTo(point));
        self
    }

    /// Appends a quadratic Bezier curve.
    pub fn quad_to(&mut self, control: Point, to: Point) -> &mut Self {
        self.hash = fnv_mix_point(fnv_mix_point(fnv_mix_u32(self.hash, 3), control), to);
        self.commands.push(PathCommand::QuadTo { control, to });
        self
    }

    /// Appends a cubic Bezier curve.
    pub fn cubic_to(&mut self, control1: Point, control2: Point, to: Point) -> &mut Self {
        self.hash = fnv_mix_point(
            fnv_mix_point(fnv_mix_point(fnv_mix_u32(self.hash, 4), control1), control2),
            to,
        );
        self.commands.push(PathCommand::CubicTo {
            control1,
            control2,
            to,
        });
        self
    }

    /// Closes the current subpath.
    pub fn close(&mut self) -> &mut Self {
        self.hash = fnv_mix_u32(self.hash, 5);
        self.commands.push(PathCommand::Close);
        self
    }

    /// Appends an axis-aligned closed rectangle subpath.
    pub fn rect(&mut self, rect: Rect) -> &mut Self {
        self.move_to(rect.origin)
            .line_to(Point::new(rect.right(), rect.origin.y))
            .line_to(Point::new(rect.right(), rect.bottom()))
            .line_to(Point::new(rect.origin.x, rect.bottom()))
            .close()
    }

    /// Appends a closed rounded rectangle subpath using circular corner arcs.
    pub fn rounded_rect(&mut self, rect: Rect, corners: impl Into<ShapeCorners>) -> &mut Self {
        let max_radius = rect.size.width().min(rect.size.height()) * 0.5;
        let radii = corners.into().radii.clamped(max_radius);
        let x0 = rect.origin.x;
        let y0 = rect.origin.y;
        let x1 = rect.right();
        let y1 = rect.bottom();
        let k = 0.552_284_8_f32;

        self.move_to(Point::new(x0 + radii.top_left, y0));
        self.line_to(Point::new(x1 - radii.top_right, y0));
        if radii.top_right > 0.0 {
            let r = radii.top_right;
            self.cubic_to(
                Point::new(x1 - r + r * k, y0),
                Point::new(x1, y0 + r - r * k),
                Point::new(x1, y0 + r),
            );
        }
        self.line_to(Point::new(x1, y1 - radii.bottom_right));
        if radii.bottom_right > 0.0 {
            let r = radii.bottom_right;
            self.cubic_to(
                Point::new(x1, y1 - r + r * k),
                Point::new(x1 - r + r * k, y1),
                Point::new(x1 - r, y1),
            );
        }
        self.line_to(Point::new(x0 + radii.bottom_left, y1));
        if radii.bottom_left > 0.0 {
            let r = radii.bottom_left;
            self.cubic_to(
                Point::new(x0 + r - r * k, y1),
                Point::new(x0, y1 - r + r * k),
                Point::new(x0, y1 - r),
            );
        }
        self.line_to(Point::new(x0, y0 + radii.top_left));
        if radii.top_left > 0.0 {
            let r = radii.top_left;
            self.cubic_to(
                Point::new(x0, y0 + r - r * k),
                Point::new(x0 + r - r * k, y0),
                Point::new(x0 + r, y0),
            );
        }
        self.close()
    }

    /// Appends a closed circle subpath centered at `center` with `radius`.
    pub fn circle(&mut self, center: Point, radius: f32) -> &mut Self {
        let Some(size) = Size::try_new((radius * 2.0).max(0.0), (radius * 2.0).max(0.0)).ok() else {
            return self;
        };
        let rect = Rect::new(Point::new(center.x - radius, center.y - radius), size);
        self.ellipse(rect)
    }

    /// Appends a closed ellipse subpath inscribed in `rect`.
    pub fn ellipse(&mut self, rect: Rect) -> &mut Self {
        let rx = rect.size.width() * 0.5;
        let ry = rect.size.height() * 0.5;
        if rx <= 0.0 || ry <= 0.0 {
            return self;
        }
        let cx = rect.origin.x + rx;
        let cy = rect.origin.y + ry;
        let kx = rx * 0.552_284_8;
        let ky = ry * 0.552_284_8;

        self.move_to(Point::new(cx + rx, cy))
            .cubic_to(
                Point::new(cx + rx, cy + ky),
                Point::new(cx + kx, cy + ry),
                Point::new(cx, cy + ry),
            )
            .cubic_to(
                Point::new(cx - kx, cy + ry),
                Point::new(cx - rx, cy + ky),
                Point::new(cx - rx, cy),
            )
            .cubic_to(
                Point::new(cx - rx, cy - ky),
                Point::new(cx - kx, cy - ry),
                Point::new(cx, cy - ry),
            )
            .cubic_to(
                Point::new(cx + kx, cy - ry),
                Point::new(cx + rx, cy - ky),
                Point::new(cx + rx, cy),
            )
            .close()
    }

    /// Appends an open circular arc subpath centered at `center`.
    ///
    /// Angles are in radians, measured clockwise from the positive X axis.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub fn arc(
        &mut self,
        center: Point,
        radius: f32,
        start_angle: f32,
        sweep_angle: f32,
    ) -> &mut Self {
        if radius <= 0.0 || sweep_angle.abs() <= f32::EPSILON {
            return self;
        }
        let clamped_sweep = sweep_angle.clamp(-TAU, TAU);
        let segments = ((clamped_sweep.abs() / FRAC_PI_2).ceil() as usize).max(1);
        let step = clamped_sweep / segments as f32;

        let start = Point::new(
            center.x + radius * start_angle.cos(),
            center.y + radius * start_angle.sin(),
        );
        self.move_to(start);
        for i in 0..segments {
            let a0 = start_angle + step * i as f32;
            let a1 = a0 + step;
            let alpha = (4.0 / 3.0) * (step * 0.25).tan();
            let p0 = Point::new(center.x + radius * a0.cos(), center.y + radius * a0.sin());
            let p3 = Point::new(center.x + radius * a1.cos(), center.y + radius * a1.sin());
            let p1 = Point::new(
                p0.x - alpha * (p0.y - center.y),
                p0.y + alpha * (p0.x - center.x),
            );
            let p2 = Point::new(
                p3.x + alpha * (p3.y - center.y),
                p3.y - alpha * (p3.x - center.x),
            );
            self.cubic_to(p1, p2, p3);
        }
        self
    }

    /// Returns the recorded segment commands.
    #[must_use]
    pub fn commands(&self) -> &[PathCommand] {
        &self.commands
    }

    /// Returns whether the path has no commands.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Returns a conservative axis-aligned bounding box covering all path points.
    #[must_use]
    pub fn bounds(&self) -> Option<Rect> {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut include = |p: Point| {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        };
        for command in &self.commands {
            match *command {
                PathCommand::MoveTo(p) | PathCommand::LineTo(p) => include(p),
                PathCommand::QuadTo { control, to } => {
                    include(control);
                    include(to);
                }
                PathCommand::CubicTo {
                    control1,
                    control2,
                    to,
                } => {
                    include(control1);
                    include(control2);
                    include(to);
                }
                PathCommand::Close => {}
            }
        }
        if !min_x.is_finite() {
            return None;
        }
        let size = Size::try_new((max_x - min_x).max(0.0), (max_y - min_y).max(0.0)).ok()?;
        Some(Rect::new(Point::new(min_x, min_y), size))
    }

    /// Flattens the path into polylines `(points, closed)` with approximate
    /// curve flatness bounded by `tolerance`.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn flatten(&self, tolerance: f32) -> Vec<(Vec<Point>, bool)> {
        let tol = tolerance.max(0.1);
        let mut subpaths: Vec<(Vec<Point>, bool)> = Vec::new();
        let mut current: Vec<Point> = Vec::new();
        let mut last = Point::ZERO;

        for command in &self.commands {
            match *command {
                PathCommand::MoveTo(point) => {
                    if !current.is_empty() {
                        subpaths.push((std::mem::take(&mut current), false));
                    }
                    current.push(point);
                    last = point;
                }
                PathCommand::LineTo(point) => {
                    if current.is_empty() {
                        current.push(last);
                    }
                    current.push(point);
                    last = point;
                }
                PathCommand::QuadTo { control, to } => {
                    if current.is_empty() {
                        current.push(last);
                    }
                    let steps = quad_steps(last, control, to, tol);
                    for i in 1..=steps {
                        let t = i as f32 / steps as f32;
                        let inv = 1.0 - t;
                        let p = Point::new(
                            inv * inv * last.x + 2.0 * inv * t * control.x + t * t * to.x,
                            inv * inv * last.y + 2.0 * inv * t * control.y + t * t * to.y,
                        );
                        current.push(p);
                    }
                    last = to;
                }
                PathCommand::CubicTo {
                    control1,
                    control2,
                    to,
                } => {
                    if current.is_empty() {
                        current.push(last);
                    }
                    let steps = cubic_steps(last, control1, control2, to, tol);
                    for i in 1..=steps {
                        let t = i as f32 / steps as f32;
                        let inv = 1.0 - t;
                        let p = Point::new(
                            inv * inv * inv * last.x
                                + 3.0 * inv * inv * t * control1.x
                                + 3.0 * inv * t * t * control2.x
                                + t * t * t * to.x,
                            inv * inv * inv * last.y
                                + 3.0 * inv * inv * t * control1.y
                                + 3.0 * inv * t * t * control2.y
                                + t * t * t * to.y,
                        );
                        current.push(p);
                    }
                    last = to;
                }
                PathCommand::Close => {
                    if !current.is_empty() {
                        if let Some(&first) = current.first() {
                            last = first;
                        }
                        subpaths.push((std::mem::take(&mut current), true));
                    }
                }
            }
        }
        if !current.is_empty() {
            subpaths.push((current, false));
        }
        subpaths
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn quad_steps(p0: Point, p1: Point, p2: Point, tolerance: f32) -> usize {
    let dx = p0.x - 2.0 * p1.x + p2.x;
    let dy = p0.y - 2.0 * p1.y + p2.y;
    let err = (dx * dx + dy * dy).sqrt();
    ((err / tolerance).sqrt().ceil() as usize).clamp(4, 64)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn cubic_steps(p0: Point, p1: Point, p2: Point, p3: Point, tolerance: f32) -> usize {
    let d1x = (p0.x - 2.0 * p1.x + p2.x).abs();
    let d1y = (p0.y - 2.0 * p1.y + p2.y).abs();
    let d2x = (p1.x - 2.0 * p2.x + p3.x).abs();
    let d2y = (p1.y - 2.0 * p2.y + p3.y).abs();
    let err = d1x.max(d2x).hypot(d1y.max(d2y));
    ((err / tolerance).sqrt().ceil() as usize).clamp(4, 96)
}

#[cfg(test)]
mod tests {
    use core::f32::consts::PI;

    use drawen_core::{Point, Rect, Size};

    use super::{LineCap, LineJoin, Path, StrokeStyle};

    #[test]
    fn path_builders_compute_bounds_and_flatten() {
        let mut path = Path::new();
        path.rect(Rect::new(
            Point::new(10.0, 20.0),
            Size::new(30.0, 40.0),
        ));
        let bounds = path.bounds().expect("bounds");
        assert_eq!(bounds.origin, Point::new(10.0, 20.0));
        assert_eq!(bounds.size.width(), 30.0);
        assert_eq!(bounds.size.height(), 40.0);

        let subpaths = path.flatten(0.5);
        assert_eq!(subpaths.len(), 1);
        assert!(subpaths[0].1);
        assert_eq!(subpaths[0].0.len(), 4);

        let mut arc = Path::new();
        arc.arc(Point::new(50.0, 50.0), 20.0, 0.0, PI);
        let flattened = arc.flatten(0.5);
        assert_eq!(flattened.len(), 1);
        assert!(!flattened[0].1);
        assert!(flattened[0].0.len() > 8);
    }

    #[test]
    fn stroke_style_builders_configure_fields() {
        let stroke = StrokeStyle::new(2.5)
            .with_cap(LineCap::Round)
            .with_join(LineJoin::Bevel)
            .with_miter_limit(8.0)
            .with_dash(vec![6.0, 3.0], 1.5);
        assert_eq!(stroke.width, 2.5);
        assert_eq!(stroke.cap, LineCap::Round);
        assert_eq!(stroke.join, LineJoin::Bevel);
        assert_eq!(stroke.miter_limit, 8.0);
        assert_eq!(stroke.dash, vec![6.0, 3.0]);
        assert_eq!(stroke.dash_offset, 1.5);
    }
}
