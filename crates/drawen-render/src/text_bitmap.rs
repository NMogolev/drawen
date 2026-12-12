//! CPU-composed glyph bitmaps shared by the renderers.
//!
//! [`compose_text_bitmap`] rasterizes every glyph of a [`TextLayout`] and
//! source-overs its coverage into the run's color, producing a straight-RGBA
//! bitmap on the integer pixel grid. The GPU executors upload the result as a
//! texture and sample it 1:1; the software renderer blends the same bytes.
//! Because every renderer consumes one composition, glyph edges do not depend
//! on the renderer that drew them.

use core::fmt;

use crate::{TextLayout, quantize_subpixel};

/// Why a text layout could not be composed into a glyph bitmap.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextBitmapError {
    /// The bitmap's byte count does not fit in memory.
    TooLarge,
    /// A run's rasterized size is not finite or not positive.
    NonFiniteGeometry,
}

impl fmt::Display for TextBitmapError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => formatter.write_str("text bitmap is too large to allocate"),
            Self::NonFiniteGeometry => {
                formatter.write_str("text run rasterizes to an invalid size")
            }
        }
    }
}

impl std::error::Error for TextBitmapError {}

/// Composes a text layout's glyphs into a straight-RGBA bitmap at `scale_factor`.
///
/// This is the expensive CPU step behind every text draw: rasterize each glyph
/// and source-over its coverage into the run's color. Each glyph is rasterized
/// with its quarter-pixel subpixel phase baked into the coverage
/// ([`crate::FontFace::rasterize_cached_subpixel`]) and blitted 1:1 onto the
/// integer pixel grid, so edges stay crisp at any scale instead of being
/// antialiased a second time by a resampling pass. `offset_x`/`offset_y` fold
/// the fractional part of the destination origin into the composition so the
/// destination can sit on the integer pixel grid as well. Glyph texels outside
/// the `width` by `height` bitmap are dropped.
///
/// The result depends only on the layout, scale, and offsets, so callers cache
/// it by those.
///
/// # Errors
///
/// Returns [`TextBitmapError::TooLarge`] when the bitmap's byte count does not
/// fit in memory, or [`TextBitmapError::NonFiniteGeometry`] when a run's
/// rasterized size is not finite or not positive.
pub fn compose_text_bitmap(
    layout: &TextLayout,
    scale_factor: f32,
    width: u32,
    height: u32,
    offset_x: f32,
    offset_y: f32,
) -> Result<Vec<u8>, TextBitmapError> {
    let byte_count = u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| pixels.checked_mul(4))
        .and_then(|bytes| usize::try_from(bytes).ok())
        .ok_or(TextBitmapError::TooLarge)?;
    let mut pixels = vec![0; byte_count];
    let color = layout.color();
    let base_alpha = color.alpha.clamp(0.0, 1.0);
    let base_red = component_to_u8(color.red);
    let base_green = component_to_u8(color.green);
    let base_blue = component_to_u8(color.blue);
    let run_colors = layout.run_colors();
    for (run_index, run) in layout.glyph_runs().iter().enumerate() {
        let raster_size = run.font_size() * scale_factor;
        if !raster_size.is_finite() || raster_size <= 0.0 {
            return Err(TextBitmapError::NonFiniteGeometry);
        }
        // Rich text composes each run in its own color; plain text reuses the
        // single layout color for every run.
        let (color_alpha, color_red, color_green, color_blue) =
            run_colors.map_or((base_alpha, base_red, base_green, base_blue), |colors| {
                let color = colors[run_index];
                (
                    color.alpha.clamp(0.0, 1.0),
                    component_to_u8(color.red),
                    component_to_u8(color.green),
                    component_to_u8(color.blue),
                )
            });
        for glyph in run.glyphs() {
            let pen = glyph.pen();
            let pen_x = pen.x * scale_factor + offset_x;
            let pen_y = pen.y * scale_factor + offset_y;
            if !pen_x.is_finite() || !pen_y.is_finite() {
                continue;
            }
            // Quantize the fractional physical pen to a quarter pixel and bake
            // that phase into the raster: the coverage is then the exact area
            // coverage of the outline at its placed position, and the blit
            // below is a 1:1 copy with no resampling blur.
            let (base_x, phase_x) = quantize_subpixel(pen_x);
            let (base_y, phase_y) = quantize_subpixel(pen_y);
            let bitmap = run.font().rasterize_cached_subpixel(
                glyph.glyph_id(),
                raster_size,
                phase_x,
                phase_y,
            );
            let origin_x = base_x + i32_to_f32(bitmap.offset_x());
            let origin_y = base_y + i32_to_f32(bitmap.offset_y());
            for (index, coverage) in bitmap.coverage().iter().copied().enumerate() {
                if coverage == 0 {
                    continue;
                }
                let ax = origin_x + usize_to_f32(index % bitmap.width());
                let ay = origin_y + usize_to_f32(index / bitmap.width());
                let Some(x) = coordinate_to_pixel(ax, width) else {
                    continue;
                };
                let Some(y) = coordinate_to_pixel(ay, height) else {
                    continue;
                };
                let source_alpha = f32::from(coverage) / 255.0 * color_alpha;
                if source_alpha <= 0.0 {
                    continue;
                }
                let offset = (usize::try_from(y)
                    .unwrap_or(usize::MAX)
                    .saturating_mul(usize::try_from(width).unwrap_or(usize::MAX))
                    .saturating_add(usize::try_from(x).unwrap_or(usize::MAX)))
                .saturating_mul(4);
                if offset + 3 >= pixels.len() {
                    continue;
                }
                let destination_alpha = f32::from(pixels[offset + 3]) / 255.0;
                pixels[offset] = color_red;
                pixels[offset + 1] = color_green;
                pixels[offset + 2] = color_blue;
                pixels[offset + 3] =
                    component_to_u8(source_over_alpha(source_alpha, destination_alpha));
            }
        }
    }
    Ok(pixels)
}

fn coordinate_to_pixel(value: f32, limit: u32) -> Option<u32> {
    (value.is_finite() && value >= 0.0 && value < u32_to_f32(limit)).then(|| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            value.floor() as u32
        }
    })
}

fn component_to_u8(value: f32) -> u8 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        (value.clamp(0.0, 1.0) * 255.0).round() as u8
    }
}

fn source_over_alpha(source: f32, destination: f32) -> f32 {
    source + destination * (1.0 - source)
}

fn usize_to_f32(value: usize) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    {
        value as f32
    }
}

fn i32_to_f32(value: i32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    {
        value as f32
    }
}

fn u32_to_f32(value: u32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    {
        value as f32
    }
}

#[cfg(test)]
mod tests {
    use drawen_core::Color;

    use super::{TextBitmapError, compose_text_bitmap};
    use crate::{FontdueTextShaper, TextSpan, TextStyle};

    #[test]
    fn compose_paints_each_run_in_its_own_color() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        let text = "hello world";
        let plain = shaper.layout(text, &style, None);
        let rich = shaper.layout_rich(
            text,
            &style,
            None,
            &[TextSpan::colored(0..5, Color::rgb(1.0, 0.0, 0.0))],
        );
        let plain_pixels = compose_text_bitmap(&plain, 1.0, 120, 24, 0.0, 0.0).expect("compose");
        let rich_pixels = compose_text_bitmap(&rich, 1.0, 120, 24, 0.0, 0.0).expect("compose");
        let reddish = |pixels: &[u8]| {
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[3] > 0 && pixel[0] > pixel[1] && pixel[0] > pixel[2])
                .count()
        };
        assert_eq!(
            reddish(&plain_pixels),
            0,
            "plain black text has no red pixels"
        );
        assert!(
            reddish(&rich_pixels) > 0,
            "the red span composes red pixels"
        );
        assert_ne!(plain_pixels, rich_pixels);
    }

    #[test]
    fn compose_reports_dimensions_that_cannot_be_allocated() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let layout = shaper.layout("a", &TextStyle::new(16.0, Color::BLACK), None);
        assert_eq!(
            compose_text_bitmap(&layout, 1.0, u32::MAX, u32::MAX, 0.0, 0.0),
            Err(TextBitmapError::TooLarge)
        );
    }
}
