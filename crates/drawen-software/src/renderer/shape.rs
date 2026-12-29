//! Filled, stroked, and shadowed shapes on the GPU executors' model.
//!
//! A pixel is shaded only when its centre lies inside the shape's quad. Its
//! coverage comes from the signed distance to the rounded box. A fill is
//! exactly opaque wherever that distance is beyond the widest edge, so the
//! interior is resolved as one span per row and painted without measuring
//! anything: directly, through one blend table per channel, or per pixel
//! for a gradient. Only the band around it measures distances. There a hard
//! edge is smoothed across the width the distance spans while it crosses one
//! pixel — `fwidth` in the shape shaders, measured here between the centres
//! of the pixels of one 2×2 block — and the three distances of a block are
//! shared by the pixels that use them. Every color is blended in linear
//! light, as an sRGB GPU target blends it.

use drawen_core::{Affine, Color, CornerRadii, Point, Rect, ShapeCorners, Size};
use drawen_render::{Gradient, GradientKind, InsetShadow, RasterImage};

use crate::linear::{LinearColor, SOLID_TABLE_MINIMUM, SolidBlend, Tables, blend_solid, tables};
use crate::{Pixel, PixelBuffer};

use super::{
    RenderError, RenderState, RowLine, Sample, SoftwareRenderer, component, convex_row_span,
    expand, physical_bounds, validate_blur, validate_corners, validate_rect, validate_stroke_width,
    visible_row,
};

/// The narrowest edge the shaders smooth across.
const MINIMUM_EDGE_WIDTH: f32 = 0.001;

/// A gradient ramp holds this many colors; the GPU executors upload the same
/// ramp.
const RAMP_SAMPLES: u32 = 256;

/// The index of the ramp's last color.
const RAMP_LAST_INDEX: usize = RAMP_SAMPLES as usize - 1;

/// Storage reused by every shape draw of one render pass.
#[derive(Default)]
pub(super) struct Scratch {
    /// The distance of each column of the last even row drawn, kept for the
    /// odd row below it. An entry belongs to another draw or another row until
    /// it is stamped over, so the buffer is never cleared.
    above: Vec<Stamped>,
    /// Identifies the draw that stamped a distance. The buffer is shared by
    /// every shape of the pass, and two shapes can draw the same row: a stamp
    /// of an earlier shape must not answer for a later one.
    epoch: u32,
}

impl Scratch {
    /// Keeps room for the columns of `0..columns`.
    fn reserve_above(&mut self, columns: u32) {
        let columns = usize::try_from(columns).unwrap_or(usize::MAX);
        if self.above.len() < columns {
            self.above.resize(columns, Stamped::NONE);
        }
    }

    /// Starts a new draw and returns its epoch. Stamps of earlier draws no
    /// longer match, without clearing the buffer.
    fn begin_draw(&mut self) -> u32 {
        self.epoch = self.epoch.wrapping_add(1);
        self.epoch
    }
}

/// A distance on a known row of a known draw.
#[derive(Clone, Copy)]
struct Stamped {
    epoch: u32,
    row: u32,
    distance: f32,
}

impl Stamped {
    /// A column no draw has measured.
    const NONE: Self = Self {
        epoch: 0,
        row: u32::MAX,
        distance: 0.0,
    };
}

impl SoftwareRenderer {
    /// Fills, strokes, or shadows `shape` with one color.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::NonFiniteGeometry`] for invalid geometry and
    /// [`RenderError::SingularTransform`] under a transform without an inverse.
    pub(super) fn fill_shape(
        target: &mut PixelBuffer,
        state: &RenderState,
        scale_factor: f32,
        colour: Color,
        shape: Shape,
        scratch: &mut Scratch,
    ) -> Result<(), RenderError> {
        validate_rect(shape.rect)?;
        validate_corners(shape.corners)?;
        validate_stroke_width(shape.stroke_width)?;
        validate_blur(shape.blur)?;
        if shape.rect.size.width() == 0.0 || shape.rect.size.height() == 0.0 {
            return Ok(());
        }
        let inverse = state
            .transform
            .inverse()
            .ok_or(RenderError::SingularTransform)?;
        let field = DistanceField::new(shape, inverse, scale_factor);
        let linear = tables();
        let source = LinearColor::srgb(colour.red, colour.green, colour.blue);
        let opacity = component(colour.alpha) * state.opacity;
        let premultiplied = source.premultiplied(opacity);
        // A translucent interior is blended one pixel at a time until enough
        // of them have passed for the blend tables to pay for themselves.
        let mut tables: Option<SolidBlend> = None;
        let mut pixels_before_tables = SOLID_TABLE_MINIMUM;
        paint_shape(
            target,
            state,
            &field,
            scale_factor,
            scratch,
            &mut |pixel, _sample, coverage| {
                let alpha = opacity * coverage;
                if alpha >= 1.0 {
                    *pixel = source.opaque();
                } else if alpha > 0.0 {
                    *pixel = linear.blend(*pixel, source.premultiplied(alpha), alpha);
                }
            },
            &mut |_y, _line, _start, span| {
                if opacity >= 1.0 {
                    span.fill(source.opaque());
                } else if let Some(solid) = &tables {
                    blend_solid(span, solid, linear, premultiplied, opacity);
                } else {
                    for pixel in span.iter_mut() {
                        *pixel = linear.blend(*pixel, premultiplied, opacity);
                    }
                    pixels_before_tables = pixels_before_tables.saturating_sub(span.len());
                    if pixels_before_tables == 0 {
                        tables = Some(SolidBlend::new(premultiplied, opacity));
                    }
                }
            },
        );
        Ok(())
    }

    /// Paints an analytic inner shadow clipped to the rounded shape of
    /// `shadow.rect` and `shadow.corners`, matching the GPU shape shader.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::fill_shape`].
    pub(super) fn fill_inset_shadow(
        target: &mut PixelBuffer,
        state: &RenderState,
        scale_factor: f32,
        shadow: &InsetShadow,
    ) -> Result<(), RenderError> {
        validate_rect(shadow.rect)?;
        validate_corners(shadow.corners)?;
        validate_blur(shadow.blur)?;
        if !shadow.offset.x.is_finite()
            || !shadow.offset.y.is_finite()
            || !shadow.spread.is_finite()
        {
            return Err(RenderError::NonFiniteGeometry);
        }
        if shadow.rect.size.width() == 0.0 || shadow.rect.size.height() == 0.0 {
            return Ok(());
        }
        let opacity = component(shadow.color.alpha) * state.opacity;
        if opacity <= 0.0 {
            return Ok(());
        }
        let inverse = state
            .transform
            .inverse()
            .ok_or(RenderError::SingularTransform)?;
        let (start_x, start_y, end_x, end_y) =
            physical_bounds(shadow.rect, state.transform, target, scale_factor);
        if start_x >= end_x || start_y >= end_y {
            return Ok(());
        }

        let half = Point::new(
            shadow.rect.size.width() * 0.5,
            shadow.rect.size.height() * 0.5,
        );
        let centre = Point::new(shadow.rect.origin.x + half.x, shadow.rect.origin.y + half.y);
        let limit = half.x.min(half.y);
        let radii = shadow.corners.radii.clamped(limit);
        let squircle = shadow.corners.squircle;

        let inner_half = Point::new(
            (half.x - shadow.spread).max(0.0),
            (half.y - shadow.spread).max(0.0),
        );
        let inner_limit = inner_half.x.min(inner_half.y);
        let inner_radii = radii
            .expanded(-shadow.spread)
            .floored(0.0)
            .clamped(inner_limit);
        let inner_centre = Point::new(centre.x + shadow.offset.x, centre.y + shadow.offset.y);

        // Derivative width of the SDF in local pixels for one screen pixel step.
        let aa_width = (inverse.xx.hypot(inverse.xy) / scale_factor)
            .max(inverse.yx.hypot(inverse.yy) / scale_factor)
            .max(MINIMUM_EDGE_WIDTH);
        let aa_scale = 0.5 / aa_width;
        let blur = shadow.blur;
        let linear = tables();
        let source = LinearColor::srgb(shadow.color.red, shadow.color.green, shadow.color.blue);

        let eval_sdf = |p: Point, c: Point, h: Point, r: CornerRadii| -> f32 {
            let px = p.x - c.x;
            let py = p.y - c.y;
            let rad = r.quadrant(px > 0.0, py > 0.0);
            let x = px.abs() - (h.x - rad).max(0.0);
            let y = py.abs() - (h.y - rad).max(0.0);
            let ox = x.max(0.0);
            let oy = y.max(0.0);
            let outside = if ox > 0.0 && oy > 0.0 {
                lp_length(ox, oy, squircle)
            } else {
                ox + oy
            };
            outside + x.max(y).min(0.0) - rad
        };

        for y in start_y..end_y {
            let Some((row, first, last)) = visible_row(target, state, y, start_x, end_x) else {
                continue;
            };
            let line = RowLine::new(inverse, first, y, scale_factor);
            for x in first..last {
                let local = line.at(x);
                let d_outer = eval_sdf(local, centre, half, radii);
                let outer_cov = 1.0 - smooth((d_outer + aa_width) * aa_scale);
                if outer_cov <= 0.0 {
                    continue;
                }
                let d_inner = eval_sdf(local, inner_centre, inner_half, inner_radii);
                let inner_cov = if blur > 0.0 {
                    smooth((d_inner + blur) / blur)
                } else {
                    smooth((d_inner + aa_width) * aa_scale)
                };
                let coverage = outer_cov * inner_cov;
                if coverage <= 0.0 {
                    continue;
                }
                let alpha = opacity * coverage;
                let pixel = &mut row[x as usize];
                if alpha >= 1.0 {
                    *pixel = source.opaque();
                } else if alpha > 0.0 {
                    *pixel = linear.blend(*pixel, source.premultiplied(alpha), alpha);
                }
            }
        }
        Ok(())
    }

    /// Fills a rounded rectangle with a gradient, sampling the same ramp the
    /// GPU executors upload.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::fill_shape`].
    pub(super) fn fill_gradient(
        target: &mut PixelBuffer,
        state: &RenderState,
        scale_factor: f32,
        rect: Rect,
        corners: ShapeCorners,
        gradient: &Gradient,
        scratch: &mut Scratch,
    ) -> Result<(), RenderError> {
        validate_rect(rect)?;
        validate_corners(corners)?;
        if rect.size.width() == 0.0 || rect.size.height() == 0.0 {
            return Ok(());
        }
        let inverse = state
            .transform
            .inverse()
            .ok_or(RenderError::SingularTransform)?;
        let field = DistanceField::new(Shape::fill(rect, corners), inverse, scale_factor);
        let paint = GradientPaint::new(gradient, rect, state.opacity);
        paint_shape(
            target,
            state,
            &field,
            scale_factor,
            scratch,
            &mut |pixel, sample, coverage| {
                if coverage > 0.0 {
                    paint.shade(pixel, sample, coverage);
                }
            },
            &mut |y, line, start, span| {
                for (pixel, x) in span.iter_mut().zip(start..) {
                    paint.shade(pixel, line.sample(x, y), 1.0);
                }
            },
        );
        Ok(())
    }
}

/// Paints the shape whose distances `field` measures.
///
/// Each row is split in two: the antialiased band, shaded per pixel through
/// `shade` with the pixel's coverage, and the span between, which is exactly
/// opaque and painted in one go through `interior`.
pub(super) fn paint_shape(
    target: &mut PixelBuffer,
    state: &RenderState,
    field: &DistanceField,
    scale_factor: f32,
    scratch: &mut Scratch,
    shade: &mut impl FnMut(&mut Pixel, Sample, f32),
    interior: &mut impl FnMut(u32, &RowLine, u32, &mut [Pixel]),
) {
    let (start_x, start_y, end_x, end_y) =
        physical_bounds(field.quad, state.transform, target, scale_factor);
    if start_x >= end_x || start_y >= end_y {
        return;
    }
    // Distances are kept from an even column: a block starts on one, and the
    // odd row below reads both of its columns.
    let origin_x = start_x & !1;
    // One column past the bounds: a block starts on an even column and spans
    // the odd column after it.
    scratch.reserve_above(end_x - origin_x + 1);
    let epoch = scratch.begin_draw();
    let Scratch { above, .. } = scratch;
    for y in start_y..end_y {
        let Some((row, first, last)) = visible_row(target, state, y, start_x, end_x) else {
            continue;
        };
        let line = field.row(first, y, scale_factor);
        let Some((opaque_start, opaque_end)) = field.opaque_span(y, first, last, scale_factor)
        else {
            field.walk_band(row, y, &line, first, last, origin_x, above, epoch, shade);
            continue;
        };
        field.walk_band(
            row,
            y,
            &line,
            first,
            opaque_start,
            origin_x,
            above,
            epoch,
            shade,
        );
        interior(
            y,
            &line,
            opaque_start,
            &mut row[opaque_start as usize..opaque_end as usize],
        );
        field.walk_band(
            row, y, &line, opaque_end, last, origin_x, above, epoch, shade,
        );
    }
}

/// A shape in the local coordinates its signed distance is measured in.
pub(super) struct DistanceField {
    centre: Point,
    /// Half extents of the shape, for the per-corner distance path.
    half: Point,
    /// How far each half extent exceeds the corner radius.
    inner: Point,
    radius: f32,
    /// Per-corner radii, clamped and stroke-expanded, for the general path.
    radii: CornerRadii,
    /// The Lp exponent of the corner curve; 2 is a circular arc.
    squircle: f32,
    /// Whether the uniform circular fast path applies: equal radii and a
    /// circular arc render byte-identically to a plain radius.
    uniform: bool,
    /// Positive for a stroke; a zero-width stroke covers its rectangle.
    stroke: f32,
    blur: f32,
    /// The quad a pixel centre must fall on: the rectangle, grown by `blur`
    /// for a shadow.
    quad: Rect,
    inverse: Affine,
    /// The convex region whose pixels are exactly opaque, when there is one:
    /// the rectangle for a shadow, and the rectangle shrunk by the widest
    /// edge for a fill. Strokes are antialiased on both edges, so they have
    /// none.
    interior: Option<(Rect, f32)>,
}

impl DistanceField {
    pub(super) fn new(shape: Shape, inverse: Affine, scale_factor: f32) -> Self {
        let stroke = shape.stroke_width.unwrap_or(0.0);
        let is_stroke = stroke > 0.0;
        let rect = if is_stroke {
            expand(shape.rect, stroke * 0.5)
        } else {
            shape.rect
        };
        let limit = rect.size.width().min(rect.size.height()) * 0.5;
        let radii = if is_stroke {
            shape.corners.radii.expanded(stroke * 0.5).clamped(limit)
        } else {
            shape.corners.radii.clamped(limit)
        };
        let squircle = shape.corners.squircle;
        // The circular fast path is byte-identical to a plain radius, so it
        // engages only on an exact exponent of 2, never within a tolerance.
        #[allow(clippy::float_cmp)]
        let uniform = radii.is_uniform() && squircle == 2.0;
        let radius = radii.top_left;
        let half = Point::new(rect.size.width() * 0.5, rect.size.height() * 0.5);
        let quad = if shape.blur > 0.0 {
            expand(rect, shape.blur)
        } else {
            rect
        };
        // Across one pixel the distance changes by at most the length of the
        // inverse transform's column along that axis, because a distance is
        // 1-Lipschitz. That bounds the edge width, so pixels further than it
        // from the edge are exactly opaque. The per-corner field is
        // continuous and piecewise 1-Lipschitz, and an Lp norm with exponent
        // at least 2 never grows faster than the Euclidean one, so the same
        // bound holds for squircles.
        let reach = (inverse.xx.hypot(inverse.xy) + inverse.yx.hypot(inverse.yy)) / scale_factor;
        let interior = if is_stroke {
            None
        } else if uniform {
            if shape.blur > 0.0 {
                Some((rect, radius))
            } else if rect.size.width() > 2.0 * reach && rect.size.height() > 2.0 * reach {
                let shrunk = Rect::new(
                    Point::new(rect.origin.x + reach, rect.origin.y + reach),
                    Size::new(
                        rect.size.width() - 2.0 * reach,
                        rect.size.height() - 2.0 * reach,
                    ),
                );
                Some((shrunk, (radius - reach).max(0.0)))
            } else {
                None
            }
        } else {
            // Per-corner and squircle shapes keep a conservative plain-rect
            // interior: inset past the widest corner, every pixel inside is
            // further than the edge width from any boundary. The Lp corner
            // bulges outward from its circular arc, so the circular inset
            // stays inside the painted shape.
            let inset = radii.max() + if shape.blur > 0.0 { 0.0 } else { reach };
            let shrunk = rect.inset(drawen_core::Insets::all(inset));
            (!shrunk.is_empty()).then_some((shrunk, 0.0))
        };
        Self {
            centre: Point::new(rect.origin.x + half.x, rect.origin.y + half.y),
            half,
            inner: Point::new((half.x - radius).max(0.0), (half.y - radius).max(0.0)),
            radius,
            radii,
            squircle,
            uniform,
            stroke,
            blur: shape.blur,
            quad,
            inverse,
            interior,
        }
    }

    /// The signed distance to the rounded box, in local pixels.
    #[inline]
    fn distance(&self, local: Point) -> f32 {
        if self.uniform {
            let x = (local.x - self.centre.x).abs() - self.inner.x;
            let y = (local.y - self.centre.y).abs() - self.inner.y;
            let outside_x = x.max(0.0);
            let outside_y = y.max(0.0);
            // Only a corner lies beyond both inner edges, and the hypotenuse is
            // longer than either leg everywhere else: straight edges, which are
            // most of every shape, take the sum.
            let outside = if outside_x > 0.0 && outside_y > 0.0 {
                outside_x.hypot(outside_y)
            } else {
                outside_x + outside_y
            };
            return outside + x.max(y).min(0.0) - self.radius;
        }
        let px = local.x - self.centre.x;
        let py = local.y - self.centre.y;
        let radius = self.radii.quadrant(px > 0.0, py > 0.0);
        let x = px.abs() - (self.half.x - radius).max(0.0);
        let y = py.abs() - (self.half.y - radius).max(0.0);
        let outside_x = x.max(0.0);
        let outside_y = y.max(0.0);
        let outside = if outside_x > 0.0 && outside_y > 0.0 {
            lp_length(outside_x, outside_y, self.squircle)
        } else {
            outside_x + outside_y
        };
        outside + x.max(y).min(0.0) - radius
    }

    /// The local coordinates of the pixel centres of row `y`, from column
    /// `first` on.
    fn row(&self, first: u32, y: u32, scale_factor: f32) -> RowLine {
        RowLine::new(self.inverse, first, y, scale_factor)
    }

    /// The distance at the centre of the pixel in `column` on the row above
    /// `y`: read from `above` when this draw measured it there, and measured
    /// again at `centre`, that pixel's centre, when it did not.
    ///
    /// The centre is passed in rather than found on the row's line, because
    /// the column may lie before the line starts: a clipped edge re-measures
    /// the pixel one column left of its first visible one.
    #[allow(clippy::cast_possible_truncation)]
    #[inline]
    fn remembered(
        &self,
        above: &[Stamped],
        epoch: u32,
        column: u32,
        y: u32,
        origin_x: u32,
        centre: Point,
    ) -> f32 {
        let remembered = above[(column - origin_x) as usize];
        if remembered.epoch == epoch && remembered.row == y - 1 {
            remembered.distance
        } else {
            self.distance(centre)
        }
    }

    /// The columns of row `y` inside `first..last` that are exactly opaque,
    /// or `None` when the row has no interior.
    #[allow(clippy::too_many_arguments)]
    fn opaque_span(&self, y: u32, first: u32, last: u32, scale_factor: f32) -> Option<(u32, u32)> {
        let (rect, radius) = self.interior?;
        convex_row_span(rect, radius, self.inverse, y, first, last, scale_factor)
    }

    /// The width of the edges where the 2×2 block the pixel `(x, y)` belongs
    /// to crosses them, with `1 / (2 * width)` to scale a distance by it.
    ///
    /// The width is how far the distance moves between the block's top-left
    /// corner and its top-right and bottom-left corners. Those three corners
    /// are the centres of the block's pixels on its even row and column.
    #[allow(clippy::too_many_arguments)]
    fn edge_width(
        &self,
        x: u32,
        local: Point,
        distance: f32,
        line: &RowLine,
        blocks_here: bool,
        y: u32,
        origin_x: u32,
        above: &[Stamped],
        epoch: u32,
    ) -> (f32, f32) {
        let (base, right, below) = if x & 1 == 0 {
            if blocks_here {
                (
                    distance,
                    self.distance(line.right(local)),
                    self.distance(line.below(local)),
                )
            } else {
                let above_local = line.above(local);
                (
                    self.remembered(above, epoch, x, y, origin_x, above_local),
                    self.remembered(above, epoch, x + 1, y, origin_x, line.right(above_local)),
                    distance,
                )
            }
        } else if blocks_here {
            let left = line.left(local);
            (
                self.distance(left),
                distance,
                self.distance(line.below(left)),
            )
        } else {
            (
                self.remembered(
                    above,
                    epoch,
                    x - 1,
                    y,
                    origin_x,
                    line.above(line.left(local)),
                ),
                self.remembered(above, epoch, x, y, origin_x, line.above(local)),
                self.distance(line.left(local)),
            )
        };
        let width = ((right - base).abs() + (below - base).abs()).max(MINIMUM_EDGE_WIDTH);
        (width, 1.0 / (2.0 * width))
    }

    /// Calls `shade` with its coverage for every pixel of `row` in
    /// `start_x..end_x` whose centre lies on the quad.
    ///
    /// A hard edge takes its width from the distances at three corners of the
    /// 2×2 pixel block the pixel belongs to. The corners on this row are
    /// measured once per pair of pixels; those on the row above are read from
    /// `above`, which holds the distances this draw stamped on the last even
    /// row drawn in the columns from `origin_x` on.
    #[allow(clippy::too_many_arguments)]
    fn walk_band(
        &self,
        row: &mut [Pixel],
        y: u32,
        line: &RowLine,
        start_x: u32,
        end_x: u32,
        origin_x: u32,
        above: &mut [Stamped],
        epoch: u32,
        shade: &mut impl FnMut(&mut Pixel, Sample, f32),
    ) {
        // A block starts on an even row and column.
        let blocks_here = y & 1 == 0;
        let keep = blocks_here && self.blur == 0.0;
        let blur = self.blur;
        let blur_scale = if blur > 0.0 { 1.0 / blur } else { 0.0 };
        // The edge width of the block the pixel to the left belongs to, when
        // that pixel measured it.
        let mut block: Option<(f32, f32)> = None;
        for x in start_x..end_x {
            let local = line.at(x);
            if !self.quad.contains(local) {
                block = None;
                continue;
            }
            let distance = self.distance(local);
            if keep {
                above[(x - origin_x) as usize] = Stamped {
                    epoch,
                    row: y,
                    distance,
                };
            }
            let coverage = if blur > 0.0 {
                // Shadows stay solid inside the shape and fade over `blur`
                // pixels beyond the edge, without an antialiased band.
                1.0 - smooth(distance * blur_scale)
            } else {
                let (width, scale) = if x & 1 == 0 {
                    let measured = self.edge_width(
                        x,
                        local,
                        distance,
                        line,
                        blocks_here,
                        y,
                        origin_x,
                        above,
                        epoch,
                    );
                    block = Some(measured);
                    measured
                } else if let Some(measured) = block.take() {
                    measured
                } else {
                    self.edge_width(
                        x,
                        local,
                        distance,
                        line,
                        blocks_here,
                        y,
                        origin_x,
                        above,
                        epoch,
                    )
                };
                // A fill keeps what lies inside its outer edge; a stroke also
                // keeps only what lies outside its inner edge.
                let mut coverage = 1.0 - edge_step(distance, width, scale);
                if self.stroke > 0.0 {
                    coverage *= edge_step(distance + self.stroke, width, scale);
                }
                coverage
            };
            shade(&mut row[x as usize], Sample { x, y, local }, coverage);
        }
    }
}

/// The Lp norm of a corner's legs: the Euclidean hypotenuse at exponent 2,
/// a flatter squircle arc above it. An Lp norm with exponent at least 2 is
/// 1-Lipschitz in the Euclidean metric, so the edge-width bound still holds.
///
/// The exponent is compared exactly against 2: `powf` and `hypot` differ in the
/// last ulp, so the circular default must take the `hypot` branch verbatim to
/// stay byte-identical to a plain radius.
#[inline]
#[allow(clippy::float_cmp)]
fn lp_length(x: f32, y: f32, exponent: f32) -> f32 {
    if exponent == 2.0 {
        x.hypot(y)
    } else {
        (x.powf(exponent) + y.powf(exponent)).powf(exponent.recip())
    }
}

/// `smoothstep(-width, width, distance)` for a distance scaled by `1 / width`,
/// so the division by the width runs once per 2×2 block of pixels.
#[inline]
fn edge_step(distance: f32, width: f32, scale: f32) -> f32 {
    smooth((distance + width) * scale)
}

/// The smoothstep of a value already scaled to `0.0..=1.0`.
#[inline]
fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A shape, as the display list records it.
#[derive(Clone, Copy)]
pub(super) struct Shape {
    pub(super) rect: Rect,
    pub(super) corners: ShapeCorners,
    pub(super) stroke_width: Option<f32>,
    pub(super) blur: f32,
}

impl Shape {
    pub(super) fn fill(rect: Rect, corners: impl Into<ShapeCorners>) -> Self {
        Self {
            rect,
            corners: corners.into(),
            stroke_width: None,
            blur: 0.0,
        }
    }

    pub(super) fn stroke(rect: Rect, corners: impl Into<ShapeCorners>, width: f32) -> Self {
        Self {
            rect,
            corners: corners.into(),
            stroke_width: Some(width),
            blur: 0.0,
        }
    }

    pub(super) fn shadow(rect: Rect, corners: impl Into<ShapeCorners>, blur: f32) -> Self {
        Self {
            rect,
            corners: corners.into(),
            stroke_width: None,
            blur,
        }
    }
}

/// A gradient ready to shade pixels: the ramp, the gradient coordinates, and
/// the layer opacity.
struct GradientPaint {
    ramp: RasterImage,
    coordinates: Coordinates,
    origin: Point,
    size: Point,
    opacity: f32,
    /// Whether every color of the ramp is opaque.
    opaque: bool,
    linear: &'static Tables,
}

enum Coordinates {
    /// The gradient direction and half the extent it spans.
    Linear {
        axis: Point,
        half_extent: f32,
    },
    Radial {
        centre: Point,
        radius: f32,
    },
}

impl GradientPaint {
    fn new(gradient: &Gradient, rect: Rect, opacity: f32) -> Self {
        let width = rect.size.width();
        let height = rect.size.height();
        let coordinates = match gradient.kind() {
            GradientKind::Linear { angle } => {
                let theta = angle.to_radians();
                let (dx, dy) = (theta.cos(), theta.sin());
                Coordinates::Linear {
                    axis: Point::new(dx, dy),
                    half_extent: (width * 0.5) * dx.abs() + (height * 0.5) * dy.abs(),
                }
            }
            GradientKind::Radial {
                center,
                radius: fraction,
            } => Coordinates::Radial {
                centre: Point::new(center.0 * width, center.1 * height),
                radius: (fraction * width.max(height)).max(1.0),
            },
            _ => Coordinates::Linear {
                axis: Point::new(1.0, 0.0),
                half_extent: width * 0.5,
            },
        };
        let ramp = gradient.ramp(RAMP_SAMPLES);
        let opaque = ramp
            .pixels()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|rgba| rgba[3] == 255);
        Self {
            ramp,
            coordinates,
            origin: rect.origin,
            size: Point::new(width, height),
            opacity,
            opaque,
            linear: tables(),
        }
    }

    /// The gradient position, `0.0..=1.0`, of a point on the rectangle.
    fn position(&self, local: Point) -> f32 {
        // Measured from the rectangle's origin, as the gradient shader does.
        let x = local.x - self.origin.x;
        let y = local.y - self.origin.y;
        match self.coordinates {
            Coordinates::Linear { axis, half_extent } => {
                if half_extent <= 0.000_001 {
                    return 0.0;
                }
                let projection =
                    (x - self.size.x * 0.5) * axis.x + (y - self.size.y * 0.5) * axis.y;
                ((projection + half_extent) / (2.0 * half_extent)).clamp(0.0, 1.0)
            }
            Coordinates::Radial { centre, radius } => {
                ((x - centre.x).hypot(y - centre.y) / radius).clamp(0.0, 1.0)
            }
        }
    }

    /// Blends the ramp color at `sample` over `pixel`, with Bayer dithering.
    fn shade(&self, pixel: &mut Pixel, sample: Sample, coverage: f32) {
        // The ramp is sampled between neighbouring texels in encoded space, as
        // a linearly filtered texture of sRGB bytes is. The samples stay in
        // levels: a texel step is `255.0` of them.
        let ramp = self.ramp.pixels();
        let position = self.position(sample.local) * 255.0;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let index = position.floor().clamp(0.0, 255.0) as usize;
        #[allow(clippy::cast_precision_loss)]
        let fraction = position - index as f32;
        let next = (index + 1).min(RAMP_LAST_INDEX);
        let mut levels = [0.0; 4];
        let channels = if self.opaque { 3 } else { 4 };
        for (channel, value) in levels.iter_mut().enumerate().take(channels) {
            let first = f32::from(ramp[index * 4 + channel]);
            let second = f32::from(ramp[next * 4 + channel]);
            *value = first + (second - first) * fraction;
        }
        let dither = DITHER[(sample.y & 0b11) as usize][(sample.x & 0b11) as usize];
        if self.opaque && coverage >= 1.0 && self.opacity >= 1.0 && pixel.alpha == 255 {
            // An opaque source leaves an opaque pixel the source itself, so
            // encoding what decoding the sample gives back only rounds it,
            // shifted by the dither.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            {
                *pixel = Pixel::rgba(
                    (levels[0] + dither).floor() as u8,
                    (levels[1] + dither).floor() as u8,
                    (levels[2] + dither).floor() as u8,
                    255,
                );
            }
            return;
        }
        // The dither is centred on zero, in units of a whole color.
        let dither = (dither - 0.5) / 255.0;
        let ramp_alpha = if self.opaque { 1.0 } else { levels[3] / 255.0 };
        let alpha = ramp_alpha.clamp(0.0, 1.0) * coverage * self.opacity;
        if alpha <= 0.0 {
            return;
        }
        let premultiplied = [
            self.linear
                .decode((levels[0] / 255.0 + dither).clamp(0.0, 1.0))
                * alpha,
            self.linear
                .decode((levels[1] / 255.0 + dither).clamp(0.0, 1.0))
                * alpha,
            self.linear
                .decode((levels[2] / 255.0 + dither).clamp(0.0, 1.0))
                * alpha,
        ];
        *pixel = self.linear.blend(*pixel, premultiplied, alpha);
    }
}

/// The 4×4 Bayer matrix: by which sixteenth of a level each pixel is shifted.
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// The Bayer shift of each pixel phase, in levels and with half a level more,
/// so that adding it to a sampled color rounds the color to a level.
const fn dither_table() -> [[f32; 4]; 4] {
    let mut table = [[0.0; 4]; 4];
    let mut row = 0;
    while row < 4 {
        let mut column = 0;
        while column < 4 {
            table[row][column] = (BAYER[row][column] as f32 + 0.5) / 16.0;
            column += 1;
        }
        row += 1;
    }
    table
}

const DITHER: [[f32; 4]; 4] = dither_table();

#[cfg(test)]
mod tests {
    use super::{DistanceField, Point, Shape};
    use drawen_core::{Affine, Rect, Size};

    fn rect(width: f32, height: f32) -> Rect {
        Rect::new(
            Point::ZERO,
            Size::new(width, height),
        )
    }

    /// The shaders take the `length` of the legs beyond the inner edges.
    /// `distance` adds them wherever one leg is zero, which is the same
    /// number only while `hypot` of one leg is that leg. A grid of points,
    /// plain and rounded, compares the shortcut with the formula.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn straight_edges_match_the_length_formula() {
        for radius in [0.0, 12.0] {
            let field = DistanceField::new(
                Shape::fill(rect(100.0, 50.0), radius),
                Affine::IDENTITY,
                1.0,
            );
            for step_x in -60..=60 {
                for step_y in -40..=40 {
                    let local = Point::new(50.0 + step_x as f32 * 0.75, 25.0 + step_y as f32 * 0.6);
                    let x = (local.x - field.centre.x).abs() - field.inner.x;
                    let y = (local.y - field.centre.y).abs() - field.inner.y;
                    let expected = x.max(0.0).hypot(y.max(0.0)) + x.max(y).min(0.0) - field.radius;
                    assert_eq!(field.distance(local), expected, "at {local:?}");
                }
            }
        }
    }
}
