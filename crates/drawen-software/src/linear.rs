//! Linear-light compositing shared by every software blend.
//!
//! The GPU executors decode the sRGB target, blend premultiplied colors in
//! linear light, and encode the result on write. The software renderer
//! reproduces that arithmetic on its unpremultiplied [`Pixel`] storage
//! through tables built once, so no `powf` runs per blended channel: a decoder
//! from stored bytes to linear light, encoder boundaries that map a linear
//! value back to the nearest byte, and a coarse index that narrows the search
//! for that byte to one or two comparisons. A source whose color and alpha stay
//! constant across a draw goes further and folds the whole blend into one
//! table per channel ([`SolidBlend`]).

use std::sync::OnceLock;

use crate::Pixel;

/// The sRGB transfer function switches from its linear segment here.
const LINEAR_SEGMENT_END: f32 = 0.040_45;

/// The number of linear intervals one entry of the coarse encoder table
/// stands for.
///
/// Across one of these intervals the sRGB byte never moves by more than one
/// step. The curve is steepest at its dark end, where an interval of linear
/// light moves the byte by `0.8`. A table entry therefore names the byte the
/// interval starts with, and one comparison with that byte's upper boundary
/// settles which of the two the value takes.
const COARSE_STEPS: usize = 4096;

/// The tables every blend reads. A draw fetches them once and passes them into
/// its pixel loops, where the lazy lookup of [`tables`] would otherwise run
/// again for every value.
pub(crate) struct Tables {
    /// `decode[byte]` is the linear-light value of the encoded byte.
    decode: [f32; 256],
    /// `encode[value]` is the smallest linear value that rounds up to the byte
    /// `value + 1`. The last entry is infinite: nothing rounds above `255`.
    encode: [f32; 256],
    /// `coarse[index]` is the byte of the start of the linear interval
    /// `index / 4096 .. (index + 1) / 4096`. The last entry stands for the
    /// values from `1.0` up, which are all `255`.
    coarse: [u8; COARSE_STEPS + 1],
}

/// The tables, built on first use.
pub(crate) fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    match TABLES.get() {
        Some(tables) => tables,
        None => build(&TABLES),
    }
}

/// Fills the tables on first use. Building them stays out of line, so every
/// blend stays small enough to inline into the loop that calls it.
#[cold]
#[inline(never)]
#[allow(clippy::cast_precision_loss)]
fn build(lock: &'static OnceLock<Tables>) -> &'static Tables {
    lock.get_or_init(|| {
        let mut decode = [0.0; 256];
        let mut encode = [f32::INFINITY; 256];
        for value in 0..256 {
            decode[value] = srgb_to_linear(value as f32 / 255.0);
            if value < 255 {
                encode[value] = srgb_to_linear((value as f32 + 0.5) / 255.0);
            }
        }
        let mut coarse = [0; COARSE_STEPS + 1];
        for (index, byte) in coarse.iter_mut().enumerate() {
            // Dividing by a power of two is exact, so this is the interval's
            // start to the bit.
            let start = index as f32 / COARSE_STEPS as f32;
            let rounded_up = encode.partition_point(|&boundary| boundary <= start);
            *byte = u8::try_from(rounded_up).expect("a byte count fits in a byte");
        }
        Tables {
            decode,
            encode,
            coarse,
        }
    })
}

impl Tables {
    /// Converts a stored sRGB byte to linear light exactly as the table defines
    /// it.
    #[inline]
    pub(crate) fn decode_byte(&self, byte: u8) -> f32 {
        self.decode[usize::from(byte)]
    }

    /// Converts an sRGB component in `0.0..=1.0` to linear light through the
    /// decode table, interpolating between neighbouring bytes. The transfer
    /// curve is close to linear over one byte step, so this stays within a few
    /// millionths of the exact value.
    #[inline]
    pub(crate) fn decode(&self, component: f32) -> f32 {
        let decode = &self.decode;
        let position = (component.clamp(0.0, 1.0) * 255.0).min(255.0);
        let index = position.floor();
        let fraction = position - index;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let index = index as usize;
        let next = (index + 1).min(255);
        decode[index] + (decode[next] - decode[index]) * fraction
    }

    /// Converts a linear-light value to the nearest sRGB byte, rounding halves
    /// up.
    ///
    /// The coarse table names the byte at the start of the interval the value
    /// lies in. The byte rises by at most one step across an interval, so
    /// comparing the value with the upper boundary of that byte tells whether
    /// it has risen, which gives the same result as a search of the whole
    /// boundary table in a fixed handful of steps.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        clippy::neg_cmp_op_on_partial_ord
    )]
    #[inline]
    pub(crate) fn encode(&self, linear: f32) -> u8 {
        // One comparison sorts out zero, the negatives, and NaN alike.
        if !(linear > 0.0) {
            return 0;
        }
        // Scaling by a power of two is exact, so the truncation is the exact
        // interval of the value. COARSE_STEPS is a small power of two, exact
        // in f32.
        let index = (linear.min(1.0) * COARSE_STEPS as f32) as usize;
        let byte = self.coarse[index];
        byte + u8::from(byte < 255 && linear >= self.encode[usize::from(byte)])
    }

    /// Source-over compositing in linear light.
    ///
    /// `premultiplied` is the source color already scaled by `alpha`. The
    /// destination is opaque almost everywhere, so that case decodes, mixes,
    /// and encodes without a division. A destination with alpha of its own is
    /// converted to and from its premultiplied form on a cold path.
    #[inline]
    pub(crate) fn blend(&self, destination: Pixel, premultiplied: [f32; 3], alpha: f32) -> Pixel {
        if alpha >= 1.0 {
            return Pixel::rgba(
                self.encode(premultiplied[0]),
                self.encode(premultiplied[1]),
                self.encode(premultiplied[2]),
                255,
            );
        }
        if destination.alpha == 255 {
            let keep = 1.0 - alpha;
            return Pixel::rgba(
                self.encode(premultiplied[0] + self.decode_byte(destination.red) * keep),
                self.encode(premultiplied[1] + self.decode_byte(destination.green) * keep),
                self.encode(premultiplied[2] + self.decode_byte(destination.blue) * keep),
                255,
            );
        }
        self.blend_over_transparent(destination, premultiplied, alpha)
    }

    /// Source-over in linear light onto a destination with alpha of its own.
    #[cold]
    #[inline(never)]
    fn blend_over_transparent(
        &self,
        destination: Pixel,
        premultiplied: [f32; 3],
        alpha: f32,
    ) -> Pixel {
        if alpha <= 0.0 {
            return destination;
        }

        let destination_alpha = f32::from(destination.alpha) / 255.0;
        let keep = 1.0 - alpha;
        let output_alpha = (alpha + destination_alpha * keep).clamp(0.0, 1.0);
        if output_alpha <= 0.0 {
            return Pixel::TRANSPARENT;
        }
        // The source term is premultiplied already and the stored destination
        // is not, so scale the destination by its own alpha, then divide once
        // by the output alpha to store the unpremultiplied pixel.
        let source_scale = 1.0 / output_alpha;
        let destination_scale = destination_alpha * keep / output_alpha;
        let scale = |source: f32, encoded: u8| {
            source * source_scale + self.decode_byte(encoded) * destination_scale
        };
        let output_alpha_byte = {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            {
                (output_alpha * 255.0 + 0.5) as u8
            }
        };
        Pixel::rgba(
            self.encode(scale(premultiplied[0], destination.red)),
            self.encode(scale(premultiplied[1], destination.green)),
            self.encode(scale(premultiplied[2], destination.blue)),
            output_alpha_byte,
        )
    }
}

/// Converts an sRGB component in `0.0..=1.0` to linear light, using the same
/// formula as the GPU shaders.
pub(crate) fn srgb_to_linear(component: f32) -> f32 {
    if component <= LINEAR_SEGMENT_END {
        component / 12.92
    } else {
        ((component + 0.055) / 1.055).powf(2.4)
    }
}

/// A draw color held in linear light, unpremultiplied.
#[derive(Clone, Copy)]
pub(crate) struct LinearColor {
    red: f32,
    green: f32,
    blue: f32,
    /// The encoded bytes of the fully opaque color.
    encoded: [u8; 3],
}

impl LinearColor {
    /// Clamps an sRGB color into linear light. Non-finite components become
    /// black.
    pub(crate) fn srgb(red: f32, green: f32, blue: f32) -> Self {
        fn clamp(component: f32) -> f32 {
            if component.is_finite() {
                component.clamp(0.0, 1.0)
            } else {
                0.0
            }
        }
        let red = clamp(red);
        let green = clamp(green);
        let blue = clamp(blue);
        let red = srgb_to_linear(red);
        let green = srgb_to_linear(green);
        let blue = srgb_to_linear(blue);
        Self {
            red,
            green,
            blue,
            encoded: [
                tables().encode(red),
                tables().encode(green),
                tables().encode(blue),
            ],
        }
    }

    /// Returns the color scaled by `alpha`, the form source-over consumes.
    pub(crate) fn premultiplied(self, alpha: f32) -> [f32; 3] {
        [self.red * alpha, self.green * alpha, self.blue * alpha]
    }

    /// Returns the opaque pixel of this color.
    pub(crate) fn opaque(self) -> Pixel {
        Pixel::rgba(self.encoded[0], self.encoded[1], self.encoded[2], 255)
    }
}

/// A source of constant color and alpha, resolved once per destination byte.
///
/// Over an opaque destination, blending a constant source over a pixel depends
/// only on that pixel's bytes. A draw that covers many pixels therefore folds
/// the decode, blend, and encode of each channel into one 256-byte table and
/// blends a pixel with three lookups. The tables hold exactly the bytes
/// [`Tables::blend`] computes for the same source.
#[derive(Clone, Copy)]
pub(crate) struct SolidBlend {
    tables: [[u8; 256]; 3],
}

/// The fewest translucent interior pixels of one draw for which the
/// [`SolidBlend`] tables are built: below it they cost about as much as they
/// save.
pub(crate) const SOLID_TABLE_MINIMUM: usize = 512;

impl SolidBlend {
    /// Builds the tables for `premultiplied`, a source already scaled by
    /// `alpha`.
    pub(crate) fn new(premultiplied: [f32; 3], alpha: f32) -> Self {
        let tables = tables();
        let keep = 1.0 - alpha;
        let mut blend_tables = [[0; 256]; 3];
        for byte in 0..=255u8 {
            for channel in 0..3 {
                blend_tables[channel][usize::from(byte)] =
                    tables.encode(premultiplied[channel] + tables.decode_byte(byte) * keep);
            }
        }
        Self {
            tables: blend_tables,
        }
    }

    /// Blends the source over an opaque `destination`.
    pub(crate) fn over_opaque(&self, destination: Pixel) -> Pixel {
        Pixel::rgba(
            self.tables[0][usize::from(destination.red)],
            self.tables[1][usize::from(destination.green)],
            self.tables[2][usize::from(destination.blue)],
            255,
        )
    }
}

/// Blends a constant source over every pixel of `span`.
///
/// Pixels with an opaque destination read the [`SolidBlend`] tables; the rest
/// take the general path, which also has to solve for the output alpha.
pub(crate) fn blend_solid(
    span: &mut [Pixel],
    solid: &SolidBlend,
    linear: &Tables,
    premultiplied: [f32; 3],
    alpha: f32,
) {
    for pixel in span {
        *pixel = if pixel.alpha == 255 {
            solid.over_opaque(*pixel)
        } else {
            linear.blend(*pixel, premultiplied, alpha)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::{COARSE_STEPS, LinearColor, Pixel, SolidBlend, tables};

    fn encode(linear: f32) -> u8 {
        tables().encode(linear)
    }

    fn blend(destination: Pixel, premultiplied: [f32; 3], alpha: f32) -> Pixel {
        tables().blend(destination, premultiplied, alpha)
    }

    /// The byte a full search of the boundary table returns: the number of
    /// boundaries the value has reached. The last boundary is infinite, so
    /// an infinite value reaches every one of them.
    #[allow(clippy::cast_possible_truncation)]
    fn encode_by_search(linear: f32) -> u8 {
        // No boundary is at or below zero, so negatives and NaN find none;
        // positive infinity reaches all 256, of which a byte counts 255.
        tables()
            .encode
            .partition_point(|&boundary| boundary <= linear)
            .min(255) as u8
    }

    #[test]
    fn each_interval_rises_by_at_most_one_byte() {
        let coarse = &tables().coarse;
        for pair in coarse.windows(2) {
            assert!(pair[1] <= pair[0].saturating_add(1), "{pair:?}");
        }
        assert_eq!(coarse[0], 0);
        assert_eq!(coarse[COARSE_STEPS], 255);
    }

    #[test]
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    fn encode_matches_a_full_search_of_the_boundaries() {
        let boundaries = tables().encode;
        let mut values: Vec<f32> = Vec::new();
        // Every boundary, its neighbouring floats, and the middle of the gap
        // to the next one.
        for value in 0..255 {
            let boundary = boundaries[value];
            values.push(boundary);
            values.push(f32::from_bits(boundary.to_bits() - 1));
            values.push(f32::from_bits(boundary.to_bits() + 1));
            let next = boundaries[value + 1];
            if next.is_finite() {
                values.push(boundary.midpoint(next));
            }
        }
        // Every edge of the coarse intervals, where the lookups switch entries.
        for index in 0..=COARSE_STEPS {
            let edge = index as f32 / COARSE_STEPS as f32;
            values.push(edge);
            if index > 0 {
                values.push(f32::from_bits(edge.to_bits() - 1));
            }
            if index < COARSE_STEPS {
                values.push(f32::from_bits(edge.to_bits() + 1));
            }
        }
        // Values across the unit interval and its neighbourhood, with many
        // close to zero, where the curve is steepest.
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        for _ in 0..500_000 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let unit = (state >> 40) as u32 as f32 / 16_777_215.0;
            values.push(unit * 1.1 - 0.05);
            values.push(unit * unit);
            values.push(unit * 0.01);
            values.push(unit * 0.000_1);
        }
        values.extend([
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MIN_POSITIVE,
            -1.0,
            0.0,
            1.0,
            2.0,
        ]);
        for value in values {
            assert_eq!(
                encode(value),
                encode_by_search(value),
                "linear value {value:e}"
            );
        }
    }

    #[test]
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    fn solid_tables_blend_exactly_like_the_general_path() {
        let mut state = 0x0DDB_10CA_5EED_CAFE_u64;
        for _ in 0..96 {
            let mut unit = || {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                (state >> 40) as u32 as f32 / 16_777_215.0
            };
            let source = LinearColor::srgb(unit(), unit(), unit());
            let alpha = unit();
            let premultiplied = source.premultiplied(alpha);
            let solid = SolidBlend::new(premultiplied, alpha);
            for byte in 0..=255u8 {
                for destination in [
                    Pixel::rgba(byte, byte.wrapping_neg(), !byte, 255),
                    Pixel::rgba(byte, byte / 3, byte / 7, 255),
                ] {
                    assert_eq!(
                        solid.over_opaque(destination),
                        blend(destination, premultiplied, alpha),
                        "alpha {alpha}, destination {destination:?}"
                    );
                }
            }
        }
    }
}
