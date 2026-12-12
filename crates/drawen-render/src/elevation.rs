//! The elevation shadow table: three analytic layers per height.
//!
//! A raised surface casts one shadow made of three layers, the way physical
//! light produces an umbra, a penumbra, and an ambient occlusion: a tight dark
//! core near the surface, a wider directional fall, and a broad faint halo.
//! The table below is plain data — geometry knots interpolated linearly — so
//! every backend keeps rendering the same cheap analytic [`crate::DisplayCommand::Shadow`]
//! it already renders; only the number of commands grows.

/// One analytic layer of an elevation shadow, in logical pixels.
///
/// The layer rect is the surface rect outset by [`Self::spread`] on every
/// side and shifted down by [`Self::offset_y`]; the shadow fades to nothing
/// over [`Self::blur`] beyond that rect's edge. [`Self::alpha`] scales the
/// shadow tint's alpha, so one theme tint recolors every layer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShadowLayer {
    /// Downward offset of the layer rect.
    pub offset_y: f32,
    /// Soft falloff width beyond the layer rect's edge.
    pub blur: f32,
    /// Outset of the layer rect on every side; a negative value insets it.
    pub spread: f32,
    /// Multiplier on the shadow tint's alpha.
    pub alpha: f32,
}

/// One layer's geometry at a knot: `(offset_y, blur, spread)`.
type LayerGeometry = (f32, f32, f32);

/// One table knot: an elevation and the geometry of its three layers.
type Knot = (f32, [LayerGeometry; 3]);

/// Geometry knots `(elevation, [umbra, penumbra, ambient])`, each layer a
/// `(offset_y, blur, spread)` triple. The heights follow the familiar
/// material-style progression: the umbra tightens and darkens near the
/// surface while the ambient halo broadens with height.
const KNOTS: [Knot; 10] = [
    (0.0, [(0.0, 0.0, 0.0); 3]),
    (1.0, [(0.5, 1.0, 0.0), (0.0, 1.0, 0.0), (0.0, 2.0, 0.0)]),
    (2.0, [(1.0, 2.0, -1.0), (0.0, 2.0, 0.0), (0.0, 3.0, 0.0)]),
    (3.0, [(1.5, 3.0, -1.0), (0.0, 3.0, 0.0), (0.0, 4.0, 0.0)]),
    (4.0, [(2.0, 4.0, -2.0), (0.0, 4.0, 0.0), (0.0, 6.0, 0.0)]),
    (6.0, [(3.0, 5.0, -2.0), (0.0, 6.0, 0.0), (0.0, 8.0, 0.0)]),
    (8.0, [(4.0, 6.0, -3.0), (1.0, 8.0, 1.0), (0.0, 10.0, 1.0)]),
    (12.0, [(6.0, 8.0, -4.0), (2.0, 12.0, 2.0), (1.0, 14.0, 2.0)]),
    (
        16.0,
        [(8.0, 10.0, -5.0), (3.0, 16.0, 2.0), (2.0, 18.0, 3.0)],
    ),
    (
        24.0,
        [(11.0, 15.0, -7.0), (4.0, 24.0, 3.0), (3.0, 26.0, 4.0)],
    ),
];

/// Alpha multipliers of the umbra, penumbra, and ambient layers. Together
/// they keep the combined opacity near the surface close to a single-layer
/// shadow's tint while the falloff reads softer and deeper.
const LAYER_ALPHA: [f32; 3] = [0.5, 0.35, 0.3];

/// The tallest knot. Higher elevations scale its geometry linearly instead
/// of clipping, so a 64 px DSS elevation still reads taller than 24 px.
const MAX_KNOT: f32 = 24.0;

/// Returns the three shadow layers of `elevation`, in paint order: the broad
/// ambient halo first, the umbra last, so the tight core sits on top.
///
/// `elevation` is the surface's visual height in logical pixels. Zero,
/// negative, and non-finite heights return resting layers (zero blur and
/// alpha) that a painter skips. Between knots the geometry interpolates
/// linearly; above the tallest knot it scales with the height.
#[must_use]
pub fn elevation_layers(elevation: f32) -> [ShadowLayer; 3] {
    if !elevation.is_finite() || elevation <= 0.0 {
        return [ShadowLayer::default(); 3];
    }
    let scale = if elevation > MAX_KNOT {
        elevation / MAX_KNOT
    } else {
        1.0
    };
    let height = elevation.min(MAX_KNOT);
    // The knots are sorted and cover 0..=MAX_KNOT, so a bracket always exists.
    let upper = KNOTS
        .iter()
        .position(|&(knot, _)| knot >= height)
        .unwrap_or(KNOTS.len() - 1);
    let lower = upper.saturating_sub(1);
    let (lo_height, lo_layers) = KNOTS[lower];
    let (hi_height, hi_layers) = KNOTS[upper];
    let span = hi_height - lo_height;
    let t = if span > 0.0 {
        (height - lo_height) / span
    } else {
        0.0
    };
    let mut layers = [ShadowLayer::default(); 3];
    for index in 0..3 {
        let (lo_y, lo_blur, lo_spread) = lo_layers[index];
        let (hi_y, hi_blur, hi_spread) = hi_layers[index];
        layers[index] = ShadowLayer {
            offset_y: (lo_y + (hi_y - lo_y) * t) * scale,
            blur: (lo_blur + (hi_blur - lo_blur) * t) * scale,
            spread: (lo_spread + (hi_spread - lo_spread) * t) * scale,
            alpha: LAYER_ALPHA[index],
        };
    }
    // Paint order: ambient halo, penumbra, umbra core.
    [layers[2], layers[1], layers[0]]
}

/// Returns how far beyond its surface an `elevation` shadow can reach, in
/// logical pixels: the widest layer's falloff plus its offset and spread.
///
/// Damage regions use this to cover the whole shadow. The reach never
/// exceeds twice the elevation, so a region inflated by `2 * elevation`
/// always contains it.
#[must_use]
pub fn elevation_reach(elevation: f32) -> f32 {
    elevation_layers(elevation)
        .iter()
        .map(|layer| layer.offset_y + layer.blur + layer.spread)
        .fold(0.0_f32, f32::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resting_elevation_casts_nothing() {
        for elevation in [0.0, -4.0, f32::NAN, f32::INFINITY] {
            for layer in elevation_layers(elevation) {
                assert_eq!(layer.blur, 0.0);
                assert_eq!(layer.alpha, 0.0);
            }
            assert_eq!(elevation_reach(elevation), 0.0);
        }
    }

    #[test]
    fn knots_match_the_table_in_paint_order() {
        let layers = elevation_layers(4.0);
        // Ambient first: the broadest, faintest halo.
        assert_eq!(
            layers[0],
            ShadowLayer {
                offset_y: 0.0,
                blur: 6.0,
                spread: 0.0,
                alpha: 0.3
            }
        );
        assert_eq!(
            layers[1],
            ShadowLayer {
                offset_y: 0.0,
                blur: 4.0,
                spread: 0.0,
                alpha: 0.35
            }
        );
        // Umbra last: the tight core, inset and shifted down.
        assert_eq!(
            layers[2],
            ShadowLayer {
                offset_y: 2.0,
                blur: 4.0,
                spread: -2.0,
                alpha: 0.5
            }
        );
    }

    #[test]
    fn between_knots_the_geometry_interpolates() {
        let layers = elevation_layers(5.0);
        // Halfway between the 4 and 6 knots: umbra blur 4.5, offset 2.5.
        assert!((layers[2].blur - 4.5).abs() <= f32::EPSILON);
        assert!((layers[2].offset_y - 2.5).abs() <= f32::EPSILON);
        assert!((layers[0].blur - 7.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn above_the_tallest_knot_the_geometry_scales() {
        let tall = elevation_layers(48.0);
        let top = elevation_layers(24.0);
        for index in 0..3 {
            assert!((tall[index].blur - 2.0 * top[index].blur).abs() <= f32::EPSILON);
            assert!((tall[index].offset_y - 2.0 * top[index].offset_y).abs() <= f32::EPSILON);
            assert_eq!(tall[index].alpha, top[index].alpha);
        }
    }

    #[test]
    fn the_reach_never_exceeds_twice_the_elevation() {
        for step in 0..=96_u8 {
            let elevation = f32::from(step) * 0.5;
            let reach = elevation_reach(elevation);
            assert!(
                reach <= 2.0 * elevation + f32::EPSILON,
                "elevation {elevation}"
            );
            if elevation > 0.0 {
                assert!(reach > 0.0);
            }
        }
        assert!((elevation_reach(24.0) - 33.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn the_reach_grows_with_the_elevation() {
        let mut previous = 0.0;
        for step in 1..=64_u8 {
            let reach = elevation_reach(f32::from(step));
            assert!(reach >= previous, "step {step}");
            previous = reach;
        }
    }
}
