//! Text and raster images, drawn as the GPU executors' textured quads.
//!
//! Both sources are straight sRGBA bytes. They are sampled in the encoded
//! (sRGB) space of the texture, the way an unorm sampler filters it, then
//! linearized, premultiplied, and blended once per pixel in linear light.
//! Text is composed by [`compose_text_bitmap`] — the same bytes the GPU
//! executors upload — and sampled nearest, one texel per pixel.

use drawen_core::{Affine, Point, Rect, Size};
use drawen_render::{RasterImage, TextLayout, compose_text_bitmap, quantize_subpixel};

use crate::linear::{Tables, tables};
use crate::{Pixel, PixelBuffer};

use super::{
    RenderError, RenderState, RowLine, SoftwareRenderer, as_logical_coordinate, physical_bounds,
    shade_quad, visible_rows,
};

impl SoftwareRenderer {
    /// Composes `layout` into a glyph bitmap and blits it at `origin`.
    ///
    /// The fractional part of the destination is folded into the composition
    /// so the bitmap sits on the integer pixel grid, exactly as it does for
    /// the GPU.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::NonFiniteGeometry`] for an origin or a layout
    /// size that cannot be placed, and [`RenderError::SingularTransform`]
    /// under a transform without an inverse.
    pub(super) fn draw_text(
        target: &mut PixelBuffer,
        layout: &TextLayout,
        origin: Point,
        state: &RenderState,
        scale_factor: f32,
    ) -> Result<(), RenderError> {
        if !origin.x.is_finite() || !origin.y.is_finite() {
            return Err(RenderError::NonFiniteGeometry);
        }
        let destination_x = origin.x * scale_factor;
        let destination_y = origin.y * scale_factor;
        if !destination_x.is_finite() || !destination_y.is_finite() {
            return Err(RenderError::NonFiniteGeometry);
        }
        let (width, height) = bitmap_size(layout, scale_factor)?;
        // Rich layouts carry a color per run, so visibility is decided over
        // those rather than the base color alone.
        let visible = layout
            .run_colors()
            .map_or(layout.color().alpha > 0.0, |colors| {
                colors.iter().any(|color| color.alpha > 0.0)
            });
        if width == 0 || height == 0 || !visible {
            return Ok(());
        }
        // Fast path for pure translations (identity or scroll/layout offset):
        // blend cached glyph coverage bitmaps directly into `target` without
        // allocating a full-bbox RGBA Vec or shading empty whitespace pixels.
        if is_pure_translation(state.transform) {
            return Self::draw_text_translated(target, layout, origin, state, scale_factor);
        }
        let left = destination_x.floor();
        let top = destination_y.floor();
        let pixels = compose_text_bitmap(
            layout,
            scale_factor,
            width,
            height,
            destination_x - left,
            destination_y - top,
        )
        .map_err(|_| RenderError::NonFiniteGeometry)?;
        // The quad spans exactly the bitmap's pixels, as the GPU's does.
        let quad = Rect::new(
            Point::new(left / scale_factor, top / scale_factor),
            Size::try_new(
                as_logical_coordinate(width) / scale_factor,
                as_logical_coordinate(height) / scale_factor,
            )
            .map_err(|_| RenderError::NonFiniteGeometry)?,
        );
        let inverse = state
            .transform
            .inverse()
            .ok_or(RenderError::SingularTransform)?;
        let linear = tables();
        shade_quad(
            target,
            state,
            &quad,
            inverse,
            scale_factor,
            &mut |pixel, sample| {
                // Nearest sampling: the texel under the pixel centre.
                let column = (sample.local.x * scale_factor - left).floor();
                let line = (sample.local.y * scale_factor - top).floor();
                let column = clamp_texel(column, width);
                let line = clamp_texel(line, height);
                let offset = (line * as_logical_coordinate(width) + column) * 4.0;
                // The offsets are small whole numbers, so the cast is exact.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let offset = offset as usize;
                if let Some(rgba) = pixels.get(offset..offset + 4) {
                    blend_texel(linear, pixel, rgba, state.opacity);
                }
            },
        );
        Ok(())
    }

    fn draw_text_translated(
        target: &mut PixelBuffer,
        layout: &TextLayout,
        origin: Point,
        state: &RenderState,
        scale_factor: f32,
    ) -> Result<(), RenderError> {
        let origin_x = (origin.x + state.transform.dx) * scale_factor;
        let origin_y = (origin.y + state.transform.dy) * scale_factor;
        if !origin_x.is_finite() || !origin_y.is_finite() {
            return Err(RenderError::NonFiniteGeometry);
        }
        let (clip_left, clip_top, clip_right, clip_bottom) = match state.clips.visible() {
            Some(scissor) => {
                let (x0, y0, x1, y1) = scissor.bounds();
                let x0 = x0.min(target.width());
                let y0 = y0.min(target.height());
                (
                    x0,
                    y0,
                    x1.min(target.width()).max(x0),
                    y1.min(target.height()).max(y0),
                )
            }
            None => (0, 0, target.width(), target.height()),
        };
        if clip_left >= clip_right || clip_top >= clip_bottom {
            return Ok(());
        }
        let linear = tables();
        let base_color = layout.color();
        let run_colors = layout.run_colors();
        let opacity = state.opacity.clamp(0.0, 1.0);
        if opacity <= 0.0 {
            return Ok(());
        }

        for (run_index, run) in layout.glyph_runs().iter().enumerate() {
            let raster_size = run.font_size() * scale_factor;
            if !raster_size.is_finite() || raster_size <= 0.0 {
                return Err(RenderError::NonFiniteGeometry);
            }
            let color = run_colors.map_or(base_color, |colors| colors[run_index]);
            let run_alpha = color.alpha.clamp(0.0, 1.0) * opacity;
            if run_alpha <= 0.0 {
                continue;
            }
            let lin_r = linear.decode(color.red);
            let lin_g = linear.decode(color.green);
            let lin_b = linear.decode(color.blue);
            let font = run.font();

            for glyph in run.glyphs() {
                let pen = glyph.pen();
                let pen_x = origin_x + pen.x * scale_factor;
                let pen_y = origin_y + pen.y * scale_factor;
                if !pen_x.is_finite() || !pen_y.is_finite() {
                    continue;
                }
                let (base_x, phase_x) = quantize_subpixel(pen_x);
                let (base_y, phase_y) = quantize_subpixel(pen_y);
                let bitmap =
                    font.rasterize_cached_subpixel(glyph.glyph_id(), raster_size, phase_x, phase_y);
                let bw = bitmap.width();
                let bh = bitmap.height();
                if bw == 0 || bh == 0 {
                    continue;
                }
                #[allow(clippy::cast_possible_truncation)]
                let gx = base_x as i64 + i64::from(bitmap.offset_x());
                #[allow(clippy::cast_possible_truncation)]
                let gy = base_y as i64 + i64::from(bitmap.offset_y());
                let x_start = gx.max(i64::from(clip_left));
                let y_start = gy.max(i64::from(clip_top));
                let x_end = (gx + i64::try_from(bw).unwrap_or(i64::MAX)).min(i64::from(clip_right));
                let y_end =
                    (gy + i64::try_from(bh).unwrap_or(i64::MAX)).min(i64::from(clip_bottom));
                if x_start >= x_end || y_start >= y_end {
                    continue;
                }
                let coverage = bitmap.coverage();
                for py in y_start..y_end {
                    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
                    let Some(row) = target.row_mut(py as u32) else {
                        continue;
                    };
                    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
                    let src_row = ((py - gy) as usize) * bw;
                    for px in x_start..x_end {
                        #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
                        let cov = coverage[src_row + (px - gx) as usize];
                        if cov == 0 {
                            continue;
                        }
                        let src_a = (f32::from(cov) / 255.0) * run_alpha;
                        let premul = [lin_r * src_a, lin_g * src_a, lin_b * src_a];
                        #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
                        let dst = &mut row[px as usize];
                        *dst = linear.blend(*dst, premul, src_a);
                    }
                }
            }
        }
        Ok(())
    }

    /// Draws `image` into `destination` with bilinear filtering in encoded
    /// space.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::NonFiniteGeometry`] for an invalid rectangle and
    /// [`RenderError::SingularTransform`] under a transform without an inverse.
    pub(super) fn draw_image(
        target: &mut PixelBuffer,
        image: &RasterImage,
        destination: Rect,
        state: &RenderState,
        scale_factor: f32,
    ) -> Result<(), RenderError> {
        super::validate_rect(destination)?;
        if image.width() == 0
            || image.height() == 0
            || destination.size.width() == 0.0
            || destination.size.height() == 0.0
        {
            return Ok(());
        }
        let inverse = state
            .transform
            .inverse()
            .ok_or(RenderError::SingularTransform)?;
        let source = ImageSource {
            pixels: image.pixels(),
            width: image.width(),
            height: image.height(),
            destination,
            opacity: state.opacity,
            linear: tables(),
            // Texels per logical unit along each axis of the destination.
            scale: Point::new(
                as_logical_coordinate(image.width()) / destination.size.width(),
                as_logical_coordinate(image.height()) / destination.size.height(),
            ),
        };
        let bounds = physical_bounds(destination, state.transform, target, scale_factor);
        visible_rows(
            target,
            state,
            bounds,
            inverse,
            scale_factor,
            &mut |row, _y, line, first, last| source.shade_row(row, line, first, last),
        );
        Ok(())
    }
}

/// The size of a layout's glyph bitmap: one more pixel than the layout needs,
/// so glyphs that overshoot their box (descenders, italics) are not cut off.
#[allow(clippy::float_cmp)]
fn is_pure_translation(transform: Affine) -> bool {
    transform.xx == 1.0
        && transform.yy == 1.0
        && transform.yx == 0.0
        && transform.xy == 0.0
        && transform.dx.is_finite()
        && transform.dy.is_finite()
}

fn bitmap_size(layout: &TextLayout, scale_factor: f32) -> Result<(u32, u32), RenderError> {
    let to_pixels = |value: f32| -> Result<u32, RenderError> {
        if !value.is_finite() || value < 0.0 {
            return Err(RenderError::NonFiniteGeometry);
        }
        let pixels = (value * scale_factor).ceil() + 1.0;
        if !pixels.is_finite() || pixels >= 4_294_967_296.0 {
            return Err(RenderError::NonFiniteGeometry);
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            Ok(pixels as u32)
        }
    };
    Ok((
        to_pixels(layout.size().width())?,
        to_pixels(layout.size().height())?,
    ))
}

/// Clamps a texel index to the image.
fn clamp_texel(index: f32, limit: u32) -> f32 {
    index.clamp(0.0, as_logical_coordinate(limit) - 1.0)
}

/// Blends one straight-alpha texel over `pixel`, as the shared text and image
/// shader does: linearize, premultiply, and source-over.
fn blend_texel(linear: &Tables, pixel: &mut Pixel, rgba: &[u8], opacity: f32) {
    if rgba[3] == 255 && opacity >= 1.0 {
        // An opaque source leaves the pixel the texel itself.
        *pixel = Pixel::rgba(rgba[0], rgba[1], rgba[2], 255);
        return;
    }
    let alpha = f32::from(rgba[3]) / 255.0 * opacity;
    if alpha <= 0.0 {
        return;
    }
    let premultiplied = [
        linear.decode_byte(rgba[0]) * alpha,
        linear.decode_byte(rgba[1]) * alpha,
        linear.decode_byte(rgba[2]) * alpha,
    ];
    *pixel = linear.blend(*pixel, premultiplied, alpha);
}

/// Blends a sampled straight-alpha texel over `pixel` the way
/// [`blend_texel`] does. The sample holds levels `0.0..=255.0`.
fn blend_sampled(linear: &Tables, pixel: &mut Pixel, sampled: [f32; 4], opacity: f32) {
    if sampled[3] >= 255.0 && opacity >= 1.0 {
        // An opaque source leaves the pixel the sample itself: decoding the
        // sample and encoding the blend again would only round it to a level.
        *pixel = Pixel::rgba(
            round_level(sampled[0]),
            round_level(sampled[1]),
            round_level(sampled[2]),
            255,
        );
        return;
    }
    let alpha = sampled[3] / 255.0 * opacity;
    if alpha <= 0.0 {
        return;
    }
    let premultiplied = [
        linear.decode(sampled[0] / 255.0) * alpha,
        linear.decode(sampled[1] / 255.0) * alpha,
        linear.decode(sampled[2] / 255.0) * alpha,
    ];
    *pixel = linear.blend(*pixel, premultiplied, alpha);
}

/// Rounds a sampled level to its nearest byte, halves up.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn round_level(level: f32) -> u8 {
    (level + 0.5).floor() as u8
}

/// A raster image ready to shade pixels.
struct ImageSource<'a> {
    pixels: &'a [u8],
    width: u32,
    height: u32,
    destination: Rect,
    opacity: f32,
    linear: &'static Tables,
    /// Texels per logical unit along each axis of the destination.
    scale: Point,
}

impl ImageSource<'_> {
    /// Blends the filtered texels over the visible columns `first..last` of
    /// one row.
    fn shade_row(&self, row: &mut [Pixel], line: &RowLine, first: u32, last: u32) {
        let origin = self.destination.origin;
        // The sampler clamps to the edge before it filters.
        let limit = Point::new(
            as_logical_coordinate(self.width) - 1.0,
            as_logical_coordinate(self.height) - 1.0,
        );
        for x in first..last {
            let local = line.at(x);
            if !self.destination.contains(local) {
                continue;
            }
            // Texture coordinates run across the destination rectangle; a texel
            // centre sits half a texel in, so a 1:1 placement lands exactly on
            // one texel.
            let texel = Point::new(
                ((local.x - origin.x) * self.scale.x - 0.5).clamp(0.0, limit.x),
                ((local.y - origin.y) * self.scale.y - 0.5).clamp(0.0, limit.y),
            );
            self.shade(&mut row[x as usize], texel, limit);
        }
    }

    /// Blends the bilinearly filtered texel at `texel` over `pixel`. The
    /// position is in texels from the image's top-left corner and lies within
    /// `limit`.
    fn shade(&self, pixel: &mut Pixel, texel: Point, limit: Point) {
        let column = texel.x.floor();
        let line = texel.y.floor();
        let (across, down) = (texel.x - column, texel.y - line);
        let (left, top) = (texel_index(column), texel_index(line));
        if across == 0.0 && down == 0.0 {
            // A texel centre, where every pixel of a 1:1 placement lands: the
            // three neighbours have no weight.
            blend_texel(self.linear, pixel, &self.texel(left, top), self.opacity);
            return;
        }
        let (right, bottom) = (
            texel_index((column + 1.0).min(limit.x)),
            texel_index((line + 1.0).min(limit.y)),
        );
        let corners = [
            (self.texel(left, top), (1.0 - across) * (1.0 - down)),
            (self.texel(right, top), across * (1.0 - down)),
            (self.texel(left, bottom), (1.0 - across) * down),
            (self.texel(right, bottom), across * down),
        ];
        let mut sampled = [0.0; 4];
        for (texel, weight) in corners {
            for (slot, value) in sampled.iter_mut().zip(texel) {
                *slot += f32::from(value) * weight;
            }
        }
        blend_sampled(self.linear, pixel, sampled, self.opacity);
    }

    /// The straight-alpha texel `(column, row)`, zero outside the image.
    fn texel(&self, column: u32, row: u32) -> [u8; 4] {
        let offset = usize::try_from(row * self.width + column).unwrap_or(usize::MAX);
        let Some(rgba) = self.pixels.get(offset * 4..offset * 4 + 4) else {
            return [0; 4];
        };
        [rgba[0], rgba[1], rgba[2], rgba[3]]
    }
}

/// Converts a clamped texel coordinate to an index; the values are small
/// whole numbers, so the cast is exact.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn texel_index(index: f32) -> u32 {
    index as u32
}
