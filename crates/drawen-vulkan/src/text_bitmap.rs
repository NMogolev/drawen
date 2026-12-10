//! CPU-composed text bitmaps and their cross-frame LRU cache.
//!
//! This is the port of drawen-wgpu's `compose_text_bitmap` + `TextBitmapCache`.
//! A text run is rasterized once into a straight-sRGBA bitmap (the run color
//! baked into RGB, glyph coverage source-over'd into alpha) and cached by layout
//! identity, color, and scale. Unchanged text keeps the same
//! [`TextLayout::identity`] across frames, so a cache hit is allocation-free and
//! skips the expensive glyph rasterization entirely.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use drawen_render::{TextLayout, quantize_subpixel};

use crate::error::{Error, Result};

/// Layout identity, color bits, scale bits, and destination fraction bits —
/// the bitmap and atlas key. Equal keys mean identical pixels, so a hit never
/// recomposes or re-uploads.
pub(crate) type TextBitmapKey = (u64, [u32; 4], u32, u32, u32);

/// Live composed-bitmap budget.
const TEXT_BITMAP_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// A text run's composed RGBA bitmap, cached across frames.
struct CachedTextBitmap {
    pixels: Arc<[u8]>,
    byte_count: usize,
    last_used: u64,
}

/// LRU cache of CPU-composed text bitmaps keyed by layout identity and scale.
pub(crate) struct TextBitmapCache {
    entries: HashMap<TextBitmapKey, CachedTextBitmap>,
    recency: BTreeSet<(u64, TextBitmapKey)>,
    bytes: usize,
    budget: usize,
    next_access: u64,
}

impl Default for TextBitmapCache {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            recency: BTreeSet::new(),
            bytes: 0,
            budget: TEXT_BITMAP_CACHE_BYTES,
            next_access: 0,
        }
    }
}

impl TextBitmapCache {
    /// Returns the cached bitmap for `key`, refreshing its recency on a hit.
    pub fn get(&mut self, key: TextBitmapKey) -> Option<Arc<[u8]>> {
        self.next_access = self.next_access.wrapping_add(1);
        let entry = self.entries.get_mut(&key)?;
        self.recency.remove(&(entry.last_used, key));
        entry.last_used = self.next_access;
        self.recency.insert((entry.last_used, key));
        Some(Arc::clone(&entry.pixels))
    }

    /// Stores freshly composed pixels for a key that missed [`Self::get`],
    /// evicting cold entries to stay within budget. Bitmaps larger than the
    /// whole budget are returned to the caller but never cached.
    pub fn insert(&mut self, key: TextBitmapKey, pixels: Arc<[u8]>) {
        let byte_count = pixels.len();
        if byte_count > self.budget {
            return;
        }
        self.bytes += byte_count;
        self.recency.insert((0, key));
        self.entries.insert(
            key,
            CachedTextBitmap {
                pixels,
                byte_count,
                last_used: 0,
            },
        );
        self.evict_over_budget();
    }

    /// Drops the least-recently-used bitmaps while over budget.
    pub fn evict_over_budget(&mut self) {
        while self.bytes > self.budget {
            let Some(&(last_used, key)) = self.recency.iter().next() else {
                break;
            };
            self.recency.remove(&(last_used, key));
            if let Some(entry) = self.entries.remove(&key) {
                self.bytes -= entry.byte_count;
            }
        }
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn entries(&self) -> usize {
        self.entries.len()
    }
}

/// Composes a text layout's glyphs into a straight-RGBA bitmap at `scale_factor`.
///
/// This is the expensive CPU step behind every GPU text draw: rasterize each
/// glyph and source-over its coverage into the run's color. Each glyph is
/// rasterized with its quarter-pixel subpixel phase baked into the coverage
/// (`FontFace::rasterize_cached_subpixel`) and blitted 1:1 onto the integer
/// pixel grid, so edges stay crisp at any scale instead of being antialiased a
/// second time by a resampling pass. `offset_x`/`offset_y` fold the fractional
/// part of the destination origin into the composition so the quad can sit on
/// the integer pixel grid as well. The result depends only on the layout,
/// scale, and offset, so callers cache it by those.
pub(crate) fn compose_text_bitmap(
    layout: &TextLayout,
    scale_factor: f32,
    width: u32,
    height: u32,
    offset_x: f32,
    offset_y: f32,
) -> Result<Vec<u8>> {
    let byte_count = usize::try_from(u64::from(width) * u64::from(height) * 4)
        .map_err(|_| Error::NonFiniteGeometry)?;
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
            return Err(Error::NonFiniteGeometry);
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
    use std::sync::Arc;

    use super::{TextBitmapCache, TextBitmapKey};

    fn key(id: u64) -> TextBitmapKey {
        (id, [0, 0, 0, 0], 0, 0, 0)
    }

    #[test]
    fn cache_hit_shares_pixels_without_copying() {
        let mut cache = TextBitmapCache::default();
        assert!(cache.get(key(1)).is_none());
        let pixels: Arc<[u8]> = vec![1, 2, 3, 4].into();
        cache.insert(key(1), Arc::clone(&pixels));
        let hit = cache.get(key(1)).expect("cache hit");
        assert!(
            Arc::ptr_eq(&hit, &pixels),
            "a hit shares the same allocation"
        );
        assert_eq!(cache.entries(), 1);
        assert_eq!(cache.bytes(), 4);
    }

    #[test]
    fn bitmap_larger_than_budget_is_not_cached() {
        let mut cache = TextBitmapCache::default();
        let oversized: Arc<[u8]> = vec![0; 16 * 1024 * 1024 + 4].into();
        cache.insert(key(1), oversized);
        assert!(cache.get(key(1)).is_none());
        assert_eq!(cache.entries(), 0);
        assert_eq!(cache.bytes(), 0);
    }

    #[test]
    fn compose_paints_each_run_in_its_own_color() {
        use drawen_core::Color;
        use drawen_render::{FontdueTextShaper, TextSpan, TextStyle};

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
        let plain_pixels =
            super::compose_text_bitmap(&plain, 1.0, 120, 24, 0.0, 0.0).expect("compose");
        let rich_pixels =
            super::compose_text_bitmap(&rich, 1.0, 120, 24, 0.0, 0.0).expect("compose");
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
}
