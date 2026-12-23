//! 2D RGBA8 textures and sampling parameters for `CubeX` materials.

use core::fmt;

use crate::math::Vec2;
use crate::scene::Color;

/// How a texture's 8-bit color channels are encoded.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum TextureFormat {
    /// 8-bit sRGB color channels with linear alpha.
    ///
    /// Use this for authored base-color (albedo) textures. Sampling converts
    /// RGB to linear light before filtering and shading.
    #[default]
    Rgba8Srgb,
    /// 8-bit linear RGBA channels.
    ///
    /// Use this for data textures or already-linearized images.
    Rgba8Linear,
}

/// How texture coordinates outside `0.0..=1.0` are resolved.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum WrapMode {
    /// Tiles the texture infinitely (`fract(coord)`).
    #[default]
    Repeat,
    /// Clamps coordinates to the edge texels.
    ClampToEdge,
    /// Tiles the texture by mirroring every odd tile.
    MirroredRepeat,
}

/// How texels are filtered when sampled between pixel centers.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum FilterMode {
    /// Picks the nearest texel center.
    Nearest,
    /// Bilinearly interpolates the four surrounding texels in linear light.
    #[default]
    Linear,
}

/// Sampling rules attached to a [`Texture`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct Sampler {
    wrap_u: WrapMode,
    wrap_v: WrapMode,
    filter: FilterMode,
}

impl Sampler {
    /// Creates a sampler with repeat wrapping and linear filtering.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            wrap_u: WrapMode::Repeat,
            wrap_v: WrapMode::Repeat,
            filter: FilterMode::Linear,
        }
    }

    /// Sets both horizontal and vertical wrap modes.
    #[must_use]
    pub const fn with_wrap(mut self, mode: WrapMode) -> Self {
        self.wrap_u = mode;
        self.wrap_v = mode;
        self
    }

    /// Sets the horizontal (`u`) wrap mode.
    #[must_use]
    pub const fn with_wrap_u(mut self, mode: WrapMode) -> Self {
        self.wrap_u = mode;
        self
    }

    /// Sets the vertical (`v`) wrap mode.
    #[must_use]
    pub const fn with_wrap_v(mut self, mode: WrapMode) -> Self {
        self.wrap_v = mode;
        self
    }

    /// Sets the texel filter mode.
    #[must_use]
    pub const fn with_filter(mut self, filter: FilterMode) -> Self {
        self.filter = filter;
        self
    }

    /// Returns the horizontal (`u`) wrap mode.
    #[must_use]
    pub const fn wrap_u(self) -> WrapMode {
        self.wrap_u
    }

    /// Returns the vertical (`v`) wrap mode.
    #[must_use]
    pub const fn wrap_v(self) -> WrapMode {
        self.wrap_v
    }

    /// Returns the filter mode.
    #[must_use]
    pub const fn filter(self) -> FilterMode {
        self.filter
    }
}

/// Why constructing a [`Texture`] failed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TextureError {
    /// Width or height was zero.
    ZeroDimension,
    /// The byte length did not match `width * height * 4`.
    InvalidDataLength {
        /// Expected byte count (`width * height * 4`).
        expected: usize,
        /// Supplied byte count.
        actual: usize,
    },
    /// The dimensions overflow the addressable byte count.
    TooLarge,
}

impl fmt::Display for TextureError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroDimension => formatter.write_str("texture dimensions must be non-zero"),
            Self::InvalidDataLength { expected, actual } => write!(
                formatter,
                "texture data length {actual} does not match expected {expected} bytes"
            ),
            Self::TooLarge => formatter.write_str("texture dimensions are too large"),
        }
    }
}

impl std::error::Error for TextureError {}

/// An immutable 2D RGBA8 texture with an attached [`Sampler`].
///
/// Pixels are stored in row-major order with the origin at the top-left corner
/// (`uv = (0, 0)`). Share textures across materials with `Arc<Texture>` so GPU
/// backends can reuse the uploaded GPU image by pointer identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Texture {
    width: u32,
    height: u32,
    format: TextureFormat,
    sampler: Sampler,
    pixels: Vec<u8>,
}

impl Texture {
    /// Creates an sRGB RGBA8 texture with the default sampler (`Repeat` + `Linear`).
    ///
    /// # Errors
    ///
    /// Returns [`TextureError`] when a dimension is zero, dimensions overflow,
    /// or `pixels.len() != width * height * 4`.
    pub fn from_rgba8(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, TextureError> {
        Self::new(width, height, TextureFormat::Rgba8Srgb, pixels)
    }

    /// Creates a linear RGBA8 texture with the default sampler (`Repeat` + `Linear`).
    ///
    /// # Errors
    ///
    /// Returns [`TextureError`] when a dimension is zero, dimensions overflow,
    /// or `pixels.len() != width * height * 4`.
    pub fn from_rgba8_linear(
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    ) -> Result<Self, TextureError> {
        Self::new(width, height, TextureFormat::Rgba8Linear, pixels)
    }

    /// Creates an RGBA8 texture with an explicit [`TextureFormat`].
    ///
    /// # Errors
    ///
    /// Returns [`TextureError`] when a dimension is zero, dimensions overflow,
    /// or `pixels.len() != width * height * 4`.
    pub fn new(
        width: u32,
        height: u32,
        format: TextureFormat,
        pixels: Vec<u8>,
    ) -> Result<Self, TextureError> {
        if width == 0 || height == 0 {
            return Err(TextureError::ZeroDimension);
        }
        let pixel_count = usize::try_from(u64::from(width) * u64::from(height))
            .map_err(|_| TextureError::TooLarge)?;
        let expected = pixel_count.checked_mul(4).ok_or(TextureError::TooLarge)?;
        if pixels.len() != expected {
            return Err(TextureError::InvalidDataLength {
                expected,
                actual: pixels.len(),
            });
        }
        Ok(Self {
            width,
            height,
            format,
            sampler: Sampler::default(),
            pixels,
        })
    }

    /// Returns this texture with a different [`Sampler`].
    #[must_use]
    pub const fn with_sampler(mut self, sampler: Sampler) -> Self {
        self.sampler = sampler;
        self
    }

    /// Returns the width in texels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Returns the height in texels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Returns the pixel encoding format.
    #[must_use]
    pub const fn format(&self) -> TextureFormat {
        self.format
    }

    /// Returns the attached sampler.
    #[must_use]
    pub const fn sampler(&self) -> Sampler {
        self.sampler
    }

    /// Returns the raw RGBA8 pixels in row-major order.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Returns the byte length of the pixel buffer.
    #[must_use]
    pub const fn byte_len(&self) -> usize {
        self.pixels.len()
    }

    /// Samples this texture at `uv` into a linear [`Color`].
    #[must_use]
    pub fn sample(&self, uv: Vec2) -> Color {
        let u = wrap_coord(uv.x, self.sampler.wrap_u);
        let v = wrap_coord(uv.y, self.sampler.wrap_v);
        match self.sampler.filter {
            FilterMode::Nearest => {
                let x = coord_to_nearest_texel(u, self.width);
                let y = coord_to_nearest_texel(v, self.height);
                self.texel(x, y)
            }
            FilterMode::Linear => {
                #[allow(clippy::cast_precision_loss)]
                let fx = u * self.width as f32 - 0.5;
                #[allow(clippy::cast_precision_loss)]
                let fy = v * self.height as f32 - 0.5;
                let x0_f = fx.floor();
                let y0_f = fy.floor();
                let tx = fx - x0_f;
                let ty = fy - y0_f;

                #[allow(clippy::cast_possible_truncation)]
                let x0 = wrap_texel_index(x0_f as i64, self.width, self.sampler.wrap_u);
                #[allow(clippy::cast_possible_truncation)]
                let x1 = wrap_texel_index(x0_f as i64 + 1, self.width, self.sampler.wrap_u);
                #[allow(clippy::cast_possible_truncation)]
                let y0 = wrap_texel_index(y0_f as i64, self.height, self.sampler.wrap_v);
                #[allow(clippy::cast_possible_truncation)]
                let y1 = wrap_texel_index(y0_f as i64 + 1, self.height, self.sampler.wrap_v);

                let c00 = self.texel(x0, y0);
                let c10 = self.texel(x1, y0);
                let c01 = self.texel(x0, y1);
                let c11 = self.texel(x1, y1);

                let top = lerp_color(c00, c10, tx);
                let bottom = lerp_color(c01, c11, tx);
                lerp_color(top, bottom, ty)
            }
        }
    }

    fn texel(&self, x: u32, y: u32) -> Color {
        let width = self.width as usize;
        let start = (y as usize * width + x as usize) * 4;
        let red = self.pixels[start];
        let green = self.pixels[start + 1];
        let blue = self.pixels[start + 2];
        let alpha = self.pixels[start + 3];
        match self.format {
            TextureFormat::Rgba8Srgb => Color::from_srgb8(red, green, blue, alpha),
            TextureFormat::Rgba8Linear => Color::linear_rgba(
                f32::from(red) / 255.0,
                f32::from(green) / 255.0,
                f32::from(blue) / 255.0,
                f32::from(alpha) / 255.0,
            ),
        }
    }
}

fn wrap_coord(coord: f32, mode: WrapMode) -> f32 {
    if !coord.is_finite() {
        return 0.0;
    }
    match mode {
        WrapMode::Repeat => coord.rem_euclid(1.0),
        WrapMode::ClampToEdge => coord.clamp(0.0, 1.0),
        WrapMode::MirroredRepeat => {
            let period = coord.rem_euclid(2.0);
            if period <= 1.0 { period } else { 2.0 - period }
        }
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn coord_to_nearest_texel(coord: f32, size: u32) -> u32 {
    let scaled = (coord * size as f32).floor();
    let clamped = scaled.clamp(0.0, (size - 1) as f32);
    clamped as u32
}

fn wrap_texel_index(index: i64, size: u32, mode: WrapMode) -> u32 {
    let n = i64::from(size);
    let wrapped = match mode {
        WrapMode::Repeat => index.rem_euclid(n),
        WrapMode::ClampToEdge => index.clamp(0, n - 1),
        WrapMode::MirroredRepeat => {
            let period = 2 * n;
            let m = index.rem_euclid(period);
            if m < n { m } else { period - 1 - m }
        }
    };
    u32::try_from(wrapped).unwrap_or(0)
}

fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    Color::linear_rgba(
        a.red + (b.red - a.red) * t,
        a.green + (b.green - a.green) * t,
        a.blue + (b.blue - a.blue) * t,
        a.alpha + (b.alpha - a.alpha) * t,
    )
}

#[cfg(test)]
mod tests {
    use super::{FilterMode, Sampler, Texture, TextureError, TextureFormat, WrapMode};
    use crate::math::Vec2;

    #[test]
    fn rejects_zero_dimensions_and_wrong_length() {
        assert_eq!(
            Texture::from_rgba8(0, 2, Vec::new()),
            Err(TextureError::ZeroDimension)
        );
        assert_eq!(
            Texture::from_rgba8(2, 2, vec![0; 12]),
            Err(TextureError::InvalidDataLength {
                expected: 16,
                actual: 12,
            })
        );
    }

    #[test]
    fn nearest_sampling_respects_wrap_modes() {
        // 2x1: left red, right blue.
        let pixels = vec![255, 0, 0, 255, 0, 0, 255, 255];
        let repeat = Texture::from_rgba8(2, 1, pixels.clone())
            .expect("valid texture")
            .with_sampler(
                Sampler::new()
                    .with_wrap(WrapMode::Repeat)
                    .with_filter(FilterMode::Nearest),
            );
        assert!(repeat.sample(Vec2::new(0.25, 0.5)).red > 0.9);
        assert!(repeat.sample(Vec2::new(1.25, 0.5)).red > 0.9);
        assert!(repeat.sample(Vec2::new(1.75, 0.5)).blue > 0.9);

        let clamp = Texture::from_rgba8(2, 1, pixels.clone())
            .expect("valid texture")
            .with_sampler(
                Sampler::new()
                    .with_wrap(WrapMode::ClampToEdge)
                    .with_filter(FilterMode::Nearest),
            );
        assert!(clamp.sample(Vec2::new(-0.5, 0.5)).red > 0.9);
        assert!(clamp.sample(Vec2::new(1.5, 0.5)).blue > 0.9);

        let mirrored = Texture::from_rgba8(2, 1, pixels)
            .expect("valid texture")
            .with_sampler(
                Sampler::new()
                    .with_wrap(WrapMode::MirroredRepeat)
                    .with_filter(FilterMode::Nearest),
            );
        // At u=1.25 mirrored maps to 0.75 (blue).
        assert!(mirrored.sample(Vec2::new(1.25, 0.5)).blue > 0.9);
    }

    #[test]
    fn linear_sampling_blends_in_linear_space() {
        let pixels = vec![0, 0, 0, 255, 255, 255, 255, 255];
        let srgb = Texture::from_rgba8(2, 1, pixels.clone()).expect("valid texture");
        let linear = Texture::from_rgba8_linear(2, 1, pixels).expect("valid texture");
        assert_eq!(srgb.format(), TextureFormat::Rgba8Srgb);
        assert_eq!(linear.format(), TextureFormat::Rgba8Linear);
        // Midpoint between black (0.0) and white (1.0) is 0.5 in linear light.
        let mid = srgb.sample(Vec2::new(0.5, 0.5));
        assert!((mid.red - 0.5).abs() < 1e-4);
        assert!((mid.green - 0.5).abs() < 1e-4);
        assert!((mid.blue - 0.5).abs() < 1e-4);
    }
}
