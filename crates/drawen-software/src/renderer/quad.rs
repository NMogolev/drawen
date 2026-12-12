//! Text and raster images, drawn as the GPU executors' textured quads.
//!
//! Both sources are straight sRGBA bytes. They are sampled in the encoded
//! (sRGB) space of the texture, the way an unorm sampler filters it, then
//! linearized, premultiplied, and blended once per pixel in linear light.
//! Text is composed by [`compose_text_bitmap`] — the same bytes the GPU
//! executors upload — and sampled nearest, one texel per pixel.

use drawen_core::{Point, Rect, Size};
use drawen_render::{RasterImage, TextLayout, compose_text_bitmap};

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
            Size::new(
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
