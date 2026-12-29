//! Colors, materials, lights, instances, and the scene container.

/// Resolution of the directional shadow map, shared by every backend.
pub const SHADOW_MAP_SIZE: u32 = 1024;

/// Maximum number of cascades supported for directional shadow mapping.
pub const MAX_SHADOW_CASCADES: usize = 4;

/// Constant depth bias subtracted from the receiver depth before the shadow
/// comparison, in normalized `0.0..=1.0` light clip depth. Shared by every
/// backend so the CPU reference and GPU images agree.
pub const SHADOW_DEPTH_BIAS: f32 = 0.0025;

use std::sync::Arc;

use crate::camera::Camera;
use crate::math::{Mat4, Transform, Vec2, Vec3};
use crate::mesh::Mesh;
use crate::texture::{Cubemap, Texture, TextureArray};

/// A linear RGB color with alpha.
///
/// The renderer shades in linear space and converts to sRGB when it writes a
/// frame. [`Color::from_srgb8`] and [`Color::to_srgb8`] are the boundary for
/// colors authored as 8-bit sRGB values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    /// Linear red component.
    pub red: f32,
    /// Linear green component.
    pub green: f32,
    /// Linear blue component.
    pub blue: f32,
    /// Linear alpha component.
    pub alpha: f32,
}

impl Color {
    /// Opaque white.
    pub const WHITE: Self = Self::linear_rgba(1.0, 1.0, 1.0, 1.0);

    /// Opaque black.
    pub const BLACK: Self = Self::linear_rgba(0.0, 0.0, 0.0, 1.0);

    /// Transparent black.
    pub const TRANSPARENT: Self = Self::linear_rgba(0.0, 0.0, 0.0, 0.0);

    /// Creates an opaque linear color.
    #[must_use]
    pub const fn linear_rgb(red: f32, green: f32, blue: f32) -> Self {
        Self::linear_rgba(red, green, blue, 1.0)
    }

    /// Creates a linear color with alpha.
    #[must_use]
    pub const fn linear_rgba(red: f32, green: f32, blue: f32, alpha: f32) -> Self {
        Self {
            red,
            green,
            blue,
            alpha,
        }
    }

    /// Converts an 8-bit sRGB color to linear components.
    #[must_use]
    pub fn from_srgb8(red: u8, green: u8, blue: u8, alpha: u8) -> Self {
        Self {
            red: srgb_to_linear(red),
            green: srgb_to_linear(green),
            blue: srgb_to_linear(blue),
            alpha: f32::from(alpha) / 255.0,
        }
    }

    /// Converts this linear color to unpremultiplied 8-bit sRGB.
    #[must_use]
    pub fn to_srgb8(self) -> [u8; 4] {
        [
            linear_to_srgb(self.red),
            linear_to_srgb(self.green),
            linear_to_srgb(self.blue),
            linear_to_unorm8(self.alpha),
        ]
    }

    /// Returns the component-wise product of two colors.
    #[must_use]
    pub fn multiply(self, other: Self) -> Self {
        Self {
            red: self.red * other.red,
            green: self.green * other.green,
            blue: self.blue * other.blue,
            alpha: self.alpha * other.alpha,
        }
    }

    /// Returns the color with components clamped to `0.0..=1.0`.
    #[must_use]
    pub fn clamped(self) -> Self {
        Self {
            red: self.red.clamp(0.0, 1.0),
            green: self.green.clamp(0.0, 1.0),
            blue: self.blue.clamp(0.0, 1.0),
            alpha: self.alpha.clamp(0.0, 1.0),
        }
    }

    /// Returns whether every component is finite.
    #[must_use]
    pub fn is_finite(self) -> bool {
        self.red.is_finite()
            && self.green.is_finite()
            && self.blue.is_finite()
            && self.alpha.is_finite()
    }
}

impl Default for Color {
    fn default() -> Self {
        Self::WHITE
    }
}

fn srgb_to_linear(channel: u8) -> f32 {
    let value = f32::from(channel) / 255.0;
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(value: f32) -> u8 {
    // Encoding every shaded pixel with `powf` dominates the rasterizer's frame
    // time. A small table sampled on the unit interval reproduces the exact
    // 8-bit round trip for every `from_srgb8` color while turning three
    // transcendental calls per pixel into three lookups.
    const LUT_SIZE: usize = 4096;

    static LUT: std::sync::OnceLock<[u8; LUT_SIZE]> = std::sync::OnceLock::new();
    let table = LUT.get_or_init(|| {
        core::array::from_fn(|index| {
            #[allow(clippy::cast_precision_loss)]
            let linear = index as f32 / (LUT_SIZE - 1) as f32;
            linear_to_srgb_exact(linear)
        })
    });

    let value = value.clamp(0.0, 1.0);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let index = (value * (LUT_SIZE - 1) as f32).round() as usize;
    table[index.min(LUT_SIZE - 1)]
}

fn linear_to_srgb_exact(value: f32) -> u8 {
    let value = value.clamp(0.0, 1.0);
    let encoded = if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    };
    linear_to_unorm8(encoded)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn linear_to_unorm8(value: f32) -> u8 {
    let scaled = (value.clamp(0.0, 1.0) * 255.0).round();
    scaled as u8
}

/// How a [`Material`] handles fragment alpha.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum AlphaMode {
    /// Fully opaque: writes depth and ignores alpha blending.
    #[default]
    Opaque,
    /// Alpha cutout: fragments with `alpha < cutoff` are discarded; passing
    /// fragments render opaquely and write depth.
    Mask {
        /// Threshold in `0.0..=1.0` below which fragments are discarded.
        cutoff: f32,
    },
    /// Straight-alpha blending in a back-to-front sorted pass after opaque
    /// geometry, with depth testing on and depth writes off.
    Blend,
}

/// How a [`Material`] computes surface lighting.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ShadingMode {
    /// Diffuse Lambert shading across ambient, directional, point, and spot
    /// lights (plus optional shadow map and `emissive`), without specular
    /// highlights.
    #[default]
    Lambert,
    /// Cook-Torrance GGX physically based shading (metallic, roughness,
    /// emissive) across all scene lights and optional shadow map.
    Pbr,
    /// Unlit surface: multiplies `base_color`, `vertex.color`, and the
    /// base-color texture, adds `emissive`, and applies scene fog. Skips all
    /// dynamic lights and shadow-map sampling.
    Unlit,
    /// Baked vertex lighting for voxel worlds and pre-lit geometry: treats
    /// `vertex.color` as precomputed light (e.g. sky/torch light and vertex
    /// AO), skips all dynamic directional/point/spot light loops and specular
    /// shading, optionally attenuates by the directional shadow map toward
    /// `scene.ambient()` when `receive_shadows` is enabled, adds `emissive`,
    /// and applies scene fog.
    Baked,
}

/// How a surface responds to light.
///
/// The defaults keep the classic Lambert path: with zero metallic, full
/// roughness, and no emissive the material shades exactly like a plain
/// diffuse surface. Setting [`Self::with_metallic`], [`Self::with_roughness`],
/// or [`Self::with_emissive`] opts into the Cook-Torrance specular path unless
/// an explicit [`ShadingMode`] is selected with [`Self::with_shading_mode`].
#[derive(Clone, Debug, PartialEq)]
pub struct Material {
    base_color: Color,
    base_color_texture: Option<Arc<Texture>>,
    base_color_texture_array: Option<Arc<TextureArray>>,
    metallic: f32,
    roughness: f32,
    emissive: Color,
    alpha_mode: AlphaMode,
    shading_mode: Option<ShadingMode>,
    double_sided: bool,
    cast_shadows: bool,
    receive_shadows: bool,
    uv_offset: Vec2,
    uv_scale: Vec2,
    uv_scroll: Vec2,
    sway_amplitude: f32,
    sway_frequency: f32,
}

impl Material {
    /// Creates a lit, single-sided Lambert material with `base_color`.
    ///
    /// When `base_color.alpha < 1.0`, the material defaults to
    /// [`AlphaMode::Blend`]; otherwise it uses [`AlphaMode::Opaque`].
    #[must_use]
    pub const fn new(base_color: Color) -> Self {
        let alpha_mode = if base_color.alpha < 1.0 {
            AlphaMode::Blend
        } else {
            AlphaMode::Opaque
        };
        Self {
            base_color,
            base_color_texture: None,
            base_color_texture_array: None,
            metallic: 0.0,
            roughness: 1.0,
            emissive: Color::BLACK,
            alpha_mode,
            shading_mode: None,
            double_sided: false,
            cast_shadows: true,
            receive_shadows: true,
            uv_offset: Vec2::ZERO,
            uv_scale: Vec2::new(1.0, 1.0),
            uv_scroll: Vec2::ZERO,
            sway_amplitude: 0.0,
            sway_frequency: 0.0,
        }
    }

    /// Creates a material configured for [`ShadingMode::Baked`] vertex lighting
    /// (ideal for voxel chunks with precomputed sky/torch light and AO in
    /// `Vertex::color`).
    #[must_use]
    pub const fn baked(base_color: Color) -> Self {
        Self::new(base_color).with_shading_mode(ShadingMode::Baked)
    }

    /// Returns this material with a metallic factor in `0.0..=1.0`.
    ///
    /// Non-finite values panic; finite values are clamped. Metals tint their
    /// specular highlight with the base color and lose diffuse response.
    ///
    /// # Panics
    ///
    /// Panics when `metallic` is not finite.
    #[must_use]
    pub fn with_metallic(mut self, metallic: f32) -> Self {
        assert!(metallic.is_finite(), "metallic must be finite");
        self.metallic = metallic.clamp(0.0, 1.0);
        self
    }

    /// Returns this material with a roughness factor in `0.0..=1.0`.
    ///
    /// Non-finite values panic; finite values are clamped. The renderer floors
    /// roughness at `0.05` while shading so highlights stay stable.
    ///
    /// # Panics
    ///
    /// Panics when `roughness` is not finite.
    #[must_use]
    pub fn with_roughness(mut self, roughness: f32) -> Self {
        assert!(roughness.is_finite(), "roughness must be finite");
        self.roughness = roughness.clamp(0.0, 1.0);
        self
    }

    /// Returns this material with an emissive color added after lighting.
    ///
    /// Emissive light is not clamped by the renderer, so values above `1.0`
    /// saturate when the frame is encoded. Setting a non-black emissive opts
    /// the material into the specular shading path.
    #[must_use]
    pub const fn with_emissive(mut self, emissive: Color) -> Self {
        self.emissive = emissive;
        self
    }

    /// Returns this material with an optional base-color texture multiplied with
    /// [`Self::base_color`]. Clears any attached [`TextureArray`].
    #[must_use]
    pub fn with_base_color_texture(mut self, texture: Arc<Texture>) -> Self {
        self.base_color_texture = Some(texture);
        self.base_color_texture_array = None;
        self
    }

    /// Returns this material with a [`TextureArray`] sampled by each vertex's
    /// [`crate::Vertex::texture_layer`]. Clears any single 2D base-color texture.
    #[must_use]
    pub fn with_base_color_texture_array(mut self, array: Arc<TextureArray>) -> Self {
        self.base_color_texture_array = Some(array);
        self.base_color_texture = None;
        self
    }

    /// Returns this material with an explicit [`ShadingMode`].
    ///
    /// Use [`ShadingMode::Baked`] for voxel/chunk geometry with precomputed
    /// vertex lighting, [`ShadingMode::Lambert`] to force diffuse-only shading
    /// without specular highlights, [`ShadingMode::Unlit`] to skip all lighting
    /// and shadows, or [`ShadingMode::Pbr`] for Cook-Torrance GGX shading.
    #[must_use]
    pub const fn with_shading_mode(mut self, mode: ShadingMode) -> Self {
        self.shading_mode = Some(mode);
        self
    }

    /// Returns this material with lighting enabled or disabled.
    ///
    /// An unlit material writes its base color directly and ignores ambient,
    /// dynamic lights, and shadow maps (fog still applies). Equivalent to
    /// `with_shading_mode(ShadingMode::Unlit)` when `unlit` is `true`.
    #[must_use]
    pub fn with_unlit(mut self, unlit: bool) -> Self {
        if unlit {
            self.shading_mode = Some(ShadingMode::Unlit);
        } else if self.shading_mode == Some(ShadingMode::Unlit) {
            self.shading_mode = None;
        }
        self
    }

    /// Returns this material with an explicit [`AlphaMode`].
    ///
    /// # Panics
    ///
    /// Panics when `AlphaMode::Mask { cutoff }` has a non-finite cutoff.
    #[must_use]
    pub fn with_alpha_mode(mut self, mode: AlphaMode) -> Self {
        self.alpha_mode = match mode {
            AlphaMode::Mask { cutoff } => {
                assert!(cutoff.is_finite(), "alpha cutoff must be finite");
                AlphaMode::Mask {
                    cutoff: cutoff.clamp(0.0, 1.0),
                }
            }
            other => other,
        };
        self
    }

    /// Enables alpha cutout (`AlphaMode::Mask`) with `cutoff` clamped to
    /// `0.0..=1.0`.
    ///
    /// # Panics
    ///
    /// Panics when `cutoff` is not finite.
    #[must_use]
    pub fn with_alpha_cutoff(self, cutoff: f32) -> Self {
        self.with_alpha_mode(AlphaMode::Mask { cutoff })
    }

    /// Returns this material with back-face culling enabled or disabled.
    ///
    /// Double-sided materials flip the interpolated normal when the viewer sees
    /// the back side, so both faces receive plausible lighting.
    #[must_use]
    pub fn with_double_sided(mut self, double_sided: bool) -> Self {
        self.double_sided = double_sided;
        self
    }

    /// Returns this material with shadow casting enabled or disabled.
    ///
    /// Enabled by default. Set to `false` for glass, water, particles, or
    /// effects that should not write into the directional shadow map. Note that
    /// transparent (`AlphaMode::Blend`) materials never cast opaque shadows.
    #[must_use]
    pub const fn with_cast_shadows(mut self, cast_shadows: bool) -> Self {
        self.cast_shadows = cast_shadows;
        self
    }

    /// Returns this material with shadow receiving enabled or disabled.
    ///
    /// Enabled by default. Set to `false` to skip shadow-map sampling for this
    /// material even when scene shadows are enabled.
    #[must_use]
    pub const fn with_receive_shadows(mut self, receive_shadows: bool) -> Self {
        self.receive_shadows = receive_shadows;
        self
    }

    /// Returns this material with a static UV offset added after scaling.
    ///
    /// # Panics
    ///
    /// Panics when `offset` is not finite.
    #[must_use]
    pub fn with_uv_offset(mut self, offset: Vec2) -> Self {
        assert!(offset.is_finite(), "uv offset must be finite");
        self.uv_offset = offset;
        self
    }

    /// Returns this material with a UV scale factor applied to vertex UVs.
    ///
    /// # Panics
    ///
    /// Panics when `scale` is not finite.
    #[must_use]
    pub fn with_uv_scale(mut self, scale: Vec2) -> Self {
        assert!(scale.is_finite(), "uv scale must be finite");
        self.uv_scale = scale;
        self
    }

    /// Returns this material with a UV scroll velocity in UV units per second,
    /// driven by [`Scene::time`]. Useful for flowing water, lava, and portals.
    ///
    /// # Panics
    ///
    /// Panics when `scroll` is not finite.
    #[must_use]
    pub fn with_uv_scroll(mut self, scroll: Vec2) -> Self {
        assert!(scroll.is_finite(), "uv scroll must be finite");
        self.uv_scroll = scroll;
        self
    }

    /// Returns this material with wind-like vertex sway driven by
    /// [`Scene::time`]. Useful for swaying foliage, grass, crops, and water
    /// ripples without rebuilding meshes.
    ///
    /// # Panics
    ///
    /// Panics when `amplitude` or `frequency` is not finite or negative.
    #[must_use]
    pub fn with_sway(mut self, amplitude: f32, frequency: f32) -> Self {
        assert!(
            amplitude.is_finite() && amplitude >= 0.0,
            "sway amplitude must be finite and non-negative"
        );
        assert!(
            frequency.is_finite() && frequency >= 0.0,
            "sway frequency must be finite and non-negative"
        );
        self.sway_amplitude = amplitude;
        self.sway_frequency = frequency;
        self
    }

    /// Returns the base color.
    #[must_use]
    pub const fn base_color(&self) -> Color {
        self.base_color
    }

    /// Returns the base-color texture, if one is attached.
    #[must_use]
    pub const fn base_color_texture(&self) -> Option<&Arc<Texture>> {
        self.base_color_texture.as_ref()
    }

    /// Returns the base-color texture array, if one is attached.
    #[must_use]
    pub const fn base_color_texture_array(&self) -> Option<&Arc<TextureArray>> {
        self.base_color_texture_array.as_ref()
    }

    /// Returns the metallic factor.
    #[must_use]
    pub const fn metallic(&self) -> f32 {
        self.metallic
    }

    /// Returns the roughness factor.
    #[must_use]
    pub const fn roughness(&self) -> f32 {
        self.roughness
    }

    /// Returns the emissive color.
    #[must_use]
    pub const fn emissive(&self) -> Color {
        self.emissive
    }

    /// Returns the effective [`ShadingMode`] for this material.
    ///
    /// When no explicit mode was set via [`Self::with_shading_mode`] or
    /// [`Self::with_unlit`], defaults to [`ShadingMode::Lambert`] when metallic
    /// is zero, roughness is one, and emissive is black, and [`ShadingMode::Pbr`]
    /// otherwise.
    #[must_use]
    pub fn shading_mode(&self) -> ShadingMode {
        if let Some(mode) = self.shading_mode {
            mode
        } else if self.metallic == 0.0 && self.roughness >= 1.0 && self.emissive == Color::BLACK {
            ShadingMode::Lambert
        } else {
            ShadingMode::Pbr
        }
    }

    /// Returns whether this material shades on the cheap Lambert path.
    #[must_use]
    pub fn is_lambert(&self) -> bool {
        self.shading_mode() == ShadingMode::Lambert
    }

    /// Returns whether lighting is disabled ([`ShadingMode::Unlit`]).
    #[must_use]
    pub fn is_unlit(&self) -> bool {
        self.shading_mode() == ShadingMode::Unlit
    }

    /// Returns whether back faces are rendered.
    #[must_use]
    pub const fn is_double_sided(&self) -> bool {
        self.double_sided
    }

    /// Returns whether this material allows shadow casting.
    #[must_use]
    pub const fn casts_shadows(&self) -> bool {
        self.cast_shadows
    }

    /// Returns whether this material receives directional shadows.
    #[must_use]
    pub const fn receives_shadows(&self) -> bool {
        self.receive_shadows
    }

    /// Returns the static UV offset.
    #[must_use]
    pub const fn uv_offset(&self) -> Vec2 {
        self.uv_offset
    }

    /// Returns the UV scale factor.
    #[must_use]
    pub const fn uv_scale(&self) -> Vec2 {
        self.uv_scale
    }

    /// Returns the UV scroll velocity in UV units per second.
    #[must_use]
    pub const fn uv_scroll(&self) -> Vec2 {
        self.uv_scroll
    }

    /// Returns the vertex sway amplitude in world units (`0.0` = disabled).
    #[must_use]
    pub const fn sway_amplitude(&self) -> f32 {
        self.sway_amplitude
    }

    /// Returns the vertex sway angular frequency in radians per second.
    #[must_use]
    pub const fn sway_frequency(&self) -> f32 {
        self.sway_frequency
    }

    /// Computes the animated UV coordinate for `uv` at `time` seconds.
    #[must_use]
    pub fn effective_uv(&self, uv: Vec2, time: f32) -> Vec2 {
        Vec2::new(
            uv.x * self.uv_scale.x + self.uv_offset.x + self.uv_scroll.x * time,
            uv.y * self.uv_scale.y + self.uv_offset.y + self.uv_scroll.y * time,
        )
    }

    /// Applies world-space wind sway to `world_pos` at `time` seconds.
    #[must_use]
    pub fn apply_sway(&self, world_pos: Vec3, time: f32) -> Vec3 {
        if self.sway_amplitude <= 0.0 {
            return world_pos;
        }
        let phase = world_pos.x * 0.7 + world_pos.z * 0.9 + time * self.sway_frequency;
        Vec3::new(
            world_pos.x + phase.sin() * self.sway_amplitude,
            world_pos.y,
            world_pos.z + (phase * 0.85).cos() * self.sway_amplitude * 0.7,
        )
    }

    /// Returns the material's [`AlphaMode`].
    #[must_use]
    pub const fn alpha_mode(&self) -> AlphaMode {
        self.alpha_mode
    }

    /// Returns the alpha cutout threshold when [`Self::alpha_mode`] is
    /// [`AlphaMode::Mask`].
    #[must_use]
    pub const fn alpha_cutoff(&self) -> Option<f32> {
        match self.alpha_mode {
            AlphaMode::Mask { cutoff } => Some(cutoff),
            AlphaMode::Opaque | AlphaMode::Blend => None,
        }
    }

    /// Returns whether this material renders in the sorted transparent pass.
    #[must_use]
    pub const fn is_transparent(&self) -> bool {
        matches!(self.alpha_mode, AlphaMode::Blend)
    }
}

impl Default for Material {
    fn default() -> Self {
        Self::new(Color::WHITE)
    }
}

/// A directional light, such as the sun.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DirectionalLight {
    direction: Vec3,
    color: Color,
    intensity: f32,
}

impl DirectionalLight {
    /// Creates a white light with intensity `1.0`.
    ///
    /// `direction` points from the surface toward the light and is normalized
    /// when the renderer uses it.
    #[must_use]
    pub const fn new(direction: Vec3, color: Color) -> Self {
        Self {
            direction,
            color,
            intensity: 1.0,
        }
    }

    /// Returns this light with a new intensity.
    ///
    /// # Panics
    ///
    /// Panics when `intensity` is not finite and non-negative.
    #[must_use]
    pub fn with_intensity(mut self, intensity: f32) -> Self {
        assert!(
            intensity.is_finite() && intensity >= 0.0,
            "light intensity must be finite and non-negative"
        );
        self.intensity = intensity;
        self
    }

    /// Returns the direction toward the light.
    #[must_use]
    pub const fn direction(self) -> Vec3 {
        self.direction
    }

    /// Returns the light color.
    #[must_use]
    pub const fn color(self) -> Color {
        self.color
    }

    /// Returns the light intensity.
    #[must_use]
    pub const fn intensity(self) -> f32 {
        self.intensity
    }
}

impl Default for DirectionalLight {
    fn default() -> Self {
        Self::new(Vec3::new(0.45, 0.8, 0.55), Color::WHITE)
    }
}

/// An omnidirectional point light with a finite range.
///
/// Attenuation is inverse-square, softened near the light and windowed
/// smoothly to zero at [`Self::range`]: a light never contributes past its
/// range, and its intensity stays bounded at the source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointLight {
    position: Vec3,
    color: Color,
    intensity: f32,
    range: f32,
}

impl PointLight {
    /// Creates a white point light with intensity `1.0` and range `10.0`.
    #[must_use]
    pub const fn new(position: Vec3, color: Color) -> Self {
        Self {
            position,
            color,
            intensity: 1.0,
            range: 10.0,
        }
    }

    /// Returns this light with a new intensity.
    ///
    /// # Panics
    ///
    /// Panics when `intensity` is not finite and non-negative.
    #[must_use]
    pub fn with_intensity(mut self, intensity: f32) -> Self {
        assert!(
            intensity.is_finite() && intensity >= 0.0,
            "light intensity must be finite and non-negative"
        );
        self.intensity = intensity;
        self
    }

    /// Returns this light with a new attenuation range in world units.
    ///
    /// # Panics
    ///
    /// Panics when `range` is not finite and positive.
    #[must_use]
    pub fn with_range(mut self, range: f32) -> Self {
        assert!(
            range.is_finite() && range > 0.0,
            "light range must be finite and positive"
        );
        self.range = range;
        self
    }

    /// Returns the light position in world space.
    #[must_use]
    pub const fn position(self) -> Vec3 {
        self.position
    }

    /// Returns the light color.
    #[must_use]
    pub const fn color(self) -> Color {
        self.color
    }

    /// Returns the light intensity.
    #[must_use]
    pub const fn intensity(self) -> f32 {
        self.intensity
    }

    /// Returns the attenuation range.
    #[must_use]
    pub const fn range(self) -> f32 {
        self.range
    }
}

/// A cone-shaped spot light with a finite range.
///
/// `direction` is the aim of the beam: light travels from [`Self::position`]
/// along it. The cone is fully bright inside `inner_angle` and fades smoothly
/// to zero at `outer_angle`; both are half-angles in radians measured from the
/// aim axis. Range attenuation matches [`PointLight`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpotLight {
    position: Vec3,
    direction: Vec3,
    color: Color,
    intensity: f32,
    range: f32,
    inner_angle: f32,
    outer_angle: f32,
}

impl SpotLight {
    /// Creates a white spot light with intensity `1.0`, range `10.0`, and a
    /// cone from `0.3` to `0.5` radians.
    ///
    /// `direction` is normalized when the renderer uses it.
    #[must_use]
    pub const fn new(position: Vec3, direction: Vec3, color: Color) -> Self {
        Self {
            position,
            direction,
            color,
            intensity: 1.0,
            range: 10.0,
            inner_angle: 0.3,
            outer_angle: 0.5,
        }
    }

    /// Returns this light with a new intensity.
    ///
    /// # Panics
    ///
    /// Panics when `intensity` is not finite and non-negative.
    #[must_use]
    pub fn with_intensity(mut self, intensity: f32) -> Self {
        assert!(
            intensity.is_finite() && intensity >= 0.0,
            "light intensity must be finite and non-negative"
        );
        self.intensity = intensity;
        self
    }

    /// Returns this light with a new attenuation range in world units.
    ///
    /// # Panics
    ///
    /// Panics when `range` is not finite and positive.
    #[must_use]
    pub fn with_range(mut self, range: f32) -> Self {
        assert!(
            range.is_finite() && range > 0.0,
            "light range must be finite and positive"
        );
        self.range = range;
        self
    }

    /// Returns this light with new cone half-angles in radians.
    ///
    /// # Panics
    ///
    /// Panics when the angles are not finite or do not satisfy
    /// `0 < inner <= outer <= pi / 2`.
    #[must_use]
    pub fn with_cone(mut self, inner: f32, outer: f32) -> Self {
        assert!(
            inner.is_finite()
                && outer.is_finite()
                && inner > 0.0
                && inner <= outer
                && outer <= core::f32::consts::FRAC_PI_2,
            "spot cone angles must satisfy 0 < inner <= outer <= pi / 2"
        );
        self.inner_angle = inner;
        self.outer_angle = outer;
        self
    }

    /// Returns the light position in world space.
    #[must_use]
    pub const fn position(self) -> Vec3 {
        self.position
    }

    /// Returns the beam aim direction.
    #[must_use]
    pub const fn direction(self) -> Vec3 {
        self.direction
    }

    /// Returns the light color.
    #[must_use]
    pub const fn color(self) -> Color {
        self.color
    }

    /// Returns the light intensity.
    #[must_use]
    pub const fn intensity(self) -> f32 {
        self.intensity
    }

    /// Returns the attenuation range.
    #[must_use]
    pub const fn range(self) -> f32 {
        self.range
    }

    /// Returns the fully-bright inner cone half-angle in radians.
    #[must_use]
    pub const fn inner_angle(self) -> f32 {
        self.inner_angle
    }

    /// Returns the outer cone half-angle in radians.
    #[must_use]
    pub const fn outer_angle(self) -> f32 {
        self.outer_angle
    }
}

/// How fog density grows with distance from the camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FogMode {
    /// Fog starts at `start` and reaches full density at `end`.
    Linear {
        /// Distance where fog begins.
        start: f32,
        /// Distance where fog is fully opaque.
        end: f32,
    },
    /// Fog approaches full density exponentially: `1 - exp(-density * d)`.
    Exponential {
        /// Density per world unit.
        density: f32,
    },
}

/// Distance fog blended over every shaded surface, including unlit ones.
///
/// Fog mixes the surface color toward [`Fog::color`] in linear space before
/// the frame is encoded, so it reads as atmosphere rather than a tint.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fog {
    color: Color,
    mode: FogMode,
}

impl Fog {
    /// Creates linear fog between `start` and `end` world units.
    ///
    /// # Panics
    ///
    /// Panics when the distances are not finite or do not satisfy
    /// `0 <= start < end`.
    #[must_use]
    pub fn linear(color: Color, start: f32, end: f32) -> Self {
        assert!(
            start.is_finite() && end.is_finite() && start >= 0.0 && start < end,
            "linear fog must satisfy 0 <= start < end"
        );
        Self {
            color,
            mode: FogMode::Linear { start, end },
        }
    }

    /// Creates exponential fog with `density` per world unit.
    ///
    /// # Panics
    ///
    /// Panics when `density` is not finite and non-negative.
    #[must_use]
    pub fn exponential(color: Color, density: f32) -> Self {
        assert!(
            density.is_finite() && density >= 0.0,
            "fog density must be finite and non-negative"
        );
        Self {
            color,
            mode: FogMode::Exponential { density },
        }
    }

    /// Returns the fog color.
    #[must_use]
    pub const fn color(self) -> Color {
        self.color
    }

    /// Returns the fog mode.
    #[must_use]
    pub const fn mode(self) -> FogMode {
        self.mode
    }

    /// Returns the fog blend factor at `distance`, in `0.0..=1.0`.
    #[must_use]
    pub fn factor(self, distance: f32) -> f32 {
        match self.mode {
            FogMode::Linear { start, end } => ((distance - start) / (end - start)).clamp(0.0, 1.0),
            FogMode::Exponential { density } => (1.0 - (-density * distance).exp()).clamp(0.0, 1.0),
        }
    }
}

/// A stable application-assigned identifier for an [`Instance`] or [`crate::Node`].
///
/// Picking and UI signals (`CubeXView::hovered`, `CubeXView::clicked`) report
/// this identifier so callers can identify scene objects across rebuilds
/// without relying on vector indices.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct InstanceId(u64);

impl InstanceId {
    /// Creates an identifier from a raw `u64`.
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the underlying `u64`.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// One mesh placed in a scene.
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    id: Option<InstanceId>,
    mesh: Arc<Mesh>,
    transform: Transform,
    material: Material,
    cast_shadows: bool,
    receive_shadows: bool,
}

impl Instance {
    /// Creates an instance at the identity transform.
    #[must_use]
    pub fn new(mesh: Mesh, material: Material) -> Self {
        Self {
            id: None,
            mesh: Arc::new(mesh),
            transform: Transform::IDENTITY,
            material,
            cast_shadows: true,
            receive_shadows: true,
        }
    }

    /// Creates an instance from a shared mesh.
    #[must_use]
    pub fn from_shared(mesh: Arc<Mesh>, material: Material) -> Self {
        Self {
            id: None,
            mesh,
            transform: Transform::IDENTITY,
            material,
            cast_shadows: true,
            receive_shadows: true,
        }
    }

    /// Returns this instance with a stable [`InstanceId`].
    #[must_use]
    pub const fn with_id(mut self, id: InstanceId) -> Self {
        self.id = Some(id);
        self
    }

    /// Returns this instance with a different transform.
    #[must_use]
    pub const fn with_transform(mut self, transform: Transform) -> Self {
        self.transform = transform;
        self
    }

    /// Returns this instance with a different material.
    #[must_use]
    pub fn with_material(mut self, material: Material) -> Self {
        self.material = material;
        self
    }

    /// Returns this instance with shadow casting enabled or disabled.
    ///
    /// Enabled by default. An instance casts shadows only when both the
    /// instance and its material allow shadow casting and the material is not
    /// [`AlphaMode::Blend`].
    #[must_use]
    pub const fn with_cast_shadows(mut self, cast_shadows: bool) -> Self {
        self.cast_shadows = cast_shadows;
        self
    }

    /// Returns this instance with shadow receiving enabled or disabled.
    ///
    /// Enabled by default. An instance receives shadows only when both the
    /// instance and its material allow receiving shadows.
    #[must_use]
    pub const fn with_receive_shadows(mut self, receive_shadows: bool) -> Self {
        self.receive_shadows = receive_shadows;
        self
    }

    /// Returns the stable identifier, if one was assigned.
    #[must_use]
    pub const fn id(&self) -> Option<InstanceId> {
        self.id
    }

    /// Sets or clears the stable identifier.
    pub const fn set_id(&mut self, id: Option<InstanceId>) {
        self.id = id;
    }

    /// Returns the mesh.
    #[must_use]
    pub fn mesh(&self) -> &Mesh {
        &self.mesh
    }

    /// Returns the shared mesh handle.
    #[must_use]
    pub const fn shared_mesh(&self) -> &Arc<Mesh> {
        &self.mesh
    }

    /// Returns the transform.
    #[must_use]
    pub const fn transform(&self) -> Transform {
        self.transform
    }

    /// Returns the material.
    #[must_use]
    pub const fn material(&self) -> &Material {
        &self.material
    }

    /// Replaces the mesh of this instance without recreating the instance.
    pub fn set_mesh(&mut self, mesh: Arc<Mesh>) {
        self.mesh = mesh;
    }

    /// Replaces the transform.
    pub const fn set_transform(&mut self, transform: Transform) {
        self.transform = transform;
    }

    /// Replaces the material.
    pub fn set_material(&mut self, material: Material) {
        self.material = material;
    }

    /// Returns whether this instance allows shadow casting.
    #[must_use]
    pub const fn casts_shadows(&self) -> bool {
        self.cast_shadows
    }

    /// Enables or disables shadow casting on this instance.
    pub const fn set_cast_shadows(&mut self, cast_shadows: bool) {
        self.cast_shadows = cast_shadows;
    }

    /// Returns whether this instance allows shadow receiving.
    #[must_use]
    pub const fn receives_shadows(&self) -> bool {
        self.receive_shadows
    }

    /// Enables or disables shadow receiving on this instance.
    pub const fn set_receive_shadows(&mut self, receive_shadows: bool) {
        self.receive_shadows = receive_shadows;
    }

    /// Returns whether this instance actually writes into the shadow map
    /// (combining instance flag, material flag, and non-transparent alpha mode).
    #[must_use]
    pub const fn effective_casts_shadows(&self) -> bool {
        self.cast_shadows && self.material.casts_shadows() && !self.material.is_transparent()
    }

    /// Returns whether this instance actually samples the shadow map
    /// (combining instance flag and material flag).
    #[must_use]
    pub const fn effective_receives_shadows(&self) -> bool {
        self.receive_shadows && self.material.receives_shadows()
    }
}

/// One 3D line segment rendered unlit with depth testing.
///
/// Useful for coordinate axes, floor grids, bounding boxes, wireframe overlays,
/// and editor selection outlines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineSegment {
    /// Start point in world space.
    pub start: Vec3,
    /// End point in world space.
    pub end: Vec3,
    /// Linear color of the segment.
    pub color: Color,
}

impl LineSegment {
    /// Creates a line segment from `start` to `end` in `color`.
    #[must_use]
    pub const fn new(start: Vec3, end: Vec3, color: Color) -> Self {
        Self { start, end, color }
    }
}

/// A collection of 3D [`LineSegment`]s with convenience constructors for axes,
/// coordinate grids, bounding boxes, and mesh wireframes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LineList {
    segments: Vec<LineSegment>,
}

impl LineList {
    /// Creates an empty line list.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            segments: Vec::new(),
        }
    }

    /// Creates a line list from existing segments.
    #[must_use]
    pub const fn from_segments(segments: Vec<LineSegment>) -> Self {
        Self { segments }
    }

    /// Appends one segment.
    pub fn push(&mut self, start: Vec3, end: Vec3, color: Color) {
        self.segments.push(LineSegment::new(start, end, color));
    }

    /// Returns the segments.
    #[must_use]
    pub fn segments(&self) -> &[LineSegment] {
        &self.segments
    }

    /// Returns whether the list has no segments.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// Iterates over the segments.
    pub fn iter(&self) -> core::iter::Copied<core::slice::Iter<'_, LineSegment>> {
        self.segments.iter().copied()
    }

    /// Consumes the list and returns its underlying segments.
    #[must_use]
    pub fn into_segments(self) -> Vec<LineSegment> {
        self.segments
    }
}

impl IntoIterator for LineList {
    type Item = LineSegment;
    type IntoIter = std::vec::IntoIter<LineSegment>;

    fn into_iter(self) -> Self::IntoIter {
        self.segments.into_iter()
    }
}

impl<'a> IntoIterator for &'a LineList {
    type Item = LineSegment;
    type IntoIter = core::iter::Copied<core::slice::Iter<'a, LineSegment>>;

    fn into_iter(self) -> Self::IntoIter {
        self.segments.iter().copied()
    }
}

impl LineList {
    /// Builds RGB world-axis segments (`+X` red, `+Y` green, `+Z` blue) of
    /// length `length` starting at the origin.
    ///
    /// # Panics
    ///
    /// Panics when `length` is not finite and positive.
    #[must_use]
    pub fn axes(length: f32) -> Self {
        assert!(
            length.is_finite() && length > 0.0,
            "axis length must be finite and positive"
        );
        Self::from_segments(vec![
            LineSegment::new(
                Vec3::ZERO,
                Vec3::new(length, 0.0, 0.0),
                Color::from_srgb8(230, 70, 70, 255),
            ),
            LineSegment::new(
                Vec3::ZERO,
                Vec3::new(0.0, length, 0.0),
                Color::from_srgb8(70, 210, 90, 255),
            ),
            LineSegment::new(
                Vec3::ZERO,
                Vec3::new(0.0, 0.0, length),
                Color::from_srgb8(70, 140, 240, 255),
            ),
        ])
    }

    /// Builds a wireframe XZ coordinate grid spanning `-size / 2..=size / 2`
    /// with `divisions` cells along each axis.
    ///
    /// # Panics
    ///
    /// Panics when `size` is not finite and positive or when `divisions` is
    /// zero.
    #[must_use]
    pub fn grid(size: f32, divisions: u32, color: Color) -> Self {
        assert!(
            size.is_finite() && size > 0.0,
            "grid size must be finite and positive"
        );
        assert!(divisions >= 1, "grid divisions must be at least 1");
        let half = size * 0.5;
        let mut list = Self::new();
        for index in 0..=divisions {
            #[allow(clippy::cast_precision_loss)]
            let t = index as f32 / divisions as f32;
            let offset = -half + t * size;
            list.push(
                Vec3::new(offset, 0.0, -half),
                Vec3::new(offset, 0.0, half),
                color,
            );
            list.push(
                Vec3::new(-half, 0.0, offset),
                Vec3::new(half, 0.0, offset),
                color,
            );
        }
        list
    }

    /// Builds the 12 edges of an axis-aligned [`crate::Bounds`] transformed by
    /// `transform`.
    #[must_use]
    pub fn bounds(bounds: crate::mesh::Bounds, transform: Transform, color: Color) -> Self {
        const EDGES: [(usize, usize); 12] = [
            (0, 1),
            (1, 2),
            (2, 3),
            (3, 0),
            (4, 5),
            (5, 6),
            (6, 7),
            (7, 4),
            (0, 4),
            (1, 5),
            (2, 6),
            (3, 7),
        ];
        let min = bounds.min;
        let max = bounds.max;
        let corners = [
            transform.transform_point(Vec3::new(min.x, min.y, min.z)),
            transform.transform_point(Vec3::new(max.x, min.y, min.z)),
            transform.transform_point(Vec3::new(max.x, max.y, min.z)),
            transform.transform_point(Vec3::new(min.x, max.y, min.z)),
            transform.transform_point(Vec3::new(min.x, min.y, max.z)),
            transform.transform_point(Vec3::new(max.x, min.y, max.z)),
            transform.transform_point(Vec3::new(max.x, max.y, max.z)),
            transform.transform_point(Vec3::new(min.x, max.y, max.z)),
        ];
        let mut list = Self::new();
        for (a, b) in EDGES {
            list.push(corners[a], corners[b], color);
        }
        list
    }

    /// Builds wireframe edges for every triangle in `mesh` transformed by
    /// `transform`.
    #[must_use]
    pub fn wireframe(mesh: &Mesh, transform: Transform, color: Color) -> Self {
        let mut list = Self::new();
        for triangle in mesh.triangles() {
            let p0 = transform.transform_point(triangle[0].position);
            let p1 = transform.transform_point(triangle[1].position);
            let p2 = transform.transform_point(triangle[2].position);
            list.push(p0, p1, color);
            list.push(p1, p2, color);
            list.push(p2, p0, color);
        }
        list
    }
}

/// How a [`Billboard`] aligns itself to the active [`Camera`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BillboardMode {
    /// Aligns both horizontal and vertical axes with the camera (smoke, sparks,
    /// debris, raindrops).
    #[default]
    Spherical,
    /// Rotates around world `+Y` to face the camera while staying upright
    /// (distant trees, flame columns, nameplates).
    CylindricalY,
}

/// A camera-facing unlit 3D sprite quad rendered with depth testing and fog.
#[derive(Clone, Debug, PartialEq)]
pub struct Billboard {
    /// World-space center of the sprite.
    pub position: Vec3,
    /// World-space width and height of the quad.
    pub size: Vec2,
    /// Linear RGBA tint multiplied with the sampled texture (if any).
    pub color: Color,
    /// Roll angle in radians around the view axis.
    pub rotation: f32,
    /// Camera-facing alignment mode.
    pub mode: BillboardMode,
    /// Optional 2D base-color texture.
    pub texture: Option<Arc<Texture>>,
    /// Optional [`TextureArray`] sampled at `texture_layer`.
    pub texture_array: Option<Arc<TextureArray>>,
    /// Layer index for `texture_array` (ignored for single 2D textures).
    pub texture_layer: u32,
    /// Top-left UV coordinate (default `(0, 0)`).
    pub uv_min: Vec2,
    /// Bottom-right UV coordinate (default `(1, 1)`).
    pub uv_max: Vec2,
    /// Fragment alpha handling (`Opaque`, `Mask`, or `Blend`).
    pub alpha_mode: AlphaMode,
}

impl Billboard {
    /// Creates a spherical billboard at `position` with `size` and `color`.
    ///
    /// Automatically selects [`AlphaMode::Blend`] when `color.alpha < 1.0`,
    /// otherwise [`AlphaMode::Opaque`].
    #[must_use]
    pub const fn new(position: Vec3, size: Vec2, color: Color) -> Self {
        let alpha_mode = if color.alpha < 1.0 {
            AlphaMode::Blend
        } else {
            AlphaMode::Opaque
        };
        Self {
            position,
            size,
            color,
            rotation: 0.0,
            mode: BillboardMode::Spherical,
            texture: None,
            texture_array: None,
            texture_layer: 0,
            uv_min: Vec2::ZERO,
            uv_max: Vec2::new(1.0, 1.0),
            alpha_mode,
        }
    }

    /// Sets the [`BillboardMode`].
    #[must_use]
    pub const fn with_mode(mut self, mode: BillboardMode) -> Self {
        self.mode = mode;
        self
    }

    /// Sets the roll angle in radians around the view axis.
    #[must_use]
    pub const fn with_rotation(mut self, rotation: f32) -> Self {
        self.rotation = rotation;
        self
    }

    /// Attaches a single 2D texture (clears any texture array).
    #[must_use]
    pub fn with_texture(mut self, texture: Arc<Texture>) -> Self {
        self.texture = Some(texture);
        self.texture_array = None;
        self
    }

    /// Attaches a [`TextureArray`] (clears any single 2D texture).
    #[must_use]
    pub fn with_texture_array(mut self, array: Arc<TextureArray>) -> Self {
        self.texture_array = Some(array);
        self.texture = None;
        self
    }

    /// Sets the texture array layer index.
    #[must_use]
    pub const fn with_texture_layer(mut self, layer: u32) -> Self {
        self.texture_layer = layer;
        self
    }

    /// Sets a sub-rectangle UV window (`uv_min` to `uv_max`) for sprite sheets.
    #[must_use]
    pub const fn with_uv_rect(mut self, uv_min: Vec2, uv_max: Vec2) -> Self {
        self.uv_min = uv_min;
        self.uv_max = uv_max;
        self
    }

    /// Sets an explicit [`AlphaMode`].
    #[must_use]
    pub const fn with_alpha_mode(mut self, alpha_mode: AlphaMode) -> Self {
        self.alpha_mode = alpha_mode;
        self
    }

    /// Enables alpha cutout (`AlphaMode::Mask`).
    ///
    /// # Panics
    ///
    /// Panics when `cutoff` is not finite.
    #[must_use]
    pub fn with_alpha_cutoff(mut self, cutoff: f32) -> Self {
        assert!(cutoff.is_finite(), "alpha cutoff must be finite");
        self.alpha_mode = AlphaMode::Mask {
            cutoff: cutoff.clamp(0.0, 1.0),
        };
        self
    }

    /// Returns whether this billboard renders in the sorted transparent pass.
    #[must_use]
    pub const fn is_transparent(&self) -> bool {
        matches!(self.alpha_mode, AlphaMode::Blend)
    }

    /// Computes the world-space `(right, up)` unit basis vectors for this
    /// billboard facing `camera` (shared by both CPU and GPU backends).
    #[must_use]
    pub fn basis(&self, camera: &Camera) -> (Vec3, Vec3) {
        let view = camera.view_matrix();
        let (base_right, base_up) = match self.mode {
            BillboardMode::Spherical => {
                let right =
                    Vec3::new(view.col(0).x, view.col(1).x, view.col(2).x).normalize_or_zero();
                let up = Vec3::new(view.col(0).y, view.col(1).y, view.col(2).y).normalize_or_zero();
                (
                    if right.length_squared() > 0.0 {
                        right
                    } else {
                        Vec3::X
                    },
                    if up.length_squared() > 0.0 {
                        up
                    } else {
                        Vec3::Y
                    },
                )
            }
            BillboardMode::CylindricalY => {
                let to_cam = Vec3::new(
                    camera.position().x - self.position.x,
                    0.0,
                    camera.position().z - self.position.z,
                )
                .normalize_or_zero();
                let forward = if to_cam.length_squared() > 0.0 {
                    to_cam
                } else {
                    Vec3::Z
                };
                let right = Vec3::Y.cross(forward).normalize_or_zero();
                (
                    if right.length_squared() > 0.0 {
                        right
                    } else {
                        Vec3::X
                    },
                    Vec3::Y,
                )
            }
        };
        if self.rotation == 0.0 {
            return (base_right, base_up);
        }
        let (sin, cos) = self.rotation.sin_cos();
        (
            base_right * cos + base_up * sin,
            base_up * cos - base_right * sin,
        )
    }

    /// Builds the world-space 4×4 model matrix mapping a unit XY quad
    /// (`[-0.5..0.5]^2`) onto this camera-facing billboard.
    #[must_use]
    pub fn model_matrix(&self, camera: &Camera) -> Mat4 {
        let (right, up) = self.basis(camera);
        let r = right * self.size.x;
        let u = up * self.size.y;
        let f = right.cross(up);
        Mat4::from_cols(
            crate::math::Vec4::new(r.x, r.y, r.z, 0.0),
            crate::math::Vec4::new(u.x, u.y, u.z, 0.0),
            crate::math::Vec4::new(f.x, f.y, f.z, 0.0),
            crate::math::Vec4::new(self.position.x, self.position.y, self.position.z, 1.0),
        )
    }
}

/// Shadow cascade configuration for directional shadow mapping.
///
/// With `cascade_count == 1` (the default), shadows use a single orthographic
/// map framing the scene bounds. Increasing `cascade_count` up to
/// [`MAX_SHADOW_CASCADES`] (4) splits the camera frustum into distance bands
/// using practical logarithmic/linear splits, giving crisp shadows near the
/// camera and broad coverage farther away.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowConfig {
    /// Number of cascades in `1..=MAX_SHADOW_CASCADES`.
    cascade_count: u32,
    /// Maximum view-space distance covered by cascaded shadows.
    max_distance: f32,
    /// Blend between linear (`0.0`) and logarithmic (`1.0`) cascade splits.
    split_lambda: f32,
}

impl Default for ShadowConfig {
    fn default() -> Self {
        Self {
            cascade_count: 1,
            max_distance: 100.0,
            split_lambda: 0.75,
        }
    }
}

impl ShadowConfig {
    /// Creates a shadow configuration with `cascade_count` clamped to
    /// `1..=MAX_SHADOW_CASCADES`.
    ///
    /// # Panics
    ///
    /// Panics when `max_distance` is not finite and positive.
    #[must_use]
    pub fn cascaded(cascade_count: u32, max_distance: f32) -> Self {
        assert!(
            max_distance.is_finite() && max_distance > 0.0,
            "shadow max_distance must be finite and positive"
        );
        #[allow(clippy::cast_possible_truncation)]
        let max_cascades = MAX_SHADOW_CASCADES as u32;
        Self {
            cascade_count: cascade_count.clamp(1, max_cascades),
            max_distance,
            split_lambda: 0.75,
        }
    }

    /// Sets the practical split blend factor in `0.0..=1.0` (`0.0` uniform,
    /// `1.0` logarithmic).
    ///
    /// # Panics
    ///
    /// Panics when `lambda` is not finite.
    #[must_use]
    pub fn with_split_lambda(mut self, lambda: f32) -> Self {
        assert!(lambda.is_finite(), "shadow split lambda must be finite");
        self.split_lambda = lambda.clamp(0.0, 1.0);
        self
    }

    /// Returns the number of cascades (`1..=MAX_SHADOW_CASCADES`).
    #[must_use]
    pub const fn cascade_count(self) -> u32 {
        self.cascade_count
    }

    /// Returns the maximum shadow distance in world units.
    #[must_use]
    pub const fn max_distance(self) -> f32 {
        self.max_distance
    }

    /// Returns the practical split lambda in `0.0..=1.0`.
    #[must_use]
    pub const fn split_lambda(self) -> f32 {
        self.split_lambda
    }
}

/// One computed directional shadow cascade.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowCascade {
    /// Orthographic light view-projection matrix for this cascade.
    pub view_projection: Mat4,
    /// View-space far split distance (positive depth from the camera).
    pub split_depth: f32,
}

/// A background, ambient light, lights, and mesh instances.
///
/// The scene is a flat list for now. Hierarchical nodes, multiple material
/// passes, and skeletal animation can be layered on top without changing the
/// renderer contract: a scene always yields instances with a mesh, a transform,
/// and a material.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    background: Color,
    background_gradient: Option<(Color, Color)>,
    skybox: Option<Arc<Cubemap>>,
    ambient: Color,
    fog: Option<Fog>,
    lights: Vec<DirectionalLight>,
    point_lights: Vec<PointLight>,
    spot_lights: Vec<SpotLight>,
    shadows: bool,
    shadow_config: ShadowConfig,
    frustum_culling: bool,
    time: f32,
    instances: Vec<Instance>,
    lines: Vec<LineSegment>,
    billboards: Vec<Billboard>,
}

impl Scene {
    /// Creates an empty scene with a dark background, soft ambient light, and
    /// one default key light.
    #[must_use]
    pub fn new() -> Self {
        Self {
            background: Color::from_srgb8(18, 20, 26, 255),
            background_gradient: None,
            skybox: None,
            ambient: Color::linear_rgb(0.12, 0.13, 0.16),
            fog: None,
            lights: vec![DirectionalLight::default()],
            point_lights: Vec::new(),
            spot_lights: Vec::new(),
            shadows: false,
            shadow_config: ShadowConfig::default(),
            frustum_culling: true,
            time: 0.0,
            instances: Vec::new(),
            lines: Vec::new(),
            billboards: Vec::new(),
        }
    }

    /// Returns this scene with a different background.
    #[must_use]
    pub const fn with_background(mut self, color: Color) -> Self {
        self.background = color;
        self
    }

    /// Returns this scene with a vertical sky-to-horizon background gradient.
    ///
    /// The gradient replaces the solid background: `sky` paints the top of the
    /// frame and `horizon` the bottom, interpolated in linear space.
    #[must_use]
    pub const fn with_background_gradient(mut self, sky: Color, horizon: Color) -> Self {
        self.background_gradient = Some((sky, horizon));
        self
    }

    /// Returns this scene with a cubemap skybox.
    ///
    /// When set, the skybox takes precedence over the solid background and
    /// background gradient.
    #[must_use]
    pub fn with_skybox(mut self, skybox: Arc<Cubemap>) -> Self {
        self.skybox = Some(skybox);
        self
    }

    /// Returns this scene with distance fog.
    #[must_use]
    pub const fn with_fog(mut self, fog: Fog) -> Self {
        self.fog = Some(fog);
        self
    }

    /// Returns this scene with a different ambient light.
    #[must_use]
    pub const fn with_ambient(mut self, color: Color) -> Self {
        self.ambient = color;
        self
    }

    /// Returns this scene with one more directional light.
    #[must_use]
    pub fn with_light(mut self, light: DirectionalLight) -> Self {
        self.lights.push(light);
        self
    }

    /// Returns this scene with one more point light.
    #[must_use]
    pub fn with_point_light(mut self, light: PointLight) -> Self {
        self.point_lights.push(light);
        self
    }

    /// Returns this scene with one more spot light.
    #[must_use]
    pub fn with_spot_light(mut self, light: SpotLight) -> Self {
        self.spot_lights.push(light);
        self
    }

    /// Returns this scene with shadow mapping enabled or disabled.
    ///
    /// When enabled, the first directional light casts one shadow map (or a
    /// cascade configured with [`Self::with_shadow_config`]) over every
    /// instance. Shadows are off by default, so existing scenes keep their
    /// exact look and skip the extra depth pass.
    #[must_use]
    pub const fn with_shadows(mut self, shadows: bool) -> Self {
        self.shadows = shadows;
        self
    }

    /// Configures cascaded shadow mapping and enables shadows.
    #[must_use]
    pub const fn with_shadow_config(mut self, config: ShadowConfig) -> Self {
        self.shadow_config = config;
        self.shadows = true;
        self
    }

    /// Enables or disables automatic view-frustum culling of instances.
    ///
    /// Enabled by default.
    #[must_use]
    pub const fn with_frustum_culling(mut self, enabled: bool) -> Self {
        self.frustum_culling = enabled;
        self
    }

    /// Returns this scene with its deterministic animation clock set to `time`
    /// seconds (drives material UV scrolling and vertex sway).
    ///
    /// # Panics
    ///
    /// Panics when `time` is not finite.
    #[must_use]
    pub fn with_time(mut self, time: f32) -> Self {
        assert!(time.is_finite(), "scene time must be finite");
        self.time = time;
        self
    }

    /// Returns this scene with one more instance.
    #[must_use]
    pub fn with_instance(mut self, instance: Instance) -> Self {
        self.instances.push(instance);
        self
    }

    /// Returns this scene with a hierarchical [`crate::Node`] flattened into
    /// its instance list.
    #[must_use]
    pub fn with_node(mut self, node: &crate::graph::Node) -> Self {
        node.flatten_into(&mut self.instances);
        self
    }

    /// Sets the background color.
    pub const fn set_background(&mut self, color: Color) {
        self.background = color;
    }

    /// Returns the background color.
    #[must_use]
    pub const fn background(&self) -> Color {
        self.background
    }

    /// Sets or clears the sky-to-horizon background gradient.
    pub const fn set_background_gradient(&mut self, gradient: Option<(Color, Color)>) {
        self.background_gradient = gradient;
    }

    /// Returns the background gradient as `(sky, horizon)`, if one is set.
    #[must_use]
    pub const fn background_gradient(&self) -> Option<(Color, Color)> {
        self.background_gradient
    }

    /// Sets or clears the cubemap skybox.
    pub fn set_skybox(&mut self, skybox: Option<Arc<Cubemap>>) {
        self.skybox = skybox;
    }

    /// Returns the cubemap skybox, if one is set.
    #[must_use]
    pub const fn skybox(&self) -> Option<&Arc<Cubemap>> {
        self.skybox.as_ref()
    }

    /// Sets or clears distance fog.
    pub const fn set_fog(&mut self, fog: Option<Fog>) {
        self.fog = fog;
    }

    /// Returns the distance fog, if one is set.
    #[must_use]
    pub const fn fog(&self) -> Option<Fog> {
        self.fog
    }

    /// Sets the ambient light color.
    pub const fn set_ambient(&mut self, color: Color) {
        self.ambient = color;
    }

    /// Returns the ambient light color.
    #[must_use]
    pub const fn ambient(&self) -> Color {
        self.ambient
    }

    /// Appends a directional light.
    pub fn add_light(&mut self, light: DirectionalLight) {
        self.lights.push(light);
    }

    /// Removes every directional light.
    pub fn clear_lights(&mut self) {
        self.lights.clear();
    }

    /// Returns the directional lights.
    #[must_use]
    pub fn lights(&self) -> &[DirectionalLight] {
        &self.lights
    }

    /// Appends a point light.
    pub fn add_point_light(&mut self, light: PointLight) {
        self.point_lights.push(light);
    }

    /// Removes every point light.
    pub fn clear_point_lights(&mut self) {
        self.point_lights.clear();
    }

    /// Returns the point lights.
    #[must_use]
    pub fn point_lights(&self) -> &[PointLight] {
        &self.point_lights
    }

    /// Appends a spot light.
    pub fn add_spot_light(&mut self, light: SpotLight) {
        self.spot_lights.push(light);
    }

    /// Removes every spot light.
    pub fn clear_spot_lights(&mut self) {
        self.spot_lights.clear();
    }

    /// Returns the spot lights.
    #[must_use]
    pub fn spot_lights(&self) -> &[SpotLight] {
        &self.spot_lights
    }

    /// Enables or disables shadow mapping from the first directional light.
    pub const fn set_shadows(&mut self, shadows: bool) {
        self.shadows = shadows;
    }

    /// Returns whether shadow mapping is enabled.
    #[must_use]
    pub const fn shadows(&self) -> bool {
        self.shadows
    }

    /// Sets the shadow cascade configuration.
    pub const fn set_shadow_config(&mut self, config: ShadowConfig) {
        self.shadow_config = config;
    }

    /// Returns the active [`ShadowConfig`].
    #[must_use]
    pub const fn shadow_config(&self) -> ShadowConfig {
        self.shadow_config
    }

    /// Enables or disables automatic view-frustum culling.
    pub const fn set_frustum_culling(&mut self, enabled: bool) {
        self.frustum_culling = enabled;
    }

    /// Returns whether automatic view-frustum culling is enabled.
    #[must_use]
    pub const fn frustum_culling(&self) -> bool {
        self.frustum_culling
    }

    /// Sets the deterministic animation time in seconds (drives UV scrolling
    /// and vertex sway).
    ///
    /// # Panics
    ///
    /// Panics when `time` is not finite.
    pub fn set_time(&mut self, time: f32) {
        assert!(time.is_finite(), "scene time must be finite");
        self.time = time;
    }

    /// Returns the scene's animation time in seconds.
    #[must_use]
    pub const fn time(&self) -> f32 {
        self.time
    }

    /// Returns the orthographic light matrix used for the shadow map, or
    /// `None` when no shadow pass is needed.
    ///
    /// The matrix frames every instance bounds from the first directional
    /// light, with clip depth in `0.0..=1.0` like the camera projection. Both
    /// the CPU renderer and GPU backends derive the shadow pass from this one
    /// matrix so their images agree. `None` when shadows are disabled, no
    /// directional light exists, the scene is empty, or the bounds degenerate.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn shadow_view_projection(&self) -> Option<Mat4> {
        if !self.shadows || self.lights.is_empty() || self.instances.is_empty() {
            return None;
        }
        if !self.instances.iter().any(Instance::effective_casts_shadows) {
            return None;
        }
        let direction = self.lights[0].direction().normalize_or_zero();
        if direction.length_squared() <= f32::EPSILON {
            return None;
        }
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for instance in &self.instances {
            if !instance.effective_casts_shadows() && !instance.effective_receives_shadows() {
                continue;
            }
            let bounds = instance.mesh().bounds();
            let transform = instance.transform();
            for x in [bounds.min.x, bounds.max.x] {
                for y in [bounds.min.y, bounds.max.y] {
                    for z in [bounds.min.z, bounds.max.z] {
                        let corner = transform.transform_point(Vec3::new(x, y, z));
                        min = min.min(corner);
                        max = max.max(corner);
                    }
                }
            }
        }
        if !min.is_finite() || !max.is_finite() {
            return None;
        }
        let center = (min + max) * 0.5;
        let radius = (max - min).length() * 0.5;
        if radius <= 1.0e-6 {
            return None;
        }
        // The eye sits one unit past the farthest bounds corner toward the
        // light, so the whole scene lands between the clip planes with margin.
        let distance = radius + 1.0;
        let eye = center + direction * distance;
        let up = if direction.y.abs() > 0.99 {
            Vec3::Z
        } else {
            Vec3::Y
        };
        let view = Mat4::look_at(eye, center, up);
        let half = radius * 1.05;
        let projection = Mat4::orthographic(-half, half, -half, half, 0.5, distance + radius + 1.0);
        Some(projection * view)
    }

    /// Computes up to [`MAX_SHADOW_CASCADES`] directional shadow cascades for
    /// `camera` and `aspect`.
    ///
    /// When `shadow_config().cascade_count() <= 1`, this returns a single
    /// cascade matching [`Self::shadow_view_projection`] with `split_depth =
    /// f32::INFINITY`, keeping single-map scenes byte-identical.
    ///
    /// For 2–4 cascades, each cascade fits a tight, texel-snapped orthographic
    /// light frustum around its slice of the camera view frustum using
    /// practical logarithmic/linear splits.
    #[must_use]
    #[allow(clippy::too_many_lines, clippy::cast_precision_loss)]
    pub fn shadow_cascades(&self, camera: Camera, aspect: f32) -> Vec<ShadowCascade> {
        if !self.shadows || self.lights.is_empty() || self.instances.is_empty() {
            return Vec::new();
        }
        if !self.instances.iter().any(Instance::effective_casts_shadows) {
            return Vec::new();
        }
        let count = (self.shadow_config.cascade_count as usize).clamp(1, MAX_SHADOW_CASCADES);
        if count == 1 {
            return self
                .shadow_view_projection()
                .map(|view_projection| {
                    vec![ShadowCascade {
                        view_projection,
                        split_depth: f32::INFINITY,
                    }]
                })
                .unwrap_or_default();
        }
        let direction = self.lights[0].direction().normalize_or_zero();
        if direction.length_squared() <= f32::EPSILON {
            return Vec::new();
        }
        let near = camera.near().max(1.0e-3);
        let far = camera
            .far()
            .min(near + self.shadow_config.max_distance)
            .max(near + 1.0e-2);
        let lambda = self.shadow_config.split_lambda;
        let ratio = far / near;

        let mut splits = Vec::with_capacity(count + 1);
        splits.push(near);
        for i in 1..count {
            let p = i as f32 / count as f32;
            let log_split = near * ratio.powf(p);
            let lin_split = near + (far - near) * p;
            splits.push(lin_split + (log_split - lin_split) * lambda);
        }
        splits.push(far);

        let inv_view = camera.view_matrix().inverse().unwrap_or(Mat4::IDENTITY);
        let up = if direction.y.abs() > 0.99 {
            Vec3::Z
        } else {
            Vec3::Y
        };

        let mut cascades = Vec::with_capacity(count);
        for i in 0..count {
            let slice_near = splits[i];
            let slice_far = splits[i + 1];
            let slice_corners = frustum_slice_corners(camera, aspect, slice_near, slice_far);
            let mut center = Vec3::ZERO;
            let mut world_corners = [Vec3::ZERO; 8];
            for (idx, view_corner) in slice_corners.iter().enumerate() {
                let world = inv_view.transform_point(*view_corner).truncate();
                world_corners[idx] = world;
                center += world;
            }
            center *= 0.125;

            let mut radius = 0.0f32;
            for corner in world_corners {
                radius = radius.max(corner.distance(center));
            }
            radius = radius.max(1.0);
            // Round radius up slightly so cascade rotation doesn't shimmer.
            radius = (radius * 16.0).ceil() / 16.0;

            let back_distance = radius * 2.0 + 32.0;
            let eye = center + direction * back_distance;
            let light_view = Mat4::look_at(eye, center, up);

            // Snap cascade origin to shadow texel grid to reduce swimming.
            let texel_world = (2.0 * radius) / SHADOW_MAP_SIZE as f32;
            let origin_ls = light_view.transform_point(Vec3::ZERO).truncate();
            let snapped_x = (origin_ls.x / texel_world).round() * texel_world;
            let snapped_y = (origin_ls.y / texel_world).round() * texel_world;
            let offset_x = snapped_x - origin_ls.x;
            let offset_y = snapped_y - origin_ls.y;

            let light_proj = Mat4::orthographic(
                -radius - offset_x,
                radius - offset_x,
                -radius - offset_y,
                radius - offset_y,
                0.5,
                back_distance + radius + 32.0,
            );
            cascades.push(ShadowCascade {
                view_projection: light_proj * light_view,
                split_depth: slice_far,
            });
        }
        cascades
    }

    /// Adds a mesh with a transform and material.
    pub fn add(&mut self, mesh: Mesh, transform: Transform, material: Material) {
        self.instances
            .push(Instance::new(mesh, material).with_transform(transform));
    }

    /// Adds a shared mesh with a transform and material.
    pub fn add_shared(&mut self, mesh: Arc<Mesh>, transform: Transform, material: Material) {
        self.instances
            .push(Instance::from_shared(mesh, material).with_transform(transform));
    }

    /// Appends an existing instance.
    pub fn add_instance(&mut self, instance: Instance) {
        self.instances.push(instance);
    }

    /// Flattens a hierarchical [`crate::Node`] into this scene's instance list.
    pub fn add_node(&mut self, node: &crate::graph::Node) {
        node.flatten_into(&mut self.instances);
    }

    /// Finds the first instance with `id`.
    #[must_use]
    pub fn find_instance(&self, id: InstanceId) -> Option<&Instance> {
        self.instances
            .iter()
            .find(|instance| instance.id() == Some(id))
    }

    /// Finds the first instance with `id` for mutation.
    #[must_use]
    pub fn find_instance_mut(&mut self, id: InstanceId) -> Option<&mut Instance> {
        self.instances
            .iter_mut()
            .find(|instance| instance.id() == Some(id))
    }

    /// Replaces the mesh of the first instance matching `id`, returning `true`
    /// if found.
    ///
    /// Useful for updating a single chunk or dynamic object in place without
    /// rebuilding the rest of the scene.
    pub fn replace_instance_mesh(&mut self, id: InstanceId, mesh: Arc<Mesh>) -> bool {
        if let Some(instance) = self.find_instance_mut(id) {
            instance.set_mesh(mesh);
            true
        } else {
            false
        }
    }

    /// Removes the first instance matching `id`, returning it if found.
    pub fn remove_instance(&mut self, id: InstanceId) -> Option<Instance> {
        let index = self
            .instances
            .iter()
            .position(|instance| instance.id() == Some(id))?;
        Some(self.instances.swap_remove(index))
    }

    /// Removes every instance.
    pub fn clear_instances(&mut self) {
        self.instances.clear();
    }

    /// Returns the instances.
    #[must_use]
    pub fn instances(&self) -> &[Instance] {
        &self.instances
    }

    /// Returns this scene with one more line segment.
    #[must_use]
    pub fn with_line(mut self, start: Vec3, end: Vec3, color: Color) -> Self {
        self.lines.push(LineSegment::new(start, end, color));
        self
    }

    /// Returns this scene with all segments from `lines` appended.
    #[must_use]
    pub fn with_lines(mut self, lines: impl IntoIterator<Item = LineSegment>) -> Self {
        self.lines.extend(lines);
        self
    }

    /// Appends one 3D line segment.
    pub fn add_line(&mut self, start: Vec3, end: Vec3, color: Color) {
        self.lines.push(LineSegment::new(start, end, color));
    }

    /// Appends all segments from `lines`.
    pub fn add_lines(&mut self, lines: impl IntoIterator<Item = LineSegment>) {
        self.lines.extend(lines);
    }

    /// Removes every line segment.
    pub fn clear_lines(&mut self) {
        self.lines.clear();
    }

    /// Returns the 3D line segments.
    #[must_use]
    pub fn lines(&self) -> &[LineSegment] {
        &self.lines
    }

    /// Returns this scene with one more camera-facing [`Billboard`].
    #[must_use]
    pub fn with_billboard(mut self, billboard: Billboard) -> Self {
        self.billboards.push(billboard);
        self
    }

    /// Appends one camera-facing [`Billboard`].
    pub fn add_billboard(&mut self, billboard: Billboard) {
        self.billboards.push(billboard);
    }

    /// Appends all [`Billboard`]s from `billboards`.
    pub fn add_billboards(&mut self, billboards: impl IntoIterator<Item = Billboard>) {
        self.billboards.extend(billboards);
    }

    /// Appends billboards for every live particle in `system`.
    pub fn add_particles(&mut self, system: &crate::particles::ParticleSystem) {
        system.append_billboards(&mut self.billboards);
    }

    /// Removes every billboard.
    pub fn clear_billboards(&mut self) {
        self.billboards.clear();
    }

    /// Returns the camera-facing billboards.
    #[must_use]
    pub fn billboards(&self) -> &[Billboard] {
        &self.billboards
    }

    /// Returns whether the scene contains no instances, lines, or billboards.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.instances.is_empty() && self.lines.is_empty() && self.billboards.is_empty()
    }

    /// Casts a world-space [`crate::Ray`] against every instance in the scene
    /// and returns the closest hit.
    ///
    /// Each instance is first tested against its local [`crate::Bounds`]
    /// before checking individual triangles with Möller–Trumbore. Back faces
    /// are ignored unless the instance's material is double-sided.
    #[must_use]
    pub fn raycast(&self, ray: crate::ray::Ray) -> Option<crate::ray::RayHit> {
        let mut closest: Option<crate::ray::RayHit> = None;

        for (instance_index, instance) in self.instances.iter().enumerate() {
            let model = instance.transform().matrix();
            let Some(inv_model) = model.inverse() else {
                continue;
            };
            let local_origin = inv_model.transform_point(ray.origin).truncate();
            let local_dir_raw = inv_model.transform_vector(ray.direction);
            let Some(local_dir) = local_dir_raw.try_normalize() else {
                continue;
            };
            let local_ray = crate::ray::Ray {
                origin: local_origin,
                direction: local_dir,
            };

            let mesh = instance.mesh();
            if local_ray.intersect_bounds(mesh.bounds()).is_none() {
                continue;
            }

            let double_sided = instance.material().is_double_sided();
            let normal_matrix = model.normal_matrix();

            for (triangle_index, triangle) in mesh.triangles().enumerate() {
                let Some(local_t) = local_ray.intersect_triangle(
                    triangle[0].position,
                    triangle[1].position,
                    triangle[2].position,
                    double_sided,
                ) else {
                    continue;
                };
                let local_point = local_ray.point_at(local_t);
                let world_point = model.transform_point(local_point).truncate();
                let distance = (world_point - ray.origin).dot(ray.direction);
                if !distance.is_finite() || distance < 0.0 {
                    continue;
                }
                if closest.is_some_and(|hit| distance >= hit.distance) {
                    continue;
                }
                let local_normal = (triangle[1].position - triangle[0].position)
                    .cross(triangle[2].position - triangle[0].position);
                let mut world_normal = normal_matrix
                    .transform_vector(local_normal)
                    .normalize_or_zero();
                if world_normal.dot(ray.direction) > 0.0 {
                    world_normal = -world_normal;
                }
                closest = Some(crate::ray::RayHit {
                    instance_index,
                    instance_id: instance.id(),
                    distance,
                    point: world_point,
                    normal: world_normal,
                    triangle_index,
                });
            }
        }

        closest
    }

    /// Picks the closest instance under normalized viewport coordinates `uv`
    /// (`(0, 0)` top-left, `(1, 1)` bottom-right) from `camera` with
    /// `aspect = width / height`.
    ///
    /// # Panics
    ///
    /// Panics when `aspect` is not finite and positive.
    #[must_use]
    pub fn pick(
        &self,
        camera: &crate::camera::Camera,
        uv: crate::math::Vec2,
        aspect: f32,
    ) -> Option<crate::ray::RayHit> {
        self.raycast(camera.ray_from_viewport(uv, aspect))
    }
}

impl Default for Scene {
    fn default() -> Self {
        Self::new()
    }
}

fn frustum_slice_corners(camera: Camera, aspect: f32, near: f32, far: f32) -> [Vec3; 8] {
    match camera.projection() {
        crate::camera::Projection::Perspective { vertical_fov } => {
            let tan_half = (vertical_fov * 0.5).tan();
            let nh = near * tan_half;
            let nw = nh * aspect;
            let fh = far * tan_half;
            let fw = fh * aspect;
            [
                Vec3::new(-nw, -nh, -near),
                Vec3::new(nw, -nh, -near),
                Vec3::new(nw, nh, -near),
                Vec3::new(-nw, nh, -near),
                Vec3::new(-fw, -fh, -far),
                Vec3::new(fw, -fh, -far),
                Vec3::new(fw, fh, -far),
                Vec3::new(-fw, fh, -far),
            ]
        }
        crate::camera::Projection::Orthographic { vertical_size } => {
            let hh = vertical_size * 0.5;
            let hw = hh * aspect;
            [
                Vec3::new(-hw, -hh, -near),
                Vec3::new(hw, -hh, -near),
                Vec3::new(hw, hh, -near),
                Vec3::new(-hw, hh, -near),
                Vec3::new(-hw, -hh, -far),
                Vec3::new(hw, -hh, -far),
                Vec3::new(hw, hh, -far),
                Vec3::new(-hw, hh, -far),
            ]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Color, DirectionalLight, Material, Scene};
    use crate::math::{Transform, Vec3};
    use crate::primitives;

    #[test]
    fn srgb_round_trips_through_linear_space() {
        // `to_srgb8` uses a sampled encoder table, so every 8-bit value must
        // survive the round trip, not just a few samples.
        for channel in 0..=255_u8 {
            let color = Color::from_srgb8(channel, channel, channel, channel);
            assert_eq!(
                color.to_srgb8(),
                [channel, channel, channel, channel],
                "channel {channel}"
            );
        }
    }

    #[test]
    fn color_clamping_keeps_channels_in_range() {
        let color = Color::linear_rgba(2.0, -1.0, 0.5, 1.5).clamped();
        assert_eq!(color, Color::linear_rgba(1.0, 0.0, 0.5, 1.0));
    }

    #[test]
    fn material_builders_set_shading_flags() {
        let material = Material::new(Color::WHITE)
            .with_unlit(true)
            .with_double_sided(true);
        assert!(material.is_unlit());
        assert!(material.is_double_sided());
        assert_eq!(material.base_color(), Color::WHITE);
    }

    #[test]
    fn new_scene_has_a_key_light_and_dark_background() {
        let scene = Scene::new();
        assert_eq!(scene.lights().len(), 1);
        assert!(scene.is_empty());
        assert!(scene.background().red < 0.01);
    }

    #[test]
    fn instances_can_share_one_mesh() {
        let mesh = std::sync::Arc::new(primitives::cube(1.0));
        let mut scene = Scene::new();
        scene.add_shared(
            mesh.clone(),
            Transform::from_translation(Vec3::new(-1.0, 0.0, 0.0)),
            Material::default(),
        );
        scene.add_shared(
            mesh,
            Transform::from_translation(Vec3::new(1.0, 0.0, 0.0)),
            Material::default(),
        );
        assert_eq!(scene.instances().len(), 2);
        assert!(std::sync::Arc::ptr_eq(
            scene.instances()[0].shared_mesh(),
            scene.instances()[1].shared_mesh()
        ));
    }

    #[test]
    fn lights_reject_negative_intensity() {
        let result = std::panic::catch_unwind(|| DirectionalLight::default().with_intensity(-1.0));
        assert!(result.is_err());
    }

    #[test]
    fn default_material_stays_on_the_lambert_path() {
        let material = Material::new(Color::WHITE);
        assert!(material.is_lambert());
        assert_eq!(material.metallic(), 0.0);
        assert_eq!(material.roughness(), 1.0);
        assert_eq!(material.emissive(), Color::BLACK);
        assert!(!material.clone().with_metallic(0.5).is_lambert());
        assert!(!material.clone().with_roughness(0.4).is_lambert());
        assert!(
            !material
                .with_emissive(Color::linear_rgb(0.1, 0.0, 0.0))
                .is_lambert()
        );
    }

    #[test]
    fn material_factors_clamp_to_the_unit_interval() {
        let material = Material::new(Color::WHITE)
            .with_metallic(2.0)
            .with_roughness(-1.0);
        assert_eq!(material.metallic(), 1.0);
        assert_eq!(material.roughness(), 0.0);
        assert!(std::panic::catch_unwind(|| Material::default().with_metallic(f32::NAN)).is_err());
    }

    #[test]
    fn point_and_spot_lights_validate_their_parameters() {
        use super::{PointLight, SpotLight};
        let point = PointLight::new(Vec3::ZERO, Color::WHITE).with_range(4.0);
        assert_eq!(point.range(), 4.0);
        assert!(std::panic::catch_unwind(|| point.with_range(0.0)).is_err());
        let spot = SpotLight::new(Vec3::ZERO, Vec3::NEG_Z, Color::WHITE).with_cone(0.2, 0.4);
        assert_eq!(spot.inner_angle(), 0.2);
        assert_eq!(spot.outer_angle(), 0.4);
        assert!(std::panic::catch_unwind(|| spot.with_cone(0.5, 0.2)).is_err());
        assert!(std::panic::catch_unwind(|| spot.with_cone(0.1, core::f32::consts::PI)).is_err());
    }

    #[test]
    fn fog_validates_its_parameters_and_factors() {
        use super::{Fog, FogMode};
        assert!(std::panic::catch_unwind(|| Fog::linear(Color::WHITE, 5.0, 1.0)).is_err());
        assert!(std::panic::catch_unwind(|| Fog::exponential(Color::WHITE, -1.0)).is_err());
        let linear = Fog::linear(Color::WHITE, 0.0, 10.0);
        assert_eq!(linear.factor(0.0), 0.0);
        assert_eq!(linear.factor(5.0), 0.5);
        assert_eq!(linear.factor(20.0), 1.0);
        let exponential = Fog::exponential(Color::WHITE, 0.2);
        assert_eq!(exponential.factor(0.0), 0.0);
        assert!(exponential.factor(10.0) > exponential.factor(1.0));
        assert!(matches!(exponential.mode(), FogMode::Exponential { .. }));
    }

    #[test]
    fn scene_collects_point_and_spot_lights() {
        use super::{PointLight, SpotLight};
        let scene = Scene::new()
            .with_point_light(PointLight::new(Vec3::ZERO, Color::WHITE))
            .with_spot_light(SpotLight::new(Vec3::ZERO, Vec3::NEG_Z, Color::WHITE));
        assert_eq!(scene.point_lights().len(), 1);
        assert_eq!(scene.spot_lights().len(), 1);
        let mut scene = scene;
        scene.clear_point_lights();
        scene.clear_spot_lights();
        assert_eq!(scene.point_lights().len(), 0);
        assert_eq!(scene.spot_lights().len(), 0);
    }
}
