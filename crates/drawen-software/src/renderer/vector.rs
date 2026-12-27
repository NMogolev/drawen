//! Vector primitives (lines, paths, arcs) and cropped/filtered image blitting
//! for [`SoftwareRenderer`].

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use drawen_core::{Color, Point, Rect};
use drawen_render::{FillRule, ImageFilter, LineCap, Path, RasterImage, StrokeStyle};

use crate::PixelBuffer;
use crate::linear::tables;

use super::{RenderState, SoftwareRenderer};

impl SoftwareRenderer {
    pub(super) fn draw_image_region(
        target: &mut PixelBuffer,
        image: &RasterImage,
        source: Option<Rect>,
        destination: Rect,
        filter: ImageFilter,
        state: &RenderState,
        scale_factor: f32,
    ) {
        let Some(inverse) = state.transform.inverse() else {
            return;
        };
        if destination.is_empty() || image.width() == 0 || image.height() == 0 {
            return;
        }
        let img_w = image.width() as f32;
        let img_h = image.height() as f32;
        let (sx0, sy0, sw, sh) = match source {
            Some(src) => (
                src.origin.x.clamp(0.0, img_w),
                src.origin.y.clamp(0.0, img_h),
                src.size.width().max(0.0).min(img_w - src.origin.x.max(0.0)),
                src.size
                    .height()
                    .max(0.0)
                    .min(img_h - src.origin.y.max(0.0)),
            ),
            None => (0.0, 0.0, img_w, img_h),
        };
        if sw <= 0.0 || sh <= 0.0 {
            return;
        }
        let opacity = state.opacity;
        let pixels = image.pixels();
        let stride = image.width() as usize;
        let last_x = image.width() - 1;
        let last_y = image.height() - 1;
        let tables = tables();
        let (min_x, min_y, max_x, max_y) = clipped_pixel_bounds(
            destination,
            state,
            scale_factor,
            target.width(),
            target.height(),
        );

        for py in min_y..max_y {
            for px in min_x..max_x {
                let logical = inverse.transform_point(Point::new(
                    (px as f32 + 0.5) / scale_factor,
                    (py as f32 + 0.5) / scale_factor,
                ));
                let u = (logical.x - destination.origin.x) / destination.size.width();
                let v = (logical.y - destination.origin.y) / destination.size.height();
                if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
                    continue;
                }
                let rgba = sample_image(
                    pixels,
                    stride,
                    last_x,
                    last_y,
                    sx0 + u * sw,
                    sy0 + v * sh,
                    filter,
                );
                let alpha = rgba[3] * opacity;
                if alpha <= 0.0 {
                    continue;
                }
                blend_pixel(
                    target,
                    px,
                    py,
                    Color::rgba(rgba[0], rgba[1], rgba[2], alpha),
                    1.0,
                    tables,
                );
            }
        }
    }

    pub(super) fn draw_line(
        target: &mut PixelBuffer,
        from: Point,
        to: Point,
        stroke: &StrokeStyle,
        color: Color,
        state: &RenderState,
        scale_factor: f32,
    ) {
        let half_w = stroke.width.max(0.0) * 0.5;
        if half_w <= 0.0 || color.alpha <= 0.0 || state.opacity <= 0.0 {
            return;
        }
        let p0 = state.transform.transform_point(from);
        let p1 = state.transform.transform_point(to);
        let x0 = p0.x * scale_factor;
        let y0 = p0.y * scale_factor;
        let x1 = p1.x * scale_factor;
        let y1 = p1.y * scale_factor;
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len_sq = dx * dx + dy * dy;
        let len = len_sq.sqrt();
        let radius = half_w * scale_factor;
        let pad = radius + 1.5;

        let (left, top, right, bottom) =
            effective_clip_bounds(state, target.width(), target.height());
        let min_x = clamp_coord((x0.min(x1) - pad).floor(), left, right);
        let max_x = clamp_coord((x0.max(x1) + pad).ceil(), left, right);
        let min_y = clamp_coord((y0.min(y1) - pad).floor(), top, bottom);
        let max_y = clamp_coord((y0.max(y1) + pad).ceil(), top, bottom);

        let dash_sum: f32 = stroke.dash.iter().copied().filter(|&v| v > 0.0).sum();
        let has_dash = dash_sum > 0.0 && stroke.dash.len() >= 2;
        let tables = tables();

        for py in min_y..max_y {
            let cy = py as f32 + 0.5;
            for px in min_x..max_x {
                let cx = px as f32 + 0.5;
                let (dist, t_unclamped) = if len_sq <= f32::EPSILON {
                    ((cx - x0).hypot(cy - y0), 0.0)
                } else {
                    let t = ((cx - x0) * dx + (cy - y0) * dy) / len_sq;
                    let t_clamped = t.clamp(0.0, 1.0);
                    let proj_x = x0 + t_clamped * dx;
                    let proj_y = y0 + t_clamped * dy;
                    ((cx - proj_x).hypot(cy - proj_y), t)
                };
                if has_dash && len > 0.0 {
                    let along = (t_unclamped * len / scale_factor + stroke.dash_offset)
                        .rem_euclid(dash_sum);
                    let mut acc = 0.0;
                    let mut on = true;
                    for &d in &stroke.dash {
                        if d <= 0.0 {
                            continue;
                        }
                        if along < acc + d {
                            break;
                        }
                        acc += d;
                        on = !on;
                    }
                    if !on {
                        continue;
                    }
                }
                let coverage = match stroke.cap {
                    LineCap::Round => (radius + 0.5 - dist).clamp(0.0, 1.0),
                    LineCap::Butt => {
                        if !(0.0..=1.0).contains(&t_unclamped) && len > 0.0 {
                            0.0
                        } else {
                            (radius + 0.5 - dist).clamp(0.0, 1.0)
                        }
                    }
                    LineCap::Square => {
                        let extra = if len > 0.0 { radius / len } else { 0.0 };
                        if !(-extra..=1.0 + extra).contains(&t_unclamped) && len > 0.0 {
                            0.0
                        } else {
                            (radius + 0.5 - dist).clamp(0.0, 1.0)
                        }
                    }
                };
                if coverage > 0.0 {
                    blend_pixel(target, px, py, color, coverage * state.opacity, tables);
                }
            }
        }
    }

    pub(super) fn stroke_path(
        target: &mut PixelBuffer,
        path: &Path,
        stroke: &StrokeStyle,
        color: Color,
        state: &RenderState,
        scale_factor: f32,
    ) {
        for (points, closed) in path.flatten(0.5 / scale_factor.max(1.0)) {
            let count = if closed {
                points.len()
            } else {
                points.len().saturating_sub(1)
            };
            for i in 0..count {
                let from = points[i];
                let to = points[(i + 1) % points.len()];
                Self::draw_line(target, from, to, stroke, color, state, scale_factor);
            }
        }
    }

    pub(super) fn fill_path(
        target: &mut PixelBuffer,
        path: &Path,
        rule: FillRule,
        color: Color,
        state: &RenderState,
        scale_factor: f32,
    ) {
        if color.alpha <= 0.0 || state.opacity <= 0.0 {
            return;
        }
        let subpaths = path.flatten(0.5 / scale_factor.max(1.0));
        let mut edges: Vec<(Point, Point)> = Vec::new();
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for (points, _closed) in &subpaths {
            if points.len() < 3 {
                continue;
            }
            for i in 0..points.len() {
                let a = state.transform.transform_point(points[i]);
                let b = state
                    .transform
                    .transform_point(points[(i + 1) % points.len()]);
                let pa = Point::new(a.x * scale_factor, a.y * scale_factor);
                let pb = Point::new(b.x * scale_factor, b.y * scale_factor);
                if (pa.y - pb.y).abs() > f32::EPSILON {
                    min_y = min_y.min(pa.y).min(pb.y);
                    max_y = max_y.max(pa.y).max(pb.y);
                    edges.push((pa, pb));
                }
            }
        }
        if edges.is_empty() || !min_y.is_finite() {
            return;
        }
        let (left, top, right, bottom) =
            effective_clip_bounds(state, target.width(), target.height());
        let y_start = clamp_coord(min_y.floor(), top, bottom);
        let y_end = clamp_coord(max_y.ceil(), top, bottom);
        let tables = tables();
        let mut hits: Vec<(f32, i32)> = Vec::new();

        for py in y_start..y_end {
            let y = py as f32 + 0.5;
            hits.clear();
            for &(a, b) in &edges {
                let (upper, lower, dir) = if a.y < b.y { (a, b, 1) } else { (b, a, -1) };
                if y >= upper.y && y < lower.y {
                    let t = (y - upper.y) / (lower.y - upper.y);
                    let x = upper.x + t * (lower.x - upper.x);
                    hits.push((x, dir));
                }
            }
            hits.sort_by(|a, b| a.0.total_cmp(&b.0));
            match rule {
                FillRule::EvenOdd => {
                    for &[start, end] in hits.as_chunks::<2>().0 {
                        let x0 = clamp_coord(start.0.floor(), left, right);
                        let x1 = clamp_coord(end.0.ceil(), left, right);
                        for px in x0..x1 {
                            blend_pixel(target, px, py, color, state.opacity, tables);
                        }
                    }
                }
                FillRule::NonZero => {
                    let mut winding = 0_i32;
                    let mut span_start = 0.0_f32;
                    for &(x, dir) in &hits {
                        let prev = winding;
                        winding += dir;
                        if prev == 0 && winding != 0 {
                            span_start = x;
                        } else if prev != 0 && winding == 0 {
                            let x0 = clamp_coord(span_start.floor(), left, right);
                            let x1 = clamp_coord(x.ceil(), left, right);
                            for px in x0..x1 {
                                blend_pixel(target, px, py, color, state.opacity, tables);
                            }
                        }
                    }
                }
            }
        }
    }
}

fn sample_image(
    pixels: &[u8],
    stride: usize,
    last_x: u32,
    last_y: u32,
    src_x: f32,
    src_y: f32,
    filter: ImageFilter,
) -> [f32; 4] {
    let sample = |x: usize, y: usize| -> [f32; 4] {
        let idx = (y * stride + x) * 4;
        [
            f32::from(pixels[idx]) / 255.0,
            f32::from(pixels[idx + 1]) / 255.0,
            f32::from(pixels[idx + 2]) / 255.0,
            f32::from(pixels[idx + 3]) / 255.0,
        ]
    };
    match filter {
        ImageFilter::Nearest | ImageFilter::Crisp => {
            let ix = (src_x.floor() as i64).clamp(0, i64::from(last_x)) as usize;
            let iy = (src_y.floor() as i64).clamp(0, i64::from(last_y)) as usize;
            sample(ix, iy)
        }
        ImageFilter::Linear | ImageFilter::Sharp => {
            let fx = (src_x - 0.5).clamp(0.0, last_x as f32);
            let fy = (src_y - 0.5).clamp(0.0, last_y as f32);
            let x0 = fx.floor() as usize;
            let y0 = fy.floor() as usize;
            let x1 = (x0 + 1).min(last_x as usize);
            let y1 = (y0 + 1).min(last_y as usize);
            let tx = fx - x0 as f32;
            let ty = fy - y0 as f32;
            let c00 = sample(x0, y0);
            let c10 = sample(x1, y0);
            let c01 = sample(x0, y1);
            let c11 = sample(x1, y1);
            let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
            [
                lerp(lerp(c00[0], c10[0], tx), lerp(c01[0], c11[0], tx), ty),
                lerp(lerp(c00[1], c10[1], tx), lerp(c01[1], c11[1], tx), ty),
                lerp(lerp(c00[2], c10[2], tx), lerp(c01[2], c11[2], tx), ty),
                lerp(lerp(c00[3], c10[3], tx), lerp(c01[3], c11[3], tx), ty),
            ]
        }
    }
}

fn clamp_coord(value: f32, min: u32, max: u32) -> u32 {
    (value as i64).clamp(i64::from(min), i64::from(max)) as u32
}

fn effective_clip_bounds(state: &RenderState, width: u32, height: u32) -> (u32, u32, u32, u32) {
    match state.clips.visible() {
        Some(scissor) => {
            let (x0, y0, x1, y1) = scissor.bounds();
            let x0 = x0.min(width);
            let y0 = y0.min(height);
            (x0, y0, x1.min(width).max(x0), y1.min(height).max(y0))
        }
        None => (0, 0, width, height),
    }
}

fn clipped_pixel_bounds(
    rect: Rect,
    state: &RenderState,
    scale_factor: f32,
    width: u32,
    height: u32,
) -> (u32, u32, u32, u32) {
    let corners = [
        state.transform.transform_point(rect.origin),
        state
            .transform
            .transform_point(Point::new(rect.right(), rect.origin.y)),
        state
            .transform
            .transform_point(Point::new(rect.right(), rect.bottom())),
        state
            .transform
            .transform_point(Point::new(rect.origin.x, rect.bottom())),
    ];
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for c in corners {
        min_x = min_x.min(c.x * scale_factor);
        min_y = min_y.min(c.y * scale_factor);
        max_x = max_x.max(c.x * scale_factor);
        max_y = max_y.max(c.y * scale_factor);
    }
    let (left, top, right, bottom) = effective_clip_bounds(state, width, height);
    (
        clamp_coord(min_x.floor(), left, right),
        clamp_coord(min_y.floor(), top, bottom),
        clamp_coord(max_x.ceil(), left, right),
        clamp_coord(max_y.ceil(), top, bottom),
    )
}

fn blend_pixel(
    target: &mut PixelBuffer,
    x: u32,
    y: u32,
    color: Color,
    coverage: f32,
    tables: &crate::linear::Tables,
) {
    let src_a = (color.alpha * coverage).clamp(0.0, 1.0);
    if src_a <= 0.0 {
        return;
    }
    let width = target.width();
    let idx = y as usize * width as usize + x as usize;
    let pixels = target.pixels_mut();
    let Some(dst) = pixels.get_mut(idx) else {
        return;
    };
    let premultiplied = [
        tables.decode(color.red) * src_a,
        tables.decode(color.green) * src_a,
        tables.decode(color.blue) * src_a,
    ];
    *dst = tables.blend(*dst, premultiplied, src_a);
}
