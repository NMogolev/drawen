//! Shared procedural arc rasters for `RadialProgress` and `Gauge`.
//!
//! The display list has no path command, so annulus arcs render into a single
//! budgeted [`RasterImage`] with analytic edge coverage, the same idiom as the
//! pie chart. Straight-sRGBA colors composite correctly inside the raster,
//! which overlapping native segments could not do without double-blending.

use std::sync::Arc;

use drawen_core::Color;
use drawen_render::RasterImage;

use crate::color_swatch::normalize_color;

/// The longest side of a cached arc raster. Capping the resolution keeps one
/// entry inside the byte budget; the ring stays smooth when scaled.
pub(crate) const MAX_SIDE: u32 = 256;
/// Byte budget for one cached raster: `MAX_SIDE * MAX_SIDE * 4`.
pub(crate) const BUDGET: usize = MAX_SIDE as usize * MAX_SIDE as usize * 4;

/// One annulus arc: `start` and `sweep` are fractions of a full turn measured
/// clockwise from twelve o'clock, and `color` is straight sRGBA.
pub(crate) struct ArcSpec {
    pub start: f32,
    pub sweep: f32,
    pub color: Color,
}

/// A single-entry arc raster cache with replacement eviction.
///
/// The key quantizes every painted parameter, so float noise does not force
/// regeneration and an unchanged repaint reuses the shared `Arc<RasterImage>`.
#[derive(Default)]
pub(crate) struct ArcCache {
    key: Option<u64>,
    image: Option<Arc<RasterImage>>,
    hits: u64,
    misses: u64,
}

impl ArcCache {
    /// Returns the cached raster for `key`, regenerating it when the key
    /// changed. `thickness` is the ring width as a fraction of the outer
    /// radius; arcs composite in order, later arcs over earlier ones.
    pub(crate) fn raster(
        &mut self,
        key: u64,
        side: u32,
        thickness: f32,
        arcs: &[ArcSpec],
    ) -> Arc<RasterImage> {
        debug_assert!(side as usize * side as usize * 4 <= BUDGET);
        if self.key == Some(key)
            && let Some(image) = &self.image
        {
            let image = Arc::clone(image);
            self.hits += 1;
            return image;
        }
        let image = Arc::new(render_arcs(side, thickness, arcs));
        self.key = Some(key);
        self.image = Some(Arc::clone(&image));
        self.misses += 1;
        image
    }

    /// Returns `(hits, misses, bytes)` for the cached raster.
    pub(crate) fn stats(&self) -> (u64, u64, usize) {
        (
            self.hits,
            self.misses,
            self.image.as_ref().map_or(0, |image| image.pixels().len()),
        )
    }
}

/// Builds a deterministic FNV-1a key over quantized arc parameters.
pub(crate) struct ArcKey(u64);

impl ArcKey {
    /// Starts a fresh key.
    pub(crate) const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    /// Mixes one quantized scalar into the key.
    pub(crate) fn add(&mut self, value: u32) {
        for byte in value.to_le_bytes() {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }

    /// Mixes a byte-quantized color into the key.
    pub(crate) fn add_color(&mut self, color: Color) {
        let color = normalize_color(color);
        for component in [color.red, color.green, color.blue, color.alpha] {
            self.add(quantize01(f64::from(component)));
        }
    }

    /// Mixes an arc's quantized geometry and color into the key.
    pub(crate) fn add_arc(&mut self, arc: &ArcSpec) {
        self.add(quantize_turn(arc.start));
        self.add(quantize_turn(arc.sweep));
        self.add_color(arc.color);
    }

    /// Returns the finished key.
    pub(crate) const fn finish(self) -> u64 {
        self.0
    }
}

/// Quantizes a fraction of a turn to 1/65535, wrapping into `0.0..1.0`.
pub(crate) fn quantize_turn(fraction: f32) -> u32 {
    quantize01(f64::from(fraction.rem_euclid(1.0)))
}

/// Quantizes a `0.0..=1.0` fraction to 1/65535.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn quantize01(value: f64) -> u32 {
    let clamped = if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    };
    (clamped * 65535.0).round() as u32
}

/// Rounds a raster side into `1..=MAX_SIDE`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn raster_side(extent: f32) -> u32 {
    (extent.round() as u32).clamp(1, MAX_SIDE)
}

/// Renders annulus arcs into a `side`×`side` raster with analytic radial edge
/// coverage. `thickness` is the ring width as a fraction of the outer radius;
/// arcs composite in order over transparency, then scale by the ring coverage.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn render_arcs(side: u32, thickness: f32, arcs: &[ArcSpec]) -> RasterImage {
    let extent = side as f32;
    let center = extent / 2.0;
    let outer = center;
    let inner = outer * (1.0 - thickness.clamp(0.0, 1.0));
    let mut pixels = Vec::with_capacity(side as usize * side as usize * 4);
    for y in 0..side {
        for x in 0..side {
            let dx = x as f32 + 0.5 - center;
            let dy = y as f32 + 0.5 - center;
            let distance = (dx * dx + dy * dy).sqrt();
            let coverage =
                (outer - distance + 0.5).clamp(0.0, 1.0) * (distance - inner + 0.5).clamp(0.0, 1.0);
            if coverage <= 0.0 || arcs.is_empty() {
                pixels.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let fraction = (dy.atan2(dx) + std::f32::consts::FRAC_PI_2)
                .rem_euclid(std::f32::consts::TAU)
                / std::f32::consts::TAU;
            let mut mixed = Color::rgba(0.0, 0.0, 0.0, 0.0);
            for arc in arcs {
                if arc.sweep <= 0.0 {
                    continue;
                }
                let offset = (fraction - arc.start).rem_euclid(1.0);
                if offset < arc.sweep || arc.sweep >= 1.0 {
                    mixed = over(mixed, arc.color);
                }
            }
            push_color(&mut pixels, mixed, coverage);
        }
    }
    RasterImage::new(side, side, pixels).expect("arc raster has a matching pixel count")
}

/// Composites `src` over `dst` in straight sRGBA.
fn over(dst: Color, src: Color) -> Color {
    let alpha = src.alpha + dst.alpha * (1.0 - src.alpha);
    if alpha <= 0.0 {
        return Color::rgba(0.0, 0.0, 0.0, 0.0);
    }
    let blend = |s: f32, d: f32| (s * src.alpha + d * dst.alpha * (1.0 - src.alpha)) / alpha;
    Color::rgba(
        blend(src.red, dst.red),
        blend(src.green, dst.green),
        blend(src.blue, dst.blue),
        alpha,
    )
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn push_color(pixels: &mut Vec<u8>, color: Color, coverage: f32) {
    let color = normalize_color(color);
    pixels.extend_from_slice(&[
        (color.red * 255.0).round() as u8,
        (color.green * 255.0).round() as u8,
        (color.blue * 255.0).round() as u8,
        (color.alpha * coverage * 255.0).round() as u8,
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_arc_covers_the_ring_and_leaves_the_center_clear() {
        let image = render_arcs(
            64,
            0.3,
            &[ArcSpec {
                start: 0.0,
                sweep: 1.0,
                color: Color::WHITE,
            }],
        );
        let center = (32 * 64 + 32) * 4;
        assert_eq!(image.pixels()[center + 3], 0);
        // The ring midpoint at twelve o'clock: row 8, column 32.
        let ring = (8 * 64 + 32) * 4;
        assert_eq!(image.pixels()[ring + 3], 255);
        // Outside the circle stays clear.
        assert_eq!(image.pixels()[3], 0);
    }

    #[test]
    fn arcs_composite_in_order_and_honor_alpha() {
        let image = render_arcs(
            64,
            0.3,
            &[
                ArcSpec {
                    start: 0.0,
                    sweep: 1.0,
                    color: Color::rgba(1.0, 0.0, 0.0, 0.5),
                },
                ArcSpec {
                    start: 0.0,
                    sweep: 0.25,
                    color: Color::rgba(0.0, 0.0, 1.0, 0.5),
                },
            ],
        );
        // Twelve o'clock sits in both arcs: blue over red.
        let both = (8 * 64 + 32) * 4;
        let pixels = image.pixels();
        assert!(
            pixels[both + 2] > pixels[both],
            "blue dominates at the overlap"
        );
        // Three o'clock sits in the track only: pure red at half alpha.
        let track = (32 * 64 + 56) * 4;
        assert_eq!(pixels[track], 255);
        assert_eq!(pixels[track + 2], 0);
        assert!(pixels[track + 3] > 100 && pixels[track + 3] < 160);
    }

    #[test]
    fn the_cache_reuses_until_the_key_changes() {
        let mut cache = ArcCache::default();
        let arcs = [ArcSpec {
            start: 0.0,
            sweep: 0.5,
            color: Color::WHITE,
        }];
        let first = cache.raster(7, 32, 0.3, &arcs);
        let second = cache.raster(7, 32, 0.3, &arcs);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(cache.stats(), (1, 1, 32 * 32 * 4));
        let third = cache.raster(8, 32, 0.3, &arcs);
        assert!(!Arc::ptr_eq(&first, &third));
        assert_eq!(cache.stats(), (1, 2, 32 * 32 * 4));
    }

    #[test]
    fn keys_quantize_float_noise() {
        let mut a = ArcKey::new();
        a.add_arc(&ArcSpec {
            start: 0.25 + f32::EPSILON,
            sweep: 0.5,
            color: Color::WHITE,
        });
        let mut b = ArcKey::new();
        b.add_arc(&ArcSpec {
            start: 0.25 + 2.0 * f32::EPSILON,
            sweep: 0.5,
            color: Color::WHITE,
        });
        let key_a = a.finish();
        assert_eq!(key_a, b.finish());
        let mut c = ArcKey::new();
        c.add_arc(&ArcSpec {
            start: 0.75,
            sweep: 0.5,
            color: Color::WHITE,
        });
        assert_ne!(key_a, c.finish());
    }

    #[test]
    fn raster_sides_stay_inside_the_budget() {
        assert_eq!(raster_side(0.0), 1);
        assert_eq!(raster_side(100.0), 100);
        assert_eq!(raster_side(4000.0), MAX_SIDE);
        let side = raster_side(4000.0);
        assert!(side as usize * side as usize * 4 <= BUDGET);
    }
}
