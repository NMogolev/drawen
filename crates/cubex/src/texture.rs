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

/// How mip levels are selected when a [`Texture`] or [`TextureArray`] carries
/// mipmaps.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum MipmapMode {
    /// No mipmap filtering (always sample mip level 0).
    #[default]
    None,
    /// Picks the nearest mip level.
    Nearest,
    /// Linearly blends between the two nearest mip levels (trilinear when
    /// combined with [`FilterMode::Linear`]).
    Linear,
}

/// Sampling rules attached to a [`Texture`] or [`TextureArray`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct Sampler {
    wrap_u: WrapMode,
    wrap_v: WrapMode,
    filter: FilterMode,
    mipmap: MipmapMode,
}

impl Sampler {
    /// Creates a sampler with repeat wrapping, linear filtering, and no mipmap
    /// filtering.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            wrap_u: WrapMode::Repeat,
            wrap_v: WrapMode::Repeat,
            filter: FilterMode::Linear,
            mipmap: MipmapMode::None,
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

    /// Sets the mipmap filter mode.
    #[must_use]
    pub const fn with_mipmap(mut self, mipmap: MipmapMode) -> Self {
        self.mipmap = mipmap;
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

    /// Returns the mipmap filter mode.
    #[must_use]
    pub const fn mipmap(self) -> MipmapMode {
        self.mipmap
    }
}

/// Why constructing a [`Texture`], [`TextureArray`], or [`Cubemap`] failed.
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
    /// A texture array had zero layers.
    EmptyArray,
    /// Layers or cubemap faces did not share the same dimensions or format.
    MismatchedLayer {
        /// Index of the mismatched layer or face.
        index: usize,
    },
    /// A cubemap face was not square (`width != height`).
    NonSquareCubemap {
        /// Face width.
        width: u32,
        /// Face height.
        height: u32,
    },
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
            Self::EmptyArray => formatter.write_str("texture array must have at least one layer"),
            Self::MismatchedLayer { index } => write!(
                formatter,
                "texture layer {index} does not match layer 0 dimensions or format"
            ),
            Self::NonSquareCubemap { width, height } => write!(
                formatter,
                "cubemap faces must be square, got {width}x{height}"
            ),
        }
    }
}

impl std::error::Error for TextureError {}

/// One mipmap level of an RGBA8 texture.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MipLevel {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl MipLevel {
    /// Returns the mip level width in texels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Returns the mip level height in texels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Returns the raw RGBA8 pixels for this mip level.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}

/// An immutable 2D RGBA8 texture with an attached [`Sampler`] and optional
/// mipmap chain.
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
    mip_levels: Vec<MipLevel>,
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
            mip_levels: Vec::new(),
        })
    }

    /// Generates a full box-filtered mipmap chain in linear light down to `1x1`
    /// and sets the sampler's mipmap mode to [`MipmapMode::Linear`] if it was
    /// [`MipmapMode::None`].
    #[must_use]
    pub fn with_mipmaps(mut self) -> Self {
        self.generate_mipmaps();
        if self.sampler.mipmap == MipmapMode::None {
            self.sampler.mipmap = MipmapMode::Linear;
        }
        self
    }

    /// Generates a full box-filtered mipmap chain in linear light down to `1x1`.
    pub fn generate_mipmaps(&mut self) {
        self.mip_levels = build_mip_chain(self.width, self.height, self.format, &self.pixels);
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

    /// Returns the raw RGBA8 pixels of mip level 0 in row-major order.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Returns the total number of mip levels (including base level 0).
    #[must_use]
    pub fn mip_level_count(&self) -> u32 {
        #[allow(clippy::cast_possible_truncation)]
        let extra = self.mip_levels.len() as u32;
        1 + extra
    }

    /// Returns `(width, height, pixels)` for mip `level`, or `None` when out of
    /// range.
    #[must_use]
    pub fn mip_level(&self, level: u32) -> Option<(u32, u32, &[u8])> {
        if level == 0 {
            return Some((self.width, self.height, &self.pixels));
        }
        let mip = self.mip_levels.get((level - 1) as usize)?;
        Some((mip.width, mip.height, &mip.pixels))
    }

    /// Returns the byte length of all stored pixel buffers (base + mip levels).
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.pixels.len()
            + self
                .mip_levels
                .iter()
                .map(|mip| mip.pixels.len())
                .sum::<usize>()
    }

    /// Samples this texture at `uv` (mip level 0) into a linear [`Color`].
    #[must_use]
    pub fn sample(&self, uv: Vec2) -> Color {
        sample_plane(
            self.width,
            self.height,
            self.format,
            &self.pixels,
            self.sampler,
            uv,
        )
    }

    /// Samples this texture at `uv` with a fractional mip `lod` into a linear
    /// [`Color`].
    #[must_use]
    pub fn sample_lod(&self, uv: Vec2, lod: f32) -> Color {
        if self.mip_levels.is_empty()
            || self.sampler.mipmap == MipmapMode::None
            || !lod.is_finite()
            || lod <= 0.0
        {
            return self.sample(uv);
        }
        let max_level = self.mip_level_count() - 1;
        #[allow(clippy::cast_precision_loss)]
        let clamped = lod.clamp(0.0, max_level as f32);
        match self.sampler.mipmap {
            MipmapMode::None => self.sample(uv),
            MipmapMode::Nearest => {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let level = (clamped.round() as u32).min(max_level);
                self.sample_level(uv, level)
            }
            MipmapMode::Linear => {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let lo = (clamped.floor() as u32).min(max_level);
                let hi = (lo + 1).min(max_level);
                #[allow(clippy::cast_precision_loss)]
                let frac = clamped - lo as f32;
                let c0 = self.sample_level(uv, lo);
                if lo == hi || frac <= 1.0e-5 {
                    c0
                } else {
                    let c1 = self.sample_level(uv, hi);
                    lerp_color(c0, c1, frac)
                }
            }
        }
    }

    fn sample_level(&self, uv: Vec2, level: u32) -> Color {
        let Some((w, h, pixels)) = self.mip_level(level) else {
            return self.sample(uv);
        };
        sample_plane(w, h, self.format, pixels, self.sampler, uv)
    }
}

/// An immutable 2D RGBA8 texture array where every layer has identical
/// dimensions and format.
///
/// Ideal for voxel/tile materials: each triangle vertex picks a layer via
/// [`crate::Vertex::texture_layer`], avoiding texture-atlas UV bleeding across
/// mipmap levels.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextureArray {
    width: u32,
    height: u32,
    format: TextureFormat,
    sampler: Sampler,
    layers: Vec<Texture>,
}

impl TextureArray {
    /// Creates a texture array from one or more [`Texture`] layers.
    ///
    /// Every layer must share the dimensions and format of layer `0`. The
    /// array inherits layer `0`'s sampler.
    ///
    /// # Errors
    ///
    /// Returns [`TextureError::EmptyArray`] when `layers` is empty or
    /// [`TextureError::MismatchedLayer`] when any layer differs in dimensions
    /// or format.
    pub fn new(layers: Vec<Texture>) -> Result<Self, TextureError> {
        let Some(first) = layers.first() else {
            return Err(TextureError::EmptyArray);
        };
        let width = first.width;
        let height = first.height;
        let format = first.format;
        let sampler = first.sampler;
        for (index, layer) in layers.iter().enumerate().skip(1) {
            if layer.width != width || layer.height != height || layer.format != format {
                return Err(TextureError::MismatchedLayer { index });
            }
        }
        Ok(Self {
            width,
            height,
            format,
            sampler,
            layers,
        })
    }

    /// Generates mipmaps for every layer and sets the sampler's mipmap mode to
    /// [`MipmapMode::Linear`] if it was [`MipmapMode::None`].
    #[must_use]
    pub fn with_mipmaps(mut self) -> Self {
        for layer in &mut self.layers {
            layer.generate_mipmaps();
        }
        if self.sampler.mipmap == MipmapMode::None {
            self.sampler.mipmap = MipmapMode::Linear;
        }
        for layer in &mut self.layers {
            layer.sampler = self.sampler;
        }
        self
    }

    /// Sets the sampler used for every layer.
    #[must_use]
    pub fn with_sampler(mut self, sampler: Sampler) -> Self {
        self.sampler = sampler;
        for layer in &mut self.layers {
            layer.sampler = sampler;
        }
        self
    }

    /// Returns the layer width in texels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Returns the layer height in texels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Returns the pixel encoding format.
    #[must_use]
    pub const fn format(&self) -> TextureFormat {
        self.format
    }

    /// Returns the sampler.
    #[must_use]
    pub const fn sampler(&self) -> Sampler {
        self.sampler
    }

    /// Returns the number of layers.
    #[must_use]
    pub fn layer_count(&self) -> u32 {
        #[allow(clippy::cast_possible_truncation)]
        {
            self.layers.len() as u32
        }
    }

    /// Returns the minimum mip level count shared by every layer.
    #[must_use]
    pub fn mip_level_count(&self) -> u32 {
        self.layers
            .iter()
            .map(Texture::mip_level_count)
            .min()
            .unwrap_or(1)
    }

    /// Returns layer `index`, if in bounds.
    #[must_use]
    pub fn layer(&self, index: u32) -> Option<&Texture> {
        self.layers.get(index as usize)
    }

    /// Returns all layers.
    #[must_use]
    pub fn layers(&self) -> &[Texture] {
        &self.layers
    }

    /// Returns the total byte length across every layer and mip level.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.layers.iter().map(Texture::byte_len).sum()
    }

    /// Samples `layer` (clamped to the valid range) at `uv` and `lod`.
    #[must_use]
    pub fn sample_layer(&self, layer: u32, uv: Vec2, lod: f32) -> Color {
        let clamped = (layer as usize).min(self.layers.len() - 1);
        self.layers[clamped].sample_lod(uv, lod)
    }
}

/// A six-face square RGBA8 cubemap texture, used for skyboxes.
///
/// Faces follow the standard WebGPU / OpenGL order:
/// `[+X, -X, +Y, -Y, +Z, -Z]`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cubemap {
    size: u32,
    format: TextureFormat,
    faces: [Texture; 6],
}

impl Cubemap {
    /// Creates a cubemap from six square textures in `[+X, -X, +Y, -Y, +Z, -Z]`
    /// order.
    ///
    /// # Errors
    ///
    /// Returns [`TextureError::NonSquareCubemap`] when face `0` is not square,
    /// or [`TextureError::MismatchedLayer`] when any face differs in dimensions
    /// or format.
    pub fn new(faces: [Texture; 6]) -> Result<Self, TextureError> {
        let size = faces[0].width;
        if faces[0].height != size {
            return Err(TextureError::NonSquareCubemap {
                width: faces[0].width,
                height: faces[0].height,
            });
        }
        let format = faces[0].format;
        for (index, face) in faces.iter().enumerate().skip(1) {
            if face.width != size || face.height != size || face.format != format {
                return Err(TextureError::MismatchedLayer { index });
            }
        }
        let faces = faces.map(|face| {
            let filter = face.sampler.filter;
            face.with_sampler(
                Sampler::new()
                    .with_wrap(WrapMode::ClampToEdge)
                    .with_filter(filter),
            )
        });
        Ok(Self {
            size,
            format,
            faces,
        })
    }

    /// Returns the edge length of each square face in texels.
    #[must_use]
    pub const fn size(&self) -> u32 {
        self.size
    }

    /// Returns the pixel encoding format.
    #[must_use]
    pub const fn format(&self) -> TextureFormat {
        self.format
    }

    /// Returns the six faces in `[+X, -X, +Y, -Y, +Z, -Z]` order.
    #[must_use]
    pub const fn faces(&self) -> &[Texture; 6] {
        &self.faces
    }

    /// Returns the total byte length across all six faces.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.faces.iter().map(Texture::byte_len).sum()
    }

    /// Samples the cubemap along world-space `direction`.
    ///
    /// Uses standard right-handed cube face mapping matching `wgpu` / Vulkan /
    /// OpenGL `textureSample(cube, sampler, direction)`.
    #[must_use]
    pub fn sample_direction(&self, direction: crate::math::Vec3) -> Color {
        let ax = direction.x.abs();
        let ay = direction.y.abs();
        let az = direction.z.abs();
        let (face_index, sc, tc, ma) = if ax >= ay && ax >= az {
            if direction.x >= 0.0 {
                (0usize, -direction.z, -direction.y, ax)
            } else {
                (1usize, direction.z, -direction.y, ax)
            }
        } else if ay >= ax && ay >= az {
            if direction.y >= 0.0 {
                (2usize, direction.x, direction.z, ay)
            } else {
                (3usize, direction.x, -direction.z, ay)
            }
        } else if direction.z >= 0.0 {
            (4usize, direction.x, -direction.y, az)
        } else {
            (5usize, -direction.x, -direction.y, az)
        };
        if ma <= 1.0e-8 {
            return self.faces[0].sample(Vec2::new(0.5, 0.5));
        }
        let u = f32::midpoint(sc / ma, 1.0);
        let v = f32::midpoint(tc / ma, 1.0);
        self.faces[face_index].sample(Vec2::new(u, v))
    }
}

fn build_mip_chain(width: u32, height: u32, format: TextureFormat, base: &[u8]) -> Vec<MipLevel> {
    let mut levels = Vec::new();
    let mut prev_w = width;
    let mut prev_h = height;
    let mut prev_pixels = base;

    while prev_w > 1 || prev_h > 1 {
        let next_w = (prev_w / 2).max(1);
        let next_h = (prev_h / 2).max(1);
        let mut next_pixels = vec![0u8; next_w as usize * next_h as usize * 4];
        for y in 0..next_h {
            let sy0 = (y * 2).min(prev_h - 1);
            let sy1 = (sy0 + 1).min(prev_h - 1);
            for x in 0..next_w {
                let sx0 = (x * 2).min(prev_w - 1);
                let sx1 = (sx0 + 1).min(prev_w - 1);
                let c00 = read_texel(prev_w, format, prev_pixels, sx0, sy0);
                let c10 = read_texel(prev_w, format, prev_pixels, sx1, sy0);
                let c01 = read_texel(prev_w, format, prev_pixels, sx0, sy1);
                let c11 = read_texel(prev_w, format, prev_pixels, sx1, sy1);
                let avg = Color::linear_rgba(
                    (c00.red + c10.red + c01.red + c11.red) * 0.25,
                    (c00.green + c10.green + c01.green + c11.green) * 0.25,
                    (c00.blue + c10.blue + c01.blue + c11.blue) * 0.25,
                    (c00.alpha + c10.alpha + c01.alpha + c11.alpha) * 0.25,
                );
                let encoded = match format {
                    TextureFormat::Rgba8Srgb => avg.to_srgb8(),
                    TextureFormat::Rgba8Linear =>
                    {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        [
                            (avg.red.clamp(0.0, 1.0) * 255.0).round() as u8,
                            (avg.green.clamp(0.0, 1.0) * 255.0).round() as u8,
                            (avg.blue.clamp(0.0, 1.0) * 255.0).round() as u8,
                            (avg.alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
                        ]
                    }
                };
                let dst = (y as usize * next_w as usize + x as usize) * 4;
                next_pixels[dst..dst + 4].copy_from_slice(&encoded);
            }
        }
        levels.push(MipLevel {
            width: next_w,
            height: next_h,
            pixels: next_pixels,
        });
        prev_w = next_w;
        prev_h = next_h;
        prev_pixels = &levels.last().expect("mip level just pushed").pixels;
    }
    levels
}

fn read_texel(width: u32, format: TextureFormat, pixels: &[u8], x: u32, y: u32) -> Color {
    let start = (y as usize * width as usize + x as usize) * 4;
    let red = pixels[start];
    let green = pixels[start + 1];
    let blue = pixels[start + 2];
    let alpha = pixels[start + 3];
    match format {
        TextureFormat::Rgba8Srgb => Color::from_srgb8(red, green, blue, alpha),
        TextureFormat::Rgba8Linear => Color::linear_rgba(
            f32::from(red) / 255.0,
            f32::from(green) / 255.0,
            f32::from(blue) / 255.0,
            f32::from(alpha) / 255.0,
        ),
    }
}

fn sample_plane(
    width: u32,
    height: u32,
    format: TextureFormat,
    pixels: &[u8],
    sampler: Sampler,
    uv: Vec2,
) -> Color {
    let u = wrap_coord(uv.x, sampler.wrap_u);
    let v = wrap_coord(uv.y, sampler.wrap_v);
    match sampler.filter {
        FilterMode::Nearest => {
            let x = coord_to_nearest_texel(u, width);
            let y = coord_to_nearest_texel(v, height);
            read_texel(width, format, pixels, x, y)
        }
        FilterMode::Linear => {
            #[allow(clippy::cast_precision_loss)]
            let fx = u * width as f32 - 0.5;
            #[allow(clippy::cast_precision_loss)]
            let fy = v * height as f32 - 0.5;
            let x0_f = fx.floor();
            let y0_f = fy.floor();
            let tx = fx - x0_f;
            let ty = fy - y0_f;

            #[allow(clippy::cast_possible_truncation)]
            let x0 = wrap_texel_index(x0_f as i64, width, sampler.wrap_u);
            #[allow(clippy::cast_possible_truncation)]
            let x1 = wrap_texel_index(x0_f as i64 + 1, width, sampler.wrap_u);
            #[allow(clippy::cast_possible_truncation)]
            let y0 = wrap_texel_index(y0_f as i64, height, sampler.wrap_v);
            #[allow(clippy::cast_possible_truncation)]
            let y1 = wrap_texel_index(y0_f as i64 + 1, height, sampler.wrap_v);

            let c00 = read_texel(width, format, pixels, x0, y0);
            let c10 = read_texel(width, format, pixels, x1, y0);
            let c01 = read_texel(width, format, pixels, x0, y1);
            let c11 = read_texel(width, format, pixels, x1, y1);

            let top = lerp_color(c00, c10, tx);
            let bottom = lerp_color(c01, c11, tx);
            lerp_color(top, bottom, ty)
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
