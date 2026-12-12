/// An unpremultiplied sRGBA color with normalized components.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Color {
    /// Red component.
    pub red: f32,
    /// Green component.
    pub green: f32,
    /// Blue component.
    pub blue: f32,
    /// Alpha component.
    pub alpha: f32,
}

impl Color {
    /// Fully transparent black.
    pub const TRANSPARENT: Self = Self::rgba(0.0, 0.0, 0.0, 0.0);
    /// Opaque black.
    pub const BLACK: Self = Self::rgba(0.0, 0.0, 0.0, 1.0);
    /// Opaque white.
    pub const WHITE: Self = Self::rgba(1.0, 1.0, 1.0, 1.0);

    /// Creates a color from normalized sRGBA components.
    #[must_use]
    pub const fn rgba(red: f32, green: f32, blue: f32, alpha: f32) -> Self {
        Self {
            red,
            green,
            blue,
            alpha,
        }
    }

    /// Creates an opaque color from normalized sRGB components.
    #[must_use]
    pub const fn rgb(red: f32, green: f32, blue: f32) -> Self {
        Self::rgba(red, green, blue, 1.0)
    }

    /// Creates a color from 8-bit sRGBA components.
    #[must_use]
    pub fn rgba8(red: u8, green: u8, blue: u8, alpha: u8) -> Self {
        const SCALE: f32 = 1.0 / 255.0;
        Self::rgba(
            f32::from(red) * SCALE,
            f32::from(green) * SCALE,
            f32::from(blue) * SCALE,
            f32::from(alpha) * SCALE,
        )
    }

    /// Returns this color with a different alpha component.
    #[must_use]
    pub const fn with_alpha(mut self, alpha: f32) -> Self {
        self.alpha = alpha;
        self
    }

    /// Linearly interpolates from `self` to `other` in sRGB space.
    ///
    /// `amount` is clamped to `0.0..=1.0`; non-finite values are treated as
    /// zero. Themes use this to derive hover and border tints from a small
    /// semantic palette instead of hard-coding every interaction color.
    #[must_use]
    pub fn mix(self, other: Self, amount: f32) -> Self {
        let amount = mix_amount(amount);
        Self::rgba(
            self.red + (other.red - self.red) * amount,
            self.green + (other.green - self.green) * amount,
            self.blue + (other.blue - self.blue) * amount,
            self.alpha + (other.alpha - self.alpha) * amount,
        )
    }

    /// Returns this color moved toward white by `amount`.
    #[must_use]
    pub fn lighten(self, amount: f32) -> Self {
        self.mix(Self::WHITE, amount)
    }

    /// Returns this color moved toward black by `amount`.
    #[must_use]
    pub fn darken(self, amount: f32) -> Self {
        self.mix(Self::BLACK, amount)
    }

    /// Returns this color with RGB components premultiplied by alpha.
    ///
    /// Drawen's public color values are unpremultiplied. Renderers that use
    /// premultiplied-alpha blending should convert at their boundary.
    #[must_use]
    pub fn into_premultiplied(self) -> Self {
        Self::rgba(
            self.red * self.alpha,
            self.green * self.alpha,
            self.blue * self.alpha,
            self.alpha,
        )
    }

    /// Returns this color with its RGB channels decoded to linear light.
    ///
    /// Alpha is copied unchanged. Channels are clamped into `0.0..=1.0`
    /// first; non-finite channels become zero.
    #[must_use]
    pub fn to_linear(self) -> Self {
        Self::rgba(
            srgb_to_linear(clamp_channel(self.red)),
            srgb_to_linear(clamp_channel(self.green)),
            srgb_to_linear(clamp_channel(self.blue)),
            self.alpha,
        )
    }

    /// Returns this color with its RGB channels encoded from linear light.
    ///
    /// Linear channels are clamped into `0.0..=1.0`, which clips colors mixed
    /// outside the sRGB gamut; non-finite channels become zero.
    #[must_use]
    pub fn from_linear(self) -> Self {
        Self::rgba(
            linear_to_srgb(clamp_channel(self.red)),
            linear_to_srgb(clamp_channel(self.green)),
            linear_to_srgb(clamp_channel(self.blue)),
            self.alpha,
        )
    }

    /// Linearly interpolates from `self` to `other` in linear light.
    ///
    /// [`Self::mix`] interpolates the stored sRGB values, which is the right
    /// space for theme tints. Blending light, such as overlapping translucent
    /// surfaces, interpolates in linear light instead.
    #[must_use]
    pub fn mix_linear(self, other: Self, amount: f32) -> Self {
        self.to_linear()
            .mix(other.to_linear(), amount)
            .from_linear()
    }

    /// Converts this color to [`Oklab`].
    ///
    /// The color is clamped into the sRGB gamut first, so every in-gamut
    /// color converts and back with only rounding error.
    #[must_use]
    pub fn to_oklab(self) -> Oklab {
        Oklab::from_color(self)
    }

    /// Linearly interpolates from `self` to `other` in [`Oklab`].
    ///
    /// Steps are perceptually even, and a color mixed toward a neutral of the
    /// same lightness keeps its hue, so a blue fading to white stays blue
    /// instead of passing through violet. Alpha interpolates as in
    /// [`Self::mix`].
    #[must_use]
    pub fn mix_oklab(self, other: Self, amount: f32) -> Self {
        self.to_oklab().mix(other.to_oklab(), amount).to_color()
    }

    /// Returns the [WCAG relative luminance](https://www.w3.org/TR/WCAG/#dfn-relative-luminance)
    /// of this color's RGB channels in `0.0..=1.0`.
    ///
    /// Alpha is ignored: the result describes the color as if it were opaque.
    /// Black is `0.0` and white is `1.0`; mid-gray (128) is about `0.216`.
    #[must_use]
    pub fn relative_luminance(self) -> f32 {
        0.2126 * srgb_to_linear(clamp_channel(self.red))
            + 0.7152 * srgb_to_linear(clamp_channel(self.green))
            + 0.0722 * srgb_to_linear(clamp_channel(self.blue))
    }

    /// Returns the [WCAG contrast ratio](https://www.w3.org/TR/WCAG/#dfn-contrast-ratio)
    /// between this color and `other`, in `1.0..=21.0`.
    ///
    /// The order of the two colors does not matter. Ratios of `4.5` and `7.0`
    /// are the WCAG AA and AAA thresholds for text.
    #[must_use]
    pub fn contrast_ratio(self, other: Self) -> f32 {
        let a = self.relative_luminance();
        let b = other.relative_luminance();
        let (light, dark) = if a >= b { (a, b) } else { (b, a) };
        (light + 0.05) / (dark + 0.05)
    }
}

/// A color in [OKLab](https://bottosson.github.io/posts/oklab/), a
/// perceptually uniform rectangular space.
///
/// Lightness is `0.0` for black and `1.0` for white. `a` runs from green
/// (negative) to red (positive) and `b` from blue (negative) to yellow
/// (positive); both are `0.0` for a neutral gray. Interpolating in this space
/// keeps hue and lightness even, which makes it the right space for gradients
/// and color animations. See [`Color::to_oklab`] and [`Color::mix_oklab`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Oklab {
    /// Perceptual lightness, in `0.0..=1.0` for colors inside the sRGB gamut.
    pub lightness: f32,
    /// Green (negative) to red (positive) axis; `0.0` for neutral colors.
    pub a: f32,
    /// Blue (negative) to yellow (positive) axis; `0.0` for neutral colors.
    pub b: f32,
    /// Opacity, carried unchanged by the conversions.
    pub alpha: f32,
}

impl Oklab {
    /// Converts an sRGB [`Color`] to `OKLab`.
    ///
    /// Channels are clamped into the sRGB gamut first.
    #[must_use]
    pub fn from_color(color: Color) -> Self {
        // Linear sRGB to the three cone-like responses, each cube-rooted: the
        // nonlinearity of OKLab lives entirely in this one step. The literals
        // are Ottosson's coefficients rounded to the nearest `f32`.
        let red = srgb_to_linear(clamp_channel(color.red));
        let green = srgb_to_linear(clamp_channel(color.green));
        let blue = srgb_to_linear(clamp_channel(color.blue));
        let l = (0.412_221_46 * red + 0.536_332_55 * green + 0.051_445_995 * blue).cbrt();
        let m = (0.211_903_5 * red + 0.680_699_5 * green + 0.107_396_96 * blue).cbrt();
        let s = (0.088_302_46 * red + 0.281_718_85 * green + 0.629_978_7 * blue).cbrt();
        Self {
            lightness: 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            a: 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
            b: 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
            alpha: color.alpha,
        }
    }

    /// Converts `OKLab` back to an sRGB [`Color`].
    ///
    /// Colors outside the sRGB gamut are clipped to its edge in linear light,
    /// which keeps their lightness.
    #[must_use]
    pub fn to_color(self) -> Color {
        let l = self.lightness + 0.396_337_78 * self.a + 0.215_803_76 * self.b;
        let m = self.lightness - 0.105_561_346 * self.a - 0.063_854_17 * self.b;
        let s = self.lightness - 0.089_484_18 * self.a - 1.291_485_5 * self.b;
        Color::rgba(
            4.076_741_7 * l * l * l - 3.307_711_6 * m * m * m + 0.230_969_94 * s * s * s,
            -1.268_438 * l * l * l + 2.609_757_4 * m * m * m - 0.341_319_38 * s * s * s,
            -0.004_196_086_4 * l * l * l - 0.703_418_6 * m * m * m + 1.707_614_7 * s * s * s,
            self.alpha,
        )
        .from_linear()
    }

    /// Linearly interpolates from `self` to `other`.
    ///
    /// `amount` is clamped to `0.0..=1.0`; non-finite values are treated as
    /// zero.
    #[must_use]
    pub fn mix(self, other: Self, amount: f32) -> Self {
        let amount = mix_amount(amount);
        Self {
            lightness: self.lightness + (other.lightness - self.lightness) * amount,
            a: self.a + (other.a - self.a) * amount,
            b: self.b + (other.b - self.b) * amount,
            alpha: self.alpha + (other.alpha - self.alpha) * amount,
        }
    }
}

/// Decodes one sRGB channel in `0.0..=1.0` to linear light.
///
/// The channel is clamped into range first; a non-finite channel decodes to
/// zero. This is the transfer function every Drawen renderer uses.
#[must_use]
pub fn srgb_to_linear(component: f32) -> f32 {
    let component = clamp_channel(component);
    if component <= SRGB_LINEAR_SEGMENT_END {
        component / 12.92
    } else {
        ((component + 0.055) / 1.055).powf(2.4)
    }
}

/// Encodes one linear-light channel to sRGB in `0.0..=1.0`.
///
/// The channel is clamped into range first; a non-finite channel encodes to
/// zero. Inverting a value decoded by [`srgb_to_linear`] returns it within
/// floating-point rounding.
#[must_use]
pub fn linear_to_srgb(component: f32) -> f32 {
    let component = clamp_channel(component);
    if component <= SRGB_LINEAR_SEGMENT_END / 12.92 {
        component * 12.92
    } else {
        1.055 * component.powf(1.0 / 2.4) - 0.055
    }
}

/// The sRGB transfer function is a straight line up to this encoded value and
/// a power curve above it.
const SRGB_LINEAR_SEGMENT_END: f32 = 0.040_45;

/// Clamps a color channel into `0.0..=1.0`; a non-finite channel becomes zero.
fn clamp_channel(channel: f32) -> f32 {
    if channel.is_finite() {
        channel.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Clamps an interpolation amount into `0.0..=1.0`; a non-finite amount is
/// treated as no interpolation at all.
fn mix_amount(amount: f32) -> f32 {
    if amount.is_finite() {
        amount.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::{Color, Oklab, linear_to_srgb, srgb_to_linear};

    #[test]
    fn converts_8_bit_components_to_normalized_values() {
        assert_eq!(
            Color::rgba8(255, 128, 0, 64),
            Color::rgba(1.0, 128.0 / 255.0, 0.0, 64.0 / 255.0)
        );
    }

    #[test]
    fn mixes_and_shifts_colors() {
        let dark = Color::rgba(0.0, 0.0, 0.0, 1.0);
        let light = Color::rgba(1.0, 1.0, 1.0, 1.0);
        assert_eq!(dark.mix(light, 0.5), Color::rgba(0.5, 0.5, 0.5, 1.0));
        assert_eq!(dark.lighten(1.0), Color::WHITE);
        assert_eq!(light.darken(1.0), Color::BLACK);
        assert_eq!(dark.mix(light, 2.0), Color::WHITE);
        assert_eq!(dark.mix(light, f32::NAN), Color::BLACK);
    }

    #[test]
    fn premultiplies_rgb_components_but_preserves_alpha() {
        assert_eq!(
            Color::rgba(0.5, 0.25, 1.0, 0.5).into_premultiplied(),
            Color::rgba(0.25, 0.125, 0.5, 0.5)
        );
    }

    #[test]
    fn decodes_and_encodes_the_srgb_transfer_curve() {
        assert!((srgb_to_linear(1.0) - 1.0).abs() < f32::EPSILON);
        assert!((srgb_to_linear(0.5) - 0.214_041_14).abs() < 1e-6);
        assert!((srgb_to_linear(0.040_45) - 0.040_45 / 12.92).abs() < 1e-7);
        for value in [0.0, 0.003_130_8, 0.040_45, 0.216, 0.5, 0.86, 1.0] {
            let round_trip = linear_to_srgb(srgb_to_linear(value));
            assert!(
                (round_trip - value).abs() < 1e-5,
                "{value} became {round_trip}"
            );
        }
        assert_eq!(srgb_to_linear(f32::NAN), 0.0);
        assert_eq!(srgb_to_linear(2.0), 1.0);
        assert_eq!(linear_to_srgb(-1.0), 0.0);

        let grey = Color::rgb(0.5, 0.5, 0.5);
        assert!((grey.to_linear().red - 0.214_041_14).abs() < 1e-6);
        assert!((grey.to_linear().from_linear().red - 0.5).abs() < 1e-6);
    }

    #[test]
    fn converts_reference_colors_to_oklab() {
        let cases = [
            (Color::WHITE, 1.0, 0.0, 0.0),
            (Color::BLACK, 0.0, 0.0, 0.0),
            // Ottosson's published values, rounded to five decimals.
            (Color::rgb(1.0, 0.0, 0.0), 0.627_96, 0.224_86, 0.125_85),
            (Color::rgb(0.0, 1.0, 0.0), 0.866_44, -0.233_89, 0.179_5),
            (Color::rgb(0.0, 0.0, 1.0), 0.452_01, -0.032_46, -0.311_53),
        ];
        for (color, lightness, a, b) in cases {
            let lab = color.to_oklab();
            assert!(
                (lab.lightness - lightness).abs() < 1e-4,
                "{color:?} gave {lab:?}"
            );
            assert!((lab.a - a).abs() < 1e-4, "{color:?} gave {lab:?}");
            assert!((lab.b - b).abs() < 1e-4, "{color:?} gave {lab:?}");
        }
    }

    #[test]
    fn oklab_round_trips_and_clips_to_the_gamut() {
        for color in [
            Color::WHITE,
            Color::BLACK,
            Color::rgb(1.0, 0.0, 0.0),
            Color::rgb(1.0, 0.5, 0.0),
            Color::rgba8(24, 28, 36, 200),
        ] {
            let back = color.to_oklab().to_color();
            for (got, want) in [
                (back.red, color.red),
                (back.green, color.green),
                (back.blue, color.blue),
            ] {
                assert!((got - want).abs() < 1e-4, "{color:?} returned as {back:?}");
            }
            assert_eq!(back.alpha, color.alpha);
        }

        let outside = Oklab {
            lightness: 0.5,
            a: 0.5,
            b: -0.5,
            alpha: 1.0,
        }
        .to_color();
        for component in [outside.red, outside.green, outside.blue] {
            assert!((0.0..=1.0).contains(&component), "{outside:?}");
        }
        assert!(
            outside.blue > 0.9,
            "the clip keeps the blue axis: {outside:?}"
        );
    }

    #[test]
    fn interpolation_spaces_disagree_on_the_midpoint() {
        let (black, white) = (Color::BLACK, Color::WHITE);
        let srgb = black.mix(white, 0.5);
        let linear = black.mix_linear(white, 0.5);
        let oklab = black.mix_oklab(white, 0.5);
        assert!((srgb.red - 0.5).abs() < 1e-5, "{srgb:?}");
        assert!((linear.red - 0.735_36).abs() < 1e-3, "{linear:?}");
        assert!((oklab.red - 0.388_57).abs() < 1e-3, "{oklab:?}");
        for endpoint in [
            black.mix_linear(white, -1.0),
            black.mix_oklab(white, f32::NAN),
        ] {
            assert_eq!(endpoint, Color::BLACK);
        }
        assert!((black.mix_oklab(white, 2.0).red - 1.0).abs() < 1e-4);
    }

    #[test]
    fn oklab_mix_keeps_hue_when_fading_to_white() {
        let blue = Color::rgb(0.0, 0.0, 1.0);
        let srgb_mid = blue.mix(Color::WHITE, 0.5);
        let oklab_mid = blue.mix_oklab(Color::WHITE, 0.5);
        // The stored-value midpoint is violet: as much red as green.
        assert!((srgb_mid.red - 0.5).abs() < 1e-5 && (srgb_mid.green - 0.5).abs() < 1e-5);
        // The perceptual midpoint is still blue: green stays well above red.
        assert!(oklab_mid.green > oklab_mid.red + 0.1, "{oklab_mid:?}");
        assert!(oklab_mid.blue > 0.99, "{oklab_mid:?}");
    }

    #[test]
    fn relative_luminance_and_contrast_follow_wcag() {
        assert!((Color::WHITE.relative_luminance() - 1.0).abs() < 1e-6);
        assert_eq!(Color::BLACK.relative_luminance(), 0.0);
        let grey = Color::rgba8(128, 128, 128, 255);
        assert!((grey.relative_luminance() - 0.215_86).abs() < 1e-5);
        assert_eq!(
            Color::WHITE.with_alpha(0.0).relative_luminance(),
            Color::WHITE.relative_luminance()
        );

        assert!((Color::WHITE.contrast_ratio(Color::BLACK) - 21.0).abs() < 1e-4);
        assert!((Color::BLACK.contrast_ratio(Color::WHITE) - 21.0).abs() < 1e-4);
        assert!((Color::BLACK.contrast_ratio(Color::BLACK) - 1.0).abs() < 1e-6);
        assert!((Color::WHITE.contrast_ratio(Color::WHITE) - 1.0).abs() < 1e-6);
        // Dark gray on its hover tint is far below the 4.5:1 text minimum.
        let (idle, hover) = (Color::rgba8(17, 17, 17, 255), Color::rgba8(34, 34, 34, 255));
        assert!(idle.contrast_ratio(hover) < 1.3);
    }
}
