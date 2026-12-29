//! GPU execution of Drawen display lists through `wgpu`.
//!
//! This renderer owns a presentable GPU surface and executes the same
//! [`drawen_render::DisplayList`] used by Drawen's deterministic software renderer.
//! Rectangles, rounded rectangles, borders, clipping, transforms, and rasterized
//! text are composited by the GPU. Geometry with identical clipping state is
//! batched; text uses a per-renderer atlas, while raster images use cached GPU
//! textures with linear filtering.

use core::{fmt, ops::Range};
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    sync::Arc,
};

use bytemuck::{Pod, Zeroable};
use drawen_core::{Affine, Color, CornerRadii, Point, Rect, ShapeCorners};
use drawen_render::{
    DisplayCommand, DisplayList, FrameDamage, Gradient, GradientKind, PathTessellationCache,
    RasterImage, SubpixelGlyphBitmap, TessellatedPath, TextLayout, TextureId, backdrop_passes,
    quantize_subpixel,
};

/// The `wgpu` version Drawen is built against.
///
/// Re-exported so applications can name texture and device types without adding
/// a separate dependency whose version might not match.
pub use wgpu;

// The text atlas starts small and doubles only when a frame's text no longer
// fits, so a simple window never pays for a full 2048×2048 (16 MiB) allocation.
// Placements persist across frames: unchanged text keeps its pixels resident
// and is never re-uploaded, and cold placements are evicted least-recently-used
// first. It never shrinks: recreating the texture on every quiet frame would
// churn.
const TEXT_ATLAS_INITIAL_SIZE: u32 = 512;
const TEXT_ATLAS_MAX_SIZE: u32 = 2048;
// Soft cap on live atlas placements. Tiny labels could otherwise pack tens of
// thousands of entries into a 2048² atlas; beyond the cap, cold placements are
// evicted even while space remains.
const TEXT_ATLAS_MAX_ENTRIES: usize = 4096;
// Cap on the free-rectangle list rebuilt from evictions. Overflow discards the
// smallest holes; a frame that then cannot fit compacts the atlas once instead
// of failing, so fragmentation can never wedge the renderer permanently.
const TEXT_ATLAS_FREE_RECT_LIMIT: usize = 512;
const RASTER_IMAGE_CACHE_BYTES: usize = 64 * 1024 * 1024;
// Evicted image textures wait here for reuse instead of being destroyed and
// reallocated, which keeps dynamic content (3D views, video) from churning
// GPU memory every frame.
const IMAGE_TEXTURE_POOL_BYTES: usize = 32 * 1024 * 1024;
// Composed text bitmaps are small but numerous; 16 MiB holds a full window of
// labels several times over while staying far below the raster image budget.
const TEXT_BITMAP_CACHE_BYTES: usize = 16 * 1024 * 1024;
// Gradient ramps are 256x1 texel strips (1 KiB each); 64 KiB keeps 64 distinct
// stop lists resident, far more than a typical window paints.
const GRADIENT_RAMP_SAMPLES: u32 = 256;
const GRADIENT_RAMP_CACHE_BYTES: usize = 64 * 1024;
// CubeX scenes keep their own mesh buffers and render targets. Meshes are
// shared across frames by `Arc` identity, and the target pool reuses
// destination-sized color and depth textures instead of allocating per frame.
#[cfg(feature = "cubex")]
const SCENE_MESH_CACHE_BYTES: usize = 64 * 1024 * 1024;
#[cfg(feature = "cubex")]
const SCENE_TEXTURE_CACHE_BYTES: usize = 64 * 1024 * 1024;
#[cfg(feature = "cubex")]
const SCENE_TARGET_BUDGET_BYTES: usize = 64 * 1024 * 1024;
// Offscreen layer targets (rounded clips and group opacity) stay resident up
// to this many bytes, mirroring the software renderer's layer buffer pool.
const LAYER_TARGET_BUDGET_BYTES: usize = 32 * 1024 * 1024;
#[cfg(feature = "cubex")]
const SCENE_MAX_LIGHTS: usize = 8;
#[cfg(feature = "cubex")]
const SCENE_MAX_POINT_LIGHTS: usize = 128;
#[cfg(feature = "cubex")]
const SCENE_MAX_SPOT_LIGHTS: usize = 32;
#[cfg(feature = "cubex")]
const SCENE_MAX_SHADOW_CASCADES: usize = cubex::MAX_SHADOW_CASCADES;
#[cfg(all(test, feature = "cubex"))]
const SCENE_TARGET_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
#[cfg(feature = "cubex")]
const SCENE_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
#[cfg(feature = "cubex")]
const SCENE_MSAA_SAMPLES: u32 = 4;

const SHAPE_SHADER: &str = r"
struct InstanceInput {
    @location(0) ndc_origin: vec2<f32>,
    @location(1) ndc_basis: vec4<f32>,
    @location(2) local_origin: vec2<f32>,
    @location(3) local_span: vec2<f32>,
    @location(4) size: vec2<f32>,
    // Corner radii in screen order: top-left, top-right, bottom-right,
    // bottom-left.
    @location(5) radii: vec4<f32>,
    @location(6) squircle: f32,
    @location(7) stroke_width: f32,
    @location(8) color: vec4<f32>,
    @location(9) blur: f32,
    // Inset shadow parameters: (offset_x, offset_y, spread, is_inset).
    // `is_inset == 0.0` keeps the normal fill / stroke / outer-shadow path.
    @location(10) inset: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) local_position: vec2<f32>,
    @location(1) @interpolate(flat) size: vec2<f32>,
    @location(2) @interpolate(flat) radii: vec4<f32>,
    @location(3) @interpolate(flat) squircle: f32,
    @location(4) @interpolate(flat) stroke_width: f32,
    @location(5) @interpolate(flat) color: vec4<f32>,
    @location(6) @interpolate(flat) blur: f32,
    @location(7) @interpolate(flat) inset: vec4<f32>,
};

@vertex
fn vertex(@builtin(vertex_index) vertex_index: u32, input: InstanceInput) -> VertexOutput {
    let corner = vec2<f32>(f32(vertex_index & 1u), f32((vertex_index >> 1u) & 1u));
    let pos = input.ndc_origin + corner.x * input.ndc_basis.xy + corner.y * input.ndc_basis.zw;
    var output: VertexOutput;
    output.position = vec4(pos, 0.0, 1.0);
    output.local_position = input.local_origin + corner * input.local_span;
    output.size = input.size;
    output.radii = input.radii;
    output.squircle = input.squircle;
    output.stroke_width = input.stroke_width;
    output.color = input.color;
    output.blur = input.blur;
    output.inset = input.inset;
    return output;
}

fn rounded_box_distance(
    point: vec2<f32>,
    half_size: vec2<f32>,
    radii: vec4<f32>,
    squircle: f32,
) -> f32 {
    // Each quadrant rounds with its own radius; on the axes the field is
    // radius-independent, so the pieces join continuously.
    let radius = select(
        select(radii.x, radii.y, point.x > 0.0),
        select(radii.w, radii.z, point.x > 0.0),
        point.y > 0.0,
    );
    let corner = max(half_size - vec2(radius), vec2(0.0));
    let offset = abs(point) - corner;
    let legs = max(offset, vec2(0.0));
    var outside = length(legs);
    if (squircle > 2.0 && legs.x > 0.0 && legs.y > 0.0) {
        // An Lp norm with exponent above 2 flattens the arc toward a
        // squircle; it never grows faster than the Euclidean length, so the
        // derivative-based antialiasing width stays valid.
        outside = pow(pow(legs.x, squircle) + pow(legs.y, squircle), 1.0 / squircle);
    }
    return outside + min(max(offset.x, offset.y), 0.0) - radius;
}

fn srgb_to_linear(color: vec3<f32>) -> vec3<f32> {
    return select(
        color / 12.92,
        pow((color + vec3(0.055)) / 1.055, vec3(2.4)),
        color > vec3(0.04045),
    );
}

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    let distance = rounded_box_distance(
        input.local_position - input.size * 0.5,
        input.size * 0.5,
        input.radii,
        input.squircle,
    );
    // Signed-distance derivatives express the edge width in screen pixels,
    // so rounded corners stay smooth at every scale factor.
    let antialias_width = max(fwidth(distance), 0.001);
    var coverage = 1.0 - smoothstep(-antialias_width, antialias_width, distance);
    if (input.inset.w > 0.5) {
        let spread = input.inset.z;
        let inner_half = max(input.size * 0.5 - vec2(spread), vec2(0.0));
        let inner_limit = min(inner_half.x, inner_half.y);
        let inner_radii = min(max(input.radii - vec4(spread), vec4(0.0)), vec4(inner_limit));
        let inner_dist = rounded_box_distance(
            input.local_position - input.size * 0.5 - input.inset.xy,
            inner_half,
            inner_radii,
            input.squircle,
        );
        var inner_cov = 0.0;
        if (input.blur > 0.0) {
            inner_cov = smoothstep(-input.blur, 0.0, inner_dist);
        } else {
            inner_cov = smoothstep(-antialias_width, antialias_width, inner_dist);
        }
        coverage *= inner_cov;
    } else if (input.blur > 0.0) {
        // Shadows stay solid inside the shape and fade over `blur` logical
        // pixels beyond the edge. The quad is expanded by the same amount in
        // the vertex stage, so the falloff is never clipped.
        coverage = 1.0 - smoothstep(0.0, input.blur, distance);
    }
    if (input.stroke_width > 0.0) {
        let inner_coverage = smoothstep(
            -antialias_width,
            antialias_width,
            distance + input.stroke_width,
        );
        coverage *= inner_coverage;
    }
    if (coverage <= 0.0) {
        discard;
    }
    let alpha = clamp(input.color.a, 0.0, 1.0) * coverage;
    return vec4(srgb_to_linear(clamp(input.color.rgb, vec3(0.0), vec3(1.0))) * alpha, alpha);
}
";

const PATH_SHADER: &str = r"
struct VertexInput {
    @location(0) position: vec2<f32>,
    @location(1) color: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) color: vec4<f32>,
};

@vertex
fn vertex(input: VertexInput) -> VertexOutput {
    var output: VertexOutput;
    output.position = vec4(input.position, 0.0, 1.0);
    output.color = input.color;
    return output;
}

fn srgb_to_linear(color: vec3<f32>) -> vec3<f32> {
    return select(
        color / 12.92,
        pow((color + vec3(0.055)) / 1.055, vec3(2.4)),
        color > vec3(0.04045),
    );
}

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    let alpha = clamp(input.color.a, 0.0, 1.0);
    return vec4(srgb_to_linear(clamp(input.color.rgb, vec3(0.0), vec3(1.0))) * alpha, alpha);
}
";

// Composites a finished offscreen layer through its rounded clip. The layer
// target holds premultiplied values in an sRGB format, so the sampler decodes
// to linear light and the fade scales all four components at once.
const LAYER_SHADER: &str = r"
struct InstanceInput {
    @location(0) ndc_origin: vec2<f32>,
    @location(1) ndc_basis: vec4<f32>,
    @location(2) uv_origin: vec2<f32>,
    @location(3) uv_basis: vec4<f32>,
    @location(4) size: vec2<f32>,
    // Corner radii in screen order: top-left, top-right, bottom-right,
    // bottom-left.
    @location(5) radii: vec4<f32>,
    @location(6) squircle: f32,
    @location(7) opacity: f32,
    // Backdrop parameters: (refraction, chromatic, saturation, brightness).
    // (0, 0, 1, 1) keeps the single-sample plain composite path.
    @location(8) glass: vec4<f32>,
    // Valid subregion of the pooled target in UV units: (logical / physical).
    @location(9) uv_scale: vec2<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) local_position: vec2<f32>,
    @location(2) @interpolate(flat) size: vec2<f32>,
    @location(3) @interpolate(flat) radii: vec4<f32>,
    @location(4) @interpolate(flat) squircle: f32,
    @location(5) @interpolate(flat) opacity: f32,
    @location(6) @interpolate(flat) glass: vec4<f32>,
    @location(7) @interpolate(flat) uv_scale: vec2<f32>,
};

@vertex
fn vertex(@builtin(vertex_index) vertex_index: u32, input: InstanceInput) -> VertexOutput {
    let corner = vec2<f32>(f32(vertex_index & 1u), f32((vertex_index >> 1u) & 1u));
    let pos = input.ndc_origin + corner.x * input.ndc_basis.xy + corner.y * input.ndc_basis.zw;
    let uv = input.uv_origin + corner.x * input.uv_basis.xy + corner.y * input.uv_basis.zw;
    var output: VertexOutput;
    output.position = vec4(pos, 0.0, 1.0);
    output.uv = uv;
    output.local_position = corner * input.size;
    output.size = input.size;
    output.radii = input.radii;
    output.squircle = input.squircle;
    output.opacity = input.opacity;
    output.glass = input.glass;
    output.uv_scale = input.uv_scale;
    return output;
}

fn rounded_box_distance(
    point: vec2<f32>,
    half_size: vec2<f32>,
    radii: vec4<f32>,
    squircle: f32,
) -> f32 {
    let radius = select(
        select(radii.x, radii.y, point.x > 0.0),
        select(radii.w, radii.z, point.x > 0.0),
        point.y > 0.0,
    );
    let corner = max(half_size - vec2(radius), vec2(0.0));
    let offset = abs(point) - corner;
    let legs = max(offset, vec2(0.0));
    var outside = length(legs);
    if (squircle > 2.0 && legs.x > 0.0 && legs.y > 0.0) {
        outside = pow(pow(legs.x, squircle) + pow(legs.y, squircle), 1.0 / squircle);
    }
    return outside + min(max(offset.x, offset.y), 0.0) - radius;
}

@group(0) @binding(0) var layer_texture: texture_2d<f32>;
@group(0) @binding(1) var layer_sampler: sampler;

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    let distance = rounded_box_distance(
        input.local_position - input.size * 0.5,
        input.size * 0.5,
        input.radii,
        input.squircle,
    );
    let grad_raw = vec2(dpdx(distance), dpdy(distance));
    let antialias_width = max(fwidth(distance), 0.001);
    let coverage = 1.0 - smoothstep(-antialias_width, antialias_width, distance);
    if (coverage <= 0.0) {
        discard;
    }
    let refraction = max(input.glass.x, 0.0);
    let chromatic = max(input.glass.y, 0.0);
    let saturation = max(input.glass.z, 0.0);
    let brightness = max(input.glass.w, 0.0);
    let has_glass = refraction > 0.0 || chromatic > 0.0;
    let has_color_filter = abs(saturation - 1.0) > 0.0001 || abs(brightness - 1.0) > 0.0001;
    let half_texel = vec2(0.5) / vec2<f32>(textureDimensions(layer_texture));
    let uv_min = half_texel;
    let uv_max = max(input.uv_scale - half_texel, half_texel);
    if (!has_glass && !has_color_filter) {
        let sample = textureSampleLevel(
            layer_texture,
            layer_sampler,
            clamp(input.uv, uv_min, uv_max),
            0.0,
        );
        return sample * (coverage * input.opacity);
    }

    var rgb: vec3<f32>;
    var sample_a: f32;
    if (has_glass) {
        let rim_width = clamp(min(input.size.x, input.size.y) * 0.22, 6.0, 32.0);
        let edge = clamp(1.0 + distance / rim_width, 0.0, 1.0);
        let lens = edge * edge;
        let normal = grad_raw / max(length(grad_raw), 0.0001);
        let uv_per_px = input.uv_scale / max(input.size, vec2(1.0));
        let refract_uv = -normal * (refraction * lens) * uv_per_px;
        let base_uv = clamp(input.uv + refract_uv, uv_min, uv_max);
        let sample_g = textureSampleLevel(layer_texture, layer_sampler, base_uv, 0.0);
        sample_a = sample_g.a;
        rgb = sample_g.rgb;
        if (chromatic > 0.0) {
            let chroma_uv = -normal * (chromatic * lens) * uv_per_px;
            let uv_r = clamp(input.uv + refract_uv + chroma_uv, uv_min, uv_max);
            let uv_b = clamp(input.uv + refract_uv - chroma_uv, uv_min, uv_max);
            let sample_r = textureSampleLevel(layer_texture, layer_sampler, uv_r, 0.0);
            let sample_b = textureSampleLevel(layer_texture, layer_sampler, uv_b, 0.0);
            rgb = vec3(sample_r.r, sample_g.g, sample_b.b);
        }
        if (has_color_filter) {
            let luma = dot(rgb, vec3(0.2126, 0.7152, 0.0722));
            rgb = clamp(mix(vec3(luma), rgb, saturation) * brightness, vec3(0.0), vec3(sample_a));
        }
        let fresnel = edge * edge * edge;
        let light_dir = normalize(vec2(-0.35, -0.94));
        let specular = max(dot(normal, light_dir), 0.0) * fresnel;
        let gain = clamp(refraction / 8.0, 0.25, 1.0);
        let sheen = (fresnel * 0.08 + specular * 0.22) * gain;
        rgb = min(rgb + vec3(sheen) * sample_a, vec3(sample_a));
    } else {
        let sample = textureSampleLevel(
            layer_texture,
            layer_sampler,
            clamp(input.uv, uv_min, uv_max),
            0.0,
        );
        sample_a = sample.a;
        let luma = dot(sample.rgb, vec3(0.2126, 0.7152, 0.0722));
        rgb = clamp(mix(vec3(luma), sample.rgb, saturation) * brightness, vec3(0.0), vec3(sample_a));
    }
    return vec4(rgb, sample_a) * (coverage * input.opacity);
}
";

// Kawase backdrop blur: a capture blit plus the down/up pass pair. Every
// pass samples an sRGB target, so the hardware decodes to premultiplied
// linear light, filters, and re-encodes on store — the same round trip the
// software reference performs per pass. `texel_size` is one texel of the
// sampled source in uv units; the half-texel offsets derive from it.
const BACKDROP_SHADER: &str = r"
struct VertexInput {
    @location(0) position: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) texel_size: vec2<f32>,
    @location(3) uv_bounds: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) texel_size: vec2<f32>,
    @location(2) uv_bounds: vec4<f32>,
};

@vertex
fn vertex(input: VertexInput) -> VertexOutput {
    var output: VertexOutput;
    output.position = vec4(input.position, 0.0, 1.0);
    output.uv = input.uv;
    output.texel_size = input.texel_size;
    output.uv_bounds = input.uv_bounds;
    return output;
}

@group(0) @binding(0) var source_texture: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;

fn sample_clamped(uv: vec2<f32>, uv_min: vec2<f32>, uv_max: vec2<f32>) -> vec4<f32> {
    return textureSample(source_texture, source_sampler, clamp(uv, uv_min, uv_max));
}

@fragment
fn down(input: VertexOutput) -> @location(0) vec4<f32> {
    let hp = input.texel_size * 0.5;
    let uv_min = input.uv_bounds.xy;
    let uv_max = input.uv_bounds.zw;
    var sum = sample_clamped(input.uv, uv_min, uv_max) * 4.0;
    sum += sample_clamped(input.uv + vec2(-hp.x, -hp.y), uv_min, uv_max);
    sum += sample_clamped(input.uv + vec2(hp.x, hp.y), uv_min, uv_max);
    sum += sample_clamped(input.uv + vec2(hp.x, -hp.y), uv_min, uv_max);
    sum += sample_clamped(input.uv + vec2(-hp.x, hp.y), uv_min, uv_max);
    return sum / 8.0;
}

@fragment
fn up(input: VertexOutput) -> @location(0) vec4<f32> {
    let hp = input.texel_size * 0.5;
    let uv_min = input.uv_bounds.xy;
    let uv_max = input.uv_bounds.zw;
    var sum = sample_clamped(input.uv + vec2(-2.0 * hp.x, 0.0), uv_min, uv_max);
    sum += sample_clamped(input.uv + vec2(-hp.x, hp.y), uv_min, uv_max) * 2.0;
    sum += sample_clamped(input.uv + vec2(0.0, 2.0 * hp.y), uv_min, uv_max);
    sum += sample_clamped(input.uv + vec2(hp.x, hp.y), uv_min, uv_max) * 2.0;
    sum += sample_clamped(input.uv + vec2(2.0 * hp.x, 0.0), uv_min, uv_max);
    sum += sample_clamped(input.uv + vec2(hp.x, -hp.y), uv_min, uv_max) * 2.0;
    sum += sample_clamped(input.uv + vec2(0.0, -2.0 * hp.y), uv_min, uv_max);
    sum += sample_clamped(input.uv + vec2(-hp.x, -hp.y), uv_min, uv_max) * 2.0;
    return sum / 12.0;
}
";

const TEXT_SHADER: &str = r"
struct InstanceInput {
    @location(0) ndc_origin: vec2<f32>,
    @location(1) ndc_basis: vec4<f32>,
    @location(2) uv_rect: vec4<f32>,
    @location(3) tint: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) tint: vec4<f32>,
};

@vertex
fn vertex(@builtin(vertex_index) vertex_index: u32, input: InstanceInput) -> VertexOutput {
    let corner = vec2<f32>(f32(vertex_index & 1u), f32((vertex_index >> 1u) & 1u));
    let pos = input.ndc_origin + corner.x * input.ndc_basis.xy + corner.y * input.ndc_basis.zw;
    var output: VertexOutput;
    output.position = vec4(pos, 0.0, 1.0);
    output.uv = input.uv_rect.xy + corner * input.uv_rect.zw;
    output.tint = input.tint;
    return output;
}

@group(0) @binding(0) var glyph_texture: texture_2d<f32>;
@group(0) @binding(1) var glyph_sampler: sampler;

fn srgb_to_linear(color: vec3<f32>) -> vec3<f32> {
    return select(
        color / 12.92,
        pow((color + vec3(0.055)) / 1.055, vec3(2.4)),
        color > vec3(0.04045),
    );
}

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    let coverage = textureSample(glyph_texture, glyph_sampler, input.uv).r;
    let alpha = coverage * input.tint.a;
    return vec4(srgb_to_linear(input.tint.rgb) * alpha, alpha);
}
";

const TEXTURE_SHADER: &str = r"
struct InstanceInput {
    @location(0) ndc_origin: vec2<f32>,
    @location(1) ndc_basis: vec4<f32>,
    @location(2) uv_rect: vec4<f32>,
    @location(3) tint: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) tint: vec4<f32>,
};

@vertex
fn vertex(@builtin(vertex_index) vertex_index: u32, input: InstanceInput) -> VertexOutput {
    let corner = vec2<f32>(f32(vertex_index & 1u), f32((vertex_index >> 1u) & 1u));
    let pos = input.ndc_origin + corner.x * input.ndc_basis.xy + corner.y * input.ndc_basis.zw;
    var output: VertexOutput;
    output.position = vec4(pos, 0.0, 1.0);
    output.uv = input.uv_rect.xy + corner * input.uv_rect.zw;
    output.tint = input.tint;
    return output;
}

@group(0) @binding(0) var source_texture: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;

fn srgb_to_linear(color: vec3<f32>) -> vec3<f32> {
    return select(
        color / 12.92,
        pow((color + vec3(0.055)) / 1.055, vec3(2.4)),
        color > vec3(0.04045),
    );
}

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    let sample = textureSample(source_texture, source_sampler, input.uv);
    let alpha = clamp(sample.a, 0.0, 1.0);
    if (alpha <= 0.0) {
        return vec4(0.0);
    }
    // Browser compositors produce premultiplied sRGB values. Drawen's blend
    // state expects premultiplied linear values. Unpremultiply before fading
    // so the layer opacity scales the coverage, not the premultiplied color.
    let straight = sample.rgb / alpha;
    let faded = alpha * input.tint.a;
    return vec4(srgb_to_linear(straight) * faded, faded);
}
";

const IMAGE_SHADER: &str = r"
struct InstanceInput {
    @location(0) ndc_origin: vec2<f32>,
    @location(1) ndc_basis: vec4<f32>,
    @location(2) uv_rect: vec4<f32>,
    @location(3) tint: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) tint: vec4<f32>,
};

@vertex
fn vertex(@builtin(vertex_index) vertex_index: u32, input: InstanceInput) -> VertexOutput {
    let corner = vec2<f32>(f32(vertex_index & 1u), f32((vertex_index >> 1u) & 1u));
    let pos = input.ndc_origin + corner.x * input.ndc_basis.xy + corner.y * input.ndc_basis.zw;
    var output: VertexOutput;
    output.position = vec4(pos, 0.0, 1.0);
    output.uv = input.uv_rect.xy + corner * input.uv_rect.zw;
    output.tint = input.tint;
    return output;
}

@group(0) @binding(0) var source_texture: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;

fn srgb_to_linear(color: vec3<f32>) -> vec3<f32> {
    return select(
        color / 12.92,
        pow((color + vec3(0.055)) / 1.055, vec3(2.4)),
        color > vec3(0.04045),
    );
}

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    let sample = textureSample(source_texture, source_sampler, input.uv);
    let alpha = clamp(sample.a, 0.0, 1.0) * input.tint.a;
    if (alpha <= 0.0) {
        return vec4(0.0);
    }
    // RasterImage stores straight, unpremultiplied sRGBA. Do not divide by
    // alpha here: the external-texture shader already handles premultiplied
    // browser surfaces.
    return vec4(srgb_to_linear(sample.rgb) * alpha, alpha);
}
";

// Shades a gradient-filled rounded rect. The fragment computes the gradient
// coordinate analytically and samples a small 256x1 ramp texture holding the
// stop list, so a gradient stays sharp at any size without a widget-side
// raster. Corner coverage reuses the shape shader's signed-distance test. A
// 4x4 ordered dither of half a quantization step breaks the banding an 8-bit
// ramp leaves on slow gradients; it needs no memory. Matches the Vulkan
// renderer's gradient.wgsl and the software renderer's ramp sampling.
const GRADIENT_SHADER: &str = r"
struct InstanceInput {
    @location(0) ndc_origin: vec2<f32>,
    @location(1) ndc_basis: vec4<f32>,
    @location(2) size: vec2<f32>,
    // Corner radii in screen order: top-left, top-right, bottom-right,
    // bottom-left.
    @location(3) radii: vec4<f32>,
    @location(4) squircle: f32,
    // dx, dy, half_extent, kind (0 = linear, 1 = radial).
    @location(5) axis: vec4<f32>,
    // cx, cy, radius_px, unused.
    @location(6) radial: vec4<f32>,
    @location(7) opacity: f32,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) local_position: vec2<f32>,
    @location(1) @interpolate(flat) size: vec2<f32>,
    @location(2) @interpolate(flat) radii: vec4<f32>,
    @location(3) @interpolate(flat) squircle: f32,
    @location(4) @interpolate(flat) axis: vec4<f32>,
    @location(5) @interpolate(flat) radial: vec4<f32>,
    @location(6) @interpolate(flat) opacity: f32,
};

@vertex
fn vertex(@builtin(vertex_index) vertex_index: u32, input: InstanceInput) -> VertexOutput {
    let corner = vec2<f32>(f32(vertex_index & 1u), f32((vertex_index >> 1u) & 1u));
    let pos = input.ndc_origin + corner.x * input.ndc_basis.xy + corner.y * input.ndc_basis.zw;
    var output: VertexOutput;
    output.position = vec4(pos, 0.0, 1.0);
    output.local_position = corner * input.size;
    output.size = input.size;
    output.radii = input.radii;
    output.squircle = input.squircle;
    output.axis = input.axis;
    output.radial = input.radial;
    output.opacity = input.opacity;
    return output;
}

fn rounded_box_distance(
    point: vec2<f32>,
    half_size: vec2<f32>,
    radii: vec4<f32>,
    squircle: f32,
) -> f32 {
    // Each quadrant rounds with its own radius; on the axes the field is
    // radius-independent, so the pieces join continuously.
    let radius = select(
        select(radii.x, radii.y, point.x > 0.0),
        select(radii.w, radii.z, point.x > 0.0),
        point.y > 0.0,
    );
    let corner = max(half_size - vec2(radius), vec2(0.0));
    let offset = abs(point) - corner;
    let legs = max(offset, vec2(0.0));
    var outside = length(legs);
    if (squircle > 2.0 && legs.x > 0.0 && legs.y > 0.0) {
        // An Lp norm with exponent above 2 flattens the arc toward a
        // squircle; it never grows faster than the Euclidean length, so the
        // derivative-based antialiasing width stays valid.
        outside = pow(pow(legs.x, squircle) + pow(legs.y, squircle), 1.0 / squircle);
    }
    return outside + min(max(offset.x, offset.y), 0.0) - radius;
}

fn srgb_to_linear(color: vec3<f32>) -> vec3<f32> {
    return select(
        color / 12.92,
        pow((color + vec3(0.055)) / 1.055, vec3(2.4)),
        color > vec3(0.04045),
    );
}

// One entry of the 2x2 seed pattern of the Bayer matrix.
fn bayer_seed(x: u32, y: u32) -> u32 {
    return 2 * (x ^ y) + y;
}

// The 4x4 Bayer index (0..15) of a framebuffer pixel, built from the seed
// pattern rather than a stored table.
fn bayer_index(pixel: vec2<u32>) -> f32 {
    let low = bayer_seed(pixel.x & 1u, pixel.y & 1u);
    let high = bayer_seed((pixel.x >> 1u) & 1u, (pixel.y >> 1u) & 1u);
    return f32(4 * low + high);
}

@group(0) @binding(0) var ramp_texture: texture_2d<f32>;
@group(0) @binding(1) var ramp_sampler: sampler;

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    let distance = rounded_box_distance(
        input.local_position - input.size * 0.5,
        input.size * 0.5,
        input.radii,
        input.squircle,
    );
    let antialias_width = max(fwidth(distance), 0.001);
    let coverage = 1.0 - smoothstep(-antialias_width, antialias_width, distance);
    if (coverage <= 0.0) {
        discard;
    }
    var t = 0.0;
    if (input.axis.w < 0.5) {
        let half_extent = input.axis.z;
        if (half_extent > 0.000001) {
            let projection =
                (input.local_position.x - input.size.x * 0.5) * input.axis.x
                + (input.local_position.y - input.size.y * 0.5) * input.axis.y;
            t = clamp((projection + half_extent) / (2.0 * half_extent), 0.0, 1.0);
        }
    } else {
        let distance_to_center = length(input.local_position - input.radial.xy);
        t = clamp(distance_to_center / max(input.radial.z, 1.0), 0.0, 1.0);
    }
    // Texel-center mapping: t=0 and t=1 sample the exact end colors of the
    // 256-texel ramp instead of a half-texel blend past them.
    let uv = vec2((t * 255.0 + 0.5) / 256.0, 0.5);
    let sample = textureSample(ramp_texture, ramp_sampler, uv);
    // Ordered dithering before linearization: each pixel is biased by at most
    // half of one 8-bit step, so a flat area keeps its color and a slow
    // gradient trades visible bands for an imperceptible pattern.
    let pixel = vec2<u32>(u32(input.position.x), u32(input.position.y));
    let dither = ((bayer_index(pixel) + 0.5) / 16.0 - 0.5) / 255.0;
    let dithered = clamp(sample.rgb + vec3(dither), vec3(0.0), vec3(1.0));
    let alpha = clamp(sample.a, 0.0, 1.0) * coverage * input.opacity;
    return vec4(srgb_to_linear(dithered) * alpha, alpha);
}
";

// Copies the retained offscreen frame to the swapchain image verbatim. The
// offscreen already holds premultiplied linear values, so no conversion or
// blending happens here; one fullscreen triangle covers the surface.
const BLIT_SHADER: &str = r"
struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> VertexOutput {
    var output: VertexOutput;
    let uv = vec2(f32((index << 1u) & 2u), f32(index & 2u));
    output.position = vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    output.uv = uv;
    return output;
}

@group(0) @binding(0) var source_texture: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    return textureSample(source_texture, source_sampler, input.uv);
}
";

// Rasterizes a CubeX scene into an offscreen sRGB target. The camera matrix is
// shared by every instance; per-instance model and normal matrices and the
// material arrive through a read-only storage buffer indexed by instance.
// Shading mirrors cubex::Renderer: ambient plus directional, point, and spot
// lights, a cheap Lambert path for default materials, and Cook-Torrance GGX
// specular for metallic, rough, or emissive ones.
#[cfg(feature = "cubex")]
const SCENE_SHADER: &str = r"
const MAX_DIRECTIONAL: u32 = 8u;
const MAX_POINT: u32 = 128u;
const MAX_SPOT: u32 = 32u;
const MAX_CASCADES: u32 = 4u;
const PI: f32 = 3.141592653589793;
const MIN_ROUGHNESS: f32 = 0.05;
const DIELECTRIC_F0: f32 = 0.04;
const LIGHT_EPSILON: f32 = 0.000001;
// Must match cubex::SHADOW_MAP_SIZE and cubex::SHADOW_DEPTH_BIAS; a unit test
// guards the pair.
const SHADOW_SIZE: f32 = 1024.0;
const SHADOW_BIAS: f32 = 0.0025;

struct Globals {
    view_projection: mat4x4<f32>,
    view: mat4x4<f32>,
    inv_view_projection: mat4x4<f32>,
    light_view_projection: array<mat4x4<f32>, 4>,
    cascade_splits: vec4<f32>,
    camera_position: vec4<f32>,
    ambient: vec4<f32>,
    fog_color: vec4<f32>,
    sky: vec4<f32>,
    horizon: vec4<f32>,
    fog_params: vec4<f32>,
    counts: vec4<f32>,
    directional: array<vec4<f32>, 16>,
    point: array<vec4<f32>, 256>,
    spot: array<vec4<f32>, 128>,
};

struct Instance {
    model: mat4x4<f32>,
    normal_x: vec4<f32>,
    normal_y: vec4<f32>,
    normal_z: vec4<f32>,
    base_color: vec4<f32>,
    emissive: vec4<f32>,
    params: vec4<f32>,
    flags: vec4<f32>,
    uv_transform: vec4<f32>,
    anim_params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var<storage, read> instances: array<Instance>;
@group(1) @binding(0) var base_color_texture: texture_2d_array<f32>;
@group(1) @binding(1) var base_color_sampler: sampler;
@group(2) @binding(0) var shadow_map: texture_depth_2d_array;
@group(2) @binding(1) var shadow_sampler: sampler_comparison;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) texture_layer: u32,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) flags: vec4<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) world_position: vec3<f32>,
    @location(5) emissive: vec3<f32>,
    @location(6) params: vec4<f32>,
    @location(7) @interpolate(flat) texture_layer: u32,
    @location(8) view_depth: f32,
};

fn apply_sway(world_pos: vec3<f32>, amp: f32, freq: f32, time: f32) -> vec3<f32> {
    if (amp <= 0.0) {
        return world_pos;
    }
    let phase = world_pos.x * 0.7 + world_pos.z * 0.9 + time * freq;
    return vec3(
        world_pos.x + sin(phase) * amp,
        world_pos.y,
        world_pos.z + cos(phase * 0.85) * amp * 0.7,
    );
}

@vertex
fn vertex(input: VertexInput, @builtin(instance_index) instance_index: u32) -> VertexOutput {
    let instance = instances[instance_index];
    let time = globals.camera_position.w;
    let world_raw = instance.model * vec4(input.position, 1.0);
    let world = vec4(
        apply_sway(world_raw.xyz, instance.anim_params.z, instance.anim_params.w, time),
        1.0,
    );
    let view_pos = globals.view * world;
    let normal_matrix = mat3x3<f32>(
        instance.normal_x.xyz,
        instance.normal_y.xyz,
        instance.normal_z.xyz,
    );
    var output: VertexOutput;
    output.position = globals.view_projection * world;
    output.normal = normal_matrix * input.normal;
    output.color = instance.base_color * input.color;
    output.flags = instance.flags;
    output.uv = input.uv * instance.uv_transform.zw + instance.uv_transform.xy + instance.anim_params.xy * time;
    output.world_position = world.xyz;
    output.emissive = instance.emissive.xyz;
    output.params = instance.params;
    output.texture_layer = input.texture_layer + u32(max(instance.params.w, 0.0) + 0.5);
    output.view_depth = -view_pos.z;
    return output;
}

fn srgb_channel_to_linear(v: f32) -> f32 {
    if (v <= 0.04045) {
        return v / 12.92;
    }
    return pow((v + 0.055) / 1.055, 2.4);
}

fn decode_oct_normal(packed: u32) -> vec3<f32> {
    let raw_x = i32(packed << 24u) >> 24u;
    let raw_y = i32(packed << 16u) >> 24u;
    if (raw_x == -128 && raw_y == -128) {
        return vec3(0.0);
    }
    let ox = clamp(f32(raw_x) / 127.0, -1.0, 1.0);
    let oy = clamp(f32(raw_y) / 127.0, -1.0, 1.0);
    let oz = 1.0 - abs(ox) - abs(oy);
    var nx = ox;
    var ny = oy;
    if (oz < 0.0) {
        nx = (1.0 - abs(oy)) * select(-1.0, 1.0, ox >= 0.0);
        ny = (1.0 - abs(ox)) * select(-1.0, 1.0, oy >= 0.0);
    }
    return normalize_or_zero(vec3(nx, ny, oz));
}

struct CompactVertexInput {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color_srgb: vec4<f32>,
    @location(3) normal_and_layer: u32,
};

@vertex
fn vertex_compact(input: CompactVertexInput, @builtin(instance_index) instance_index: u32) -> VertexOutput {
    let instance = instances[instance_index];
    let time = globals.camera_position.w;
    let world_raw = instance.model * vec4(input.position, 1.0);
    let world = vec4(
        apply_sway(world_raw.xyz, instance.anim_params.z, instance.anim_params.w, time),
        1.0,
    );
    let view_pos = globals.view * world;
    let normal_matrix = mat3x3<f32>(
        instance.normal_x.xyz,
        instance.normal_y.xyz,
        instance.normal_z.xyz,
    );
    let decoded_normal = decode_oct_normal(input.normal_and_layer);
    let linear_color = vec4(
        srgb_channel_to_linear(input.color_srgb.r),
        srgb_channel_to_linear(input.color_srgb.g),
        srgb_channel_to_linear(input.color_srgb.b),
        input.color_srgb.a,
    );
    var output: VertexOutput;
    output.position = globals.view_projection * world;
    output.normal = normal_matrix * decoded_normal;
    output.color = instance.base_color * linear_color;
    output.flags = instance.flags;
    output.uv = input.uv * instance.uv_transform.zw + instance.uv_transform.xy + instance.anim_params.xy * time;
    output.world_position = world.xyz;
    output.emissive = instance.emissive.xyz;
    output.params = instance.params;
    output.texture_layer = (input.normal_and_layer >> 16u) + u32(max(instance.params.w, 0.0) + 0.5);
    output.view_depth = -view_pos.z;
    return output;
}

fn shadow_tap(texel: vec2<f32>, layer: i32, depth: f32) -> f32 {
    let clamped = clamp(texel, vec2(0.0), vec2(SHADOW_SIZE - 1.0));
    let uv = (clamped + vec2(0.5)) / SHADOW_SIZE;
    return textureSampleCompareLevel(shadow_map, shadow_sampler, uv, layer, depth);
}

// Percentage-closer filtering over a 2x2 texel neighborhood, mirrored by
// cubex::Renderer. Returns 1.0 when fully lit and 0.0 when fully shadowed.
fn shadow_factor(world_pos: vec3<f32>, view_depth: f32, cascade_count: u32) -> f32 {
    var cascade = cascade_count - 1u;
    if (cascade_count > 1u) {
        if (view_depth <= globals.cascade_splits.x) {
            cascade = 0u;
        } else if (view_depth <= globals.cascade_splits.y && cascade_count > 1u) {
            cascade = 1u;
        } else if (view_depth <= globals.cascade_splits.z && cascade_count > 2u) {
            cascade = 2u;
        } else {
            cascade = cascade_count - 1u;
        }
    }
    let coord = (globals.light_view_projection[cascade] * vec4(world_pos, 1.0)).xyz;
    let u = coord.x * 0.5 + 0.5;
    let v = 0.5 - coord.y * 0.5;
    let depth = coord.z - SHADOW_BIAS;
    if (u < 0.0 || u > 1.0 || v < 0.0 || v > 1.0 || depth < 0.0 || depth > 1.0) {
        return 1.0;
    }
    let layer = i32(cascade);
    let texel = vec2(u, v) * SHADOW_SIZE - vec2(0.5);
    let base = floor(texel);
    let f = texel - base;
    let s00 = shadow_tap(base, layer, depth);
    let s10 = shadow_tap(base + vec2(1.0, 0.0), layer, depth);
    let s01 = shadow_tap(base + vec2(0.0, 1.0), layer, depth);
    let s11 = shadow_tap(base + vec2(1.0, 1.0), layer, depth);
    let top = s00 + (s10 - s00) * f.x;
    let bottom = s01 + (s11 - s01) * f.x;
    return top + (bottom - top) * f.y;
}

fn normalize_or_zero(vector: vec3<f32>) -> vec3<f32> {
    let length_squared = dot(vector, vector);
    if (length_squared > 0.0) {
        return vector * inverseSqrt(length_squared);
    }
    return vec3(0.0);
}

// Windowed inverse-square attenuation, mirrored by cubex::Renderer.
fn point_attenuation(distance: f32, range: f32) -> f32 {
    if (distance >= range) {
        return 0.0;
    }
    let ratio = distance / range;
    let squared = ratio * ratio;
    let window = max(1.0 - squared * squared, 0.0);
    return window * window / (distance * distance + 1.0);
}

// Smooth cone falloff between the outer and inner cosines. A zero-width cone
// becomes a hard edge.
fn cone_factor(cos_angle: f32, cos_inner: f32, cos_outer: f32) -> f32 {
    let span = cos_inner - cos_outer;
    var t = 0.0;
    if (span > LIGHT_EPSILON) {
        t = clamp((cos_angle - cos_outer) / span, 0.0, 1.0);
    } else if (cos_angle >= cos_inner) {
        t = 1.0;
    }
    return t * t * (3.0 - 2.0 * t);
}

struct PositionalLight {
    direction: vec3<f32>,
    radiance: vec3<f32>,
    is_active: bool,
};

fn positional_radiance(
    position: vec3<f32>,
    light_position: vec3<f32>,
    color: vec3<f32>,
    intensity: f32,
    range: f32,
    has_cone: bool,
    aim: vec3<f32>,
    cos_inner: f32,
    cos_outer: f32,
) -> PositionalLight {
    var result: PositionalLight;
    result.direction = vec3(0.0);
    result.radiance = vec3(0.0);
    result.is_active = false;
    let delta = light_position - position;
    let distance = length(delta);
    let attenuation = point_attenuation(distance, range);
    if (attenuation <= 0.0) {
        return result;
    }
    let direction = delta / max(distance, LIGHT_EPSILON);
    var factor = 1.0;
    if (has_cone) {
        factor = cone_factor(dot(-direction, aim), cos_inner, cos_outer);
        if (factor <= 0.0) {
            return result;
        }
    }
    result.direction = direction;
    result.radiance = color * (intensity * attenuation * factor);
    result.is_active = true;
    return result;
}

fn shade_lambert(base: vec3<f32>, normal: vec3<f32>, position: vec3<f32>, shadow: f32) -> vec3<f32> {
    var illumination = globals.ambient.rgb;
    let directional_count = min(u32(globals.counts.x), MAX_DIRECTIONAL);
    for (var index = 0u; index < directional_count; index = index + 1u) {
        let direction = normalize(globals.directional[index * 2u].xyz);
        let lambert = max(dot(normal, direction), 0.0);
        // Only the key directional light casts the shadow map.
        let factor = select(1.0, shadow, index == 0u);
        illumination = illumination
            + globals.directional[index * 2u + 1u].rgb * (globals.directional[index * 2u].w * lambert * factor);
    }
    let point_count = min(u32(globals.counts.y), MAX_POINT);
    for (var index = 0u; index < point_count; index = index + 1u) {
        let position_range = globals.point[index * 2u];
        let color_intensity = globals.point[index * 2u + 1u];
        let light = positional_radiance(
            position, position_range.xyz, color_intensity.rgb, color_intensity.w,
            position_range.w, false, vec3(0.0), 0.0, 0.0,
        );
        if (!light.is_active) {
            continue;
        }
        let lambert = max(dot(normal, light.direction), 0.0);
        illumination = illumination + light.radiance * lambert;
    }
    let spot_count = min(u32(globals.counts.z), MAX_SPOT);
    for (var index = 0u; index < spot_count; index = index + 1u) {
        let position_range = globals.spot[index * 4u];
        let direction_cos_inner = globals.spot[index * 4u + 1u];
        let color_intensity = globals.spot[index * 4u + 2u];
        let cos_outer = globals.spot[index * 4u + 3u].x;
        let light = positional_radiance(
            position, position_range.xyz, color_intensity.rgb, color_intensity.w,
            position_range.w, true, normalize(direction_cos_inner.xyz),
            direction_cos_inner.w, cos_outer,
        );
        if (!light.is_active) {
            continue;
        }
        let lambert = max(dot(normal, light.direction), 0.0);
        illumination = illumination + light.radiance * lambert;
    }
    return base * illumination;
}

// Cook-Torrance GGX specular with Smith visibility and Schlick fresnel,
// mirrored term-for-term by cubex::Renderer.
fn pbr_brdf(
    base: vec3<f32>,
    f0: vec3<f32>,
    normal: vec3<f32>,
    view: vec3<f32>,
    to_light: vec3<f32>,
    light_cosine: f32,
    roughness: f32,
    metallic: f32,
) -> vec3<f32> {
    let half_vector = normalize_or_zero(to_light + view);
    let view_cosine = max(dot(normal, view), 0.0001);
    let half_cosine = max(dot(normal, half_vector), 0.0);
    let view_half_cosine = max(dot(view, half_vector), 0.0);
    let alpha = roughness * roughness;
    let denominator = half_cosine * half_cosine * (alpha - 1.0) + 1.0;
    let distribution = alpha / (PI * denominator * denominator);
    let k = (roughness + 1.0) * (roughness + 1.0) / 8.0;
    let visibility_view = view_cosine / (view_cosine * (1.0 - k) + k);
    let visibility_light = light_cosine / (light_cosine * (1.0 - k) + k);
    let f = 1.0 - view_half_cosine;
    let fresnel_power = f * f * f * f * f;
    let fresnel = f0 + (vec3(1.0) - f0) * fresnel_power;
    let specular = fresnel * (distribution * visibility_view * visibility_light)
        / (4.0 * view_cosine * light_cosine + 0.0001);
    let diffuse = (vec3(1.0) - fresnel) * (1.0 - metallic);
    return diffuse * base * (1.0 / PI) + specular;
}

fn shade_pbr(
    base: vec3<f32>,
    normal: vec3<f32>,
    position: vec3<f32>,
    emissive: vec3<f32>,
    metallic_roughness: vec2<f32>,
    shadow: f32,
) -> vec3<f32> {
    let metallic = metallic_roughness.x;
    let roughness = max(metallic_roughness.y, MIN_ROUGHNESS);
    let view = normalize_or_zero(globals.camera_position.xyz - position);
    let f0 = vec3(DIELECTRIC_F0) + (base - vec3(DIELECTRIC_F0)) * metallic;
    var color = base * globals.ambient.rgb * (1.0 - metallic) + emissive;
    // Roughness-attenuated ambient specular stands in for an environment map.
    color = color + f0 * globals.ambient.rgb * (1.0 - roughness);
    let directional_count = min(u32(globals.counts.x), MAX_DIRECTIONAL);
    for (var index = 0u; index < directional_count; index = index + 1u) {
        let direction = normalize(globals.directional[index * 2u].xyz);
        let ndotl = max(dot(normal, direction), 0.0);
        if (ndotl <= 0.0) {
            continue;
        }
        let brdf = pbr_brdf(base, f0, normal, view, direction, ndotl, roughness, metallic);
        let factor = select(1.0, shadow, index == 0u);
        let radiance = globals.directional[index * 2u + 1u].rgb * (globals.directional[index * 2u].w * factor);
        color = color + brdf * radiance * ndotl;
    }
    let point_count = min(u32(globals.counts.y), MAX_POINT);
    for (var index = 0u; index < point_count; index = index + 1u) {
        let position_range = globals.point[index * 2u];
        let color_intensity = globals.point[index * 2u + 1u];
        let light = positional_radiance(
            position, position_range.xyz, color_intensity.rgb, color_intensity.w,
            position_range.w, false, vec3(0.0), 0.0, 0.0,
        );
        if (!light.is_active) {
            continue;
        }
        let ndotl = max(dot(normal, light.direction), 0.0);
        if (ndotl <= 0.0) {
            continue;
        }
        let brdf = pbr_brdf(base, f0, normal, view, light.direction, ndotl, roughness, metallic);
        color = color + brdf * light.radiance * ndotl;
    }
    let spot_count = min(u32(globals.counts.z), MAX_SPOT);
    for (var index = 0u; index < spot_count; index = index + 1u) {
        let position_range = globals.spot[index * 4u];
        let direction_cos_inner = globals.spot[index * 4u + 1u];
        let color_intensity = globals.spot[index * 4u + 2u];
        let cos_outer = globals.spot[index * 4u + 3u].x;
        let light = positional_radiance(
            position, position_range.xyz, color_intensity.rgb, color_intensity.w,
            position_range.w, true, normalize(direction_cos_inner.xyz),
            direction_cos_inner.w, cos_outer,
        );
        if (!light.is_active) {
            continue;
        }
        let ndotl = max(dot(normal, light.direction), 0.0);
        if (ndotl <= 0.0) {
            continue;
        }
        let brdf = pbr_brdf(base, f0, normal, view, light.direction, ndotl, roughness, metallic);
        color = color + brdf * light.radiance * ndotl;
    }
    return color;
}

@fragment
fn fragment(input: VertexOutput, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    // Sample before any non-uniform branch so WGSL derivative uniformity holds.
    let max_layer = max(textureNumLayers(base_color_texture), 1u) - 1u;
    let layer = min(input.texture_layer, max_layer);
    let sampled = textureSample(base_color_texture, base_color_sampler, input.uv, layer);
    // Shadow comparison uses textureSampleCompareLevel (explicit LOD), so
    // gating on per-instance receive_shadows and shading mode is safe and skips
    // 4 taps when off or unlit.
    let shading_mode = u32(input.flags.x + 0.5);
    let receive_shadows = input.params.z > 0.5;
    var shadow = 1.0;
    let cascade_count = min(u32(globals.counts.w), MAX_CASCADES);
    if (cascade_count > 0u && receive_shadows && shading_mode != 2u) {
        shadow = shadow_factor(input.world_position, input.view_depth, cascade_count);
    }
    // Back faces are discarded unless the material is double sided. Rendering
    // with culling disabled keeps a single pipeline for both cases and lets the
    // fragment shader flip the normal for the visible back side.
    let double_sided = input.flags.y > 0.5;
    if (!front_facing && !double_sided) {
        discard;
    }
    let base = input.color * sampled;
    if (input.flags.w >= 0.0 && base.a < input.flags.w) {
        discard;
    }
    var rgb: vec3<f32>;
    if (shading_mode == 2u) {
        rgb = base.rgb + input.emissive;
    } else if (shading_mode == 3u) {
        let lit = clamp(
            globals.ambient.rgb + (vec3(1.0) - globals.ambient.rgb) * shadow,
            vec3(0.0),
            vec3(1.0),
        );
        rgb = base.rgb * lit + input.emissive;
    } else {
        var normal = input.normal;
        if (!front_facing) {
            normal = -normal;
        }
        let normal_length_squared = dot(normal, normal);
        if (normal_length_squared > 0.0) {
            normal = normal * inverseSqrt(normal_length_squared);
        } else {
            normal = vec3(0.0);
        }
        if (shading_mode == 1u) {
            rgb = shade_pbr(base.rgb, normal, input.world_position, input.emissive, input.params.xy, shadow);
        } else {
            rgb = shade_lambert(base.rgb, normal, input.world_position, shadow) + input.emissive;
        }
    }
    // Fog blends every surface, unlit ones included, in linear space.
    if (globals.fog_params.x > 0.5) {
        let distance = length(globals.camera_position.xyz - input.world_position);
        var t = 0.0;
        if (globals.fog_params.x < 1.5) {
            t = clamp(
                (distance - globals.fog_params.y) / (globals.fog_params.z - globals.fog_params.y),
                0.0, 1.0,
            );
        } else {
            t = clamp(1.0 - exp(-globals.fog_params.w * distance), 0.0, 1.0);
        }
        rgb = rgb + (globals.fog_color.rgb - rgb) * t;
    }
    return vec4(rgb, base.a);
}
";

// Paints the sky-to-horizon background gradient over a cleared scene target.
// The globals prefix must match SCENE_SHADER's layout through `horizon`.
#[cfg(feature = "cubex")]
const SCENE_BACKGROUND_SHADER: &str = r"
struct BackgroundGlobals {
    view_projection: mat4x4<f32>,
    view: mat4x4<f32>,
    inv_view_projection: mat4x4<f32>,
    light_view_projection: array<mat4x4<f32>, 4>,
    cascade_splits: vec4<f32>,
    camera_position: vec4<f32>,
    ambient: vec4<f32>,
    fog_color: vec4<f32>,
    sky: vec4<f32>,
    horizon: vec4<f32>,
};

@group(0) @binding(0) var<uniform> globals: BackgroundGlobals;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) t: f32,
};

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> VertexOutput {
    var output: VertexOutput;
    let uv = vec2(f32((index << 1u) & 2u), f32(index & 2u));
    output.position = vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    // t = (y + 0.5) / height at pixel centers, matching the CPU row clear.
    output.t = uv.y;
    return output;
}

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    return globals.sky + (globals.horizon - globals.sky) * input.t;
}
";

// Paints a cubemap skybox over a cleared scene target using inverse
// view-projection to reconstruct world ray directions.
#[cfg(feature = "cubex")]
const SCENE_SKYBOX_SHADER: &str = r"
struct SkyboxGlobals {
    view_projection: mat4x4<f32>,
    view: mat4x4<f32>,
    inv_view_projection: mat4x4<f32>,
    light_view_projection: array<mat4x4<f32>, 4>,
    cascade_splits: vec4<f32>,
    camera_position: vec4<f32>,
};

@group(0) @binding(0) var<uniform> globals: SkyboxGlobals;
@group(1) @binding(0) var skybox_texture: texture_cube<f32>;
@group(1) @binding(1) var skybox_sampler: sampler;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> VertexOutput {
    var output: VertexOutput;
    let uv = vec2(f32((index << 1u) & 2u), f32(index & 2u));
    let ndc = vec2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    output.position = vec4(ndc, 0.0, 1.0);
    output.ndc = ndc;
    return output;
}

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    let far_h = globals.inv_view_projection * vec4(input.ndc, 1.0, 1.0);
    let near_h = globals.inv_view_projection * vec4(input.ndc, 0.0, 1.0);
    let far_world = far_h.xyz / far_h.w;
    let near_world = near_h.xyz / near_h.w;
    let direction = normalize(far_world - near_world);
    return textureSample(skybox_texture, skybox_sampler, direction);
}
";

// Unlit depth-tested 3D line list shader for axes, grids, bounds, and
// wireframes. Shares the scene globals prefix (`view_projection`).
#[cfg(feature = "cubex")]
const SCENE_LINE_SHADER: &str = r"
struct LineGlobals {
    view_projection: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> globals: LineGlobals;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vertex(input: VertexInput) -> VertexOutput {
    var output: VertexOutput;
    output.position = globals.view_projection * vec4(input.position, 1.0);
    output.color = input.color;
    return output;
}

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    return input.color;
}
";

// Depth-only pass that renders every instance into one directional shadow
// cascade. `globals` holds the active cascade's light view-projection matrix.
#[cfg(feature = "cubex")]
const SCENE_SHADOW_SHADER: &str = r"
struct ShadowGlobals {
    light_view_projection: mat4x4<f32>,
    params: vec4<f32>,
};

struct Instance {
    model: mat4x4<f32>,
    normal_x: vec4<f32>,
    normal_y: vec4<f32>,
    normal_z: vec4<f32>,
    base_color: vec4<f32>,
    emissive: vec4<f32>,
    params: vec4<f32>,
    flags: vec4<f32>,
    uv_transform: vec4<f32>,
    anim_params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> globals: ShadowGlobals;
@group(0) @binding(1) var<storage, read> instances: array<Instance>;

struct VertexInput {
    @location(0) position: vec3<f32>,
};

@vertex
fn vertex(input: VertexInput, @builtin(instance_index) instance_index: u32) -> @builtin(position) vec4<f32> {
    let instance = instances[instance_index];
    var world = (instance.model * vec4(input.position, 1.0)).xyz;
    let amp = instance.anim_params.z;
    if (amp > 0.0) {
        let phase = world.x * 0.7 + world.z * 0.9 + globals.params.x * instance.anim_params.w;
        world = vec3(
            world.x + sin(phase) * amp,
            world.y,
            world.z + cos(phase * 0.85) * amp * 0.7,
        );
    }
    return globals.light_view_projection * vec4(world, 1.0);
}
";

// Composites the linear, straight-alpha scene target into the retained frame.
// The target uses an sRGB format, so `textureSample` already returns linear
// values; only premultiplication is needed.
#[cfg(feature = "cubex")]
const SCENE_COMPOSITE_SHADER: &str = r"
struct VertexInput {
    @location(0) position: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) opacity: f32,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) opacity: f32,
};

@vertex
fn vertex(input: VertexInput) -> VertexOutput {
    var output: VertexOutput;
    output.position = vec4(input.position, 0.0, 1.0);
    output.uv = input.uv;
    output.opacity = input.opacity;
    return output;
}

@group(0) @binding(0) var source_texture: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    let sample = textureSample(source_texture, source_sampler, input.uv);
    let alpha = clamp(sample.a, 0.0, 1.0) * input.opacity;
    if (alpha <= 0.0) {
        return vec4(0.0);
    }
    return vec4(sample.rgb * alpha, alpha);
}
";

/// GPU presentation or initialization failure.
#[derive(Debug)]
pub enum GpuError {
    /// `wgpu` could not create a surface for the native window target.
    SurfaceCreation(wgpu::CreateSurfaceError),
    /// No compatible GPU adapter was available for the surface.
    Adapter(wgpu::RequestAdapterError),
    /// The selected adapter could not create a logical GPU device.
    Device(wgpu::RequestDeviceError),
    /// The surface does not support the selected adapter.
    UnsupportedSurface,
    /// A zero-sized surface was requested.
    InvalidSurfaceSize,
}

impl fmt::Display for GpuError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SurfaceCreation(error) => {
                write!(formatter, "could not create GPU surface: {error}")
            }
            Self::Adapter(error) => write!(
                formatter,
                "could not find a compatible GPU adapter: {error}"
            ),
            Self::Device(error) => write!(formatter, "could not create GPU device: {error}"),
            Self::UnsupportedSurface => {
                formatter.write_str("GPU adapter does not support the window surface")
            }
            Self::InvalidSurfaceSize => {
                formatter.write_str("GPU surface dimensions must be non-zero")
            }
        }
    }
}

impl std::error::Error for GpuError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::SurfaceCreation(error) => Some(error),
            Self::Adapter(error) => Some(error),
            Self::Device(error) => Some(error),
            Self::UnsupportedSurface | Self::InvalidSurfaceSize => None,
        }
    }
}

/// Why a [`GpuRenderer`] could not execute a display list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GpuRendererError {
    /// A coordinate, radius, width, or transform component was not finite.
    NonFiniteGeometry,
    /// A scale factor was not finite and positive.
    InvalidScaleFactor,
    /// A restore was issued without a preceding save.
    UnmatchedRestore,
    /// A clip pop was issued without a preceding clip.
    UnmatchedClipPop,
    /// An opacity pop was issued without a preceding opacity push.
    UnmatchedOpacityPop,
    /// A layer pop was issued without a preceding layer push.
    UnmatchedLayerPop,
    /// Rendering ended with a layer that was never popped.
    UnmatchedLayerPush,
    /// A layer exceeded the device's maximum texture dimension.
    LayerTooLarge,
    /// Rendering ended with a state that was never restored.
    UnmatchedSave,
    /// A display list referenced a texture that was not registered with this
    /// renderer.
    UnknownTexture,
    /// Text for a frame does not fit in the largest supported glyph atlas.
    TextAtlasFull,
    /// A `CubeX` scene exceeded an addressable GPU resource limit.
    #[cfg(feature = "cubex")]
    SceneTooLarge,
    /// The display list contained a 3D scene, but this build was compiled
    /// without the `cubex` feature.
    UnsupportedScene,
}

impl fmt::Display for GpuRendererError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NonFiniteGeometry => "renderer received non-finite or negative geometry",
            Self::InvalidScaleFactor => "render scale factor must be finite and positive",
            Self::UnmatchedRestore => "display list restored an empty state stack",
            Self::UnmatchedClipPop => "display list popped an empty clip stack",
            Self::UnmatchedOpacityPop => "display list popped an empty opacity stack",
            Self::UnmatchedLayerPop => "display list popped an empty layer stack",
            Self::UnmatchedLayerPush => "display list ended with an unpopped layer",
            Self::LayerTooLarge => "offscreen layer exceeds the maximum texture dimension",
            Self::UnmatchedSave => "display list ended with an unbalanced save",
            Self::UnknownTexture => "display list referenced an unregistered GPU texture",
            Self::TextAtlasFull => {
                "text for this frame exceeds the maximum 2048 by 2048 glyph atlas"
            }
            #[cfg(feature = "cubex")]
            Self::SceneTooLarge => "CubeX scene exceeds an addressable GPU resource limit",
            Self::UnsupportedScene => "GPU renderer was built without cubex scene support",
        })
    }
}

impl std::error::Error for GpuRendererError {}

/// Byte budgets for the renderer's GPU-backed caches.
///
/// Each budget caps the pixels retained by one cache. The defaults balance a
/// typical desktop window; see [`GpuRenderer::set_cache_budgets`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GpuCacheBudgets {
    /// Pixels retained by the raster image LRU before eviction.
    pub raster_image_bytes: usize,
    /// Pixels retained by the composed text bitmap LRU before eviction.
    pub text_bitmap_bytes: usize,
    /// Pixels held by the recycled image texture pool.
    pub texture_pool_bytes: usize,
}

impl Default for GpuCacheBudgets {
    fn default() -> Self {
        Self {
            raster_image_bytes: RASTER_IMAGE_CACHE_BYTES,
            text_bitmap_bytes: TEXT_BITMAP_CACHE_BYTES,
            texture_pool_bytes: IMAGE_TEXTURE_POOL_BYTES,
        }
    }
}

/// Byte budgets for the `CubeX` 3D GPU caches (meshes, textures, and render
/// targets). See [`GpuRenderer::set_scene_cache_budgets`].
#[cfg(feature = "cubex")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SceneCacheBudgets {
    /// GPU bytes retained by the `CubeX` mesh vertex/index buffer LRU.
    pub mesh_bytes: usize,
    /// GPU bytes retained by the `CubeX` texture / texture-array LRU.
    pub texture_bytes: usize,
    /// GPU bytes retained by the `CubeX` offscreen render target pool.
    pub target_bytes: usize,
}

#[cfg(feature = "cubex")]
impl Default for SceneCacheBudgets {
    fn default() -> Self {
        Self {
            mesh_bytes: SCENE_MESH_CACHE_BYTES,
            texture_bytes: SCENE_TEXTURE_CACHE_BYTES,
            target_bytes: SCENE_TARGET_BUDGET_BYTES,
        }
    }
}

/// Per-frame `CubeX` 3D rendering counters recorded during [`GpuRenderer::render`].
#[cfg(feature = "cubex")]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SceneFrameStats {
    /// Number of `DrawScene` commands rendered in the last frame.
    pub scenes_rendered: usize,
    /// Total mesh instances across all rendered scenes.
    pub instances_total: usize,
    /// Instances culled by the camera view frustum.
    pub instances_culled: usize,
    /// Visible mesh instances drawn (opaque + alpha-cutout + transparent).
    pub instances_drawn: usize,
    /// Camera-facing billboards drawn.
    pub billboards_drawn: usize,
    /// Instanced GPU draw calls issued in the opaque/alpha-cutout pass.
    pub draw_calls_opaque: usize,
    /// Instanced GPU draw calls issued in the transparent pass (after
    /// run-length batching).
    pub draw_calls_transparent: usize,
    /// Instanced GPU draw calls issued across all directional shadow cascades.
    pub draw_calls_shadow: usize,
    /// Total triangles submitted to the main color pass.
    pub triangles_submitted: u64,
    /// Whether the full-window direct scene rendering fast path was used.
    pub direct_present: bool,
}

/// A snapshot of the renderer's GPU cache occupancy.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GpuCacheStats {
    /// Number of raster images currently cached.
    pub raster_image_entries: usize,
    /// Pixel bytes retained by the raster image cache.
    pub raster_image_bytes: usize,
    /// Number of composed text bitmaps currently cached.
    pub text_bitmap_entries: usize,
    /// Pixel bytes retained by the text bitmap cache.
    pub text_bitmap_bytes: usize,
    /// Pixel bytes held by the recycled texture pool, ready for reuse.
    pub texture_pool_bytes: usize,
    /// GPU bytes held by the offscreen target pool shared by layers and
    /// backdrop blurs.
    pub layer_target_bytes: usize,
    /// Pixel bytes of the single oversized image kept outside the LRU.
    pub oversized_image_bytes: usize,
    /// Number of gradient stop lists currently cached as ramp textures.
    pub gradient_ramp_entries: usize,
    /// Pixel bytes retained by the gradient ramp cache.
    pub gradient_ramp_bytes: usize,
    /// Current edge length of the square glyph atlas in pixels.
    pub text_atlas_size: u32,
    /// Number of text bitmaps currently placed in the GPU atlas.
    pub text_atlas_entries: usize,
    /// Cumulative bitmap uploads into the atlas texture.
    pub text_atlas_uploads: u64,
    /// Atlas placements reused across frames without re-uploading pixels.
    pub text_atlas_hits: u64,
    /// Placements evicted to make room for new text.
    pub text_atlas_evictions: u64,
    /// Number of `CubeX` meshes currently cached as GPU buffers.
    #[cfg(feature = "cubex")]
    pub scene_mesh_entries: usize,
    /// GPU bytes retained by the `CubeX` mesh cache.
    #[cfg(feature = "cubex")]
    pub scene_mesh_bytes: usize,
    /// Cumulative `CubeX` mesh uploads into GPU buffers.
    #[cfg(feature = "cubex")]
    pub scene_mesh_uploads: u64,
    /// Cumulative `CubeX` mesh evictions from the GPU cache.
    #[cfg(feature = "cubex")]
    pub scene_mesh_evictions: u64,
    /// Number of `CubeX` textures currently cached on the GPU.
    #[cfg(feature = "cubex")]
    pub scene_texture_entries: usize,
    /// GPU bytes retained by the `CubeX` texture cache.
    #[cfg(feature = "cubex")]
    pub scene_texture_bytes: usize,
    /// Cumulative `CubeX` texture / texture-array uploads.
    #[cfg(feature = "cubex")]
    pub scene_texture_uploads: u64,
    /// Cumulative `CubeX` texture evictions from the GPU cache.
    #[cfg(feature = "cubex")]
    pub scene_texture_evictions: u64,
    /// GPU bytes held by the shared `CubeX` shadow map, if one was created.
    #[cfg(feature = "cubex")]
    pub scene_shadow_bytes: usize,
    /// GPU bytes held by the `CubeX` render target pool.
    #[cfg(feature = "cubex")]
    pub scene_target_bytes: usize,
}

/// A `wgpu` display-list renderer attached to one native surface.
pub struct GpuRenderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    shape_pipeline: wgpu::RenderPipeline,
    path_pipeline: wgpu::RenderPipeline,
    text_pipeline: wgpu::RenderPipeline,
    image_pipeline: wgpu::RenderPipeline,
    gradient_pipeline: wgpu::RenderPipeline,
    texture_pipeline: wgpu::RenderPipeline,
    layer_pipeline: wgpu::RenderPipeline,
    backdrop_down_pipeline: wgpu::RenderPipeline,
    backdrop_up_pipeline: wgpu::RenderPipeline,
    layer_sampler: wgpu::Sampler,
    layer_targets: LayerTargetPool,
    #[cfg(feature = "cubex")]
    scene_pipeline: wgpu::RenderPipeline,
    #[cfg(feature = "cubex")]
    scene_compact_pipeline: wgpu::RenderPipeline,
    #[cfg(feature = "cubex")]
    scene_transparent_pipeline: wgpu::RenderPipeline,
    #[cfg(feature = "cubex")]
    scene_compact_transparent_pipeline: wgpu::RenderPipeline,
    #[cfg(feature = "cubex")]
    scene_line_pipeline: wgpu::RenderPipeline,
    #[cfg(feature = "cubex")]
    scene_line_buffer: Option<VertexUpload>,
    #[cfg(feature = "cubex")]
    scene_composite_pipeline: wgpu::RenderPipeline,
    #[cfg(feature = "cubex")]
    scene_bind_group_layout: wgpu::BindGroupLayout,
    #[cfg(feature = "cubex")]
    scene_texture_bind_group_layout: wgpu::BindGroupLayout,
    #[cfg(feature = "cubex")]
    scene_skybox_bind_group_layout: wgpu::BindGroupLayout,
    #[cfg(feature = "cubex")]
    scene_skybox_pipeline: wgpu::RenderPipeline,
    #[cfg(feature = "cubex")]
    scene_skyboxes: SceneSkyboxCache,
    #[cfg(feature = "cubex")]
    scene_sampler: wgpu::Sampler,
    #[cfg(feature = "cubex")]
    scene_targets: SceneTargetPool,
    #[cfg(feature = "cubex")]
    scene_meshes: SceneMeshCache,
    #[cfg(feature = "cubex")]
    scene_billboard_quad: Arc<cubex::Mesh>,
    #[cfg(feature = "cubex")]
    scene_textures: SceneTextureCache,
    #[cfg(feature = "cubex")]
    scene_default_texture_bind_group: wgpu::BindGroup,
    #[cfg(feature = "cubex")]
    scene_background_pipeline: wgpu::RenderPipeline,
    #[cfg(feature = "cubex")]
    scene_shadow_pipeline: wgpu::RenderPipeline,
    #[cfg(feature = "cubex")]
    scene_compact_shadow_pipeline: wgpu::RenderPipeline,
    #[cfg(feature = "cubex")]
    scene_shadow_bind_group_layout: wgpu::BindGroupLayout,
    #[cfg(feature = "cubex")]
    scene_shadow_globals_bind_group_layout: wgpu::BindGroupLayout,
    #[cfg(feature = "cubex")]
    scene_shadow_globals_buffer: Option<VertexUpload>,
    #[cfg(feature = "cubex")]
    scene_shadow_globals_bind_group: Option<wgpu::BindGroup>,
    #[cfg(feature = "cubex")]
    scene_shadow_globals_stride: u32,
    #[cfg(feature = "cubex")]
    scene_default_shadow_bind_group: wgpu::BindGroup,
    #[cfg(feature = "cubex")]
    scene_shadow_target: Option<SceneShadowTarget>,
    #[cfg(feature = "cubex")]
    scene_format: wgpu::TextureFormat,
    #[cfg(feature = "cubex")]
    direct_scene_present: bool,
    #[cfg(feature = "cubex")]
    scene_frame_stats: SceneFrameStats,
    #[cfg(feature = "cubex")]
    scene_sample_count: u32,
    #[cfg(feature = "cubex")]
    scene_globals_buffer: Option<VertexUpload>,
    #[cfg(feature = "cubex")]
    scene_instances_buffer: Option<VertexUpload>,
    #[cfg(feature = "cubex")]
    scene_bind_group: Option<wgpu::BindGroup>,
    #[cfg(feature = "cubex")]
    scene_globals_stride: u32,
    texture_bind_group_layout: wgpu::BindGroupLayout,
    text_atlas_texture: wgpu::Texture,
    text_atlas_bind_group: wgpu::BindGroup,
    text_atlas: TextAtlas,
    external_textures: HashMap<TextureId, ExternalTexture>,
    raster_images: RasterImageCache,
    // Larger than the LRU budget but still worth retaining: a 4K video frame
    // would otherwise be re-uploaded over PCIe on every single frame.
    oversized_image: Option<OversizedRasterImage>,
    image_textures: TexturePool<ExternalTexture>,
    max_texture_dimension_2d: u32,
    // Swapchain images rotate, so partial damage cannot load the previous
    // surface contents. The frame is rasterized into this retained offscreen
    // texture instead and blitted to the current surface image every frame.
    retained_frame: Option<RetainedFrame>,
    blit_pipeline: wgpu::RenderPipeline,
    clear_pipeline: wgpu::RenderPipeline,
    // Persistent vertex buffers reused across frames. A fresh buffer per batch
    // per frame allocates GPU memory and driver staging resources continuously
    // while the UI animates; these grow on demand and are then written in place.
    shape_vertex_buffer: Option<VertexUpload>,
    path_vertex_buffer: Option<VertexUpload>,
    text_vertex_buffer: Option<VertexUpload>,
    image_vertex_buffer: Option<VertexUpload>,
    gradient_vertex_buffer: Option<VertexUpload>,
    texture_vertex_buffer: Option<VertexUpload>,
    layer_vertex_buffer: Option<VertexUpload>,
    backdrop_vertex_buffer: Option<VertexUpload>,
    #[cfg(feature = "cubex")]
    scene_vertex_buffer: Option<VertexUpload>,
    damage_clear_buffer: Option<VertexUpload>,
    // Persistent recording buffers for the frame being rasterized. Taking the
    // frame out and putting it back keeps every Vec's capacity across frames,
    // so a steady UI never reallocates its vertex and operation lists.
    prepared: PreparedFrame,
    text_batch_vertices: Vec<TextInstance>,
    damage_regions: Vec<(Rect, Scissor)>,
    damage_rects_scratch: Vec<Rect>,
    damage_clear_instances: Vec<ShapeInstance>,
    clear_color: Color,
}

/// A GPU vertex buffer kept alive across frames and grown on demand.
struct VertexUpload {
    buffer: wgpu::Buffer,
    capacity: usize,
}

/// The offscreen texture holding the last fully rasterized frame.
struct RetainedFrame {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    linear_bind_group: wgpu::BindGroup,
}

impl GpuRenderer {
    /// Creates a renderer for `target` at the supplied physical size.
    ///
    /// Passing an `Arc<winit::window::Window>` lets `wgpu` retain the window for
    /// the full surface lifetime while this crate stays independent of winit.
    ///
    /// # Errors
    ///
    /// Returns an error when a surface, adapter, device, or initial surface
    /// configuration cannot be created.
    pub fn new(
        target: impl Into<wgpu::SurfaceTarget<'static>>,
        width: u32,
        height: u32,
    ) -> Result<Self, GpuError> {
        Self::new_with_transparency(target, width, height, false)
    }

    /// Creates a renderer for `target` at the supplied physical size,
    /// requesting a translucent surface alpha mode (`PreMultiplied` /
    /// `PostMultiplied`, falling back to `Opaque`) when `transparent` is `true`.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::new`].
    #[allow(clippy::too_many_lines)]
    pub fn new_with_transparency(
        target: impl Into<wgpu::SurfaceTarget<'static>>,
        width: u32,
        height: u32,
        transparent: bool,
    ) -> Result<Self, GpuError> {
        if width == 0 || height == 0 {
            return Err(GpuError::InvalidSurfaceSize);
        }
        let instance = wgpu::Instance::default();
        let surface = instance
            .create_surface(target)
            .map_err(GpuError::SurfaceCreation)?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(GpuError::Adapter)?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("Drawen GPU device"),
            ..Default::default()
        }))
        .map_err(GpuError::Device)?;
        let max_texture_dimension_2d = device.limits().max_texture_dimension_2d;
        let mut config = surface
            .get_default_config(&adapter, width, height)
            .ok_or(GpuError::UnsupportedSurface)?;
        let capabilities = surface.get_capabilities(&adapter);
        if capabilities.usages.contains(wgpu::TextureUsages::COPY_DST) {
            config.usage |= wgpu::TextureUsages::COPY_DST;
        }
        config.alpha_mode = select_alpha_mode(&capabilities.alpha_modes, transparent);
        surface.configure(&device, &config);
        // CubeX scene targets match the surface format so full-window scenes
        // can render directly into the retained or swapchain view, and resolve
        // 4x MSAA when both the color and depth formats support it.
        #[cfg(feature = "cubex")]
        let scene_format = config.format;
        #[cfg(feature = "cubex")]
        let scene_sample_count = if adapter
            .get_texture_format_features(scene_format)
            .flags
            .sample_count_supported(SCENE_MSAA_SAMPLES)
            && adapter
                .get_texture_format_features(scene_format)
                .flags
                .contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE)
            && adapter
                .get_texture_format_features(SCENE_DEPTH_FORMAT)
                .flags
                .sample_count_supported(SCENE_MSAA_SAMPLES)
        {
            SCENE_MSAA_SAMPLES
        } else {
            1
        };

        let shape_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Drawen shape shader"),
            source: wgpu::ShaderSource::Wgsl(SHAPE_SHADER.into()),
        });
        let text_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Drawen text shader"),
            source: wgpu::ShaderSource::Wgsl(TEXT_SHADER.into()),
        });
        let texture_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Drawen external texture shader"),
            source: wgpu::ShaderSource::Wgsl(TEXTURE_SHADER.into()),
        });
        let image_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Drawen raster image shader"),
            source: wgpu::ShaderSource::Wgsl(IMAGE_SHADER.into()),
        });
        let gradient_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Drawen gradient shader"),
            source: wgpu::ShaderSource::Wgsl(GRADIENT_SHADER.into()),
        });
        let texture_bind_group_layout = create_texture_bind_group_layout(&device);
        let shape_pipeline = create_shape_pipeline(
            &device,
            &shape_shader,
            config.format,
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            "Drawen shape pipeline",
        );
        let path_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Drawen path shader"),
            source: wgpu::ShaderSource::Wgsl(PATH_SHADER.into()),
        });
        let path_pipeline = create_path_pipeline(&device, &path_shader, config.format);
        let clear_pipeline = create_shape_pipeline(
            &device,
            &shape_shader,
            config.format,
            None,
            "Drawen damage clear pipeline",
        );
        let text_pipeline = create_text_pipeline(
            &device,
            &text_shader,
            config.format,
            &texture_bind_group_layout,
        );
        let image_pipeline = create_image_pipeline(
            &device,
            &image_shader,
            config.format,
            &texture_bind_group_layout,
        );
        let gradient_pipeline = create_gradient_pipeline(
            &device,
            &gradient_shader,
            config.format,
            &texture_bind_group_layout,
        );
        let texture_pipeline = create_texture_pipeline(
            &device,
            &texture_shader,
            config.format,
            &texture_bind_group_layout,
        );
        let layer_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Drawen layer shader"),
            source: wgpu::ShaderSource::Wgsl(LAYER_SHADER.into()),
        });
        let layer_pipeline = create_layer_pipeline(
            &device,
            &layer_shader,
            config.format,
            &texture_bind_group_layout,
        );
        let backdrop_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Drawen backdrop shader"),
            source: wgpu::ShaderSource::Wgsl(BACKDROP_SHADER.into()),
        });
        let backdrop_down_pipeline = create_backdrop_pipeline(
            &device,
            &backdrop_shader,
            config.format,
            &texture_bind_group_layout,
            "down",
        );
        let backdrop_up_pipeline = create_backdrop_pipeline(
            &device,
            &backdrop_shader,
            config.format,
            &texture_bind_group_layout,
            "up",
        );
        // Layers sample like the software renderer composites: bilinear in
        // premultiplied linear light, clamped at the layer's edge texels.
        let layer_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Drawen layer sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        #[cfg(feature = "cubex")]
        let scene_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Drawen CubeX scene shader"),
            source: wgpu::ShaderSource::Wgsl(SCENE_SHADER.into()),
        });
        #[cfg(feature = "cubex")]
        let scene_composite_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Drawen CubeX composite shader"),
            source: wgpu::ShaderSource::Wgsl(SCENE_COMPOSITE_SHADER.into()),
        });
        #[cfg(feature = "cubex")]
        let scene_bind_group_layout = create_scene_bind_group_layout(&device);
        #[cfg(feature = "cubex")]
        let scene_texture_bind_group_layout = create_scene_texture_bind_group_layout(&device);
        #[cfg(feature = "cubex")]
        let scene_skybox_bind_group_layout = create_scene_skybox_bind_group_layout(&device);
        #[cfg(feature = "cubex")]
        let scene_shadow_bind_group_layout = create_scene_shadow_bind_group_layout(&device);
        #[cfg(feature = "cubex")]
        let scene_shadow_globals_bind_group_layout =
            create_scene_shadow_globals_bind_group_layout(&device);
        #[cfg(feature = "cubex")]
        let scene_pipeline = create_scene_pipeline(
            &device,
            &scene_shader,
            &scene_bind_group_layout,
            &scene_texture_bind_group_layout,
            &scene_shadow_bind_group_layout,
            scene_format,
            scene_sample_count,
            false,
            false,
        );
        #[cfg(feature = "cubex")]
        let scene_compact_pipeline = create_scene_pipeline(
            &device,
            &scene_shader,
            &scene_bind_group_layout,
            &scene_texture_bind_group_layout,
            &scene_shadow_bind_group_layout,
            scene_format,
            scene_sample_count,
            false,
            true,
        );
        #[cfg(feature = "cubex")]
        let scene_transparent_pipeline = create_scene_pipeline(
            &device,
            &scene_shader,
            &scene_bind_group_layout,
            &scene_texture_bind_group_layout,
            &scene_shadow_bind_group_layout,
            scene_format,
            scene_sample_count,
            true,
            false,
        );
        #[cfg(feature = "cubex")]
        let scene_compact_transparent_pipeline = create_scene_pipeline(
            &device,
            &scene_shader,
            &scene_bind_group_layout,
            &scene_texture_bind_group_layout,
            &scene_shadow_bind_group_layout,
            scene_format,
            scene_sample_count,
            true,
            true,
        );
        #[cfg(feature = "cubex")]
        let scene_default_texture_bind_group =
            create_default_scene_texture(&device, &queue, &scene_texture_bind_group_layout);
        #[cfg(feature = "cubex")]
        let scene_background_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Drawen CubeX background shader"),
            source: wgpu::ShaderSource::Wgsl(SCENE_BACKGROUND_SHADER.into()),
        });
        #[cfg(feature = "cubex")]
        let scene_skybox_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Drawen CubeX skybox shader"),
            source: wgpu::ShaderSource::Wgsl(SCENE_SKYBOX_SHADER.into()),
        });
        #[cfg(feature = "cubex")]
        let scene_skybox_pipeline = create_scene_skybox_pipeline(
            &device,
            &scene_skybox_shader,
            &scene_bind_group_layout,
            &scene_skybox_bind_group_layout,
            scene_format,
            scene_sample_count,
        );
        #[cfg(feature = "cubex")]
        let scene_line_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Drawen CubeX scene line shader"),
            source: wgpu::ShaderSource::Wgsl(SCENE_LINE_SHADER.into()),
        });
        #[cfg(feature = "cubex")]
        let scene_line_pipeline = create_scene_line_pipeline(
            &device,
            &scene_line_shader,
            &scene_bind_group_layout,
            scene_format,
            scene_sample_count,
        );
        #[cfg(feature = "cubex")]
        let scene_background_pipeline = create_scene_background_pipeline(
            &device,
            &scene_background_shader,
            &scene_bind_group_layout,
            scene_format,
            scene_sample_count,
        );
        #[cfg(feature = "cubex")]
        let scene_shadow_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Drawen CubeX shadow shader"),
            source: wgpu::ShaderSource::Wgsl(SCENE_SHADOW_SHADER.into()),
        });
        #[cfg(feature = "cubex")]
        let scene_shadow_pipeline = create_scene_shadow_pipeline(
            &device,
            &scene_shadow_shader,
            &scene_shadow_globals_bind_group_layout,
            false,
        );
        #[cfg(feature = "cubex")]
        let scene_compact_shadow_pipeline = create_scene_shadow_pipeline(
            &device,
            &scene_shadow_shader,
            &scene_shadow_globals_bind_group_layout,
            true,
        );
        #[cfg(feature = "cubex")]
        let scene_shadow_globals_stride = align_up(
            u32::try_from(core::mem::size_of::<SceneShadowGlobals>()).unwrap_or(u32::MAX),
            device.limits().min_uniform_buffer_offset_alignment,
        );
        #[cfg(feature = "cubex")]
        let scene_default_shadow_bind_group =
            create_default_scene_shadow(&device, &queue, &scene_shadow_bind_group_layout);
        #[cfg(feature = "cubex")]
        let scene_composite_pipeline = create_textured_pipeline(
            &device,
            &scene_composite_shader,
            config.format,
            &texture_bind_group_layout,
            "CubeX scene",
        );
        #[cfg(feature = "cubex")]
        let scene_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Drawen CubeX scene sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        #[cfg(feature = "cubex")]
        let scene_globals_stride = align_up(
            u32::try_from(core::mem::size_of::<SceneGlobals>()).unwrap_or(u32::MAX),
            device.limits().min_uniform_buffer_offset_alignment,
        );
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Drawen frame blit shader"),
            source: wgpu::ShaderSource::Wgsl(BLIT_SHADER.into()),
        });
        let blit_pipeline = create_blit_pipeline(
            &device,
            &blit_shader,
            config.format,
            &texture_bind_group_layout,
        );
        let (text_atlas_texture, text_atlas_bind_group) =
            create_text_atlas(&device, &texture_bind_group_layout, TEXT_ATLAS_INITIAL_SIZE);

        Ok(Self {
            surface,
            device,
            queue,
            config,
            shape_pipeline,
            path_pipeline,
            text_pipeline,
            image_pipeline,
            gradient_pipeline,
            texture_pipeline,
            layer_pipeline,
            backdrop_down_pipeline,
            backdrop_up_pipeline,
            layer_sampler,
            layer_targets: LayerTargetPool::new(LAYER_TARGET_BUDGET_BYTES),
            #[cfg(feature = "cubex")]
            scene_pipeline,
            #[cfg(feature = "cubex")]
            scene_compact_pipeline,
            #[cfg(feature = "cubex")]
            scene_transparent_pipeline,
            #[cfg(feature = "cubex")]
            scene_compact_transparent_pipeline,
            #[cfg(feature = "cubex")]
            scene_line_pipeline,
            #[cfg(feature = "cubex")]
            scene_line_buffer: None,
            #[cfg(feature = "cubex")]
            scene_composite_pipeline,
            #[cfg(feature = "cubex")]
            scene_bind_group_layout,
            #[cfg(feature = "cubex")]
            scene_texture_bind_group_layout,
            #[cfg(feature = "cubex")]
            scene_skybox_bind_group_layout,
            #[cfg(feature = "cubex")]
            scene_skybox_pipeline,
            #[cfg(feature = "cubex")]
            scene_skyboxes: SceneSkyboxCache::new(SCENE_TEXTURE_CACHE_BYTES / 2),
            #[cfg(feature = "cubex")]
            scene_sampler,
            #[cfg(feature = "cubex")]
            scene_targets: SceneTargetPool::new(SCENE_TARGET_BUDGET_BYTES),
            #[cfg(feature = "cubex")]
            scene_meshes: SceneMeshCache::new(SCENE_MESH_CACHE_BYTES),
            #[cfg(feature = "cubex")]
            scene_billboard_quad: Arc::new(billboard_unit_quad()),
            #[cfg(feature = "cubex")]
            scene_textures: SceneTextureCache::new(SCENE_TEXTURE_CACHE_BYTES),
            #[cfg(feature = "cubex")]
            scene_default_texture_bind_group,
            #[cfg(feature = "cubex")]
            scene_background_pipeline,
            #[cfg(feature = "cubex")]
            scene_shadow_pipeline,
            #[cfg(feature = "cubex")]
            scene_compact_shadow_pipeline,
            #[cfg(feature = "cubex")]
            scene_shadow_bind_group_layout,
            #[cfg(feature = "cubex")]
            scene_shadow_globals_bind_group_layout,
            #[cfg(feature = "cubex")]
            scene_shadow_globals_buffer: None,
            #[cfg(feature = "cubex")]
            scene_shadow_globals_bind_group: None,
            #[cfg(feature = "cubex")]
            scene_shadow_globals_stride,
            #[cfg(feature = "cubex")]
            scene_default_shadow_bind_group,
            #[cfg(feature = "cubex")]
            scene_shadow_target: None,
            #[cfg(feature = "cubex")]
            scene_format,
            #[cfg(feature = "cubex")]
            direct_scene_present: true,
            #[cfg(feature = "cubex")]
            scene_frame_stats: SceneFrameStats::default(),
            #[cfg(feature = "cubex")]
            scene_sample_count,
            #[cfg(feature = "cubex")]
            scene_globals_buffer: None,
            #[cfg(feature = "cubex")]
            scene_instances_buffer: None,
            #[cfg(feature = "cubex")]
            scene_bind_group: None,
            #[cfg(feature = "cubex")]
            scene_globals_stride,
            texture_bind_group_layout,
            text_atlas_texture,
            text_atlas_bind_group,
            text_atlas: TextAtlas::new(TEXT_ATLAS_INITIAL_SIZE),
            external_textures: HashMap::new(),
            raster_images: RasterImageCache::default(),
            oversized_image: None,
            image_textures: TexturePool::new(IMAGE_TEXTURE_POOL_BYTES),
            max_texture_dimension_2d,
            retained_frame: None,
            blit_pipeline,
            clear_pipeline,
            shape_vertex_buffer: None,
            path_vertex_buffer: None,
            text_vertex_buffer: None,
            image_vertex_buffer: None,
            gradient_vertex_buffer: None,
            texture_vertex_buffer: None,
            layer_vertex_buffer: None,
            backdrop_vertex_buffer: None,
            #[cfg(feature = "cubex")]
            scene_vertex_buffer: None,
            damage_clear_buffer: None,
            prepared: PreparedFrame::default(),
            text_batch_vertices: Vec::new(),
            damage_regions: Vec::new(),
            damage_rects_scratch: Vec::new(),
            damage_clear_instances: Vec::new(),
            clear_color: Color::TRANSPARENT,
        })
    }

    /// Returns the surface composite alpha mode negotiated with the windowing
    /// system.
    #[must_use]
    pub const fn alpha_mode(&self) -> wgpu::CompositeAlphaMode {
        self.config.alpha_mode
    }

    /// Sets the background color used to clear the framebuffer before painting
    /// a display list.
    ///
    /// Defaults to [`Color::TRANSPARENT`]. Colors with `alpha < 1.0` preserve
    /// their real alpha (premultiplied in linear light) so translucent windows
    /// let the desktop or compositor backdrop show through.
    pub fn set_clear_color(&mut self, color: Color) {
        if self.clear_color != color {
            self.clear_color = color;
            self.retained_frame = None;
        }
    }

    /// Returns the background color used to clear the framebuffer.
    #[must_use]
    pub const fn clear_color(&self) -> Color {
        self.clear_color
    }

    /// Returns the `wgpu` device used by this renderer.
    ///
    /// Browser surfaces allocate their shared textures on this device.
    #[must_use]
    pub const fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// Returns the `wgpu` queue used by this renderer.
    ///
    /// Browser surfaces submit layout transitions and synchronization to this
    /// queue.
    #[must_use]
    pub const fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Registers `texture` for display-list drawing under `id`.
    ///
    /// Re-registering an identifier replaces the previous texture, which is how
    /// a browser surface publishes a texture that was recreated after a resize.
    /// The renderer keeps its own handle, so the caller may drop its reference.
    pub fn register_texture(&mut self, id: TextureId, texture: &wgpu::Texture) {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = self.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Drawen external texture sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Drawen external texture bind group"),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        self.external_textures.insert(
            id,
            ExternalTexture {
                texture: texture.clone(),
                _view: view,
                _sampler: sampler,
                bind_group,
            },
        );
    }

    /// Removes a previously registered texture.
    ///
    /// Returns whether the identifier was registered.
    pub fn unregister_texture(&mut self, id: TextureId) -> bool {
        self.external_textures.remove(&id).is_some()
    }

    /// Reconfigures the surface to `width` by `height` physical pixels.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::InvalidSurfaceSize`] when either dimension is zero.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), GpuError> {
        if width == 0 || height == 0 {
            return Err(GpuError::InvalidSurfaceSize);
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        // The retained frame and size-dependent offscreen pools no longer
        // match the surface; drop them now so old window sizes do not stay
        // resident in VRAM, and rasterize the next frame in full.
        self.retained_frame = None;
        self.layer_targets.clear();
        #[cfg(feature = "cubex")]
        self.scene_targets.clear();
        Ok(())
    }

    /// Overrides the GPU cache budgets and trims any cache now over its limit.
    ///
    /// The defaults suit a desktop window; memory-constrained targets can lower
    /// them, and image-heavy applications can raise the raster budget to keep
    /// more pictures resident. Lowering a budget evicts immediately, retiring
    /// the freed textures to the reuse pool.
    pub fn set_cache_budgets(&mut self, budgets: GpuCacheBudgets) {
        self.raster_images.budget = budgets.raster_image_bytes;
        self.image_textures.budget = budgets.texture_pool_bytes;
        self.raster_images.evict_for(0, &mut self.image_textures);
        self.image_textures.trim();
    }

    /// Returns a snapshot of GPU cache occupancy for profiling.
    ///
    /// Byte counts describe retained CPU-side pixels and pooled GPU textures;
    /// they let an application watch cache pressure the same way
    /// `UiRuntime::stats` exposes layout and paint work.
    /// Enables or disables direct-to-surface / direct-to-retained 3D scene
    /// rendering for full-window opaque `CubeX` views (enabled by default).
    #[cfg(feature = "cubex")]
    pub const fn set_direct_scene_present(&mut self, enabled: bool) {
        self.direct_scene_present = enabled;
    }

    /// Returns whether direct 3D scene rendering is enabled.
    #[cfg(feature = "cubex")]
    #[must_use]
    pub const fn direct_scene_present(&self) -> bool {
        self.direct_scene_present
    }

    /// Updates the byte budgets of the `CubeX` 3D mesh, texture, and target
    /// caches and trims any entries over the new budgets immediately.
    #[cfg(feature = "cubex")]
    pub fn set_scene_cache_budgets(&mut self, budgets: SceneCacheBudgets) {
        self.scene_meshes.budget = budgets.mesh_bytes;
        self.scene_meshes.evict();
        self.scene_textures.budget = budgets.texture_bytes;
        self.scene_textures.evict();
        self.scene_targets.budget = budgets.target_bytes;
        self.scene_targets.trim();
    }

    /// Returns the `CubeX` 3D rendering counters recorded during the most
    /// recent [`GpuRenderer::render`] call.
    #[cfg(feature = "cubex")]
    #[must_use]
    pub const fn scene_frame_stats(&self) -> SceneFrameStats {
        self.scene_frame_stats
    }

    /// Returns a snapshot of the renderer's GPU cache occupancy.
    #[must_use]
    pub fn cache_stats(&self) -> GpuCacheStats {
        GpuCacheStats {
            raster_image_entries: self.raster_images.entries.len(),
            raster_image_bytes: self.raster_images.bytes,
            text_bitmap_entries: 0,
            text_bitmap_bytes: 0,
            texture_pool_bytes: self.image_textures.bytes(),
            layer_target_bytes: self.layer_targets.bytes,
            oversized_image_bytes: self
                .oversized_image
                .as_ref()
                .map_or(0, |cached| cached.image.pixels().len()),
            gradient_ramp_entries: self.prepared.gradient_ramps.entries.len(),
            gradient_ramp_bytes: self.prepared.gradient_ramps.bytes,
            text_atlas_size: self.text_atlas.size,
            text_atlas_entries: self.text_atlas.entries.len(),
            text_atlas_uploads: self.text_atlas.uploads,
            text_atlas_hits: self.text_atlas.hits,
            text_atlas_evictions: self.text_atlas.evictions,
            #[cfg(feature = "cubex")]
            scene_mesh_entries: self.scene_meshes.entries.len(),
            #[cfg(feature = "cubex")]
            scene_mesh_bytes: self.scene_meshes.bytes,
            #[cfg(feature = "cubex")]
            scene_mesh_uploads: self.scene_meshes.uploads,
            #[cfg(feature = "cubex")]
            scene_mesh_evictions: self.scene_meshes.evictions,
            #[cfg(feature = "cubex")]
            scene_texture_entries: self.scene_textures.entries.len(),
            #[cfg(feature = "cubex")]
            scene_texture_bytes: self.scene_textures.bytes,
            #[cfg(feature = "cubex")]
            scene_texture_uploads: self.scene_textures.uploads,
            #[cfg(feature = "cubex")]
            scene_texture_evictions: self.scene_textures.evictions,
            #[cfg(feature = "cubex")]
            scene_shadow_bytes: self
                .scene_shadow_target
                .as_ref()
                .map_or(0, |target| target.byte_count),
            #[cfg(feature = "cubex")]
            scene_target_bytes: self.scene_targets.bytes,
        }
    }

    /// Renders `display_list` at `scale_factor` logical-to-physical scaling.
    ///
    /// Returns the recoverable surface status when presentation should be retried
    /// after reconfiguring or on a future redraw.
    ///
    /// # Errors
    ///
    /// Returns [`GpuRendererError`] when the display list has invalid geometry
    /// or unbalanced paint state.
    pub fn render(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
    ) -> Result<RenderStatus, GpuRendererError> {
        self.render_with_damage(display_list, scale_factor, FrameDamage::Full)
    }

    /// Renders `display_list`, rasterizing only the region reported by `damage`.
    ///
    /// [`FrameDamage::Region`] repaints the supplied logical rectangle over the
    /// retained previous frame; [`FrameDamage::Unchanged`] skips rasterization
    /// entirely and presents the retained frame. The first frame after creation
    /// or [`Self::resize`] is always rasterized in full regardless of `damage`.
    ///
    /// # Errors
    ///
    /// Returns [`GpuRendererError`] when the display list has invalid geometry
    /// or unbalanced paint state.
    pub fn render_with_damage(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
    ) -> Result<RenderStatus, GpuRendererError> {
        if !scale_factor.is_finite() || scale_factor <= 0.0 {
            return Err(GpuRendererError::InvalidScaleFactor);
        }
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                self.render_frame(display_list, scale_factor, frame, damage)?;
                return Ok(RenderStatus::Suboptimal);
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(RenderStatus::Skipped);
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                return Ok(RenderStatus::Reconfigure);
            }
            wgpu::CurrentSurfaceTexture::Validation => return Ok(RenderStatus::Skipped),
        };
        self.render_frame(display_list, scale_factor, frame, damage)?;
        Ok(RenderStatus::Presented)
    }

    #[allow(clippy::too_many_lines)]
    fn render_frame(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        frame: wgpu::SurfaceTexture,
        damage: FrameDamage,
    ) -> Result<(), GpuRendererError> {
        let width = self.config.width;
        let height = self.config.height;
        // Partial damage is only meaningful once a complete frame is retained.
        self.damage_regions.clear();
        self.damage_rects_scratch.clear();
        let mut skip_raster = false;
        if self.retained_frame.is_some() {
            match damage {
                FrameDamage::Unchanged => skip_raster = true,
                FrameDamage::Region(rect) => {
                    // Expand only to cover frame-level backdrop blurs that
                    // actually intersect the damage (transitively), so
                    // unrelated glass surfaces stay preserved in the retained
                    // texture and are culled instead of re-blurred.
                    let rect = display_list.expand_damage_rect_for_backdrops(rect);
                    let scissor =
                        Scissor::from_rect(rect, Affine::IDENTITY, scale_factor, width, height);
                    if scissor.is_empty() {
                        skip_raster = true;
                    } else {
                        self.damage_regions.push((rect, scissor));
                        self.damage_rects_scratch.push(rect);
                    }
                }
                FrameDamage::Regions(regions) => {
                    for &rect in regions.rects() {
                        let rect = display_list.expand_damage_rect_for_backdrops(rect);
                        let scissor =
                            Scissor::from_rect(rect, Affine::IDENTITY, scale_factor, width, height);
                        if !scissor.is_empty() {
                            self.damage_regions.push((rect, scissor));
                            self.damage_rects_scratch.push(rect);
                        }
                    }
                    if self.damage_regions.is_empty() {
                        skip_raster = true;
                    }
                }
                FrameDamage::Full => {}
            }
        }
        if skip_raster {
            self.present_retained(frame);
            return Ok(());
        }
        if self.retained_frame.is_none() {
            self.retained_frame = Some(self.create_retained_frame());
        }
        // The previous frame has been submitted, so textures it retired can
        // now be re-uploaded in place instead of reallocating GPU memory.
        self.image_textures.recycle();
        let (retained_texture, retained_view, retained_bind_group, retained_linear_bind_group) = {
            let retained = self
                .retained_frame
                .as_ref()
                .expect("retained frame was just ensured");
            (
                retained.texture.clone(),
                retained.view.clone(),
                retained.bind_group.clone(),
                retained.linear_bind_group.clone(),
            )
        };
        // Reuse the persistent recording buffers: reset clears them in place
        // without releasing capacity, and the frame is put back on every exit
        // path so a steady UI never reallocates its per-frame lists.
        let mut prepared = std::mem::take(&mut self.prepared);
        prepared.reset(width, height, scale_factor);
        prepared.max_texture_dimension_2d = self.max_texture_dimension_2d;
        if let Err(error) = prepared.record_with_atlas(
            display_list,
            &self.damage_rects_scratch,
            Some(&self.text_atlas),
        ) {
            self.prepared = prepared;
            return Err(error);
        }
        // Validate external textures up front so the render loop cannot fail
        // after GPU work has already been encoded.
        for texture in &prepared.textures {
            if !self.external_textures.contains_key(&texture.texture) {
                self.prepared = prepared;
                return Err(GpuRendererError::UnknownTexture);
            }
        }
        if let Err(error) = self.fill_text_batch(&prepared.texts, &prepared.text_layouts) {
            self.prepared = prepared;
            return Err(error);
        }
        let mut image_batch = self.prepare_image_batch(&prepared.images);
        let mut gradient_batch = self.prepare_gradient_batch(&prepared.gradients);
        let single_damage_scissor = (self.damage_regions.len() == 1).then(|| self.damage_regions[0].1);
        if let Some(damage_scissor) = single_damage_scissor {
            restrict_to_damage(
                &mut prepared,
                &mut image_batch,
                &mut gradient_batch,
                damage_scissor,
            );
        }
        // Layer and backdrop targets are acquired in operation order and
        // released as soon as their composite completes, so sibling layers
        // and sequential backdrops share a small set of size-bucketed targets.
        assign_layer_targets(
            &mut prepared,
            &mut self.layer_targets,
            &self.device,
            &self.layer_sampler,
            &self.texture_bind_group_layout,
            self.config.format,
            self.max_texture_dimension_2d,
        );
        self.damage_clear_instances.clear();
        for &(_, damage_scissor) in &self.damage_regions {
            let [quad] = clear_quad_instance(damage_scissor, width, height, self.clear_color);
            self.damage_clear_instances.push(quad);
        }
        // Upload into persistent buffers instead of allocating a fresh GPU
        // buffer per batch per frame; the buffers grow only when a frame needs
        // more instances/vertices than any previous one.
        if !prepared.shape_vertices.is_empty() {
            upload_vertices(
                &self.device,
                &self.queue,
                &mut self.shape_vertex_buffer,
                "Drawen shape instances",
                &prepared.shape_vertices,
            );
        }
        if !prepared.path_vertices.is_empty() {
            upload_vertices(
                &self.device,
                &self.queue,
                &mut self.path_vertex_buffer,
                "Drawen path vertices",
                &prepared.path_vertices,
            );
        }
        if !self.text_batch_vertices.is_empty() {
            upload_vertices(
                &self.device,
                &self.queue,
                &mut self.text_vertex_buffer,
                "Drawen text vertices",
                &self.text_batch_vertices,
            );
        }
        if !prepared.image_instances.is_empty() {
            upload_vertices(
                &self.device,
                &self.queue,
                &mut self.image_vertex_buffer,
                "Drawen image instances",
                &prepared.image_instances,
            );
        }
        if !prepared.gradient_instances.is_empty() {
            upload_vertices(
                &self.device,
                &self.queue,
                &mut self.gradient_vertex_buffer,
                "Drawen gradient instances",
                &prepared.gradient_instances,
            );
        }
        if !prepared.texture_vertices.is_empty() {
            upload_vertices(
                &self.device,
                &self.queue,
                &mut self.texture_vertex_buffer,
                "Drawen external texture instances",
                &prepared.texture_vertices,
            );
        }
        if !prepared.layer_vertices.is_empty() {
            upload_vertices(
                &self.device,
                &self.queue,
                &mut self.layer_vertex_buffer,
                "Drawen layer vertices",
                &prepared.layer_vertices,
            );
        }
        if !prepared.backdrop_vertices.is_empty() {
            upload_vertices(
                &self.device,
                &self.queue,
                &mut self.backdrop_vertex_buffer,
                "Drawen backdrop vertices",
                &prepared.backdrop_vertices,
            );
        }
        #[cfg(feature = "cubex")]
        if !prepared.scene_vertices.is_empty() {
            upload_vertices(
                &self.device,
                &self.queue,
                &mut self.scene_vertex_buffer,
                "Drawen CubeX composite vertices",
                &prepared.scene_vertices,
            );
        }
        if !self.damage_clear_instances.is_empty() {
            upload_vertices(
                &self.device,
                &self.queue,
                &mut self.damage_clear_buffer,
                "Drawen damage clear",
                &self.damage_clear_instances,
            );
        }
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Drawen GPU frame"),
            });
        let has_partial_damage = !self.damage_regions.is_empty();
        #[cfg(feature = "cubex")]
        let direct_scene_mode = if self.direct_scene_present
            && !has_partial_damage
            && prepared.scenes.len() == 1
            && prepared.scenes[0].fullscreen_direct_eligible
            && matches!(prepared.operations.first(), Some(PreparedOperation::Scene(0)))
        {
            if prepared.operations.len() == 1 {
                DirectSceneMode::Swapchain
            } else {
                DirectSceneMode::Retained
            }
        } else {
            DirectSceneMode::Off
        };
        #[cfg(feature = "cubex")]
        let direct_swapchain_view = (direct_scene_mode == DirectSceneMode::Swapchain)
            .then(|| frame.texture.create_view(&wgpu::TextureViewDescriptor::default()));
        #[cfg(feature = "cubex")]
        let direct_color_view = match direct_scene_mode {
            DirectSceneMode::Swapchain => direct_swapchain_view.as_ref(),
            DirectSceneMode::Retained => Some(&retained_view),
            DirectSceneMode::Off => None,
        };
        // Scenes are rasterized into their own targets (or directly into the
        // swapchain / retained target when full-window direct present applies).
        #[cfg(feature = "cubex")]
        if let Err(error) = self.encode_scenes(&mut prepared, &mut encoder, direct_color_view) {
            self.prepared = prepared;
            return Err(error);
        }
        #[cfg(feature = "cubex")]
        if direct_scene_mode == DirectSceneMode::Swapchain {
            self.queue.submit([encoder.finish()]);
            self.queue.present(frame);
            self.prepared = prepared;
            return Ok(());
        }
        let shape_buffer = self
            .shape_vertex_buffer
            .as_ref()
            .map(|upload| &upload.buffer);
        let path_buffer = self
            .path_vertex_buffer
            .as_ref()
            .map(|upload| &upload.buffer);
        let text_buffer = self
            .text_vertex_buffer
            .as_ref()
            .map(|upload| &upload.buffer);
        let image_buffer = self
            .image_vertex_buffer
            .as_ref()
            .map(|upload| &upload.buffer);
        let gradient_buffer = self
            .gradient_vertex_buffer
            .as_ref()
            .map(|upload| &upload.buffer);
        let texture_buffer = self
            .texture_vertex_buffer
            .as_ref()
            .map(|upload| &upload.buffer);
        let layer_buffer = self
            .layer_vertex_buffer
            .as_ref()
            .map(|upload| &upload.buffer);
        let backdrop_buffer = self
            .backdrop_vertex_buffer
            .as_ref()
            .map(|upload| &upload.buffer);
        #[cfg(feature = "cubex")]
        let scene_buffer = self
            .scene_vertex_buffer
            .as_ref()
            .map(|upload| &upload.buffer);
        let multi_damage = self.damage_regions.len() > 1;
        #[cfg(feature = "cubex")]
        let load_retained = has_partial_damage || direct_scene_mode == DirectSceneMode::Retained;
        #[cfg(not(feature = "cubex"))]
        let load_retained = has_partial_damage;
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Drawen GPU paint pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &retained_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if load_retained {
                            wgpu::LoadOp::Load
                        } else {
                            wgpu::LoadOp::Clear(wgpu_clear_color(self.clear_color))
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            if has_partial_damage {
                // Reset each damaged region to transparency before repainting
                // it, so translucent content composites over a clean background
                // instead of accumulating over the retained pixels.
                let clear_buffer = self
                    .damage_clear_buffer
                    .as_ref()
                    .expect("damage clear vertices were uploaded");
                pass.set_pipeline(&self.clear_pipeline);
                pass.set_vertex_buffer(0, clear_buffer.buffer.slice(..));
                for (index, &(_, damage_scissor)) in self.damage_regions.iter().enumerate() {
                    let i = u32::try_from(index).unwrap_or(0);
                    pass.set_scissor_rect(
                        damage_scissor.x,
                        damage_scissor.y,
                        damage_scissor.width,
                        damage_scissor.height,
                    );
                    pass.draw(0..4, i..i + 1);
                }
            }
            let mut current_pipeline = None;
            let mut current_vertex_buffer = None;
            let mut current_bind_group = None;
            let mut current_scissor = None;
            // Indices into `prepared.layers` for the open offscreen layers,
            // innermost last; the frame's retained view is the parent when
            // this stack is empty.
            let mut open_layers: Vec<usize> = Vec::new();
            for operation in &prepared.operations {
                match operation {
                    PreparedOperation::BeginLayer(index) => {
                        let layer = &prepared.layers[*index];
                        let view = &self.layer_targets.targets[layer.target].view;
                        drop(pass);
                        pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("Drawen GPU layer pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            ..Default::default()
                        });
                        set_subtarget_viewport(&mut pass, layer.width, layer.height);
                        open_layers.push(*index);
                        current_pipeline = None;
                        current_vertex_buffer = None;
                        current_bind_group = None;
                        current_scissor = None;
                    }
                    PreparedOperation::EndLayer(index) => {
                        let layer = &prepared.layers[*index];
                        let target_index = layer.target;
                        let composite_vertices = layer.composite_vertices.clone();
                        let composite_scissor = layer.composite_scissor;
                        open_layers.pop();
                        drop(pass);
                        // Resume the parent target with its pixels intact,
                        // then composite the finished layer over them once.
                        let (parent_view, parent_size) = open_layers.last().map_or(
                            (&retained_view, (width, height)),
                            |&parent| {
                                let parent_layer = &prepared.layers[parent];
                                (
                                    &self.layer_targets.targets[parent_layer.target].view,
                                    (parent_layer.width, parent_layer.height),
                                )
                            },
                        );
                        pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("Drawen GPU composite pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: parent_view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Load,
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            ..Default::default()
                        });
                        set_subtarget_viewport(&mut pass, parent_size.0, parent_size.1);
                        current_scissor = None;
                        let target = &self.layer_targets.targets[target_index];
                        let buffer =
                            layer_buffer.expect("layer operation has a layer vertex buffer");
                        pass.set_pipeline(&self.layer_pipeline);
                        pass.set_vertex_buffer(0, buffer.slice(..));
                        pass.set_bind_group(0, &target.bind_group, &[]);
                        set_scissor(&mut pass, &mut current_scissor, composite_scissor);
                        pass.draw(0..4, composite_vertices);
                        current_pipeline = Some(PaintPipeline::Layer);
                        current_vertex_buffer = Some(VertexBuffer::Layer);
                        current_bind_group = Some(BindGroupId::Layer(target_index));
                    }
                    PreparedOperation::Backdrop(index) => {
                        let backdrop = &prepared.backdrops[*index];
                        let (parent_view, parent_bind_group, parent_size) =
                            open_layers.last().map_or(
                                (&retained_view, &retained_linear_bind_group, (width, height)),
                                |&parent| {
                                    let parent_layer = &prepared.layers[parent];
                                    let target = &self.layer_targets.targets[parent_layer.target];
                                    (
                                        &target.view,
                                        &target.bind_group,
                                        (parent_layer.width, parent_layer.height),
                                    )
                                },
                            );
                        drop(pass);
                        pass = self.encode_backdrop(
                            &mut encoder,
                            backdrop,
                            backdrop_buffer.expect("backdrop operation has a backdrop buffer"),
                            layer_buffer.expect("backdrop operation has a layer vertex buffer"),
                            parent_view,
                            parent_bind_group,
                            parent_size,
                        );
                        // The composite rode the layer pipeline into the
                        // parent; the pass stays open for the next draws.
                        current_pipeline = Some(PaintPipeline::Layer);
                        current_vertex_buffer = Some(VertexBuffer::Layer);
                        current_bind_group = Some(BindGroupId::Layer(backdrop.targets[0]));
                        current_scissor = None;
                    }
                    PreparedOperation::Shape(draw) => {
                        let buffer =
                            shape_buffer.expect("shape operation has a shape instance buffer");
                        if current_pipeline != Some(PaintPipeline::Shape) {
                            pass.set_pipeline(&self.shape_pipeline);
                            current_pipeline = Some(PaintPipeline::Shape);
                        }
                        if current_vertex_buffer != Some(VertexBuffer::Shape) {
                            pass.set_vertex_buffer(0, buffer.slice(..));
                            current_vertex_buffer = Some(VertexBuffer::Shape);
                        }
                        let regions = if multi_damage && open_layers.is_empty() {
                            self.damage_regions.as_slice()
                        } else {
                            &[]
                        };
                        draw_in_damage(
                            &mut pass,
                            &mut current_scissor,
                            draw.scissor,
                            regions,
                            0..4,
                            draw.vertices.clone(),
                        );
                    }
                    PreparedOperation::Path(draw) => {
                        let buffer = path_buffer.expect("path operation has a path vertex buffer");
                        if current_pipeline != Some(PaintPipeline::Path) {
                            pass.set_pipeline(&self.path_pipeline);
                            current_pipeline = Some(PaintPipeline::Path);
                        }
                        if current_vertex_buffer != Some(VertexBuffer::Path) {
                            pass.set_vertex_buffer(0, buffer.slice(..));
                            current_vertex_buffer = Some(VertexBuffer::Path);
                        }
                        let regions = if multi_damage && open_layers.is_empty() {
                            self.damage_regions.as_slice()
                        } else {
                            &[]
                        };
                        draw_in_damage(
                            &mut pass,
                            &mut current_scissor,
                            draw.scissor,
                            regions,
                            draw.vertices.clone(),
                            0..1,
                        );
                    }
                    PreparedOperation::Text(draw) => {
                        let buffer = text_buffer.expect("text operation has a text vertex buffer");
                        if current_pipeline != Some(PaintPipeline::Text) {
                            pass.set_pipeline(&self.text_pipeline);
                            current_pipeline = Some(PaintPipeline::Text);
                        }
                        if current_bind_group != Some(BindGroupId::TextAtlas) {
                            pass.set_bind_group(0, &self.text_atlas_bind_group, &[]);
                            current_bind_group = Some(BindGroupId::TextAtlas);
                        }
                        if current_vertex_buffer != Some(VertexBuffer::Text) {
                            pass.set_vertex_buffer(0, buffer.slice(..));
                            current_vertex_buffer = Some(VertexBuffer::Text);
                        }
                        let regions = if multi_damage && open_layers.is_empty() {
                            self.damage_regions.as_slice()
                        } else {
                            &[]
                        };
                        draw_in_damage(
                            &mut pass,
                            &mut current_scissor,
                            draw.scissor,
                            regions,
                            0..4,
                            draw.vertices.clone(),
                        );
                    }
                    PreparedOperation::Image(index) => {
                        // Images that exceed the device texture limit are
                        // recorded without a bind group and skipped here, so
                        // one oversized asset cannot fail the whole frame.
                        let Some(bind_group) = &image_batch.bind_groups[*index] else {
                            continue;
                        };
                        let buffer =
                            image_buffer.expect("image operation has an image vertex buffer");
                        let draw = &image_batch.draws[*index];
                        if current_pipeline != Some(PaintPipeline::Image) {
                            pass.set_pipeline(&self.image_pipeline);
                            current_pipeline = Some(PaintPipeline::Image);
                        }
                        if current_vertex_buffer != Some(VertexBuffer::Image) {
                            pass.set_vertex_buffer(0, buffer.slice(..));
                            current_vertex_buffer = Some(VertexBuffer::Image);
                        }
                        let bind_group_id = BindGroupId::Image(image_batch.keys[*index]);
                        if current_bind_group != Some(bind_group_id) {
                            pass.set_bind_group(0, bind_group, &[]);
                            current_bind_group = Some(bind_group_id);
                        }
                        let regions = if multi_damage && open_layers.is_empty() {
                            self.damage_regions.as_slice()
                        } else {
                            &[]
                        };
                        draw_in_damage(
                            &mut pass,
                            &mut current_scissor,
                            draw.scissor,
                            regions,
                            0..4,
                            draw.vertices.clone(),
                        );
                    }
                    PreparedOperation::Gradient(index) => {
                        let buffer = gradient_buffer
                            .expect("gradient operation has a gradient vertex buffer");
                        let draw = &gradient_batch.draws[*index];
                        if current_pipeline != Some(PaintPipeline::Gradient) {
                            pass.set_pipeline(&self.gradient_pipeline);
                            current_pipeline = Some(PaintPipeline::Gradient);
                        }
                        if current_vertex_buffer != Some(VertexBuffer::Gradient) {
                            pass.set_vertex_buffer(0, buffer.slice(..));
                            current_vertex_buffer = Some(VertexBuffer::Gradient);
                        }
                        let bind_group_id = BindGroupId::Gradient(gradient_batch.keys[*index]);
                        if current_bind_group != Some(bind_group_id) {
                            pass.set_bind_group(0, &gradient_batch.bind_groups[*index], &[]);
                            current_bind_group = Some(bind_group_id);
                        }
                        let regions = if multi_damage && open_layers.is_empty() {
                            self.damage_regions.as_slice()
                        } else {
                            &[]
                        };
                        draw_in_damage(
                            &mut pass,
                            &mut current_scissor,
                            draw.scissor,
                            regions,
                            0..4,
                            draw.vertices.clone(),
                        );
                    }
                    PreparedOperation::Texture(index) => {
                        let buffer =
                            texture_buffer.expect("texture operation has a texture vertex buffer");
                        let draw = &prepared.textures[*index];
                        let texture = self
                            .external_textures
                            .get(&draw.texture)
                            .expect("external textures were validated before encoding");
                        if current_pipeline != Some(PaintPipeline::Texture) {
                            pass.set_pipeline(&self.texture_pipeline);
                            current_pipeline = Some(PaintPipeline::Texture);
                        }
                        if current_vertex_buffer != Some(VertexBuffer::ExternalTexture) {
                            pass.set_vertex_buffer(0, buffer.slice(..));
                            current_vertex_buffer = Some(VertexBuffer::ExternalTexture);
                        }
                        let bind_group_id = BindGroupId::Texture(draw.texture);
                        if current_bind_group != Some(bind_group_id) {
                            pass.set_bind_group(0, &texture.bind_group, &[]);
                            current_bind_group = Some(bind_group_id);
                        }
                        let regions = if multi_damage && open_layers.is_empty() {
                            self.damage_regions.as_slice()
                        } else {
                            &[]
                        };
                        draw_in_damage(
                            &mut pass,
                            &mut current_scissor,
                            draw.scissor,
                            regions,
                            0..4,
                            draw.vertices.clone(),
                        );
                    }
                    #[cfg(feature = "cubex")]
                    PreparedOperation::Scene(index) => {
                        let scene = &prepared.scenes[*index];
                        if scene.rendered_directly {
                            continue;
                        }
                        let target = &self.scene_targets.targets[scene.target];
                        let buffer =
                            scene_buffer.expect("scene operation has a scene vertex buffer");
                        if current_pipeline != Some(PaintPipeline::Scene) {
                            pass.set_pipeline(&self.scene_composite_pipeline);
                            current_pipeline = Some(PaintPipeline::Scene);
                        }
                        if current_vertex_buffer != Some(VertexBuffer::Scene) {
                            pass.set_vertex_buffer(0, buffer.slice(..));
                            current_vertex_buffer = Some(VertexBuffer::Scene);
                        }
                        let bind_group_id = BindGroupId::Scene(scene.target);
                        if current_bind_group != Some(bind_group_id) {
                            pass.set_bind_group(0, &target.bind_group, &[]);
                            current_bind_group = Some(bind_group_id);
                        }
                        set_scissor(&mut pass, &mut current_scissor, scene.scissor);
                        pass.draw(scene.vertices.clone(), 0..1);
                    }
                }
            }
        }
        self.blit_retained(
            &mut encoder,
            &frame,
            &retained_texture,
            &retained_bind_group,
        );
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        self.prepared = prepared;
        Ok(())
    }

    /// Rasterizes every prepared `CubeX` scene into its pooled target.
    ///
    /// Scenes are encoded before the 2D paint pass so the main operation stream
    /// never nests render passes. Per-scene globals and the shared instance
    /// list are uploaded once per frame; meshes come from the identity cache.
    #[allow(clippy::too_many_lines)]
    #[cfg(feature = "cubex")]
    fn encode_scenes(
        &mut self,
        prepared: &mut PreparedFrame,
        encoder: &mut wgpu::CommandEncoder,
        direct_color_view: Option<&wgpu::TextureView>,
    ) -> Result<(), GpuRendererError> {
        self.scene_frame_stats = SceneFrameStats::default();
        if prepared.scenes.is_empty() {
            return Ok(());
        }
        let mut stats = SceneFrameStats {
            scenes_rendered: prepared.scenes.len(),
            direct_present: direct_color_view.is_some(),
            ..SceneFrameStats::default()
        };
        self.scene_targets.begin_frame();
        prepared.scene_draws.clear();
        let globals_stride = self.scene_globals_stride as usize;
        let globals_size = core::mem::size_of::<SceneGlobals>();
        let shadow_globals_stride = self.scene_shadow_globals_stride as usize;
        let shadow_globals_size = core::mem::size_of::<SceneShadowGlobals>();
        let mut globals: Vec<u8> = Vec::new();
        let mut shadow_globals: Vec<u8> = Vec::new();
        let mut instances: Vec<SceneInstance> = Vec::new();
        let mut line_vertices: Vec<SceneLineVertex> = Vec::new();

        for scene in &mut prepared.scenes {
            let (width, height) = scene.target_size;
            scene.target = self.scene_targets.acquire(
                &self.device,
                &self.scene_sampler,
                &self.texture_bind_group_layout,
                width,
                height,
                self.scene_format,
                self.scene_sample_count,
            );
            let aspect = u32_to_f32(width) / u32_to_f32(height);
            let cascades = scene.scene.shadow_cascades(scene.camera, aspect);
            scene.shadow_cascade_count = cascades.len().min(SCENE_MAX_SHADOW_CASCADES);
            scene.shadow_globals_offset =
                u32::try_from(shadow_globals.len()).map_err(|_| GpuRendererError::SceneTooLarge)?;
            for cascade in cascades.iter().take(scene.shadow_cascade_count) {
                let sg = SceneShadowGlobals {
                    light_view_projection: mat4_columns(cascade.view_projection),
                    params: [scene.scene.time(), 0.0, 0.0, 0.0],
                };
                shadow_globals.extend_from_slice(bytemuck::bytes_of(&sg));
                shadow_globals.resize(
                    shadow_globals.len() + (shadow_globals_stride - shadow_globals_size),
                    0,
                );
            }
            scene.skybox_bind_group = scene.scene.skybox().map(|cubemap| {
                self.scene_skyboxes.get_or_insert(
                    cubemap,
                    &self.device,
                    &self.queue,
                    &self.scene_skybox_bind_group_layout,
                )
            });
            scene.globals_offset =
                u32::try_from(globals.len()).map_err(|_| GpuRendererError::SceneTooLarge)?;
            let globals_value =
                scene_globals(&scene.scene, scene.camera, width, height, &cascades);
            globals.extend_from_slice(bytemuck::bytes_of(&globals_value));
            globals.resize(globals.len() + (globals_stride - globals_size), 0);

            let view = scene.camera.view_matrix();
            let frustum = if scene.scene.frustum_culling() {
                Some(scene.camera.frustum(aspect))
            } else {
                None
            };

            // Group visible opaque instances by (mesh ptr, texture ptr) for GPU
            // instancing, splitting non-casters before casters so the shadow
            // pass draws [visible casters .. off-frustum casters] contiguously.
            let mut opaque_non_caster_batches: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
            let mut opaque_non_caster_order: Vec<(usize, usize)> = Vec::new();
            let mut opaque_caster_batches: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
            let mut opaque_caster_order: Vec<(usize, usize)> = Vec::new();
            let mut shadow_only_batches: HashMap<usize, Vec<usize>> = HashMap::new();
            let mut shadow_only_order: Vec<usize> = Vec::new();
            let mut transparent_entries: Vec<(usize, f32)> = Vec::new();

            stats.instances_total += scene.scene.instances().len();
            stats.billboards_drawn += scene.scene.billboards().len();
            for (index, instance) in scene.scene.instances().iter().enumerate() {
                let visible = frustum.is_none_or(|f| {
                    f.intersects_transformed_bounds(instance.mesh().bounds(), instance.transform())
                });
                if visible {
                    stats.instances_drawn += 1;
                    stats.triangles_submitted += instance.mesh().triangle_count() as u64;
                } else {
                    stats.instances_culled += 1;
                }
                if instance.material().is_transparent() {
                    if visible {
                        let center_world = instance
                            .transform()
                            .transform_point(instance.mesh().bounds().center());
                        let view_z = view.transform_point(center_world).z;
                        transparent_entries.push((index, view_z));
                    }
                    continue;
                }
                let mesh_key = Arc::as_ptr(instance.shared_mesh()) as usize;
                let casts_shadows = instance.effective_casts_shadows();
                if visible {
                    let tex_key = material_texture_key(instance.material());
                    let batch_key = (mesh_key, tex_key);
                    let (batches, order) = if casts_shadows {
                        (&mut opaque_caster_batches, &mut opaque_caster_order)
                    } else {
                        (&mut opaque_non_caster_batches, &mut opaque_non_caster_order)
                    };
                    let list = batches.entry(batch_key).or_insert_with(|| {
                        order.push(batch_key);
                        Vec::new()
                    });
                    list.push(index);
                } else if casts_shadows && scene.shadow_cascade_count > 0 {
                    let list = shadow_only_batches.entry(mesh_key).or_insert_with(|| {
                        shadow_only_order.push(mesh_key);
                        Vec::new()
                    });
                    list.push(index);
                }
            }

            let build_instance = |instance: &cubex::Instance, transparent: bool| -> SceneInstance {
                let model = instance.transform().matrix();
                let normal = model.normal_matrix();
                let material = instance.material();
                let base = material.base_color();
                let emissive = material.emissive();
                let uv_offset = material.uv_offset();
                let uv_scale = material.uv_scale();
                let uv_scroll = material.uv_scroll();
                SceneInstance {
                    model: mat4_columns(model),
                    normal_x: vec3_column(normal.col(0)),
                    normal_y: vec3_column(normal.col(1)),
                    normal_z: vec3_column(normal.col(2)),
                    base_color: [base.red, base.green, base.blue, base.alpha],
                    emissive: [emissive.red, emissive.green, emissive.blue, 0.0],
                    params: [
                        material.metallic(),
                        material.roughness(),
                        if instance.effective_receives_shadows() {
                            1.0
                        } else {
                            0.0
                        },
                        0.0,
                    ],
                    flags: [
                        match material.shading_mode() {
                            cubex::ShadingMode::Lambert => 0.0,
                            cubex::ShadingMode::Pbr => 1.0,
                            cubex::ShadingMode::Unlit => 2.0,
                            cubex::ShadingMode::Baked => 3.0,
                        },
                        if material.is_double_sided() { 1.0 } else { 0.0 },
                        0.0,
                        if transparent {
                            -1.0
                        } else {
                            material.alpha_cutoff().unwrap_or(-1.0)
                        },
                    ],
                    uv_transform: [uv_offset.x, uv_offset.y, uv_scale.x, uv_scale.y],
                    anim_params: [
                        uv_scroll.x,
                        uv_scroll.y,
                        material.sway_amplitude(),
                        material.sway_frequency(),
                    ],
                }
            };

            scene.draw_start = prepared.scene_draws.len();
            for batch_key in opaque_non_caster_order {
                let indices = &opaque_non_caster_batches[&batch_key];
                let first = &scene.scene.instances()[indices[0]];
                let handle = self.scene_meshes.get_or_insert(
                    first.shared_mesh(),
                    &self.device,
                    &self.queue,
                );
                let material = first.material();
                let texture_bind_group = if let Some(array) = material.base_color_texture_array() {
                    self.scene_textures.get_or_insert_array(
                        array,
                        &self.device,
                        &self.queue,
                        &self.scene_texture_bind_group_layout,
                    )
                } else if let Some(texture) = material.base_color_texture() {
                    self.scene_textures.get_or_insert(
                        texture,
                        &self.device,
                        &self.queue,
                        &self.scene_texture_bind_group_layout,
                    )
                } else {
                    self.scene_default_texture_bind_group.clone()
                };
                let instance_start =
                    u32::try_from(instances.len()).map_err(|_| GpuRendererError::SceneTooLarge)?;
                for &idx in indices {
                    instances.push(build_instance(&scene.scene.instances()[idx], false));
                }
                let instance_count =
                    u32::try_from(indices.len()).map_err(|_| GpuRendererError::SceneTooLarge)?;
                prepared.scene_draws.push(SceneDraw {
                    vertex_buffer: handle.vertex_buffer,
                    index_buffer: handle.index_buffer,
                    index_count: handle.index_count,
                    instance_start,
                    instance_count,
                    texture_bind_group,
                    compact: handle.compact,
                });
            }
            // Opaque/Mask billboards batched by texture before shadow casters
            // (billboards do not cast shadows).
            if !scene.scene.billboards().is_empty() {
                let mut opaque_bb: HashMap<usize, Vec<usize>> = HashMap::new();
                let mut opaque_bb_order: Vec<usize> = Vec::new();
                for (bb_idx, bb) in scene.scene.billboards().iter().enumerate() {
                    if !bb.is_transparent() {
                        let key = billboard_texture_key(bb);
                        let list = opaque_bb.entry(key).or_insert_with(|| {
                            opaque_bb_order.push(key);
                            Vec::new()
                        });
                        list.push(bb_idx);
                    }
                }
                if !opaque_bb_order.is_empty() {
                    let quad = self.scene_meshes.get_or_insert(
                        &self.scene_billboard_quad,
                        &self.device,
                        &self.queue,
                    );
                    for tex_key in opaque_bb_order {
                        let indices = &opaque_bb[&tex_key];
                        let first = &scene.scene.billboards()[indices[0]];
                        let texture_bind_group = if let Some(array) = &first.texture_array {
                            self.scene_textures.get_or_insert_array(
                                array,
                                &self.device,
                                &self.queue,
                                &self.scene_texture_bind_group_layout,
                            )
                        } else if let Some(texture) = &first.texture {
                            self.scene_textures.get_or_insert(
                                texture,
                                &self.device,
                                &self.queue,
                                &self.scene_texture_bind_group_layout,
                            )
                        } else {
                            self.scene_default_texture_bind_group.clone()
                        };
                        let instance_start = u32::try_from(instances.len())
                            .map_err(|_| GpuRendererError::SceneTooLarge)?;
                        for &bb_idx in indices {
                            instances.push(build_billboard_instance(
                                &scene.scene.billboards()[bb_idx],
                                &scene.camera,
                                false,
                            ));
                        }
                        let instance_count = u32::try_from(indices.len())
                            .map_err(|_| GpuRendererError::SceneTooLarge)?;
                        prepared.scene_draws.push(SceneDraw {
                            vertex_buffer: quad.vertex_buffer.clone(),
                            index_buffer: quad.index_buffer.clone(),
                            index_count: quad.index_count,
                            instance_start,
                            instance_count,
                            texture_bind_group,
                            compact: quad.compact,
                        });
                    }
                }
            }
            scene.shadow_draw_start = prepared.scene_draws.len();
            for batch_key in opaque_caster_order {
                let indices = &opaque_caster_batches[&batch_key];
                let first = &scene.scene.instances()[indices[0]];
                let handle = self.scene_meshes.get_or_insert(
                    first.shared_mesh(),
                    &self.device,
                    &self.queue,
                );
                let material = first.material();
                let texture_bind_group = if let Some(array) = material.base_color_texture_array() {
                    self.scene_textures.get_or_insert_array(
                        array,
                        &self.device,
                        &self.queue,
                        &self.scene_texture_bind_group_layout,
                    )
                } else if let Some(texture) = material.base_color_texture() {
                    self.scene_textures.get_or_insert(
                        texture,
                        &self.device,
                        &self.queue,
                        &self.scene_texture_bind_group_layout,
                    )
                } else {
                    self.scene_default_texture_bind_group.clone()
                };
                let instance_start =
                    u32::try_from(instances.len()).map_err(|_| GpuRendererError::SceneTooLarge)?;
                for &idx in indices {
                    instances.push(build_instance(&scene.scene.instances()[idx], false));
                }
                let instance_count =
                    u32::try_from(indices.len()).map_err(|_| GpuRendererError::SceneTooLarge)?;
                prepared.scene_draws.push(SceneDraw {
                    vertex_buffer: handle.vertex_buffer,
                    index_buffer: handle.index_buffer,
                    index_count: handle.index_count,
                    instance_start,
                    instance_count,
                    texture_bind_group,
                    compact: handle.compact,
                });
            }
            scene.draw_count = prepared.scene_draws.len() - scene.draw_start;

            // Off-frustum opaque shadow casters appended right after visible
            // casters so the shadow pass draws both ranges contiguously.
            for mesh_key in shadow_only_order {
                let indices = &shadow_only_batches[&mesh_key];
                let first = &scene.scene.instances()[indices[0]];
                let handle = self.scene_meshes.get_or_insert(
                    first.shared_mesh(),
                    &self.device,
                    &self.queue,
                );
                let instance_start =
                    u32::try_from(instances.len()).map_err(|_| GpuRendererError::SceneTooLarge)?;
                for &idx in indices {
                    instances.push(build_instance(&scene.scene.instances()[idx], false));
                }
                let instance_count =
                    u32::try_from(indices.len()).map_err(|_| GpuRendererError::SceneTooLarge)?;
                prepared.scene_draws.push(SceneDraw {
                    vertex_buffer: handle.vertex_buffer,
                    index_buffer: handle.index_buffer,
                    index_count: handle.index_count,
                    instance_start,
                    instance_count,
                    texture_bind_group: self.scene_default_texture_bind_group.clone(),
                    compact: handle.compact,
                });
            }
            scene.shadow_draw_count = prepared.scene_draws.len() - scene.shadow_draw_start;

            scene.transparent_start = prepared.scene_draws.len();
            transparent_entries.sort_by(|a, b| a.1.total_cmp(&b.1));
            // Run-length batch consecutive back-to-front sorted transparent
            // instances sharing the same (mesh, texture) into single instanced
            // draw calls while preserving exact alpha-blending order.
            let mut last_transparent_key: Option<(usize, usize)> = None;
            for (index, _) in transparent_entries {
                let instance = &scene.scene.instances()[index];
                let material = instance.material();
                let mesh_key = Arc::as_ptr(instance.shared_mesh()) as usize;
                let tex_key = material_texture_key(material);
                let run_key = (mesh_key, tex_key);
                if last_transparent_key == Some(run_key)
                    && let Some(last_draw) = prepared.scene_draws.last_mut()
                {
                    instances.push(build_instance(instance, true));
                    last_draw.instance_count = last_draw
                        .instance_count
                        .checked_add(1)
                        .ok_or(GpuRendererError::SceneTooLarge)?;
                    continue;
                }
                let handle = self.scene_meshes.get_or_insert(
                    instance.shared_mesh(),
                    &self.device,
                    &self.queue,
                );
                let instance_start =
                    u32::try_from(instances.len()).map_err(|_| GpuRendererError::SceneTooLarge)?;
                let texture_bind_group = if let Some(array) = material.base_color_texture_array() {
                    self.scene_textures.get_or_insert_array(
                        array,
                        &self.device,
                        &self.queue,
                        &self.scene_texture_bind_group_layout,
                    )
                } else if let Some(texture) = material.base_color_texture() {
                    self.scene_textures.get_or_insert(
                        texture,
                        &self.device,
                        &self.queue,
                        &self.scene_texture_bind_group_layout,
                    )
                } else {
                    self.scene_default_texture_bind_group.clone()
                };
                instances.push(build_instance(instance, true));
                prepared.scene_draws.push(SceneDraw {
                    vertex_buffer: handle.vertex_buffer,
                    index_buffer: handle.index_buffer,
                    index_count: handle.index_count,
                    instance_start,
                    instance_count: 1,
                    texture_bind_group,
                    compact: handle.compact,
                });
                last_transparent_key = Some(run_key);
            }
            // Transparent billboards sorted back-to-front and run-length
            // batched by texture into instanced draws of the shared unit quad.
            if !scene.scene.billboards().is_empty() {
                let mut transparent_bb: Vec<(usize, f32)> = scene
                    .scene
                    .billboards()
                    .iter()
                    .enumerate()
                    .filter(|(_, bb)| bb.is_transparent())
                    .map(|(bb_idx, bb)| (bb_idx, view.transform_point(bb.position).z))
                    .collect();
                if !transparent_bb.is_empty() {
                    transparent_bb.sort_by(|a, b| a.1.total_cmp(&b.1));
                    let quad = self.scene_meshes.get_or_insert(
                        &self.scene_billboard_quad,
                        &self.device,
                        &self.queue,
                    );
                    let mut last_bb_tex: Option<usize> = None;
                    for (bb_idx, _) in transparent_bb {
                        let bb = &scene.scene.billboards()[bb_idx];
                        let tex_key = billboard_texture_key(bb);
                        if last_bb_tex == Some(tex_key)
                            && let Some(last_draw) = prepared.scene_draws.last_mut()
                        {
                            instances.push(build_billboard_instance(bb, &scene.camera, true));
                            last_draw.instance_count = last_draw
                                .instance_count
                                .checked_add(1)
                                .ok_or(GpuRendererError::SceneTooLarge)?;
                            continue;
                        }
                        let texture_bind_group = if let Some(array) = &bb.texture_array {
                            self.scene_textures.get_or_insert_array(
                                array,
                                &self.device,
                                &self.queue,
                                &self.scene_texture_bind_group_layout,
                            )
                        } else if let Some(texture) = &bb.texture {
                            self.scene_textures.get_or_insert(
                                texture,
                                &self.device,
                                &self.queue,
                                &self.scene_texture_bind_group_layout,
                            )
                        } else {
                            self.scene_default_texture_bind_group.clone()
                        };
                        let instance_start = u32::try_from(instances.len())
                            .map_err(|_| GpuRendererError::SceneTooLarge)?;
                        instances.push(build_billboard_instance(bb, &scene.camera, true));
                        prepared.scene_draws.push(SceneDraw {
                            vertex_buffer: quad.vertex_buffer.clone(),
                            index_buffer: quad.index_buffer.clone(),
                            index_count: quad.index_count,
                            instance_start,
                            instance_count: 1,
                            texture_bind_group,
                            compact: quad.compact,
                        });
                        last_bb_tex = Some(tex_key);
                    }
                }
            }
            scene.transparent_count = prepared.scene_draws.len() - scene.transparent_start;
            stats.draw_calls_opaque += scene.draw_count;
            stats.draw_calls_transparent += scene.transparent_count;
            stats.draw_calls_shadow += scene.shadow_draw_count * scene.shadow_cascade_count;
            stats.triangles_submitted += (scene.scene.billboards().len() * 2) as u64;
            scene.line_start =
                u32::try_from(line_vertices.len()).map_err(|_| GpuRendererError::SceneTooLarge)?;
            for segment in scene.scene.lines() {
                let color = [
                    segment.color.red,
                    segment.color.green,
                    segment.color.blue,
                    segment.color.alpha,
                ];
                line_vertices.push(SceneLineVertex {
                    position: [segment.start.x, segment.start.y, segment.start.z],
                    color,
                });
                line_vertices.push(SceneLineVertex {
                    position: [segment.end.x, segment.end.y, segment.end.z],
                    color,
                });
            }
            scene.line_count = u32::try_from(line_vertices.len())
                .map_err(|_| GpuRendererError::SceneTooLarge)?
                - scene.line_start;
        }

        if !line_vertices.is_empty() {
            upload_bytes(
                &self.device,
                &self.queue,
                &mut self.scene_line_buffer,
                "Drawen CubeX scene lines",
                wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                bytemuck::cast_slice(&line_vertices),
            );
        }

        let globals_grew = upload_bytes(
            &self.device,
            &self.queue,
            &mut self.scene_globals_buffer,
            "Drawen CubeX scene globals",
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            &globals,
        );
        let instance_bytes = bytemuck::cast_slice(&instances);
        let instances_grew = upload_bytes(
            &self.device,
            &self.queue,
            &mut self.scene_instances_buffer,
            "Drawen CubeX scene instances",
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            instance_bytes,
        );
        if globals_grew || instances_grew || self.scene_bind_group.is_none() {
            self.scene_bind_group = Some(self.create_scene_bind_group());
        }
        let bind_group = self
            .scene_bind_group
            .as_ref()
            .expect("scene bind group was just ensured")
            .clone();

        let shadow_globals_bind_group = if shadow_globals.is_empty() {
            None
        } else {
            let shadow_globals_grew = upload_bytes(
                &self.device,
                &self.queue,
                &mut self.scene_shadow_globals_buffer,
                "Drawen CubeX shadow globals",
                wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                &shadow_globals,
            );
            if shadow_globals_grew
                || instances_grew
                || self.scene_shadow_globals_bind_group.is_none()
            {
                self.scene_shadow_globals_bind_group =
                    Some(self.create_scene_shadow_globals_bind_group());
            }
            self.scene_shadow_globals_bind_group.clone()
        };

        for (scene_idx, scene) in prepared.scenes.iter_mut().enumerate() {
            let direct_view = if scene_idx == 0 {
                direct_color_view
            } else {
                None
            };
            scene.rendered_directly = direct_view.is_some();
            // The shadow pass renders each cascade into the shared shadow array
            // right before this scene's main pass samples it.
            let shadow_bind_group = if scene.shadow_cascade_count > 0 {
                if self.scene_shadow_target.is_none() {
                    self.scene_shadow_target = Some(create_scene_shadow_target(
                        &self.device,
                        &self.scene_shadow_bind_group_layout,
                    ));
                }
                let shadow = self
                    .scene_shadow_target
                    .as_ref()
                    .expect("shadow target was just ensured");
                let sg_bind_group = shadow_globals_bind_group
                    .as_ref()
                    .expect("shadow globals bind group was ensured");
                for (cascade_idx, layer_view) in shadow
                    .layer_views
                    .iter()
                    .enumerate()
                    .take(scene.shadow_cascade_count)
                {
                    #[allow(clippy::cast_possible_truncation)]
                    let offset = scene.shadow_globals_offset
                        + cascade_idx as u32 * self.scene_shadow_globals_stride;
                    let mut shadow_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("Drawen CubeX shadow pass"),
                        color_attachments: &[],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: layer_view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(1.0),
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        ..Default::default()
                    });
                    let mut active_compact = false;
                    shadow_pass.set_pipeline(&self.scene_shadow_pipeline);
                    shadow_pass.set_bind_group(0, sg_bind_group, &[offset]);
                    for draw in &prepared.scene_draws
                        [scene.shadow_draw_start..scene.shadow_draw_start + scene.shadow_draw_count]
                    {
                        if draw.compact != active_compact {
                            active_compact = draw.compact;
                            shadow_pass.set_pipeline(if active_compact {
                                &self.scene_compact_shadow_pipeline
                            } else {
                                &self.scene_shadow_pipeline
                            });
                        }
                        shadow_pass.set_vertex_buffer(0, draw.vertex_buffer.slice(..));
                        shadow_pass.set_index_buffer(
                            draw.index_buffer.slice(..),
                            wgpu::IndexFormat::Uint32,
                        );
                        shadow_pass.draw_indexed(
                            0..draw.index_count,
                            0,
                            draw.instance_start..draw.instance_start + draw.instance_count,
                        );
                    }
                }
                shadow.bind_group.clone()
            } else {
                self.scene_default_shadow_bind_group.clone()
            };
            let target = &self.scene_targets.targets[scene.target];
            let background = scene.scene.background();
            let output_view = direct_view.unwrap_or(&target.view);
            let (color_view, resolve_target) = match &target.msaa_color {
                Some((_, msaa_view)) => (msaa_view, Some(output_view)),
                None => (output_view, None),
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Drawen CubeX scene pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    depth_slice: None,
                    resolve_target,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: f64::from(background.red),
                            g: f64::from(background.green),
                            b: f64::from(background.blue),
                            a: f64::from(background.alpha),
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&self.scene_pipeline);
            pass.set_bind_group(0, &bind_group, &[scene.globals_offset]);
            pass.set_bind_group(2, &shadow_bind_group, &[]);
            if let Some(skybox_bg) = &scene.skybox_bind_group {
                pass.set_pipeline(&self.scene_skybox_pipeline);
                pass.set_bind_group(1, skybox_bg, &[]);
                pass.draw(0..3, 0..1);
                pass.set_pipeline(&self.scene_pipeline);
            } else if scene.scene.background_gradient().is_some() {
                pass.set_pipeline(&self.scene_background_pipeline);
                pass.draw(0..3, 0..1);
                pass.set_pipeline(&self.scene_pipeline);
            }
            let mut active_compact = false;
            for draw in &prepared.scene_draws[scene.draw_start..scene.draw_start + scene.draw_count]
            {
                if draw.compact != active_compact {
                    active_compact = draw.compact;
                    pass.set_pipeline(if active_compact {
                        &self.scene_compact_pipeline
                    } else {
                        &self.scene_pipeline
                    });
                }
                pass.set_bind_group(1, &draw.texture_bind_group, &[]);
                pass.set_vertex_buffer(0, draw.vertex_buffer.slice(..));
                pass.set_index_buffer(draw.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(
                    0..draw.index_count,
                    0,
                    draw.instance_start..draw.instance_start + draw.instance_count,
                );
            }
            if scene.line_count > 0
                && let Some(line_buffer) = &self.scene_line_buffer
            {
                pass.set_pipeline(&self.scene_line_pipeline);
                pass.set_vertex_buffer(0, line_buffer.buffer.slice(..));
                pass.draw(scene.line_start..scene.line_start + scene.line_count, 0..1);
            }
            if scene.transparent_count > 0 {
                let mut active_transparent_compact = false;
                pass.set_pipeline(&self.scene_transparent_pipeline);
                for draw in &prepared.scene_draws
                    [scene.transparent_start..scene.transparent_start + scene.transparent_count]
                {
                    if draw.compact != active_transparent_compact {
                        active_transparent_compact = draw.compact;
                        pass.set_pipeline(if active_transparent_compact {
                            &self.scene_compact_transparent_pipeline
                        } else {
                            &self.scene_transparent_pipeline
                        });
                    }
                    pass.set_bind_group(1, &draw.texture_bind_group, &[]);
                    pass.set_vertex_buffer(0, draw.vertex_buffer.slice(..));
                    pass.set_index_buffer(draw.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(
                        0..draw.index_count,
                        0,
                        draw.instance_start..draw.instance_start + draw.instance_count,
                    );
                }
            }
        }
        self.scene_frame_stats = stats;
        Ok(())
    }

    #[cfg(feature = "cubex")]
    fn create_scene_shadow_globals_bind_group(&self) -> wgpu::BindGroup {
        let globals = self
            .scene_shadow_globals_buffer
            .as_ref()
            .expect("shadow globals were uploaded before binding");
        let instances = self
            .scene_instances_buffer
            .as_ref()
            .expect("scene instances were uploaded before binding");
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Drawen CubeX shadow globals"),
            layout: &self.scene_shadow_globals_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &globals.buffer,
                        offset: 0,
                        size: wgpu::BufferSize::new(
                            core::mem::size_of::<SceneShadowGlobals>() as u64
                        ),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: instances.buffer.as_entire_binding(),
                },
            ],
        })
    }

    #[cfg(feature = "cubex")]
    fn create_scene_bind_group(&self) -> wgpu::BindGroup {
        let globals = self
            .scene_globals_buffer
            .as_ref()
            .expect("scene globals were uploaded before binding");
        let instances = self
            .scene_instances_buffer
            .as_ref()
            .expect("scene instances were uploaded before binding");
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Drawen CubeX scene globals"),
            layout: &self.scene_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &globals.buffer,
                        offset: 0,
                        size: wgpu::BufferSize::new(core::mem::size_of::<SceneGlobals>() as u64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: instances.buffer.as_entire_binding(),
                },
            ],
        })
    }

    /// Presents the retained frame without rasterizing anything.
    fn present_retained(&mut self, frame: wgpu::SurfaceTexture) {
        let (texture, bind_group) = {
            let retained = self
                .retained_frame
                .as_ref()
                .expect("retained frame exists when rasterization is skipped");
            (retained.texture.clone(), retained.bind_group.clone())
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Drawen GPU retained frame"),
            });
        self.blit_retained(&mut encoder, &frame, &texture, &bind_group);
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
    }

    /// Copies the retained offscreen frame onto the current swapchain image.
    ///
    /// Uses a direct texture copy (no render pass or clear) whenever the
    /// swapchain advertises `COPY_DST`; falls back to a fullscreen blit pass
    /// on surfaces that only allow `RENDER_ATTACHMENT`.
    fn blit_retained(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &wgpu::SurfaceTexture,
        retained_texture: &wgpu::Texture,
        bind_group: &wgpu::BindGroup,
    ) {
        if self.config.usage.contains(wgpu::TextureUsages::COPY_DST)
            && frame.texture.width() == self.config.width
            && frame.texture.height() == self.config.height
        {
            encoder.copy_texture_to_texture(
                retained_texture.as_image_copy(),
                frame.texture.as_image_copy(),
                wgpu::Extent3d {
                    width: self.config.width,
                    height: self.config.height,
                    depth_or_array_layers: 1,
                },
            );
            return;
        }
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Drawen GPU present pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.blit_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Allocates the offscreen texture that retains the last complete frame.
    /// Encodes one backdrop blur: capture the parent's pixels beneath the
    /// bounds, run the Kawase down/up chain through pooled targets, and
    /// composite the result back through the layer pipeline. Returns the
    /// resumed parent pass, its pixels intact.
    #[allow(clippy::too_many_arguments)]
    fn encode_backdrop<'a>(
        &'a self,
        encoder: &'a mut wgpu::CommandEncoder,
        backdrop: &PreparedBackdrop,
        backdrop_buffer: &wgpu::Buffer,
        layer_buffer: &wgpu::Buffer,
        parent_view: &wgpu::TextureView,
        parent_bind_group: &wgpu::BindGroup,
        parent_size: (u32, u32),
    ) -> wgpu::RenderPass<'a> {
        let targets = &self.layer_targets.targets;
        let scratch_clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        // Fused capture + first downsample straight into half-res `targets[0]`.
        let (half_w, half_h) = backdrop.sizes[0];
        let mut pass = begin_backdrop_pass(
            encoder,
            &targets[backdrop.targets[0]].view,
            scratch_clear,
            "Drawen backdrop capture+downsample pass",
        );
        set_subtarget_viewport(&mut pass, half_w, half_h);
        pass.set_pipeline(&self.backdrop_down_pipeline);
        pass.set_vertex_buffer(0, backdrop_buffer.slice(..));
        pass.set_bind_group(0, parent_bind_group, &[]);
        pass.draw(backdrop.quads[0].clone(), 0..1);
        let extra_passes = backdrop.passes.saturating_sub(1);
        for step in 0..extra_passes {
            let (dst_w, dst_h) = backdrop.sizes[step + 1];
            let src_target = backdrop.targets[step % 2];
            let dst_target = backdrop.targets[(step + 1) % 2];
            drop(pass);
            pass = begin_backdrop_pass(
                encoder,
                &targets[dst_target].view,
                scratch_clear,
                "Drawen backdrop downsample pass",
            );
            set_subtarget_viewport(&mut pass, dst_w, dst_h);
            pass.set_pipeline(&self.backdrop_down_pipeline);
            pass.set_vertex_buffer(0, backdrop_buffer.slice(..));
            pass.set_bind_group(0, &targets[src_target].bind_group, &[]);
            pass.draw(backdrop.quads[1 + step].clone(), 0..1);
        }
        // The up chain ping-pongs back through the same two targets, finishing
        // at half-res in `targets[0]`; the composite upscales bilinearly.
        for (index, step) in (1..=extra_passes).rev().enumerate() {
            let (dst_w, dst_h) = backdrop.sizes[step - 1];
            let src_target = backdrop.targets[step % 2];
            let dst_target = backdrop.targets[(step - 1) % 2];
            drop(pass);
            pass = begin_backdrop_pass(
                encoder,
                &targets[dst_target].view,
                scratch_clear,
                "Drawen backdrop upsample pass",
            );
            set_subtarget_viewport(&mut pass, dst_w, dst_h);
            pass.set_pipeline(&self.backdrop_up_pipeline);
            pass.set_vertex_buffer(0, backdrop_buffer.slice(..));
            pass.set_bind_group(0, &targets[src_target].bind_group, &[]);
            pass.draw(backdrop.quads[1 + extra_passes + index].clone(), 0..1);
        }
        drop(pass);
        let mut pass = begin_backdrop_pass(
            encoder,
            parent_view,
            wgpu::LoadOp::Load,
            "Drawen backdrop composite pass",
        );
        set_subtarget_viewport(&mut pass, parent_size.0, parent_size.1);
        pass.set_pipeline(&self.layer_pipeline);
        pass.set_vertex_buffer(0, layer_buffer.slice(..));
        pass.set_bind_group(0, &targets[backdrop.targets[0]].bind_group, &[]);
        let mut current_scissor = None;
        set_scissor(&mut pass, &mut current_scissor, backdrop.composite_scissor);
        pass.draw(0..4, backdrop.composite_vertices.clone());
        pass
    }

    fn create_retained_frame(&self) -> RetainedFrame {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Drawen retained frame"),
            size: wgpu::Extent3d {
                width: self.config.width,
                height: self.config.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = self.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Drawen retained frame sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Drawen retained frame bind group"),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let linear_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Drawen retained frame linear bind group"),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.layer_sampler),
                },
            ],
        });
        RetainedFrame {
            texture,
            view,
            bind_group,
            linear_bind_group,
        }
    }

    fn prepare_image_batch(&mut self, images: &[PreparedImage]) -> ImageBatch {
        let mut batch = ImageBatch {
            draws: Vec::with_capacity(images.len()),
            keys: Vec::with_capacity(images.len()),
            bind_groups: Vec::with_capacity(images.len()),
        };
        for image in images {
            batch.draws.push(ShapeDraw {
                vertices: image.vertices.clone(),
                scissor: image.scissor,
            });
            batch.keys.push(image.key);
            if !self.raster_image_fits(&image.image) {
                // Keep the draw index aligned with the operation stream, but
                // skip the draw: a texture larger than the device limit would
                // otherwise trip a wgpu validation error and lose the frame.
                batch.bind_groups.push(None);
                continue;
            }
            let bind_group = self.raster_image_bind_group(image.key, &image.image);
            batch.bind_groups.push(Some(bind_group));
        }
        batch
    }

    fn prepare_gradient_batch(&mut self, gradients: &[PreparedGradient]) -> GradientBatch {
        let mut batch = GradientBatch {
            draws: Vec::with_capacity(gradients.len()),
            keys: Vec::with_capacity(gradients.len()),
            bind_groups: Vec::with_capacity(gradients.len()),
        };
        for gradient in gradients {
            batch.draws.push(ShapeDraw {
                vertices: gradient.vertices.clone(),
                scissor: gradient.scissor,
            });
            batch.keys.push(gradient.key);
            // Ramps are 256x1, so they always fit the device texture limit and
            // share the raster image LRU and texture pool with ordinary images.
            let bind_group = self.raster_image_bind_group(gradient.key, &gradient.ramp);
            batch.bind_groups.push(bind_group);
        }
        batch
    }

    fn raster_image_bind_group(&mut self, key: usize, image: &Arc<RasterImage>) -> wgpu::BindGroup {
        if let Some(bind_group) = self.raster_images.get(key) {
            return bind_group;
        }
        let byte_count = image.pixels().len();
        if byte_count > self.raster_images.budget {
            if let Some(cached) = &self.oversized_image
                && Arc::ptr_eq(&cached.image, image)
            {
                return cached.texture.bind_group.clone();
            }
            let texture = self.image_texture(image);
            let bind_group = texture.bind_group.clone();
            // The replaced texture may still be sampled by an operation earlier
            // in this frame, so retire it to the pool instead of reusing it now;
            // it becomes reusable at the next frame boundary.
            if let Some(previous) = self.oversized_image.replace(OversizedRasterImage {
                image: Arc::clone(image),
                texture,
            }) {
                self.image_textures.give(
                    previous.image.width(),
                    previous.image.height(),
                    previous.image.pixels().len(),
                    previous.texture,
                );
            }
            return bind_group;
        }
        let texture = self.image_texture(image);
        let bind_group = texture.bind_group.clone();
        self.raster_images
            .evict_for(byte_count, &mut self.image_textures);
        self.raster_images.insert(
            key,
            CachedRasterImage {
                image: Arc::clone(image),
                texture,
                byte_count,
                last_used: 0,
            },
        );
        bind_group
    }

    fn raster_image_fits(&self, image: &RasterImage) -> bool {
        raster_image_fits_device(image, self.max_texture_dimension_2d)
    }

    fn create_raster_image_texture(&self, image: &RasterImage) -> ExternalTexture {
        debug_assert!(
            self.raster_image_fits(image),
            "raster image must be checked against max_texture_dimension_2d first"
        );
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Drawen raster image"),
            size: wgpu::Extent3d {
                width: image.width(),
                height: image.height(),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.upload_raster_image(&texture, image);
        self.create_external_texture(texture, "Drawen raster image sampler")
    }

    /// Uploads pixels into an existing texture of matching dimensions.
    fn upload_raster_image(&self, texture: &wgpu::Texture, image: &RasterImage) {
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            image.pixels(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(image.width() * 4),
                rows_per_image: Some(image.height()),
            },
            wgpu::Extent3d {
                width: image.width(),
                height: image.height(),
                depth_or_array_layers: 1,
            },
        );
    }

    /// Returns a texture holding `image`, reusing a pooled allocation when one
    /// of the same dimensions was retired by an earlier frame.
    fn image_texture(&mut self, image: &RasterImage) -> ExternalTexture {
        if let Some(pooled) = self.image_textures.take(image.width(), image.height()) {
            self.upload_raster_image(&pooled.texture, image);
            return pooled;
        }
        self.create_raster_image_texture(image)
    }

    fn create_external_texture(
        &self,
        texture: wgpu::Texture,
        sampler_label: &str,
    ) -> ExternalTexture {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = self.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some(sampler_label),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Drawen texture bind group"),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        ExternalTexture {
            texture,
            _view: view,
            _sampler: sampler,
            bind_group,
        }
    }

    fn fill_text_batch(
        &mut self,
        texts: &[PreparedText],
        text_layouts: &[Arc<TextLayout>],
    ) -> Result<(), GpuRendererError> {
        // Placements persist across frames, so a quiet frame uploads nothing:
        // every bitmap keeps the atlas rectangle it was first written to. Only
        // new keys cost a `write_texture`, and cold placements are evicted to
        // make room before the atlas grows.
        let mut compacted = false;
        'frame: loop {
            self.text_atlas.begin_frame();
            self.text_batch_vertices.clear();
            self.text_batch_vertices.reserve(texts.len());
            let atlas_extent = u32_to_f32(self.text_atlas.size);
            for text in texts {
                let Some((x, y, upload)) = self.text_atlas.place_with_offset(
                    text.key,
                    text.width,
                    text.height,
                    text.offset_x,
                    text.offset_y,
                ) else {
                    if self.text_atlas.size < TEXT_ATLAS_MAX_SIZE {
                        self.grow_text_atlas();
                        continue 'frame;
                    }
                    if !compacted && self.text_atlas.can_compact() {
                        // Fragmentation, not genuine overflow: drop every
                        // placement and re-upload this frame from scratch once.
                        compacted = true;
                        self.text_atlas.reset(self.text_atlas.size);
                        continue 'frame;
                    }
                    return Err(GpuRendererError::TextAtlasFull);
                };
                if upload {
                    let lazy_bitmap;
                    let bitmap = if let Some(bitmap) = text.bitmap.as_deref() {
                        bitmap
                    } else {
                        let layout = &text_layouts[text.layout_index as usize];
                        let run = &layout.glyph_runs()[usize::from(text.run_index)];
                        lazy_bitmap = run.font().rasterize_cached_subpixel(
                            text.glyph_id,
                            text.raster_size,
                            text.phase & 0x3,
                            (text.phase >> 2) & 0x3,
                        );
                        &lazy_bitmap
                    };
                    let coverage = bitmap.coverage();
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &self.text_atlas_texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d { x, y, z: 0 },
                            aspect: wgpu::TextureAspect::All,
                        },
                        coverage,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(text.width),
                            rows_per_image: Some(text.height),
                        },
                        wgpu::Extent3d {
                            width: text.width,
                            height: text.height,
                            depth_or_array_layers: 1,
                        },
                    );
                }
                let u0 = u32_to_f32(x) / atlas_extent;
                let v0 = u32_to_f32(y) / atlas_extent;
                let u_span = u32_to_f32(text.width) / atlas_extent;
                let v_span = u32_to_f32(text.height) / atlas_extent;
                self.text_batch_vertices.push(TextInstance {
                    ndc_origin: text.ndc_origin,
                    ndc_basis: text.ndc_basis,
                    uv_rect: [u0, v0, u_span, v_span],
                    tint: text.tint,
                });
            }
            return Ok(());
        }
    }

    /// Doubles the atlas texture and restarts placement bookkeeping.
    ///
    /// Every existing placement is invalidated, so the caller re-places and
    /// re-uploads the whole frame. Growth happens at most twice over a
    /// renderer's lifetime, making this churn negligible.
    fn grow_text_atlas(&mut self) {
        let size = self.text_atlas.size * 2;
        let (texture, bind_group) =
            create_text_atlas(&self.device, &self.texture_bind_group_layout, size);
        self.text_atlas_texture = texture;
        self.text_atlas_bind_group = bind_group;
        self.text_atlas.reset(size);
    }
}

/// Result of attempting to present a frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenderStatus {
    /// The frame was queued and presented.
    Presented,
    /// The frame was presented but the surface should be reconfigured soon.
    Suboptimal,
    /// The surface needs reconfiguration before another frame can be drawn.
    Reconfigure,
    /// The OS or GPU skipped this frame without a fatal error.
    Skipped,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ShapeInstance {
    ndc_origin: [f32; 2],
    ndc_basis: [f32; 4],
    local_origin: [f32; 2],
    local_span: [f32; 2],
    size: [f32; 2],
    /// Corner radii in screen order: top-left, top-right, bottom-right,
    /// bottom-left.
    radii: [f32; 4],
    /// The Lp exponent of the corner curve; 2 is a circular arc.
    squircle: f32,
    stroke_width: f32,
    color: [f32; 4],
    blur: f32,
    /// Inset shadow parameters: `[offset_x, offset_y, spread, is_inset]`.
    inset: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PathVertex {
    position: [f32; 2],
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GradientInstance {
    ndc_origin: [f32; 2],
    ndc_basis: [f32; 4],
    size: [f32; 2],
    /// Corner radii in screen order: top-left, top-right, bottom-right,
    /// bottom-left.
    radii: [f32; 4],
    /// The Lp exponent of the corner curve; 2 is a circular arc.
    squircle: f32,
    /// dx, dy, `half_extent`, kind (0 = linear, 1 = radial).
    axis: [f32; 4],
    /// cx, cy, `radius_px`, unused.
    radial: [f32; 4],
    /// Layer opacity multiplied into the sampled ramp alpha.
    opacity: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TextInstance {
    ndc_origin: [f32; 2],
    ndc_basis: [f32; 4],
    uv_rect: [f32; 4],
    tint: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TextVertex {
    position: [f32; 2],
    uv: [f32; 2],
    /// sRGB color tint and alpha/opacity multiplier `[r, g, b, a]`. Images and
    /// external textures pass `[1.0, 1.0, 1.0, opacity]`.
    tint: [f32; 4],
}

/// One instanced layer composite quad: the destination in the parent target,
/// the sample mapping in the layer texture, and the rounded clip the fragment
/// shader measures its coverage against.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LayerInstance {
    ndc_origin: [f32; 2],
    ndc_basis: [f32; 4],
    uv_origin: [f32; 2],
    uv_basis: [f32; 4],
    size: [f32; 2],
    /// Corner radii in screen order: top-left, top-right, bottom-right,
    /// bottom-left.
    radii: [f32; 4],
    /// The Lp exponent of the corner curve; 2 is a circular arc.
    squircle: f32,
    /// Layer opacity times the opacity in effect at the push.
    opacity: f32,
    /// Backdrop parameters: `[refraction, chromatic, saturation, brightness]`.
    glass: [f32; 4],
    /// Valid subregion of the pooled target in UV units: `[logical / physical]`.
    uv_scale: [f32; 2],
}

/// One full-screen quad of a backdrop blur chain: the fused capture+downsample
/// or a Kawase down/up pass. `texel_size` is one texel of the sampled source in
/// uv units, and `uv_bounds` (`[min_u, min_v, max_u, max_v]`) clamps Kawase
/// taps to the valid subregion of the parent or pooled target.
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
struct BackdropVertex {
    position: [f32; 2],
    uv: [f32; 2],
    texel_size: [f32; 2],
    uv_bounds: [f32; 4],
}

#[derive(Clone)]
struct RenderState {
    transform: Affine,
    clips: ClipStack,
    opacity: f32,
}

impl Default for RenderState {
    fn default() -> Self {
        Self {
            transform: Affine::IDENTITY,
            clips: ClipStack::default(),
            opacity: 1.0,
        }
    }
}

#[derive(Clone, Copy)]
struct Clip {
    rect: Rect,
    transform: Affine,
}

/// Persistent clip stack shared between saved states.
///
/// `Save` snapshots the whole render state, so a copying clip vector made
/// nested saves quadratic in clip depth. Here a snapshot only clones one
/// `Arc`: pushing allocates a single immutable node, and popping or
/// restoring moves pointers, even for unbalanced display lists.
#[derive(Clone, Default)]
struct ClipStack {
    top: Option<Arc<ClipNode>>,
}

struct ClipNode {
    clip: Clip,
    parent: Option<Arc<ClipNode>>,
    len: usize,
}

impl ClipStack {
    fn push(&mut self, clip: Clip) {
        let len = self.len() + 1;
        self.top = Some(Arc::new(ClipNode {
            clip,
            parent: self.top.take(),
            len,
        }));
    }

    fn pop(&mut self) -> Option<Clip> {
        let top = self.top.take()?;
        self.top.clone_from(&top.parent);
        Some(top.clip)
    }

    fn len(&self) -> usize {
        self.top.as_ref().map_or(0, |node| node.len)
    }

    /// Iterates clips from the innermost to the outermost.
    fn iter(&self) -> impl Iterator<Item = &Clip> {
        let mut next = self.top.as_deref();
        std::iter::from_fn(move || {
            let node = next?;
            next = node.parent.as_deref();
            Some(&node.clip)
        })
    }
}

#[derive(Clone)]
struct ShapeDraw {
    vertices: Range<u32>,
    scissor: Scissor,
}

struct PreparedText {
    /// Font identity, glyph id, raster size, and quantized quarter-pixel phase.
    key: GlyphAtlasKey,
    width: u32,
    height: u32,
    offset_x: i32,
    offset_y: i32,
    /// Populated only on an atlas miss; resident GPU atlas hits skip CPU
    /// rasterization and fall back to lazy rasterization via `layout_index`
    /// only if the atlas grows or compacts mid-frame.
    bitmap: Option<Arc<SubpixelGlyphBitmap>>,
    layout_index: u32,
    run_index: u16,
    glyph_id: u16,
    raster_size: f32,
    phase: u8,
    ndc_origin: [f32; 2],
    ndc_basis: [f32; 4],
    tint: [f32; 4],
}

struct PreparedTexture {
    vertices: Range<u32>,
    texture: TextureId,
    scissor: Scissor,
}

struct PreparedImage {
    image: Arc<RasterImage>,
    key: usize,
    vertices: Range<u32>,
    scissor: Scissor,
}

struct PreparedGradient {
    /// The 256x1 stop-list ramp sampled by the gradient shader.
    ramp: Arc<RasterImage>,
    key: usize,
    vertices: Range<u32>,
    scissor: Scissor,
}

impl PreparedText {
    fn placeholder() -> Self {
        Self {
            key: (0, 0, 0, 0),
            width: 0,
            height: 0,
            offset_x: 0,
            offset_y: 0,
            bitmap: None,
            layout_index: 0,
            run_index: 0,
            glyph_id: 0,
            raster_size: 0.0,
            phase: 0,
            ndc_origin: [0.0; 2],
            ndc_basis: [0.0; 4],
            tint: [0.0; 4],
        }
    }
}

fn quad_ndc_bounds(origin: [f32; 2], basis: [f32; 4]) -> [f32; 4] {
    let x0 = origin[0];
    let y0 = origin[1];
    let x1 = x0 + basis[0];
    let y1 = y0 + basis[1];
    let x2 = x0 + basis[2];
    let y2 = y0 + basis[3];
    let x3 = x1 + basis[2];
    let y3 = y1 + basis[3];
    [
        x0.min(x1).min(x2).min(x3),
        y0.min(y1).min(y2).min(y3),
        x0.max(x1).max(x2).max(x3),
        y0.max(y1).max(y2).max(y3),
    ]
}

fn ndc_bounds_union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

fn ndc_bounds_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1]
}

fn shape_range_ndc_bounds(shapes: &[ShapeInstance], range: Range<u32>) -> [f32; 4] {
    let mut bounds = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    for inst in &shapes[range.start as usize..range.end as usize] {
        bounds = ndc_bounds_union(bounds, quad_ndc_bounds(inst.ndc_origin, inst.ndc_basis));
    }
    bounds
}

fn text_range_ndc_bounds(texts: &[PreparedText], range: Range<u32>) -> [f32; 4] {
    let mut bounds = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    for inst in &texts[range.start as usize..range.end as usize] {
        bounds = ndc_bounds_union(bounds, quad_ndc_bounds(inst.ndc_origin, inst.ndc_basis));
    }
    bounds
}

#[derive(Clone)]
enum PreparedOperation {
    Shape(ShapeDraw),
    Path(ShapeDraw),
    Text(ShapeDraw),
    Image(usize),
    Gradient(usize),
    Texture(usize),
    /// Switches encoding into the offscreen target of `layers[index]`.
    BeginLayer(usize),
    /// Composites `layers[index]` and resumes its parent target.
    EndLayer(usize),
    /// Captures, blurs, and composites `backdrops[index]` in place, then
    /// resumes the same target with its pixels intact.
    Backdrop(usize),
    #[cfg(feature = "cubex")]
    Scene(usize),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum PaintPipeline {
    Shape,
    Path,
    Text,
    Image,
    Gradient,
    Texture,
    Layer,
    #[cfg(feature = "cubex")]
    Scene,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum BindGroupId {
    TextAtlas,
    // `Arc<RasterImage>` pointer, matching `ImageBatch::keys`.
    Image(usize),
    // `Arc<RasterImage>` ramp pointer, matching `GradientBatch::keys`.
    Gradient(usize),
    Texture(TextureId),
    // Layer target pool index.
    Layer(usize),
    #[cfg(feature = "cubex")]
    Scene(usize),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum VertexBuffer {
    Shape,
    Path,
    Text,
    Image,
    Gradient,
    ExternalTexture,
    Layer,
    #[cfg(feature = "cubex")]
    Scene,
}

struct ExternalTexture {
    texture: wgpu::Texture,
    _view: wgpu::TextureView,
    _sampler: wgpu::Sampler,
    bind_group: wgpu::BindGroup,
}

struct CachedRasterImage {
    // The pointer is the cache key. Keeping this Arc alive prevents allocator
    // address reuse from associating a new image with this entry's GPU texture.
    image: Arc<RasterImage>,
    texture: ExternalTexture,
    byte_count: usize,
    last_used: u64,
}

// A single out-of-budget image kept across frames. Video-sized frames exceed
// the LRU budget, but re-uploading them every frame would saturate PCIe.
struct OversizedRasterImage {
    image: Arc<RasterImage>,
    texture: ExternalTexture,
}

struct RasterImageCache {
    entries: HashMap<usize, CachedRasterImage>,
    recency: BTreeSet<(u64, usize)>,
    bytes: usize,
    budget: usize,
    next_access: u64,
}

impl Default for RasterImageCache {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            recency: BTreeSet::new(),
            bytes: 0,
            budget: RASTER_IMAGE_CACHE_BYTES,
            next_access: 0,
        }
    }
}

impl RasterImageCache {
    fn get(&mut self, key: usize) -> Option<wgpu::BindGroup> {
        let last_used = self.entries.get(&key)?.last_used;
        self.recency.remove(&(last_used, key));
        let access = self.record_access();
        let image = self
            .entries
            .get_mut(&key)
            .expect("cache entry exists until its recency is updated");
        image.last_used = access;
        self.recency.insert((access, key));
        Some(image.texture.bind_group.clone())
    }

    fn insert(&mut self, key: usize, mut image: CachedRasterImage) {
        debug_assert!(
            !self.entries.contains_key(&key),
            "raster image cache key inserted twice"
        );
        // A duplicate key would otherwise leave the old byte count in the
        // budget and a stale recency entry behind, so clean it up defensively.
        if let Some(previous) = self.entries.remove(&key) {
            self.recency.remove(&(previous.last_used, key));
            self.bytes = self.bytes.saturating_sub(previous.byte_count);
        }
        let access = self.record_access();
        image.last_used = access;
        self.bytes = self.bytes.saturating_add(image.byte_count);
        self.recency.insert((access, key));
        self.entries.insert(key, image);
    }

    fn evict_for(&mut self, incoming_bytes: usize, pool: &mut TexturePool<ExternalTexture>) {
        while self.bytes.saturating_add(incoming_bytes) > self.budget {
            let Some(&(_, key)) = self.recency.first() else {
                break;
            };
            let last_used = self
                .entries
                .get(&key)
                .expect("recency index references a cache entry")
                .last_used;
            self.recency.remove(&(last_used, key));
            let image = self
                .entries
                .remove(&key)
                .expect("cache entry selected for eviction");
            self.bytes = self.bytes.saturating_sub(image.byte_count);
            pool.give(
                image.image.width(),
                image.image.height(),
                image.byte_count,
                image.texture,
            );
        }
    }

    fn record_access(&mut self) -> u64 {
        self.next_access = self.next_access.wrapping_add(1);
        self.next_access
    }
}

/// A bounded LRU of gradient stop-list ramps, keyed by `Arc<Gradient>`
/// identity. Keeping the gradient Arc alive prevents allocator address reuse
/// from associating a new stop list with a stale ramp.
struct GradientRampCache {
    entries: HashMap<usize, CachedGradientRamp>,
    recency: BTreeSet<(u64, usize)>,
    bytes: usize,
    budget: usize,
    next_access: u64,
}

struct CachedGradientRamp {
    _gradient: Arc<Gradient>,
    ramp: Arc<RasterImage>,
    last_used: u64,
}

impl Default for GradientRampCache {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            recency: BTreeSet::new(),
            bytes: 0,
            budget: GRADIENT_RAMP_CACHE_BYTES,
            next_access: 0,
        }
    }
}

impl GradientRampCache {
    /// Returns the ramp for `gradient`, rasterizing its stop list on a miss.
    fn get_or_insert(&mut self, gradient: &Arc<Gradient>) -> Arc<RasterImage> {
        let key = Arc::as_ptr(gradient) as usize;
        if let Some(entry) = self.entries.get_mut(&key) {
            let last_used = entry.last_used;
            self.recency.remove(&(last_used, key));
            self.next_access = self.next_access.wrapping_add(1);
            entry.last_used = self.next_access;
            self.recency.insert((self.next_access, key));
            return Arc::clone(&entry.ramp);
        }
        let ramp = Arc::new(gradient.ramp(GRADIENT_RAMP_SAMPLES));
        let byte_count = ramp.pixels().len();
        while self.bytes.saturating_add(byte_count) > self.budget {
            let Some(&(_, oldest)) = self.recency.first() else {
                break;
            };
            self.remove(oldest);
        }
        self.next_access = self.next_access.wrapping_add(1);
        self.bytes = self.bytes.saturating_add(byte_count);
        self.recency.insert((self.next_access, key));
        self.entries.insert(
            key,
            CachedGradientRamp {
                _gradient: Arc::clone(gradient),
                ramp: Arc::clone(&ramp),
                last_used: self.next_access,
            },
        );
        ramp
    }

    fn remove(&mut self, key: usize) {
        if let Some(entry) = self.entries.remove(&key) {
            self.recency.remove(&(entry.last_used, key));
            self.bytes = self.bytes.saturating_sub(entry.ramp.pixels().len());
        }
    }
}

/// A bounded recycling pool for GPU image textures.
///
/// Dynamic content (3D views, video, procedural animations) produces a new
/// `Arc<RasterImage>` every frame, so the image LRU evicts continuously.
/// Destroying and recreating a texture for each of those frames churns GPU
/// memory; instead, evicted textures wait here and are re-uploaded in place
/// when a later frame needs the same dimensions.
///
/// Items given during a frame stay pending until [`Self::recycle`] runs at
/// the next frame boundary: an earlier operation in the same frame may still
/// sample the old pixels, so reuse must never happen mid-frame.
struct TexturePool<T> {
    available: Vec<(u32, u32, usize, T)>,
    pending: Vec<(u32, u32, usize, T)>,
    bytes: usize,
    budget: usize,
}

impl<T> TexturePool<T> {
    fn new(budget: usize) -> Self {
        Self {
            available: Vec::new(),
            pending: Vec::new(),
            bytes: 0,
            budget,
        }
    }

    /// Makes last frame's retired textures reusable and enforces the budget.
    fn recycle(&mut self) {
        self.available.append(&mut self.pending);
        self.trim();
    }

    /// Takes a reusable texture of exactly `width`×`height`, if present.
    fn take(&mut self, width: u32, height: u32) -> Option<T> {
        let index = self
            .available
            .iter()
            .position(|&(w, h, _, _)| w == width && h == height)?;
        let (_, _, byte_count, item) = self.available.remove(index);
        self.bytes = self.bytes.saturating_sub(byte_count);
        Some(item)
    }

    /// Retires a texture until the next frame boundary.
    fn give(&mut self, width: u32, height: u32, byte_count: usize, item: T) {
        self.bytes = self.bytes.saturating_add(byte_count);
        self.pending.push((width, height, byte_count, item));
        self.trim();
    }

    /// Total bytes held by reusable and pending textures.
    fn bytes(&self) -> usize {
        self.bytes
    }

    /// Drops oldest textures while over budget. Dropping is always safe —
    /// wgpu keeps submitted work alive — only mid-frame *reuse* is not.
    fn trim(&mut self) {
        while self.bytes > self.budget {
            let entry = if !self.available.is_empty() {
                self.available.remove(0)
            } else if !self.pending.is_empty() {
                self.pending.remove(0)
            } else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(entry.2);
        }
    }
}

/// Font identity, glyph id, rasterized pixel size bits, and packed
/// quarter-pixel subpixel phase (`phase_x | (phase_y << 2)`).
type GlyphAtlasKey = (u64, u16, u32, u8);

/// One resident bitmap placement in the GPU text atlas.
#[derive(Clone, Copy)]
struct AtlasPlacement {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    offset_x: i32,
    offset_y: i32,
    last_used: u64,
    /// Frame generation that last drew this placement. Entries used by the
    /// current frame must never be evicted: a later text would overwrite
    /// pixels an earlier draw in the same frame still samples.
    frame: u64,
}

/// A rectangle of atlas space released by an evicted placement.
#[derive(Clone, Copy)]
struct AtlasRect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

/// Persistent placement bookkeeping for the GPU text atlas.
///
/// A bitmap's key is its layout identity, color, and scale, which together
/// determine its pixels exactly. A hit therefore reuses the resident pixels
/// without any upload; only first-time keys are written to the texture. New
/// bitmaps take space from evicted rectangles first, then from a shelf cursor,
/// and cold placements are evicted least-recently-used first when neither
/// fits. The renderer grows or compacts the atlas when eviction cannot help.
struct TextAtlas {
    size: u32,
    entries: HashMap<GlyphAtlasKey, AtlasPlacement>,
    /// Append-only recency queue driving O(1) amortized LRU eviction; stale
    /// stamps are skipped lazily during eviction and compacted periodically.
    lru: VecDeque<(u64, GlyphAtlasKey)>,
    next_access: u64,
    frame: u64,
    cursor_x: u32,
    cursor_y: u32,
    row_height: u32,
    free: Vec<AtlasRect>,
    uploads: u64,
    hits: u64,
    evictions: u64,
}

impl TextAtlas {
    fn new(size: u32) -> Self {
        Self {
            size,
            entries: HashMap::new(),
            lru: VecDeque::new(),
            next_access: 0,
            frame: 0,
            cursor_x: 0,
            cursor_y: 0,
            row_height: 0,
            free: Vec::new(),
            uploads: 0,
            hits: 0,
            evictions: 0,
        }
    }

    /// Starts a new frame; placements touched from now on are eviction-proof.
    fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
    }

    /// Drops every placement and restarts the allocator at `size`.
    ///
    /// Cumulative statistics survive so profiling sees the whole session.
    fn reset(&mut self, size: u32) {
        self.size = size;
        self.entries.clear();
        self.lru.clear();
        self.cursor_x = 0;
        self.cursor_y = 0;
        self.row_height = 0;
        self.free.clear();
    }

    /// Returns cached glyph dimensions and pixel offsets if `key` is already
    /// resident in the GPU atlas, avoiding CPU rasterization and cache locking.
    fn peek_metrics(&self, key: GlyphAtlasKey) -> Option<(u32, u32, i32, i32)> {
        let placement = self.entries.get(&key)?;
        Some((
            placement.width,
            placement.height,
            placement.offset_x,
            placement.offset_y,
        ))
    }

    /// Returns whether a compaction could reclaim space beyond this frame.
    fn can_compact(&self) -> bool {
        !self.free.is_empty()
            || self
                .entries
                .values()
                .any(|placement| placement.frame != self.frame)
    }

    /// Places `key` with zero offsets (convenience wrapper used by tests).
    #[cfg(test)]
    fn place(&mut self, key: GlyphAtlasKey, width: u32, height: u32) -> Option<(u32, u32, bool)> {
        self.place_with_offset(key, width, height, 0, 0)
    }

    /// Places `key`, returning its corner and whether pixels must be uploaded.
    ///
    /// `None` means the bitmap cannot fit even after evicting every cold
    /// placement; the caller grows or compacts the atlas, or fails the frame.
    fn place_with_offset(
        &mut self,
        key: GlyphAtlasKey,
        width: u32,
        height: u32,
        offset_x: i32,
        offset_y: i32,
    ) -> Option<(u32, u32, bool)> {
        if width == 0 || height == 0 || width > self.size || height > self.size {
            return None;
        }
        if let Some(entry) = self.entries.get_mut(&key) {
            let x = entry.x;
            let y = entry.y;
            let needs_touch = entry.frame != self.frame;
            if needs_touch {
                self.next_access = self.next_access.wrapping_add(1);
                let access = self.next_access;
                entry.last_used = access;
                entry.frame = self.frame;
                self.lru.push_back((access, key));
                self.maybe_compact_lru();
            }
            self.hits += 1;
            return Some((x, y, false));
        }
        let mut spot = self.allocate(width, height);
        while spot.is_none() {
            if !self.evict_coldest() {
                return None;
            }
            spot = self.allocate(width, height);
        }
        let (x, y) = spot?;
        let access = self.record_access();
        self.lru.push_back((access, key));
        self.entries.insert(
            key,
            AtlasPlacement {
                x,
                y,
                width,
                height,
                offset_x,
                offset_y,
                last_used: access,
                frame: self.frame,
            },
        );
        self.uploads += 1;
        while self.entries.len() > TEXT_ATLAS_MAX_ENTRIES && self.evict_coldest() {}
        self.maybe_compact_lru();
        Some((x, y, true))
    }

    fn maybe_compact_lru(&mut self) {
        let limit = self.entries.len().saturating_mul(4).max(64);
        if self.lru.len() <= limit {
            return;
        }
        let entries = &self.entries;
        self.lru
            .retain(|&(stamp, key)| entries.get(&key).is_some_and(|e| e.last_used == stamp));
    }

    /// Takes a rectangle from the evicted-space list, then from the shelf.
    fn allocate(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        if let Some(index) = self
            .free
            .iter()
            .position(|rect| rect.width >= width && rect.height >= height)
        {
            let rect = self.free.remove(index);
            // Guillotine split: the right strip keeps the requested height,
            // the bottom strip keeps the full width.
            if rect.width > width {
                self.push_free(AtlasRect {
                    x: rect.x + width,
                    y: rect.y,
                    width: rect.width - width,
                    height,
                });
            }
            if rect.height > height {
                self.push_free(AtlasRect {
                    x: rect.x,
                    y: rect.y + height,
                    width: rect.width,
                    height: rect.height - height,
                });
            }
            return Some((rect.x, rect.y));
        }
        if self.cursor_x + width > self.size {
            self.cursor_x = 0;
            self.cursor_y = self.cursor_y.saturating_add(self.row_height);
            self.row_height = 0;
        }
        if self.cursor_y + height > self.size {
            return None;
        }
        let spot = (self.cursor_x, self.cursor_y);
        self.cursor_x += width;
        self.row_height = self.row_height.max(height);
        Some(spot)
    }

    /// Returns one evicted rectangle to the allocator, bounding the list.
    ///
    /// Adjacent holes are merged so evicting a run of neighbours can satisfy
    /// a larger bitmap than any single placement could.
    fn push_free(&mut self, mut rect: AtlasRect) {
        loop {
            let mut merged = false;
            let mut index = 0;
            while index < self.free.len() {
                if let Some(combined) = merge_adjacent(rect, self.free[index]) {
                    rect = combined;
                    self.free.remove(index);
                    merged = true;
                } else {
                    index += 1;
                }
            }
            if !merged {
                break;
            }
        }
        while self.free.len() >= TEXT_ATLAS_FREE_RECT_LIMIT {
            // Discard the smallest hole instead of growing without limit; the
            // lost space is reclaimed wholesale by the next growth or
            // compaction.
            let smallest = self
                .free
                .iter()
                .enumerate()
                .min_by_key(|(_, hole)| u64::from(hole.width) * u64::from(hole.height))
                .map(|(index, _)| index)
                .expect("free list is not empty");
            if u64::from(self.free[smallest].width) * u64::from(self.free[smallest].height)
                < u64::from(rect.width) * u64::from(rect.height)
            {
                self.free.remove(smallest);
            } else {
                return;
            }
        }
        self.free.push(rect);
    }

    /// Evicts the least recently used placement not drawn this frame.
    fn evict_coldest(&mut self) -> bool {
        while let Some((stamp, key)) = self.lru.pop_front() {
            let Some(placement) = self.entries.get(&key) else {
                continue;
            };
            if placement.last_used != stamp {
                continue;
            }
            if placement.frame == self.frame {
                // LRU timestamps are monotonic with frame, so every remaining
                // entry in the queue was also drawn this frame.
                self.lru.push_front((stamp, key));
                return false;
            }
            let placement = self
                .entries
                .remove(&key)
                .expect("checked entry exists in atlas");
            self.evictions += 1;
            if self.entries.is_empty() {
                // Nothing resident remains: the whole atlas is reusable, so the
                // shelf restarts from the origin instead of stranding its tail.
                self.cursor_x = 0;
                self.cursor_y = 0;
                self.row_height = 0;
                self.free.clear();
            } else {
                self.push_free(AtlasRect {
                    x: placement.x,
                    y: placement.y,
                    width: placement.width,
                    height: placement.height,
                });
            }
            return true;
        }
        false
    }

    fn record_access(&mut self) -> u64 {
        self.next_access = self.next_access.wrapping_add(1);
        self.next_access
    }
}

/// Unions two free rectangles that share an edge and one dimension.
fn merge_adjacent(a: AtlasRect, b: AtlasRect) -> Option<AtlasRect> {
    if a.y == b.y && a.height == b.height && (a.x + a.width == b.x || b.x + b.width == a.x) {
        let x = a.x.min(b.x);
        return Some(AtlasRect {
            x,
            y: a.y,
            width: a.width + b.width,
            height: a.height,
        });
    }
    if a.x == b.x && a.width == b.width && (a.y + a.height == b.y || b.y + b.height == a.y) {
        let y = a.y.min(b.y);
        return Some(AtlasRect {
            x: a.x,
            y,
            width: a.width,
            height: a.height + b.height,
        });
    }
    None
}

#[derive(Default)]
struct ImageBatch {
    draws: Vec<ShapeDraw>,
    // `None` marks an image that was rejected by the device texture limit.
    // The draw and vertex range still occupy their indices so
    // `PreparedOperation::Image` stays a direct index into this batch.
    bind_groups: Vec<Option<wgpu::BindGroup>>,
    // Image identity for bind-group caching. Two operations that draw the same
    // Arc share a key and therefore share one `set_bind_group` call.
    keys: Vec<usize>,
}

#[derive(Default)]
struct GradientBatch {
    draws: Vec<ShapeDraw>,
    bind_groups: Vec<wgpu::BindGroup>,
    // Ramp identity for bind-group caching, mirroring `ImageBatch::keys`.
    keys: Vec<usize>,
}

/// One `CubeX` scene recorded for the frame, with the state the scene pre-pass
/// fills in before the main paint pass composites it.
#[cfg(feature = "cubex")]
#[derive(Clone, Copy, Eq, PartialEq)]
enum DirectSceneMode {
    Off,
    Retained,
    Swapchain,
}

#[cfg(feature = "cubex")]
struct PreparedScene {
    scene: Arc<cubex::Scene>,
    camera: cubex::Camera,
    vertices: Range<u32>,
    scissor: Scissor,
    target_size: (u32, u32),
    target: usize,
    globals_offset: u32,
    draw_start: usize,
    draw_count: usize,
    transparent_start: usize,
    transparent_count: usize,
    shadow_draw_start: usize,
    shadow_draw_count: usize,
    shadow_cascade_count: usize,
    shadow_globals_offset: u32,
    skybox_bind_group: Option<wgpu::BindGroup>,
    line_start: u32,
    line_count: u32,
    fullscreen_direct_eligible: bool,
    rendered_directly: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
#[cfg(feature = "cubex")]
struct SceneLineVertex {
    position: [f32; 3],
    color: [f32; 4],
}

/// One instanced mesh draw inside a scene, with GPU buffers cloned from the
/// mesh cache and a contiguous range of `SceneInstance` entries.
#[cfg(feature = "cubex")]
struct SceneDraw {
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_count: u32,
    instance_start: u32,
    instance_count: u32,
    texture_bind_group: wgpu::BindGroup,
    compact: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
#[cfg(feature = "cubex")]
struct SceneVertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    color: [f32; 4],
    texture_layer: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
#[cfg(feature = "cubex")]
struct CompactSceneVertex {
    position: [f32; 3],
    uv_f16: [u16; 2],
    color_srgb8: [u8; 4],
    normal_and_layer: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
#[cfg(feature = "cubex")]
struct SceneShadowGlobals {
    light_view_projection: [[f32; 4]; 4],
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
#[cfg(feature = "cubex")]
struct SceneGlobals {
    view_projection: [[f32; 4]; 4],
    view: [[f32; 4]; 4],
    inv_view_projection: [[f32; 4]; 4],
    light_view_projection: [[[f32; 4]; 4]; SCENE_MAX_SHADOW_CASCADES],
    cascade_splits: [f32; 4],
    camera_position: [f32; 4],
    ambient: [f32; 4],
    fog_color: [f32; 4],
    sky: [f32; 4],
    horizon: [f32; 4],
    fog_params: [f32; 4],
    counts: [f32; 4],
    directional: [[f32; 4]; SCENE_MAX_LIGHTS * 2],
    point: [[f32; 4]; SCENE_MAX_POINT_LIGHTS * 2],
    spot: [[f32; 4]; SCENE_MAX_SPOT_LIGHTS * 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
#[cfg(feature = "cubex")]
struct SceneInstance {
    model: [[f32; 4]; 4],
    normal_x: [f32; 4],
    normal_y: [f32; 4],
    normal_z: [f32; 4],
    base_color: [f32; 4],
    emissive: [f32; 4],
    params: [f32; 4],
    flags: [f32; 4],
    uv_transform: [f32; 4],
    anim_params: [f32; 4],
}

#[derive(Clone)]
#[cfg(feature = "cubex")]
struct SceneMeshHandle {
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_count: u32,
    compact: bool,
}

#[cfg(feature = "cubex")]
struct CachedSceneMesh {
    // Keeping the Arc alive prevents allocator address reuse from associating a
    // different mesh with this entry's GPU buffers.
    _mesh: Arc<cubex::Mesh>,
    handle: SceneMeshHandle,
    byte_count: usize,
    last_used: u64,
}

#[cfg(feature = "cubex")]
struct SceneMeshCache {
    entries: HashMap<usize, CachedSceneMesh>,
    recency: BTreeSet<(u64, usize)>,
    bytes: usize,
    budget: usize,
    next_access: u64,
    uploads: u64,
    evictions: u64,
}

#[cfg(feature = "cubex")]
impl SceneMeshCache {
    fn new(budget: usize) -> Self {
        Self {
            entries: HashMap::new(),
            recency: BTreeSet::new(),
            bytes: 0,
            budget,
            next_access: 0,
            uploads: 0,
            evictions: 0,
        }
    }

    fn get_or_insert(
        &mut self,
        mesh: &Arc<cubex::Mesh>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> SceneMeshHandle {
        let key = Arc::as_ptr(mesh) as usize;
        let access = self.record_access();
        if let Some(entry) = self.entries.get_mut(&key) {
            self.recency.remove(&(entry.last_used, key));
            entry.last_used = access;
            self.recency.insert((access, key));
            return entry.handle.clone();
        }

        let (compact, vertex_buffer, vertex_byte_len) =
            if let Some(compact_vertices) = mesh.compact_vertices() {
                let vertices: Vec<CompactSceneVertex> = compact_vertices
                    .iter()
                    .map(|vertex| CompactSceneVertex {
                        position: vertex.position,
                        uv_f16: vertex.uv_f16,
                        color_srgb8: vertex.color_srgb8,
                        normal_and_layer: vertex.normal_and_layer,
                    })
                    .collect();
                let vertex_bytes = bytemuck::cast_slice(&vertices);
                let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Drawen CubeX compact mesh vertices"),
                    size: vertex_bytes.len().max(4) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                if !vertex_bytes.is_empty() {
                    queue.write_buffer(&vertex_buffer, 0, vertex_bytes);
                }
                (true, vertex_buffer, vertex_bytes.len())
            } else {
                let vertices: Vec<SceneVertex> = mesh
                    .vertices()
                    .iter()
                    .map(|vertex| SceneVertex {
                        position: [vertex.position.x, vertex.position.y, vertex.position.z],
                        normal: [vertex.normal.x, vertex.normal.y, vertex.normal.z],
                        uv: [vertex.uv.x, vertex.uv.y],
                        color: [
                            vertex.color.red,
                            vertex.color.green,
                            vertex.color.blue,
                            vertex.color.alpha,
                        ],
                        texture_layer: vertex.texture_layer,
                    })
                    .collect();
                let vertex_bytes = bytemuck::cast_slice(&vertices);
                let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Drawen CubeX mesh vertices"),
                    size: vertex_bytes.len().max(4) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                if !vertex_bytes.is_empty() {
                    queue.write_buffer(&vertex_buffer, 0, vertex_bytes);
                }
                (false, vertex_buffer, vertex_bytes.len())
            };
        let index_bytes = bytemuck::cast_slice(mesh.indices());
        let index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Drawen CubeX mesh indices"),
            size: index_bytes.len().max(4) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if !index_bytes.is_empty() {
            queue.write_buffer(&index_buffer, 0, index_bytes);
        }
        let index_count = u32::try_from(mesh.indices().len()).unwrap_or(u32::MAX);
        let byte_count = vertex_byte_len + index_bytes.len().max(4);
        let handle = SceneMeshHandle {
            vertex_buffer,
            index_buffer,
            index_count,
            compact,
        };
        self.bytes = self.bytes.saturating_add(byte_count);
        self.uploads = self.uploads.saturating_add(1);
        self.recency.insert((access, key));
        self.entries.insert(
            key,
            CachedSceneMesh {
                _mesh: Arc::clone(mesh),
                handle: handle.clone(),
                byte_count,
                last_used: access,
            },
        );
        self.evict();
        handle
    }

    fn evict(&mut self) {
        // Keep the most recently inserted mesh even when a single mesh exceeds
        // the budget; evicting it would force a re-upload on the next frame.
        while self.bytes > self.budget && self.entries.len() > 1 {
            let Some(&(_, key)) = self.recency.first() else {
                break;
            };
            let last_used = self
                .entries
                .get(&key)
                .expect("recency index references a scene mesh")
                .last_used;
            self.recency.remove(&(last_used, key));
            let entry = self
                .entries
                .remove(&key)
                .expect("scene mesh selected for eviction");
            self.bytes = self.bytes.saturating_sub(entry.byte_count);
            self.evictions = self.evictions.saturating_add(1);
        }
    }

    fn record_access(&mut self) -> u64 {
        self.next_access = self.next_access.wrapping_add(1);
        self.next_access
    }
}

#[cfg(feature = "cubex")]
#[allow(dead_code)]
enum CachedTextureSource {
    Single(Arc<cubex::Texture>),
    Array(Arc<cubex::TextureArray>),
}

#[cfg(feature = "cubex")]
struct CachedSceneTexture {
    // Keeping the Arc alive prevents allocator address reuse from associating a
    // different texture with this entry's GPU resources.
    _source: CachedTextureSource,
    _gpu_texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    byte_count: usize,
    last_used: u64,
}

/// LRU cache of uploaded `CubeX` material textures and texture arrays keyed by
/// `Arc` pointer identity, bounded by a byte budget.
#[cfg(feature = "cubex")]
struct SceneTextureCache {
    entries: HashMap<usize, CachedSceneTexture>,
    recency: BTreeSet<(u64, usize)>,
    bytes: usize,
    budget: usize,
    next_access: u64,
    uploads: u64,
    evictions: u64,
}

#[cfg(feature = "cubex")]
impl SceneTextureCache {
    fn new(budget: usize) -> Self {
        Self {
            entries: HashMap::new(),
            recency: BTreeSet::new(),
            bytes: 0,
            budget,
            next_access: 0,
            uploads: 0,
            evictions: 0,
        }
    }

    fn get_or_insert(
        &mut self,
        texture: &Arc<cubex::Texture>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
    ) -> wgpu::BindGroup {
        let key = Arc::as_ptr(texture) as usize;
        let access = self.record_access();
        if let Some(entry) = self.entries.get_mut(&key) {
            self.recency.remove(&(entry.last_used, key));
            entry.last_used = access;
            self.recency.insert((access, key));
            return entry.bind_group.clone();
        }

        let format = match texture.format() {
            cubex::TextureFormat::Rgba8Srgb => wgpu::TextureFormat::Rgba8UnormSrgb,
            cubex::TextureFormat::Rgba8Linear => wgpu::TextureFormat::Rgba8Unorm,
        };
        let mip_level_count = texture.mip_level_count();
        let gpu_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Drawen CubeX material texture"),
            size: wgpu::Extent3d {
                width: texture.width(),
                height: texture.height(),
                depth_or_array_layers: 1,
            },
            mip_level_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for mip in 0..mip_level_count {
            if let Some((w, h, pixels)) = texture.mip_level(mip) {
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &gpu_texture,
                        mip_level: mip,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    pixels,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(w.saturating_mul(4)),
                        rows_per_image: Some(h),
                    },
                    wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
        let view = gpu_texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            base_array_layer: 0,
            array_layer_count: Some(1),
            ..Default::default()
        });
        let cubex_sampler = texture.sampler();
        let filter = convert_scene_filter(cubex_sampler.filter());
        let mipmap_filter = convert_scene_mipmap(cubex_sampler.mipmap());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Drawen CubeX material sampler"),
            address_mode_u: convert_scene_wrap(cubex_sampler.wrap_u()),
            address_mode_v: convert_scene_wrap(cubex_sampler.wrap_v()),
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: filter,
            min_filter: filter,
            mipmap_filter,
            ..Default::default()
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Drawen CubeX material texture"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let byte_count = texture.byte_len().max(4);
        self.bytes = self.bytes.saturating_add(byte_count);
        self.uploads = self.uploads.saturating_add(1);
        self.recency.insert((access, key));
        self.entries.insert(
            key,
            CachedSceneTexture {
                _source: CachedTextureSource::Single(Arc::clone(texture)),
                _gpu_texture: gpu_texture,
                bind_group: bind_group.clone(),
                byte_count,
                last_used: access,
            },
        );
        self.evict();
        bind_group
    }

    #[allow(clippy::too_many_lines)]
    fn get_or_insert_array(
        &mut self,
        array: &Arc<cubex::TextureArray>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
    ) -> wgpu::BindGroup {
        let key = Arc::as_ptr(array) as usize;
        let access = self.record_access();
        if let Some(entry) = self.entries.get_mut(&key) {
            self.recency.remove(&(entry.last_used, key));
            entry.last_used = access;
            self.recency.insert((access, key));
            return entry.bind_group.clone();
        }

        let format = match array.format() {
            cubex::TextureFormat::Rgba8Srgb => wgpu::TextureFormat::Rgba8UnormSrgb,
            cubex::TextureFormat::Rgba8Linear => wgpu::TextureFormat::Rgba8Unorm,
        };
        let layer_count = array.layer_count();
        let mip_level_count = array.mip_level_count();
        let gpu_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Drawen CubeX material texture array"),
            size: wgpu::Extent3d {
                width: array.width(),
                height: array.height(),
                depth_or_array_layers: layer_count,
            },
            mip_level_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (layer_idx, layer) in array.layers().iter().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            let z = layer_idx as u32;
            for mip in 0..mip_level_count {
                if let Some((w, h, pixels)) = layer.mip_level(mip) {
                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &gpu_texture,
                            mip_level: mip,
                            origin: wgpu::Origin3d { x: 0, y: 0, z },
                            aspect: wgpu::TextureAspect::All,
                        },
                        pixels,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(w.saturating_mul(4)),
                            rows_per_image: Some(h),
                        },
                        wgpu::Extent3d {
                            width: w,
                            height: h,
                            depth_or_array_layers: 1,
                        },
                    );
                }
            }
        }
        let view = gpu_texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            base_array_layer: 0,
            array_layer_count: Some(layer_count),
            ..Default::default()
        });
        let cubex_sampler = array.sampler();
        let filter = convert_scene_filter(cubex_sampler.filter());
        let mipmap_filter = convert_scene_mipmap(cubex_sampler.mipmap());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Drawen CubeX material array sampler"),
            address_mode_u: convert_scene_wrap(cubex_sampler.wrap_u()),
            address_mode_v: convert_scene_wrap(cubex_sampler.wrap_v()),
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: filter,
            min_filter: filter,
            mipmap_filter,
            ..Default::default()
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Drawen CubeX material texture array"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let byte_count = array.byte_len().max(4);
        self.bytes = self.bytes.saturating_add(byte_count);
        self.uploads = self.uploads.saturating_add(1);
        self.recency.insert((access, key));
        self.entries.insert(
            key,
            CachedSceneTexture {
                _source: CachedTextureSource::Array(Arc::clone(array)),
                _gpu_texture: gpu_texture,
                bind_group: bind_group.clone(),
                byte_count,
                last_used: access,
            },
        );
        self.evict();
        bind_group
    }

    fn evict(&mut self) {
        while self.bytes > self.budget && self.entries.len() > 1 {
            let Some(&(_, key)) = self.recency.first() else {
                break;
            };
            let last_used = self
                .entries
                .get(&key)
                .expect("recency index references a scene texture")
                .last_used;
            self.recency.remove(&(last_used, key));
            let entry = self
                .entries
                .remove(&key)
                .expect("scene texture selected for eviction");
            self.bytes = self.bytes.saturating_sub(entry.byte_count);
            self.evictions = self.evictions.saturating_add(1);
        }
    }

    fn record_access(&mut self) -> u64 {
        self.next_access = self.next_access.wrapping_add(1);
        self.next_access
    }
}

#[cfg(feature = "cubex")]
struct CachedSceneSkybox {
    _cubemap: Arc<cubex::Cubemap>,
    _gpu_texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    byte_count: usize,
    last_used: u64,
}

#[cfg(feature = "cubex")]
struct SceneSkyboxCache {
    entries: HashMap<usize, CachedSceneSkybox>,
    recency: BTreeSet<(u64, usize)>,
    bytes: usize,
    budget: usize,
    next_access: u64,
}

#[cfg(feature = "cubex")]
impl SceneSkyboxCache {
    fn new(budget: usize) -> Self {
        Self {
            entries: HashMap::new(),
            recency: BTreeSet::new(),
            bytes: 0,
            budget,
            next_access: 0,
        }
    }

    fn get_or_insert(
        &mut self,
        cubemap: &Arc<cubex::Cubemap>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
    ) -> wgpu::BindGroup {
        let key = Arc::as_ptr(cubemap) as usize;
        let access = self.record_access();
        if let Some(entry) = self.entries.get_mut(&key) {
            self.recency.remove(&(entry.last_used, key));
            entry.last_used = access;
            self.recency.insert((access, key));
            return entry.bind_group.clone();
        }

        let format = match cubemap.format() {
            cubex::TextureFormat::Rgba8Srgb => wgpu::TextureFormat::Rgba8UnormSrgb,
            cubex::TextureFormat::Rgba8Linear => wgpu::TextureFormat::Rgba8Unorm,
        };
        let size = cubemap.size();
        let gpu_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Drawen CubeX skybox cubemap"),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 6,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (face_idx, face) in cubemap.faces().iter().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            let z = face_idx as u32;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &gpu_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 0, y: 0, z },
                    aspect: wgpu::TextureAspect::All,
                },
                face.pixels(),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.saturating_mul(4)),
                    rows_per_image: Some(size),
                },
                wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 1,
                },
            );
        }
        let view = gpu_texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::Cube),
            base_array_layer: 0,
            array_layer_count: Some(6),
            ..Default::default()
        });
        let filter = convert_scene_filter(cubemap.faces()[0].sampler().filter());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Drawen CubeX skybox sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: filter,
            min_filter: filter,
            ..Default::default()
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Drawen CubeX skybox cubemap"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let byte_count = cubemap.byte_len().max(4);
        self.bytes = self.bytes.saturating_add(byte_count);
        self.recency.insert((access, key));
        self.entries.insert(
            key,
            CachedSceneSkybox {
                _cubemap: Arc::clone(cubemap),
                _gpu_texture: gpu_texture,
                bind_group: bind_group.clone(),
                byte_count,
                last_used: access,
            },
        );
        self.evict();
        bind_group
    }

    fn evict(&mut self) {
        while self.bytes > self.budget && self.entries.len() > 1 {
            let Some(&(_, key)) = self.recency.first() else {
                break;
            };
            let last_used = self
                .entries
                .get(&key)
                .expect("recency index references a scene skybox")
                .last_used;
            self.recency.remove(&(last_used, key));
            let entry = self
                .entries
                .remove(&key)
                .expect("scene skybox selected for eviction");
            self.bytes = self.bytes.saturating_sub(entry.byte_count);
        }
    }

    fn record_access(&mut self) -> u64 {
        self.next_access = self.next_access.wrapping_add(1);
        self.next_access
    }
}

#[cfg(feature = "cubex")]
fn billboard_unit_quad() -> cubex::Mesh {
    cubex::Mesh::new(
        vec![
            cubex::Vertex::new(cubex::Vec3::new(-0.5, -0.5, 0.0), cubex::Vec3::Z)
                .with_uv(cubex::Vec2::new(0.0, 1.0)),
            cubex::Vertex::new(cubex::Vec3::new(0.5, -0.5, 0.0), cubex::Vec3::Z)
                .with_uv(cubex::Vec2::new(1.0, 1.0)),
            cubex::Vertex::new(cubex::Vec3::new(0.5, 0.5, 0.0), cubex::Vec3::Z)
                .with_uv(cubex::Vec2::new(1.0, 0.0)),
            cubex::Vertex::new(cubex::Vec3::new(-0.5, 0.5, 0.0), cubex::Vec3::Z)
                .with_uv(cubex::Vec2::new(0.0, 0.0)),
        ],
        vec![0, 1, 2, 0, 2, 3],
    )
    .expect("unit billboard quad is valid")
}

#[cfg(feature = "cubex")]
fn build_billboard_instance(
    billboard: &cubex::Billboard,
    camera: &cubex::Camera,
    transparent: bool,
) -> SceneInstance {
    let model = billboard.model_matrix(camera);
    let color = billboard.color;
    let alpha_cutoff = if transparent {
        -1.0
    } else {
        match billboard.alpha_mode {
            cubex::AlphaMode::Mask { cutoff } => cutoff,
            cubex::AlphaMode::Opaque | cubex::AlphaMode::Blend => -1.0,
        }
    };
    let uv_scale_x = billboard.uv_max.x - billboard.uv_min.x;
    let uv_scale_y = billboard.uv_max.y - billboard.uv_min.y;
    #[allow(clippy::cast_precision_loss)]
    let layer = billboard.texture_layer as f32;
    SceneInstance {
        model: mat4_columns(model),
        normal_x: [1.0, 0.0, 0.0, 0.0],
        normal_y: [0.0, 1.0, 0.0, 0.0],
        normal_z: [0.0, 0.0, 1.0, 0.0],
        base_color: [color.red, color.green, color.blue, color.alpha],
        emissive: [0.0; 4],
        params: [0.0, 1.0, 0.0, layer],
        flags: [2.0, 1.0, 0.0, alpha_cutoff],
        uv_transform: [billboard.uv_min.x, billboard.uv_min.y, uv_scale_x, uv_scale_y],
        anim_params: [0.0; 4],
    }
}

#[cfg(feature = "cubex")]
fn billboard_texture_key(billboard: &cubex::Billboard) -> usize {
    billboard
        .texture_array
        .as_ref()
        .map(|a| Arc::as_ptr(a) as usize)
        .or_else(|| billboard.texture.as_ref().map(|t| Arc::as_ptr(t) as usize))
        .unwrap_or(0)
}

#[cfg(feature = "cubex")]
fn material_texture_key(material: &cubex::Material) -> usize {
    material
        .base_color_texture_array()
        .map(|a| Arc::as_ptr(a) as usize)
        .or_else(|| material.base_color_texture().map(|t| Arc::as_ptr(t) as usize))
        .unwrap_or(0)
}

#[cfg(feature = "cubex")]
const fn convert_scene_mipmap(mode: cubex::MipmapMode) -> wgpu::MipmapFilterMode {
    match mode {
        cubex::MipmapMode::None | cubex::MipmapMode::Nearest => wgpu::MipmapFilterMode::Nearest,
        cubex::MipmapMode::Linear => wgpu::MipmapFilterMode::Linear,
    }
}

#[cfg(feature = "cubex")]
const fn convert_scene_wrap(mode: cubex::WrapMode) -> wgpu::AddressMode {
    match mode {
        cubex::WrapMode::Repeat => wgpu::AddressMode::Repeat,
        cubex::WrapMode::ClampToEdge => wgpu::AddressMode::ClampToEdge,
        cubex::WrapMode::MirroredRepeat => wgpu::AddressMode::MirrorRepeat,
    }
}

#[cfg(feature = "cubex")]
const fn convert_scene_filter(mode: cubex::FilterMode) -> wgpu::FilterMode {
    match mode {
        cubex::FilterMode::Nearest => wgpu::FilterMode::Nearest,
        cubex::FilterMode::Linear => wgpu::FilterMode::Linear,
    }
}

#[cfg(feature = "cubex")]
fn create_default_scene_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
) -> wgpu::BindGroup {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Drawen CubeX default white texture"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &[255, 255, 255, 255],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        base_array_layer: 0,
        array_layer_count: Some(1),
        ..Default::default()
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("Drawen CubeX default texture sampler"),
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        ..Default::default()
    });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Drawen CubeX default white texture"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    })
}

#[cfg(feature = "cubex")]
struct SceneTarget {
    // The composite source: the MSAA resolve texture when multisampling is on,
    // otherwise the direct color attachment.
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    // The depth attachment used by the main pass, multisampled when MSAA is on.
    _depth_texture: wgpu::Texture,
    depth_view: wgpu::TextureView,
    msaa_color: Option<(wgpu::Texture, wgpu::TextureView)>,
    bind_group: wgpu::BindGroup,
    width: u32,
    height: u32,
    byte_count: usize,
    used: bool,
    last_used: u64,
}

/// Reuses destination-sized scene render targets across frames.
///
/// Each target owns a color texture and a depth texture. Targets are matched by
/// exact size and are only recycled once a frame no longer references them.
#[cfg(feature = "cubex")]
struct SceneTargetPool {
    targets: Vec<SceneTarget>,
    bytes: usize,
    budget: usize,
    next_access: u64,
}

#[cfg(feature = "cubex")]
impl SceneTargetPool {
    const fn new(budget: usize) -> Self {
        Self {
            targets: Vec::new(),
            bytes: 0,
            budget,
            next_access: 0,
        }
    }

    fn begin_frame(&mut self) {
        for target in &mut self.targets {
            target.used = false;
        }
        self.trim();
    }

    #[allow(clippy::too_many_arguments)]
    fn acquire(
        &mut self,
        device: &wgpu::Device,
        sampler: &wgpu::Sampler,
        layout: &wgpu::BindGroupLayout,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
        sample_count: u32,
    ) -> usize {
        let access = self.record_access();
        if let Some(index) = self
            .targets
            .iter()
            .position(|target| !target.used && target.width == width && target.height == height)
        {
            let target = &mut self.targets[index];
            target.used = true;
            target.last_used = access;
            return index;
        }
        let target = create_scene_target(
            device,
            sampler,
            layout,
            width,
            height,
            format,
            sample_count,
            access,
        );
        self.bytes = self.bytes.saturating_add(target.byte_count);
        self.targets.push(target);
        self.targets.len() - 1
    }

    fn clear(&mut self) {
        self.targets.clear();
        self.bytes = 0;
    }

    fn trim(&mut self) {
        // Never trim the last target: a view larger than the budget would then
        // be recreated every frame instead of staying resident.
        while self.bytes > self.budget && self.targets.len() > 1 {
            let Some((index, _)) = self
                .targets
                .iter()
                .enumerate()
                .min_by_key(|(_, target)| target.last_used)
            else {
                break;
            };
            let target = self.targets.remove(index);
            self.bytes = self.bytes.saturating_sub(target.byte_count);
        }
    }

    fn record_access(&mut self) -> u64 {
        self.next_access = self.next_access.wrapping_add(1);
        self.next_access
    }
}

#[cfg(feature = "cubex")]
#[allow(clippy::too_many_arguments)]
fn create_scene_target(
    device: &wgpu::Device,
    sampler: &wgpu::Sampler,
    layout: &wgpu::BindGroupLayout,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    sample_count: u32,
    last_used: u64,
) -> SceneTarget {
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    // With MSAA the geometry pass renders into a multisampled color texture
    // and resolves into this single-sample texture, which the composite pass
    // samples like any other scene target.
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Drawen CubeX scene target"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let msaa_color = (sample_count > 1).then(|| {
        let msaa_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Drawen CubeX scene MSAA color"),
            size,
            mip_level_count: 1,
            sample_count,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let msaa_view = msaa_texture.create_view(&wgpu::TextureViewDescriptor::default());
        (msaa_texture, msaa_view)
    });
    let depth_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Drawen CubeX scene depth"),
        size,
        mip_level_count: 1,
        sample_count,
        dimension: wgpu::TextureDimension::D2,
        format: SCENE_DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let depth_view = depth_texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Drawen CubeX scene bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    // Color and depth at `sample_count` samples plus the single-sample resolve
    // target; without MSAA it is just one color and one depth texture.
    let bytes_per_pixel = if sample_count > 1 {
        4 * (2 * sample_count as usize + 1)
    } else {
        8
    };
    let byte_count = usize::try_from(u64::from(width) * u64::from(height))
        .unwrap_or(usize::MAX)
        .saturating_mul(bytes_per_pixel);
    SceneTarget {
        _texture: texture,
        view,
        _depth_texture: depth_texture,
        depth_view,
        msaa_color,
        bind_group,
        width,
        height,
        byte_count,
        used: true,
        last_used,
    }
}

/// One pooled offscreen layer target: a color texture in the surface format,
/// so every paint pipeline renders into it unchanged, plus the bind group the
/// composite pass samples it through.
struct LayerTarget {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    width: u32,
    height: u32,
    byte_count: usize,
    used: bool,
    last_used: u64,
}

/// Rounds a target dimension up to a coarse size class so widgets of slightly
/// different sizes share pooled render targets instead of allocating a
/// distinct texture per exact pixel size.
///
/// Uses power-of-two classes up to 64 px (minimum 16 px) and half-power-of-two
/// steps above (`96, 128, 192, 256, 384, ...`), clamped to `max_dim`.
fn bucket_dimension(dim: u32, max_dim: u32) -> u32 {
    let dim = dim.max(1);
    if dim >= max_dim {
        return max_dim;
    }
    let bucket = if dim <= 16 {
        16
    } else if dim <= 64 {
        dim.next_power_of_two()
    } else {
        let next_pow2 = dim.checked_next_power_of_two().unwrap_or(max_dim);
        let three_quarters = (next_pow2 >> 1) + (next_pow2 >> 2);
        if dim <= three_quarters {
            three_quarters
        } else {
            next_pow2
        }
    };
    bucket.min(max_dim)
}

/// Reuses layer and backdrop render targets within and across frames.
///
/// New targets are bucketed to coarse size classes and recycled via best-fit
/// reuse once released (at `EndLayer` or immediately after a `Backdrop`
/// composite). The pool trims itself to its byte budget at each frame boundary
/// while keeping the most recently used target resident.
struct LayerTargetPool {
    targets: Vec<LayerTarget>,
    bytes: usize,
    budget: usize,
    next_access: u64,
}

impl LayerTargetPool {
    const fn new(budget: usize) -> Self {
        Self {
            targets: Vec::new(),
            bytes: 0,
            budget,
            next_access: 0,
        }
    }

    fn begin_frame(&mut self) {
        for target in &mut self.targets {
            target.used = false;
        }
        self.trim();
    }

    #[allow(clippy::too_many_arguments)]
    fn acquire(
        &mut self,
        device: &wgpu::Device,
        sampler: &wgpu::Sampler,
        layout: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        max_dim: u32,
    ) -> usize {
        let access = self.record_access();
        let bucket_w = bucket_dimension(width, max_dim);
        let bucket_h = bucket_dimension(height, max_dim);
        let max_reuse_bytes = usize::try_from(u64::from(bucket_w) * u64::from(bucket_h))
            .unwrap_or(usize::MAX)
            .saturating_mul(4)
            .saturating_mul(2);
        if let Some((index, _)) = self
            .targets
            .iter()
            .enumerate()
            .filter(|(_, target)| {
                !target.used
                    && target.width >= width
                    && target.height >= height
                    && target.byte_count <= max_reuse_bytes
            })
            .min_by_key(|(_, target)| target.byte_count)
        {
            let target = &mut self.targets[index];
            target.used = true;
            target.last_used = access;
            return index;
        }
        let target =
            create_layer_target(device, sampler, layout, format, bucket_w, bucket_h, access);
        self.bytes = self.bytes.saturating_add(target.byte_count);
        self.targets.push(target);
        self.targets.len() - 1
    }

    fn release(&mut self, index: usize) {
        self.targets[index].used = false;
    }

    fn clear(&mut self) {
        self.targets.clear();
        self.bytes = 0;
    }

    fn trim(&mut self) {
        // Never trim the last target: a layer larger than the budget would
        // then be recreated every frame instead of staying resident.
        while self.bytes > self.budget && self.targets.len() > 1 {
            let Some((index, _)) = self
                .targets
                .iter()
                .enumerate()
                .min_by_key(|(_, target)| target.last_used)
            else {
                break;
            };
            let target = self.targets.remove(index);
            self.bytes = self.bytes.saturating_sub(target.byte_count);
        }
    }

    fn record_access(&mut self) -> u64 {
        self.next_access = self.next_access.wrapping_add(1);
        self.next_access
    }
}

fn create_layer_target(
    device: &wgpu::Device,
    sampler: &wgpu::Sampler,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
    last_used: u64,
) -> LayerTarget {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Drawen layer target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Drawen layer bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    let byte_count = usize::try_from(u64::from(width) * u64::from(height))
        .unwrap_or(usize::MAX)
        .saturating_mul(4);
    LayerTarget {
        _texture: texture,
        view,
        bind_group,
        width,
        height,
        byte_count,
        used: true,
        last_used,
    }
}

/// Assigns pooled targets in operation order, releasing each layer target at
/// `EndLayer` and each backdrop's two ping-pong targets right after its
/// composite, and patches UVs for any oversized pooled targets.
#[allow(clippy::too_many_lines)]
fn assign_layer_targets(
    prepared: &mut PreparedFrame,
    pool: &mut LayerTargetPool,
    device: &wgpu::Device,
    sampler: &wgpu::Sampler,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    max_dim: u32,
) {
    if prepared.layers.is_empty() && prepared.backdrops.is_empty() {
        return;
    }
    pool.begin_frame();
    let mut open_layers: Vec<usize> = Vec::new();
    for operation in &prepared.operations {
        match *operation {
            PreparedOperation::BeginLayer(index) => {
                let layer = &mut prepared.layers[index];
                let target_index = pool.acquire(
                    device,
                    sampler,
                    layout,
                    format,
                    layer.width,
                    layer.height,
                    max_dim,
                );
                layer.target = target_index;
                let target = &pool.targets[target_index];
                scale_layer_composite_uvs(
                    &mut prepared.layer_vertices,
                    layer.composite_vertices.clone(),
                    (layer.width, layer.height),
                    (target.width, target.height),
                );
                open_layers.push(index);
            }
            PreparedOperation::EndLayer(index) => {
                open_layers.pop();
                let target_index = prepared.layers[index].target;
                pool.release(target_index);
            }
            PreparedOperation::Backdrop(index) => {
                let (parent_logical, parent_physical) = open_layers.last().map_or(
                    (
                        (prepared.width, prepared.height),
                        (prepared.width, prepared.height),
                    ),
                    |&parent_index| {
                        let parent = &prepared.layers[parent_index];
                        let target = &pool.targets[parent.target];
                        ((parent.width, parent.height), (target.width, target.height))
                    },
                );
                let backdrop = &mut prepared.backdrops[index];
                let (w0, h0) = backdrop.sizes[0];
                let t0 = pool.acquire(device, sampler, layout, format, w0, h0, max_dim);
                backdrop.targets.clear();
                backdrop.targets.push(t0);
                let phys0 = (pool.targets[t0].width, pool.targets[t0].height);
                let extra_passes = backdrop.passes.saturating_sub(1);
                let t1 = if extra_passes > 0 {
                    let (w1, h1) = backdrop.sizes[1];
                    let index = pool.acquire(device, sampler, layout, format, w1, h1, max_dim);
                    backdrop.targets.push(index);
                    Some(index)
                } else {
                    None
                };
                let phys = [
                    phys0,
                    t1.map_or(phys0, |index| {
                        (pool.targets[index].width, pool.targets[index].height)
                    }),
                ];
                scale_backdrop_capture_uvs(
                    &mut prepared.backdrop_vertices,
                    backdrop.quads[0].clone(),
                    parent_logical,
                    parent_physical,
                );
                for step in 0..extra_passes {
                    patch_backdrop_pass_quad(
                        &mut prepared.backdrop_vertices,
                        backdrop.quads[1 + step].clone(),
                        backdrop.sizes[step],
                        phys[step % 2],
                    );
                }
                for (idx, step) in (1..=extra_passes).rev().enumerate() {
                    patch_backdrop_pass_quad(
                        &mut prepared.backdrop_vertices,
                        backdrop.quads[1 + extra_passes + idx].clone(),
                        backdrop.sizes[step],
                        phys[step % 2],
                    );
                }
                scale_layer_composite_uvs(
                    &mut prepared.layer_vertices,
                    backdrop.composite_vertices.clone(),
                    (w0, h0),
                    phys0,
                );
                pool.release(t0);
                if let Some(t1) = t1 {
                    pool.release(t1);
                }
            }
            _ => {}
        }
    }
}

fn scale_layer_composite_uvs(
    instances: &mut [LayerInstance],
    range: Range<u32>,
    logical: (u32, u32),
    physical: (u32, u32),
) {
    if logical == physical {
        return;
    }
    let scale = [
        u32_to_f32(logical.0) / u32_to_f32(physical.0),
        u32_to_f32(logical.1) / u32_to_f32(physical.1),
    ];
    for instance in &mut instances[range.start as usize..range.end as usize] {
        instance.uv_origin[0] *= scale[0];
        instance.uv_origin[1] *= scale[1];
        instance.uv_basis[0] *= scale[0];
        instance.uv_basis[1] *= scale[1];
        instance.uv_basis[2] *= scale[0];
        instance.uv_basis[3] *= scale[1];
        instance.uv_scale = scale;
    }
}

fn scale_backdrop_capture_uvs(
    vertices: &mut [BackdropVertex],
    range: Range<u32>,
    parent_logical: (u32, u32),
    parent_physical: (u32, u32),
) {
    if parent_logical == parent_physical {
        return;
    }
    let scale = [
        u32_to_f32(parent_logical.0) / u32_to_f32(parent_physical.0),
        u32_to_f32(parent_logical.1) / u32_to_f32(parent_physical.1),
    ];
    for vertex in &mut vertices[range.start as usize..range.end as usize] {
        vertex.uv[0] *= scale[0];
        vertex.uv[1] *= scale[1];
        vertex.texel_size[0] *= scale[0];
        vertex.texel_size[1] *= scale[1];
        vertex.uv_bounds[0] *= scale[0];
        vertex.uv_bounds[1] *= scale[1];
        vertex.uv_bounds[2] *= scale[0];
        vertex.uv_bounds[3] *= scale[1];
    }
}

fn patch_backdrop_pass_quad(
    vertices: &mut [BackdropVertex],
    range: Range<u32>,
    src_logical: (u32, u32),
    src_physical: (u32, u32),
) {
    let phys_w = u32_to_f32(src_physical.0);
    let phys_h = u32_to_f32(src_physical.1);
    let scale_x = u32_to_f32(src_logical.0) / phys_w;
    let scale_y = u32_to_f32(src_logical.1) / phys_h;
    let texel_size = [1.0 / phys_w, 1.0 / phys_h];
    let uv_bounds = [
        0.5 / phys_w,
        0.5 / phys_h,
        (u32_to_f32(src_logical.0) - 0.5) / phys_w,
        (u32_to_f32(src_logical.1) - 0.5) / phys_h,
    ];
    for vertex in &mut vertices[range.start as usize..range.end as usize] {
        vertex.uv[0] *= scale_x;
        vertex.uv[1] *= scale_y;
        vertex.texel_size = texel_size;
        vertex.uv_bounds = uv_bounds;
    }
}

/// One recorded `PushLayer` scope: everything the encoder needs to switch
/// targets, composite the finished layer, and restore the parent state.
struct PreparedLayer {
    bounds: Rect,
    corners: ShapeCorners,
    opacity: f32,
    /// The layer target's top-left in the parent target's physical pixels.
    origin: (u32, u32),
    width: u32,
    height: u32,
    /// False for the square, fully opaque fast path: a plain clip, no
    /// offscreen target and no operations in the stream.
    offscreen: bool,
    /// True when nothing inside can paint: zero opacity, an empty device
    /// rectangle, or a culled ancestor. State commands still record.
    culled: bool,
    /// Pool index, assigned before encoding.
    target: usize,
    composite_vertices: Range<u32>,
    composite_scissor: Scissor,
    outer_state: RenderState,
    outer_saved: Vec<RenderState>,
    outer_opacities: Vec<f32>,
    /// Parent target dimensions, restored at the pop so the composite quad
    /// is baked into the parent's NDC space.
    outer_target: (u32, u32),
}

/// One recorded `BackdropBlur`: everything the encoder needs to capture the
/// parent's pixels, run the Kawase chain, and composite the result back.
/// Unlike a layer this isolates no state, so nothing is saved or restored.
struct PreparedBackdrop {
    /// Kawase iterations; the chain holds `passes + 1` targets.
    passes: usize,
    /// Capture size first, then each halved size. The up chain renders back
    /// into these same targets, overwriting buffers the down chain consumed.
    sizes: Vec<(u32, u32)>,
    /// Pool indices, one per size, assigned before encoding.
    targets: Vec<usize>,
    /// Full-screen quads in the backdrop vertex buffer: the capture first,
    /// then `passes` downsamples and `passes` upsamples.
    quads: Vec<Range<u32>>,
    /// The composite quad lives in the layer vertex buffer and rides the
    /// layer pipeline, exactly like a finished layer.
    composite_vertices: Range<u32>,
    composite_scissor: Scissor,
    /// True when nothing can paint: an empty device rectangle, zero opacity,
    /// or a culled ancestor. No operation reaches the stream.
    culled: bool,
}

type ArcSegment = (Point, f32, f32);

#[derive(Default)]
struct ArcSegmentCache {
    entries: HashMap<(u32, u32, u32), Arc<Vec<ArcSegment>>>,
    order: VecDeque<(u32, u32, u32)>,
}

impl ArcSegmentCache {
    const CAPACITY: usize = 128;

    fn get_or_build(
        &mut self,
        radius: f32,
        start_angle: f32,
        sweep_angle: f32,
    ) -> Arc<Vec<ArcSegment>> {
        let key = (radius.to_bits(), start_angle.to_bits(), sweep_angle.to_bits());
        if let Some(cached) = self.entries.get(&key) {
            return Arc::clone(cached);
        }
        let mut path = drawen_render::Path::new();
        path.arc(Point::ZERO, radius, start_angle, sweep_angle);
        let mut segments = Vec::new();
        for (points, closed) in path.flatten(1.0) {
            let count = if closed {
                points.len()
            } else {
                points.len().saturating_sub(1)
            };
            for i in 0..count {
                let from = points[i];
                let to = points[(i + 1) % points.len()];
                let dx = to.x - from.x;
                let dy = to.y - from.y;
                let len = dx.hypot(dy);
                if len > 0.0 {
                    segments.push((from, dy.atan2(dx), len));
                }
            }
        }
        if self.entries.len() >= Self::CAPACITY
            && let Some(oldest) = self.order.pop_front()
        {
            self.entries.remove(&oldest);
        }
        let shared = Arc::new(segments);
        self.order.push_back(key);
        self.entries.insert(key, Arc::clone(&shared));
        shared
    }
}

struct PreparedFrame {
    width: u32,
    height: u32,
    scale_factor: f32,
    shape_vertices: Vec<ShapeInstance>,
    path_vertices: Vec<PathVertex>,
    texts: Vec<PreparedText>,
    text_layouts: Vec<Arc<TextLayout>>,
    image_instances: Vec<TextInstance>,
    images: Vec<PreparedImage>,
    gradient_instances: Vec<GradientInstance>,
    gradients: Vec<PreparedGradient>,
    // Ramp textures persist across frames: an unchanged background keeps its
    // `Arc<Gradient>` identity, so its stop list is rasterized only once.
    gradient_ramps: GradientRampCache,
    // Tessellated vector meshes persist across frames keyed by `Path::identity`.
    path_cache: PathTessellationCache,
    // Flattened StrokeArc segments persist across frames keyed by arc geometry.
    arc_cache: ArcSegmentCache,
    texture_vertices: Vec<TextInstance>,
    textures: Vec<PreparedTexture>,
    #[cfg(feature = "cubex")]
    scene_vertices: Vec<TextVertex>,
    #[cfg(feature = "cubex")]
    scenes: Vec<PreparedScene>,
    #[cfg(feature = "cubex")]
    scene_draws: Vec<SceneDraw>,
    operations: Vec<PreparedOperation>,
    state: RenderState,
    saved_states: Vec<RenderState>,
    opacities: Vec<f32>,
    /// Dimensions of the target draws currently record into: the frame, or
    /// the innermost open offscreen layer. `ndc` and `scissor` bake against
    /// these, so layer content lands in the layer's pixel grid.
    target_width: u32,
    target_height: u32,
    layers: Vec<PreparedLayer>,
    layer_stack: Vec<usize>,
    layer_vertices: Vec<LayerInstance>,
    backdrops: Vec<PreparedBackdrop>,
    backdrop_vertices: Vec<BackdropVertex>,
    max_texture_dimension_2d: u32,
}

impl PreparedFrame {
    fn push_shape_draw(&mut self, vertices: Range<u32>, scissor: Scissor) {
        if let Some(PreparedOperation::Shape(previous)) = self.operations.last_mut()
            && previous.scissor == scissor
            && previous.vertices.end == vertices.start
        {
            previous.vertices.end = vertices.end;
            return;
        }
        self.operations
            .push(PreparedOperation::Shape(ShapeDraw { vertices, scissor }));
    }
}

impl Default for PreparedFrame {
    fn default() -> Self {
        Self::new(0, 0, 1.0)
    }
}

impl PreparedFrame {
    fn push_path_draw(&mut self, vertices: Range<u32>, scissor: Scissor) {
        if let Some(PreparedOperation::Path(previous)) = self.operations.last_mut()
            && previous.scissor == scissor
            && previous.vertices.end == vertices.start
        {
            previous.vertices.end = vertices.end;
            return;
        }
        self.operations
            .push(PreparedOperation::Path(ShapeDraw { vertices, scissor }));
    }

    fn push_text_draw(&mut self, vertices: Range<u32>, scissor: Scissor) {
        if vertices.is_empty() {
            return;
        }
        if let Some(PreparedOperation::Text(previous)) = self.operations.last_mut()
            && previous.scissor == scissor
            && previous.vertices.end == vertices.start
        {
            previous.vertices.end = vertices.end;
            return;
        }
        self.operations
            .push(PreparedOperation::Text(ShapeDraw { vertices, scissor }));
    }

    fn new(width: u32, height: u32, scale_factor: f32) -> Self {
        Self {
            width,
            height,
            scale_factor,
            shape_vertices: Vec::new(),
            path_vertices: Vec::new(),
            texts: Vec::new(),
            text_layouts: Vec::new(),
            image_instances: Vec::new(),
            images: Vec::new(),
            gradient_instances: Vec::new(),
            gradients: Vec::new(),
            gradient_ramps: GradientRampCache::default(),
            path_cache: PathTessellationCache::default(),
            arc_cache: ArcSegmentCache::default(),
            texture_vertices: Vec::new(),
            textures: Vec::new(),
            #[cfg(feature = "cubex")]
            scene_vertices: Vec::new(),
            #[cfg(feature = "cubex")]
            scenes: Vec::new(),
            #[cfg(feature = "cubex")]
            scene_draws: Vec::new(),
            operations: Vec::new(),
            state: RenderState::default(),
            saved_states: Vec::new(),
            opacities: Vec::new(),
            target_width: width,
            target_height: height,
            layers: Vec::new(),
            layer_stack: Vec::new(),
            layer_vertices: Vec::new(),
            backdrops: Vec::new(),
            backdrop_vertices: Vec::new(),
            max_texture_dimension_2d: u32::MAX,
        }
    }

    /// Clears the frame for reuse at a new size, keeping every allocation.
    ///
    /// The renderer keeps one prepared frame across rasterized frames; this
    /// resets its content in place so a steady UI never reallocates the
    /// vertex, text, image, and operation buffers.
    fn reset(&mut self, width: u32, height: u32, scale_factor: f32) {
        self.width = width;
        self.height = height;
        self.scale_factor = scale_factor;
        self.shape_vertices.clear();
        self.path_vertices.clear();
        self.texts.clear();
        self.text_layouts.clear();
        self.image_instances.clear();
        self.images.clear();
        self.gradient_instances.clear();
        self.gradients.clear();
        self.texture_vertices.clear();
        self.textures.clear();
        #[cfg(feature = "cubex")]
        self.scene_vertices.clear();
        #[cfg(feature = "cubex")]
        self.scenes.clear();
        #[cfg(feature = "cubex")]
        self.scene_draws.clear();
        self.operations.clear();
        self.state = RenderState::default();
        self.saved_states.clear();
        self.opacities.clear();
        self.target_width = width;
        self.target_height = height;
        self.layers.clear();
        self.layer_stack.clear();
        self.layer_vertices.clear();
        self.backdrops.clear();
        self.backdrop_vertices.clear();
    }

#[cfg(test)]
    fn record(
        &mut self,
        display_list: &DisplayList,
        damage: Option<Rect>,
    ) -> Result<(), GpuRendererError> {
        match damage {
            Some(rect) => self.record_with_atlas(display_list, &[rect], None),
            None => self.record_with_atlas(display_list, &[], None),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn record_with_atlas(
        &mut self,
        display_list: &DisplayList,
        damage_rects: &[Rect],
        atlas: Option<&TextAtlas>,
    ) -> Result<(), GpuRendererError> {
        let damage_scissors: Vec<Scissor> = damage_rects
            .iter()
            .map(|&rect| {
                Scissor::from_rect(
                    rect,
                    Affine::IDENTITY,
                    self.scale_factor,
                    self.width,
                    self.height,
                )
            })
            .collect();
        for command in display_list.commands() {
            // Commands whose conservative bounds miss every damage rectangle
            // cannot change any repainted pixel, so skip their vertex
            // generation and CPU text composition entirely. State commands
            // always run. Inside a layer the offscreen target starts empty, so
            // every draw runs; the composite is clipped to the damage instead.
            if self.layer_stack.is_empty()
                && !damage_rects.is_empty()
                && let Some(bounds) = command.conservative_bounds(self.state.transform)
                && damage_rects
                    .iter()
                    .all(|&d| bounds.intersection(d).is_empty())
            {
                continue;
            }
            // A culled layer runs state commands so balance errors still
            // surface, but records no draws.
            if self
                .layer_stack
                .last()
                .is_some_and(|&index| self.layers[index].culled)
                && !matches!(
                    command,
                    DisplayCommand::Save
                        | DisplayCommand::Restore
                        | DisplayCommand::Transform { .. }
                        | DisplayCommand::PushClip { .. }
                        | DisplayCommand::PushRoundedClip { .. }
                        | DisplayCommand::PushPathClip { .. }
                        | DisplayCommand::PopClip
                        | DisplayCommand::PushOpacity { .. }
                        | DisplayCommand::PopOpacity
                        | DisplayCommand::PushLayer { .. }
                        | DisplayCommand::PopLayer
                        | DisplayCommand::BackdropBlur { .. }
                )
            {
                continue;
            }
            match command {
                DisplayCommand::Save => self.saved_states.push(self.state.clone()),
                DisplayCommand::Restore => {
                    self.state = self
                        .saved_states
                        .pop()
                        .ok_or(GpuRendererError::UnmatchedRestore)?;
                }
                DisplayCommand::PopClip => {
                    self.state
                        .clips
                        .pop()
                        .ok_or(GpuRendererError::UnmatchedClipPop)?;
                }
                DisplayCommand::PushOpacity { opacity } => self.push_opacity(*opacity)?,
                DisplayCommand::PopOpacity => self.pop_opacity()?,
                DisplayCommand::PushLayer {
                    bounds,
                    corners,
                    opacity,
                } => self.push_layer(*bounds, *corners, *opacity, &damage_scissors)?,
                DisplayCommand::PopLayer => self.pop_layer()?,
                DisplayCommand::BackdropBlur {
                    bounds,
                    corners,
                    radius,
                    refraction,
                    chromatic,
                    saturation,
                    brightness,
                } => self.backdrop_blur(
                    *bounds,
                    *corners,
                    *radius,
                    *refraction,
                    *chromatic,
                    *saturation,
                    *brightness,
                )?,
                DisplayCommand::Transform { transform } => {
                    if !transform.is_finite() {
                        return Err(GpuRendererError::NonFiniteGeometry);
                    }
                    self.state.transform = self.state.transform.then(*transform);
                }
                DisplayCommand::PushClip { rect } => {
                    validate_rect(*rect)?;
                    self.state.clips.push(Clip {
                        rect: *rect,
                        transform: self.state.transform,
                    });
                }
                DisplayCommand::PushRoundedClip { rect, .. } => {
                    validate_rect(*rect)?;
                    self.state.clips.push(Clip {
                        rect: *rect,
                        transform: self.state.transform,
                    });
                }
                DisplayCommand::PushPathClip { path, .. } => {
                    if let Some(rect) = path.bounds() {
                        validate_rect(rect)?;
                        self.state.clips.push(Clip {
                            rect,
                            transform: self.state.transform,
                        });
                    }
                }
                DisplayCommand::FillRect { rect, color } => {
                    self.add_shape(*rect, ShapeCorners::uniform(0.0), 0.0, 0.0, *color)?;
                }
                DisplayCommand::FillRoundedRect {
                    rect,
                    corners,
                    color,
                } => {
                    self.add_shape(*rect, *corners, 0.0, 0.0, *color)?;
                }
                DisplayCommand::Shadow {
                    rect,
                    corners,
                    blur,
                    color,
                } => {
                    self.add_shape(*rect, *corners, 0.0, *blur, *color)?;
                }
                DisplayCommand::InsetShadow(shadow) => {
                    self.add_inset_shadow(shadow)?;
                }
                DisplayCommand::FillGradient {
                    rect,
                    corners,
                    gradient,
                } => {
                    self.add_gradient(*rect, *corners, gradient)?;
                }
                DisplayCommand::StrokeRect { rect, width, color } => {
                    self.add_shape(*rect, ShapeCorners::uniform(0.0), *width, 0.0, *color)?;
                }
                DisplayCommand::StrokeRoundedRect {
                    rect,
                    corners,
                    width,
                    color,
                } => {
                    self.add_shape(*rect, *corners, *width, 0.0, *color)?;
                }
                DisplayCommand::DrawText { layout, origin } => {
                    self.add_text(layout, *origin, atlas)?;
                }
                DisplayCommand::DrawImage { image, destination } => {
                    self.add_image(Arc::clone(image), *destination)?;
                }
                DisplayCommand::DrawImageRegion {
                    image, destination, ..
                } => {
                    self.add_image(Arc::clone(image), *destination)?;
                }
                DisplayCommand::FillCircle {
                    center,
                    radius,
                    color,
                } => {
                    let r = radius.max(0.0);
                    if let Ok(size) = drawen_core::Size::new(r * 2.0, r * 2.0) {
                        let rect = Rect::new(Point::new(center.x - r, center.y - r), size);
                        self.add_shape(rect, ShapeCorners::uniform(r), 0.0, 0.0, *color)?;
                    }
                }
                DisplayCommand::StrokeCircle {
                    center,
                    radius,
                    stroke,
                    color,
                } => {
                    let r = radius.max(0.0);
                    if let Ok(size) = drawen_core::Size::new(r * 2.0, r * 2.0) {
                        let rect = Rect::new(Point::new(center.x - r, center.y - r), size);
                        self.add_shape(rect, ShapeCorners::uniform(r), stroke.width, 0.0, *color)?;
                    }
                }
                DisplayCommand::FillEllipse { rect, color } => {
                    let r = rect.size.width().min(rect.size.height()) * 0.5;
                    self.add_shape(*rect, ShapeCorners::uniform(r), 0.0, 0.0, *color)?;
                }
                DisplayCommand::StrokeEllipse {
                    rect,
                    stroke,
                    color,
                } => {
                    let r = rect.size.width().min(rect.size.height()) * 0.5;
                    self.add_shape(*rect, ShapeCorners::uniform(r), stroke.width, 0.0, *color)?;
                }
                DisplayCommand::DrawLine {
                    from,
                    to,
                    stroke,
                    color,
                } => {
                    let dx = to.x - from.x;
                    let dy = to.y - from.y;
                    let len = dx.hypot(dy);
                    let w = stroke.width.max(0.0);
                    if len > 0.0
                        && w > 0.0
                        && let Ok(size) = drawen_core::Size::new(len, w)
                    {
                        let angle = dy.atan2(dx);
                        let saved = self.state.transform;
                        self.state.transform = Affine::rotate(angle)
                            .then(Affine::translate(from.x, from.y))
                            .then(saved);
                        let rect = Rect::new(Point::new(0.0, -w * 0.5), size);
                        let radius = if matches!(stroke.cap, drawen_render::LineCap::Round) {
                            w * 0.5
                        } else {
                            0.0
                        };
                        self.add_shape(rect, ShapeCorners::uniform(radius), 0.0, 0.0, *color)?;
                        self.state.transform = saved;
                    }
                }
                DisplayCommand::StrokeArc {
                    center,
                    radius,
                    start_angle,
                    sweep_angle,
                    stroke,
                    color,
                } => {
                    let w = stroke.width.max(0.0);
                    if w > 0.0 {
                        let segments = self
                            .arc_cache
                            .get_or_build(*radius, *start_angle, *sweep_angle);
                        let saved = self.state.transform;
                        for &(from_rel, angle, len) in segments.iter() {
                            if let Ok(size) = drawen_core::Size::new(len, w) {
                                self.state.transform = Affine::rotate(angle)
                                    .then(Affine::translate(
                                        center.x + from_rel.x,
                                        center.y + from_rel.y,
                                    ))
                                    .then(saved);
                                let rect = Rect::new(Point::new(0.0, -w * 0.5), size);
                                self.add_shape(
                                    rect,
                                    ShapeCorners::uniform(w * 0.5),
                                    0.0,
                                    0.0,
                                    *color,
                                )?;
                            }
                        }
                        self.state.transform = saved;
                    }
                }
                DisplayCommand::FillPath { path, rule, color } => {
                    let tol = 0.5 / self.scale_factor.max(1.0);
                    let mesh = self.path_cache.get_or_fill(path, *rule, tol);
                    self.add_tessellated_path(&mesh, *color)?;
                }
                DisplayCommand::StrokePath {
                    path,
                    stroke,
                    color,
                } => {
                    let tol = 0.5 / self.scale_factor.max(1.0);
                    let mesh = self.path_cache.get_or_stroke(path, stroke, tol);
                    self.add_tessellated_path(&mesh, *color)?;
                }
                DisplayCommand::DrawTexture {
                    texture,
                    destination,
                    ..
                } => {
                    self.add_texture(*texture, *destination)?;
                }
                #[cfg(feature = "cubex")]
                DisplayCommand::DrawScene {
                    scene,
                    camera,
                    destination,
                } => {
                    self.add_scene(Arc::clone(scene), **camera, *destination)?;
                }
                // drawen-render may carry the scene variant while this build
                // opted out of cubex; the wildcard keeps the executor
                // exhaustive in every feature combination.
                #[cfg(not(feature = "cubex"))]
                #[allow(unreachable_patterns, clippy::match_wildcard_for_single_variants)]
                _ => return Err(GpuRendererError::UnsupportedScene),
            }
        }
        if !self.layer_stack.is_empty() {
            return Err(GpuRendererError::UnmatchedLayerPush);
        }
        if !self.saved_states.is_empty() {
            return Err(GpuRendererError::UnmatchedSave);
        }
        self.coalesce_batches();
        Ok(())
    }

    /// Reorders non-overlapping `Shape` and `Text` operations within each
    /// barrier-free segment so typical widget-by-widget trees
    /// (`Shape -> Text -> Shape -> Text ...`) collapse into a handful of
    /// batched draw calls without ever changing painter's-algorithm overlap.
    #[allow(clippy::too_many_lines)]
    fn coalesce_batches(&mut self) {
        #[derive(Clone, Copy, Eq, PartialEq)]
        enum BatchKind {
            Shape,
            Text,
        }
        struct Group {
            kind: BatchKind,
            scissor: Scissor,
            bounds: [f32; 4],
            ranges: Vec<Range<u32>>,
        }

        const MAX_LOOKBACK_GROUPS: usize = 8;

        let op_count = self.operations.len();
        if op_count < 3 {
            return;
        }
        // Quick check: only run when a Shape/Text segment actually alternates.
        let mut has_alternation = false;
        let mut seg_has_shape = false;
        let mut seg_has_text = false;
        let mut seg_ops = 0_usize;
        for op in &self.operations {
            match op {
                PreparedOperation::Shape(_) => {
                    seg_has_shape = true;
                    seg_ops += 1;
                    if seg_has_shape && seg_has_text && seg_ops >= 3 {
                        has_alternation = true;
                        break;
                    }
                }
                PreparedOperation::Text(_) => {
                    seg_has_text = true;
                    seg_ops += 1;
                    if seg_has_shape && seg_has_text && seg_ops >= 3 {
                        has_alternation = true;
                        break;
                    }
                }
                _ => {
                    seg_has_shape = false;
                    seg_has_text = false;
                    seg_ops = 0;
                }
            }
        }
        if !has_alternation {
            return;
        }

        let mut new_ops: Vec<PreparedOperation> = Vec::with_capacity(op_count);
        let mut groups: Vec<Group> = Vec::new();
        let mut i = 0;
        while i < op_count {
            if !matches!(
                self.operations[i],
                PreparedOperation::Shape(_) | PreparedOperation::Text(_)
            ) {
                new_ops.push(self.operations[i].clone());
                i += 1;
                continue;
            }
            let seg_start = i;
            groups.clear();
            let mut merged_any = false;
            while i < op_count {
                let (kind, draw) = match &self.operations[i] {
                    PreparedOperation::Shape(d) => (BatchKind::Shape, d),
                    PreparedOperation::Text(d) => (BatchKind::Text, d),
                    _ => break,
                };
                let bounds = match kind {
                    BatchKind::Shape => {
                        shape_range_ndc_bounds(&self.shape_vertices, draw.vertices.clone())
                    }
                    BatchKind::Text => text_range_ndc_bounds(&self.texts, draw.vertices.clone()),
                };
                // Walk backwards through open groups in this segment: we can
                // merge into a matching group iff no subsequent group overlaps
                // our AABB.
                let min_group = groups.len().saturating_sub(MAX_LOOKBACK_GROUPS);
                let mut target_group = None;
                for g_idx in (min_group..groups.len()).rev() {
                    let g = &groups[g_idx];
                    if g.kind == kind && g.scissor == draw.scissor {
                        target_group = Some(g_idx);
                        break;
                    }
                    if ndc_bounds_overlap(g.bounds, bounds) {
                        break;
                    }
                }
                if let Some(g_idx) = target_group {
                    let g = &mut groups[g_idx];
                    g.bounds = ndc_bounds_union(g.bounds, bounds);
                    if let Some(last) = g.ranges.last_mut()
                        && last.end == draw.vertices.start
                    {
                        last.end = draw.vertices.end;
                    } else {
                        g.ranges.push(draw.vertices.clone());
                    }
                    merged_any = true;
                } else {
                    groups.push(Group {
                        kind,
                        scissor: draw.scissor,
                        bounds,
                        ranges: vec![draw.vertices.clone()],
                    });
                }
                i += 1;
            }
            if !merged_any {
                for op in &self.operations[seg_start..i] {
                    new_ops.push(op.clone());
                }
                continue;
            }
            // Compact reordered shapes and texts for this segment in place.
            let mut shape_min = u32::MAX;
            let mut shape_max = 0_u32;
            let mut text_min = u32::MAX;
            let mut text_max = 0_u32;
            for g in &groups {
                for r in &g.ranges {
                    match g.kind {
                        BatchKind::Shape => {
                            shape_min = shape_min.min(r.start);
                            shape_max = shape_max.max(r.end);
                        }
                        BatchKind::Text => {
                            text_min = text_min.min(r.start);
                            text_max = text_max.max(r.end);
                        }
                    }
                }
            }
            let mut shape_scratch = Vec::new();
            let mut text_scratch = Vec::new();
            if shape_min < shape_max {
                shape_scratch.reserve((shape_max - shape_min) as usize);
            }
            if text_min < text_max {
                text_scratch.reserve((text_max - text_min) as usize);
            }
            // Move texts out via swap/placeholder or drain for this slice.
            let mut drained_texts: Vec<Option<PreparedText>> = if text_min < text_max {
                self.texts[text_min as usize..text_max as usize]
                    .iter_mut()
                    .map(|t| Some(std::mem::replace(t, PreparedText::placeholder())))
                    .collect()
            } else {
                Vec::new()
            };
            for g in &groups {
                match g.kind {
                    BatchKind::Shape => {
                        let start = shape_min + u32::try_from(shape_scratch.len()).unwrap_or(0);
                        for r in &g.ranges {
                            shape_scratch.extend_from_slice(
                                &self.shape_vertices[r.start as usize..r.end as usize],
                            );
                        }
                        let end = shape_min + u32::try_from(shape_scratch.len()).unwrap_or(0);
                        new_ops.push(PreparedOperation::Shape(ShapeDraw {
                            vertices: start..end,
                            scissor: g.scissor,
                        }));
                    }
                    BatchKind::Text => {
                        let start = text_min + u32::try_from(text_scratch.len()).unwrap_or(0);
                        for r in &g.ranges {
                            for idx in r.start..r.end {
                                if let Some(t) = drained_texts[(idx - text_min) as usize].take() {
                                    text_scratch.push(t);
                                }
                            }
                        }
                        let end = text_min + u32::try_from(text_scratch.len()).unwrap_or(0);
                        new_ops.push(PreparedOperation::Text(ShapeDraw {
                            vertices: start..end,
                            scissor: g.scissor,
                        }));
                    }
                }
            }
            if shape_min < shape_max {
                self.shape_vertices[shape_min as usize..shape_max as usize]
                    .copy_from_slice(&shape_scratch);
            }
            if text_min < text_max {
                for (dst, src) in self.texts[text_min as usize..text_max as usize]
                    .iter_mut()
                    .zip(text_scratch)
                {
                    *dst = src;
                }
            }
        }
        self.operations = new_ops;
    }

    /// Multiplies the layer opacity, remembering the previous value for
    /// [`Self::pop_opacity`].
    fn push_opacity(&mut self, opacity: f32) -> Result<(), GpuRendererError> {
        if !opacity.is_finite() {
            return Err(GpuRendererError::NonFiniteGeometry);
        }
        self.opacities.push(self.state.opacity);
        self.state.opacity *= opacity.clamp(0.0, 1.0);
        Ok(())
    }

    /// Restores the opacity in effect before the most recent push.
    fn pop_opacity(&mut self) -> Result<(), GpuRendererError> {
        self.state.opacity = self
            .opacities
            .pop()
            .ok_or(GpuRendererError::UnmatchedOpacityPop)?;
        Ok(())
    }

    /// Opens a layer scope: a plain clip when square and fully opaque, an
    /// offscreen target otherwise.
    ///
    /// The offscreen path retargets recording into the layer's pixel grid:
    /// the transform gains the device-origin translation, every open clip is
    /// rebuilt in the layer's coordinates, and the opacity restarts at one so
    /// the group fades exactly once, at the composite.
    fn push_layer(
        &mut self,
        bounds: Rect,
        corners: ShapeCorners,
        opacity: f32,
        damage_scissors: &[Scissor],
    ) -> Result<(), GpuRendererError> {
        validate_rect(bounds)?;
        validate_corners(corners)?;
        if !opacity.is_finite() {
            return Err(GpuRendererError::NonFiniteGeometry);
        }
        let opacity = opacity.clamp(0.0, 1.0);
        let outer_state = self.state.clone();
        let outer_saved = std::mem::take(&mut self.saved_states);
        let outer_opacities = std::mem::take(&mut self.opacities);
        let outer_target = (self.target_width, self.target_height);
        let parent_culled = self
            .layer_stack
            .last()
            .is_some_and(|&index| self.layers[index].culled);
        let in_frame_space = self
            .layer_stack
            .iter()
            .all(|&index| !self.layers[index].offscreen);
        let bbox = Scissor::from_rect(
            bounds,
            self.state.transform,
            self.scale_factor,
            self.target_width,
            self.target_height,
        );
        let damage_culled = in_frame_space
            && !damage_scissors.is_empty()
            && damage_scissors
                .iter()
                .all(|&damage| bbox.intersect(damage).is_empty());
        let index = self.layers.len();
        let mut layer = PreparedLayer {
            bounds,
            corners,
            opacity,
            origin: (0, 0),
            width: 0,
            height: 0,
            offscreen: true,
            culled: parent_culled || damage_culled,
            target: 0,
            composite_vertices: 0..0,
            composite_scissor: Scissor::full(0, 0),
            outer_state,
            outer_saved,
            outer_opacities,
            outer_target,
        };
        if opacity >= 1.0 && corners.radii == CornerRadii::ZERO {
            // Square and fully opaque: a plain rectangular clip costs no
            // offscreen target and leaves the operation stream untouched.
            layer.offscreen = false;
            self.state.clips.push(Clip {
                rect: bounds,
                transform: self.state.transform,
            });
            self.layers.push(layer);
            self.layer_stack.push(index);
            return Ok(());
        }
        layer.origin = (bbox.x, bbox.y);
        layer.width = bbox.width;
        layer.height = bbox.height;
        if parent_culled || damage_culled || bbox.width == 0 || bbox.height == 0 || opacity <= 0.0 {
            layer.culled = true;
            self.layers.push(layer);
            self.layer_stack.push(index);
            self.state = RenderState::default();
            return Ok(());
        }
        if bbox.width > self.max_texture_dimension_2d || bbox.height > self.max_texture_dimension_2d
        {
            return Err(GpuRendererError::LayerTooLarge);
        }
        // The layer's pixel grid is the parent's grid shifted by the device
        // origin, so the inner transform only needs a translation; rotation
        // and scale stay baked into draws. The translation applies after the
        // outer transform, in the parent's logical coordinates.
        let offset = Affine::translate(
            -u32_to_f32(bbox.x) / self.scale_factor,
            -u32_to_f32(bbox.y) / self.scale_factor,
        );
        // The clip stack is a persistent Arc list, so translating the open
        // clips rebuilds it once per layer push.
        let translated: Vec<Clip> = self
            .state
            .clips
            .iter()
            .map(|clip| Clip {
                rect: clip.rect,
                transform: clip.transform.then(offset),
            })
            .collect();
        let mut clips = ClipStack::default();
        for clip in translated.into_iter().rev() {
            clips.push(clip);
        }
        self.state.clips = clips;
        self.state.transform = self.state.transform.then(offset);
        self.state.opacity = 1.0;
        self.target_width = bbox.width;
        self.target_height = bbox.height;
        self.layers.push(layer);
        self.layer_stack.push(index);
        self.operations.push(PreparedOperation::BeginLayer(index));
        Ok(())
    }

    /// Composites the most recently opened layer and restores its parent
    /// state, baking the composite quad into the parent's NDC space.
    fn pop_layer(&mut self) -> Result<(), GpuRendererError> {
        let index = self
            .layer_stack
            .pop()
            .ok_or(GpuRendererError::UnmatchedLayerPop)?;
        if !self.saved_states.is_empty() {
            return Err(GpuRendererError::UnmatchedSave);
        }
        let layer = &mut self.layers[index];
        self.state = layer.outer_state.clone();
        self.saved_states = std::mem::take(&mut layer.outer_saved);
        self.opacities = std::mem::take(&mut layer.outer_opacities);
        self.target_width = layer.outer_target.0;
        self.target_height = layer.outer_target.1;
        let (offscreen, culled) = (layer.offscreen, layer.culled);
        let (bounds, corners, origin) = (layer.bounds, layer.corners, layer.origin);
        let (layer_width, layer_height) = (layer.width, layer.height);
        let fade = layer.opacity * self.state.opacity;
        if !offscreen || culled {
            return Ok(());
        }
        let composite_vertices = self.push_composite_quad(
            bounds,
            corners,
            origin,
            (layer_width, layer_height),
            fade,
            [0.0, 0.0, 1.0, 1.0],
        )?;
        let scissor = self.scissor();
        let layer = &mut self.layers[index];
        layer.composite_vertices = composite_vertices;
        layer.composite_scissor = scissor;
        self.operations.push(PreparedOperation::EndLayer(index));
        Ok(())
    }

    /// Bakes one composite quad into the layer vertex buffer: the destination
    /// in the current target's NDC space, the uv mapping onto the finished
    /// buffer's texel grid, and the rounded clip the layer shader measures
    /// its coverage against. Layers and backdrop blurs share the pipeline.
    fn push_composite_quad(
        &mut self,
        bounds: Rect,
        corners: ShapeCorners,
        origin: (u32, u32),
        dims: (u32, u32),
        fade: f32,
        glass: [f32; 4],
    ) -> Result<Range<u32>, GpuRendererError> {
        let start = u32::try_from(self.layer_vertices.len()).unwrap_or(u32::MAX);
        if start == u32::MAX {
            return Err(GpuRendererError::NonFiniteGeometry);
        }
        let size = [bounds.size.width(), bounds.size.height()];
        let radii = corners.radii.clamped(size[0].min(size[1]) * 0.5);
        let radii = [
            radii.top_left,
            radii.top_right,
            radii.bottom_right,
            radii.bottom_left,
        ];
        let dims = [u32_to_f32(dims.0), u32_to_f32(dims.1)];
        let origin = [u32_to_f32(origin.0), u32_to_f32(origin.1)];
        let corner_sample = |x: f32, y: f32| {
            let point = self.state.transform.transform_point(Point::new(
                bounds.origin.x + x * size[0],
                bounds.origin.y + y * size[1],
            ));
            let physical = [point.x * self.scale_factor, point.y * self.scale_factor];
            (
                self.ndc(point),
                [
                    (physical[0] - origin[0]) / dims[0],
                    (physical[1] - origin[1]) / dims[1],
                ],
            )
        };
        let (p00, uv00) = corner_sample(0.0, 0.0);
        let (p10, uv10) = corner_sample(1.0, 0.0);
        let (p01, uv01) = corner_sample(0.0, 1.0);
        self.layer_vertices.push(LayerInstance {
            ndc_origin: p00,
            ndc_basis: [
                p10[0] - p00[0],
                p10[1] - p00[1],
                p01[0] - p00[0],
                p01[1] - p00[1],
            ],
            uv_origin: uv00,
            uv_basis: [
                uv10[0] - uv00[0],
                uv10[1] - uv00[1],
                uv01[0] - uv00[0],
                uv01[1] - uv00[1],
            ],
            size,
            radii,
            squircle: corners.squircle,
            opacity: fade,
            glass,
            uv_scale: [1.0, 1.0],
        });
        let end = start
            .checked_add(1)
            .ok_or(GpuRendererError::NonFiniteGeometry)?;
        Ok(start..end)
    }

    /// Records a Kawase backdrop blur: the capture blit, the down/up chain,
    /// and the composite quad, all baked against the current target. The
    /// effect isolates no state, so nothing is saved or restored.
    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn backdrop_blur(
        &mut self,
        bounds: Rect,
        corners: ShapeCorners,
        radius: f32,
        refraction: f32,
        chromatic: f32,
        saturation: f32,
        brightness: f32,
    ) -> Result<(), GpuRendererError> {
        validate_rect(bounds)?;
        validate_corners(corners)?;
        if !radius.is_finite()
            || !refraction.is_finite()
            || !chromatic.is_finite()
            || !saturation.is_finite()
            || !brightness.is_finite()
        {
            return Err(GpuRendererError::NonFiniteGeometry);
        }
        let parent_culled = self
            .layer_stack
            .last()
            .is_some_and(|&index| self.layers[index].culled);
        let bbox = Scissor::from_rect(
            bounds,
            self.state.transform,
            self.scale_factor,
            self.target_width,
            self.target_height,
        );
        let passes = backdrop_passes(radius, self.scale_factor, bbox.width, bbox.height);
        let has_color_filter =
            (saturation - 1.0).abs() > f32::EPSILON || (brightness - 1.0).abs() > f32::EPSILON;
        let has_glass = refraction > 0.0 || chromatic > 0.0;
        let index = self.backdrops.len();
        let mut backdrop = PreparedBackdrop {
            passes,
            sizes: Vec::new(),
            targets: Vec::new(),
            quads: Vec::new(),
            composite_vertices: 0..0,
            composite_scissor: Scissor::full(0, 0),
            culled: true,
        };
        if parent_culled
            || bbox.width == 0
            || bbox.height == 0
            || self.state.opacity <= 0.0
            || (passes == 0 && !has_color_filter && !has_glass)
        {
            self.backdrops.push(backdrop);
            return Ok(());
        }
        if bbox.width > self.max_texture_dimension_2d || bbox.height > self.max_texture_dimension_2d
        {
            return Err(GpuRendererError::LayerTooLarge);
        }
        backdrop.culled = false;
        let parent = [
            u32_to_f32(self.target_width),
            u32_to_f32(self.target_height),
        ];
        if passes == 0 {
            // Color-filter / glass-only backdrop without blur: capture at full
            // resolution with zero texel offset so all Kawase taps sample the
            // exact same pixel, keeping the backdrop crisp.
            backdrop.sizes.push((bbox.width, bbox.height));
            backdrop.quads.push(push_backdrop_quad(
                &mut self.backdrop_vertices,
                (
                    u32_to_f32(bbox.x) / parent[0],
                    u32_to_f32(bbox.y) / parent[1],
                ),
                (
                    u32_to_f32(bbox.width) / parent[0],
                    u32_to_f32(bbox.height) / parent[1],
                ),
                [0.0, 0.0],
                [
                    (u32_to_f32(bbox.x) + 0.5) / parent[0],
                    (u32_to_f32(bbox.y) + 0.5) / parent[1],
                    (u32_to_f32(bbox.x + bbox.width) - 0.5) / parent[0],
                    (u32_to_f32(bbox.y + bbox.height) - 0.5) / parent[1],
                ],
            ));
        } else {
            // Start the pyramid at half resolution: the first pass fuses capture
            // and downsample directly from the parent, and the composite samples
            // back from half-res with hardware bilinear filtering, eliminating
            // both full-resolution scratch passes and 75% of pyramid memory.
            backdrop
                .sizes
                .push((1.max(bbox.width / 2), 1.max(bbox.height / 2)));
            for _ in 1..passes {
                let (w, h) = *backdrop
                    .sizes
                    .last()
                    .expect("the chain starts at the half-res size");
                backdrop.sizes.push((1.max(w / 2), 1.max(h / 2)));
            }
            backdrop.quads.push(push_backdrop_quad(
                &mut self.backdrop_vertices,
                (
                    u32_to_f32(bbox.x) / parent[0],
                    u32_to_f32(bbox.y) / parent[1],
                ),
                (
                    u32_to_f32(bbox.width) / parent[0],
                    u32_to_f32(bbox.height) / parent[1],
                ),
                [1.0 / parent[0], 1.0 / parent[1]],
                [
                    (u32_to_f32(bbox.x) + 0.5) / parent[0],
                    (u32_to_f32(bbox.y) + 0.5) / parent[1],
                    (u32_to_f32(bbox.x + bbox.width) - 0.5) / parent[0],
                    (u32_to_f32(bbox.y + bbox.height) - 0.5) / parent[1],
                ],
            ));
            let extra_passes = passes - 1;
            let push_level_quad = |vertices: &mut Vec<BackdropVertex>, source: (u32, u32)| {
                let texel = [1.0 / u32_to_f32(source.0), 1.0 / u32_to_f32(source.1)];
                push_backdrop_quad(
                    vertices,
                    (0.0, 0.0),
                    (1.0, 1.0),
                    texel,
                    [
                        texel[0] * 0.5,
                        texel[1] * 0.5,
                        1.0 - texel[0] * 0.5,
                        1.0 - texel[1] * 0.5,
                    ],
                )
            };
            for step in 0..extra_passes {
                backdrop.quads.push(push_level_quad(
                    &mut self.backdrop_vertices,
                    backdrop.sizes[step],
                ));
            }
            // The up chain ping-pongs back to half-res `sizes[0]`.
            for step in (1..=extra_passes).rev() {
                backdrop.quads.push(push_level_quad(
                    &mut self.backdrop_vertices,
                    backdrop.sizes[step],
                ));
            }
        }
        backdrop.composite_vertices = self.push_composite_quad(
            bounds,
            corners,
            (bbox.x, bbox.y),
            (bbox.width, bbox.height),
            self.state.opacity,
            [
                refraction.max(0.0),
                chromatic.max(0.0),
                saturation.max(0.0),
                brightness.max(0.0),
            ],
        )?;
        backdrop.composite_scissor = self.scissor();
        self.backdrops.push(backdrop);
        self.operations.push(PreparedOperation::Backdrop(index));
        Ok(())
    }

    fn add_shape(
        &mut self,
        rect: Rect,
        corners: ShapeCorners,
        stroke_width: f32,
        blur: f32,
        color: Color,
    ) -> Result<(), GpuRendererError> {
        validate_rect(rect)?;
        validate_corners(corners)?;
        validate_stroke_width(stroke_width)?;
        validate_blur(blur)?;
        validate_color(color)?;
        // Layer opacity fades the shape color at record time; the shape shader
        // keeps its premultiplied output unchanged.
        let alpha = color.alpha * self.state.opacity;
        if rect.size.width() == 0.0
            || rect.size.height() == 0.0
            || stroke_width == 0.0 && alpha <= 0.0
        {
            return Ok(());
        }
        let (rect, radii) = if stroke_width > 0.0 {
            let half = stroke_width * 0.5;
            let limit =
                (rect.size.width() + stroke_width).min(rect.size.height() + stroke_width) * 0.5;
            (
                Rect::new(
                    Point::new(rect.origin.x - half, rect.origin.y - half),
                    drawen_core::Size::new(
                        rect.size.width() + stroke_width,
                        rect.size.height() + stroke_width,
                    )
                    .expect("validated finite stroke expansion"),
                ),
                corners.radii.expanded(half).clamped(limit),
            )
        } else {
            (
                rect,
                corners
                    .radii
                    .clamped(rect.size.width().min(rect.size.height()) * 0.5),
            )
        };
        let start = u32::try_from(self.shape_vertices.len()).unwrap_or(u32::MAX);
        if start == u32::MAX {
            return Err(GpuRendererError::NonFiniteGeometry);
        }
        let size = [rect.size.width(), rect.size.height()];
        let radii = [
            radii.top_left,
            radii.top_right,
            radii.bottom_right,
            radii.bottom_left,
        ];
        // The quad grows by `blur` on every side, while `local_position` stays
        // relative to the original shape so the fragment shader evaluates the
        // same rounded box and only the falloff changes.
        let quad_size = [
            rect.size.width() + blur * 2.0,
            rect.size.height() + blur * 2.0,
        ];
        let corner_ndc = |x: f32, y: f32| {
            let point = self.state.transform.transform_point(Point::new(
                rect.origin.x + x * quad_size[0] - blur,
                rect.origin.y + y * quad_size[1] - blur,
            ));
            self.ndc(point)
        };
        let p00 = corner_ndc(0.0, 0.0);
        let p10 = corner_ndc(1.0, 0.0);
        let p01 = corner_ndc(0.0, 1.0);
        self.shape_vertices.push(ShapeInstance {
            ndc_origin: p00,
            ndc_basis: [
                p10[0] - p00[0],
                p10[1] - p00[1],
                p01[0] - p00[0],
                p01[1] - p00[1],
            ],
            local_origin: [-blur, -blur],
            local_span: quad_size,
            size,
            radii,
            squircle: corners.squircle,
            stroke_width,
            color: [color.red, color.green, color.blue, alpha],
            blur,
            inset: [0.0; 4],
        });
        let end = start
            .checked_add(1)
            .ok_or(GpuRendererError::NonFiniteGeometry)?;
        self.push_shape_draw(start..end, self.scissor());
        Ok(())
    }

    fn add_inset_shadow(
        &mut self,
        shadow: &drawen_render::InsetShadow,
    ) -> Result<(), GpuRendererError> {
        validate_rect(shadow.rect)?;
        validate_corners(shadow.corners)?;
        validate_color(shadow.color)?;
        validate_blur(shadow.blur)?;
        if !shadow.offset.x.is_finite()
            || !shadow.offset.y.is_finite()
            || !shadow.spread.is_finite()
        {
            return Err(GpuRendererError::NonFiniteGeometry);
        }
        if shadow.rect.size.width() == 0.0 || shadow.rect.size.height() == 0.0 {
            return Ok(());
        }
        let alpha = shadow.color.alpha * self.state.opacity;
        if alpha <= 0.0 {
            return Ok(());
        }
        let start = u32::try_from(self.shape_vertices.len()).unwrap_or(u32::MAX);
        if start == u32::MAX {
            return Err(GpuRendererError::NonFiniteGeometry);
        }
        let size = [shadow.rect.size.width(), shadow.rect.size.height()];
        let radii = shadow.corners.radii.clamped(size[0].min(size[1]) * 0.5);
        let radii = [
            radii.top_left,
            radii.top_right,
            radii.bottom_right,
            radii.bottom_left,
        ];
        let corner_ndc = |x: f32, y: f32| {
            let point = self.state.transform.transform_point(Point::new(
                shadow.rect.origin.x + x * size[0],
                shadow.rect.origin.y + y * size[1],
            ));
            self.ndc(point)
        };
        let p00 = corner_ndc(0.0, 0.0);
        let p10 = corner_ndc(1.0, 0.0);
        let p01 = corner_ndc(0.0, 1.0);
        self.shape_vertices.push(ShapeInstance {
            ndc_origin: p00,
            ndc_basis: [
                p10[0] - p00[0],
                p10[1] - p00[1],
                p01[0] - p00[0],
                p01[1] - p00[1],
            ],
            local_origin: [0.0, 0.0],
            local_span: size,
            size,
            radii,
            squircle: shadow.corners.squircle,
            stroke_width: 0.0,
            color: [
                shadow.color.red,
                shadow.color.green,
                shadow.color.blue,
                alpha,
            ],
            blur: shadow.blur,
            inset: [shadow.offset.x, shadow.offset.y, shadow.spread, 1.0],
        });
        let end = start
            .checked_add(1)
            .ok_or(GpuRendererError::NonFiniteGeometry)?;
        self.push_shape_draw(start..end, self.scissor());
        Ok(())
    }

    fn add_tessellated_path(
        &mut self,
        mesh: &TessellatedPath,
        color: Color,
    ) -> Result<(), GpuRendererError> {
        validate_color(color)?;
        if mesh.is_empty() {
            return Ok(());
        }
        let alpha = color.alpha * self.state.opacity;
        if alpha <= 0.0 {
            return Ok(());
        }
        let scissor = self.scissor();
        if scissor.is_empty() {
            return Ok(());
        }
        let start = u32::try_from(self.path_vertices.len())
            .map_err(|_| GpuRendererError::NonFiniteGeometry)?;
        let rgba = [color.red, color.green, color.blue, alpha];
        self.path_vertices.reserve(mesh.indices.len());
        for &index in &mesh.indices {
            let [x, y] = mesh.positions[index as usize];
            let point = self.state.transform.transform_point(Point::new(x, y));
            self.path_vertices.push(PathVertex {
                position: self.ndc(point),
                color: rgba,
            });
        }
        let end = u32::try_from(self.path_vertices.len())
            .map_err(|_| GpuRendererError::NonFiniteGeometry)?;
        if end > start {
            self.push_path_draw(start..end, scissor);
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn add_text(
        &mut self,
        layout: &Arc<TextLayout>,
        origin: Point,
        atlas: Option<&TextAtlas>,
    ) -> Result<(), GpuRendererError> {
        if !origin.x.is_finite() || !origin.y.is_finite() {
            return Err(GpuRendererError::NonFiniteGeometry);
        }
        let base_color = layout.color();
        validate_color(base_color)?;
        let run_colors = layout.run_colors();
        if let Some(colors) = run_colors {
            for &color in colors {
                validate_color(color)?;
            }
        }
        let dest_x = origin.x * self.scale_factor;
        let dest_y = origin.y * self.scale_factor;
        if !dest_x.is_finite() || !dest_y.is_finite() {
            return Err(GpuRendererError::NonFiniteGeometry);
        }
        let scissor = self.scissor();
        if scissor.is_empty() {
            return Ok(());
        }
        let start = u32::try_from(self.texts.len())
            .map_err(|_| GpuRendererError::NonFiniteGeometry)?;
        let mut layout_index: Option<u32> = None;
        for (run_index, run) in layout.glyph_runs().iter().enumerate() {
            let raster_size = run.font_size() * self.scale_factor;
            if !raster_size.is_finite() || raster_size <= 0.0 {
                return Err(GpuRendererError::NonFiniteGeometry);
            }
            let color = run_colors.map_or(base_color, |colors| colors[run_index]);
            let alpha = color.alpha.clamp(0.0, 1.0) * self.state.opacity;
            if alpha <= 0.0 {
                continue;
            }
            let tint = [
                color.red.clamp(0.0, 1.0),
                color.green.clamp(0.0, 1.0),
                color.blue.clamp(0.0, 1.0),
                alpha,
            ];
            let font = run.font();
            let font_identity = font.identity();
            let raster_size_bits = raster_size.to_bits();
            let run_idx = u16::try_from(run_index).unwrap_or(u16::MAX);
            for glyph in run.glyphs() {
                let pen = glyph.pen();
                let pen_x = dest_x + pen.x * self.scale_factor;
                let pen_y = dest_y + pen.y * self.scale_factor;
                if !pen_x.is_finite() || !pen_y.is_finite() {
                    continue;
                }
                let (base_x, phase_x) = quantize_subpixel(pen_x);
                let (base_y, phase_y) = quantize_subpixel(pen_y);
                let phase = phase_x | (phase_y << 2);
                let key = (font_identity, glyph.glyph_id(), raster_size_bits, phase);
                // Fast path: if the glyph is already resident in the GPU atlas,
                // read its dimensions and pixel offsets directly without
                // locking the CPU glyph raster cache or cloning an Arc bitmap.
                let (width, height, offset_x, offset_y, bitmap) =
                    if let Some((w, h, ox, oy)) = atlas.and_then(|a| a.peek_metrics(key)) {
                        (w, h, ox, oy, None)
                    } else {
                        let bmp = font.rasterize_cached_subpixel(
                            glyph.glyph_id(),
                            raster_size,
                            phase_x,
                            phase_y,
                        );
                        let w = u32::try_from(bmp.width()).unwrap_or(0);
                        let h = u32::try_from(bmp.height()).unwrap_or(0);
                        if w == 0 || h == 0 {
                            continue;
                        }
                        let ox = bmp.offset_x();
                        let oy = bmp.offset_y();
                        (w, h, ox, oy, Some(bmp))
                    };
                let lid = if let Some(idx) = layout_index {
                    idx
                } else {
                    let idx = u32::try_from(self.text_layouts.len())
                        .map_err(|_| GpuRendererError::NonFiniteGeometry)?;
                    self.text_layouts.push(Arc::clone(layout));
                    layout_index = Some(idx);
                    idx
                };
                let gx = (base_x + i32_to_f32(offset_x)) / self.scale_factor;
                let gy = (base_y + i32_to_f32(offset_y)) / self.scale_factor;
                let gw = u32_to_f32(width) / self.scale_factor;
                let gh = u32_to_f32(height) / self.scale_factor;
                let p00 = self.ndc(self.state.transform.transform_point(Point::new(gx, gy)));
                let p10 = self.ndc(
                    self.state
                        .transform
                        .transform_point(Point::new(gx + gw, gy)),
                );
                let p01 = self.ndc(
                    self.state
                        .transform
                        .transform_point(Point::new(gx, gy + gh)),
                );
                self.texts.push(PreparedText {
                    key,
                    width,
                    height,
                    offset_x,
                    offset_y,
                    bitmap,
                    layout_index: lid,
                    run_index: run_idx,
                    glyph_id: glyph.glyph_id(),
                    raster_size,
                    phase,
                    ndc_origin: p00,
                    ndc_basis: [
                        p10[0] - p00[0],
                        p10[1] - p00[1],
                        p01[0] - p00[0],
                        p01[1] - p00[1],
                    ],
                    tint,
                });
            }
        }
        let end = u32::try_from(self.texts.len())
            .map_err(|_| GpuRendererError::NonFiniteGeometry)?;
        self.push_text_draw(start..end, scissor);
        Ok(())
    }

    fn add_image(
        &mut self,
        image: Arc<RasterImage>,
        destination: Rect,
    ) -> Result<(), GpuRendererError> {
        validate_rect(destination)?;
        if image.width() == 0
            || image.height() == 0
            || destination.size.width() == 0.0
            || destination.size.height() == 0.0
        {
            return Ok(());
        }
        let p00 = self.ndc(self.state.transform.transform_point(destination.origin));
        let p10 = self.ndc(
            self.state
                .transform
                .transform_point(Point::new(destination.right(), destination.origin.y)),
        );
        let p01 = self.ndc(
            self.state
                .transform
                .transform_point(Point::new(destination.origin.x, destination.bottom())),
        );
        let start = u32::try_from(self.image_instances.len())
            .map_err(|_| GpuRendererError::NonFiniteGeometry)?;
        self.image_instances.push(TextInstance {
            ndc_origin: p00,
            ndc_basis: [
                p10[0] - p00[0],
                p10[1] - p00[1],
                p01[0] - p00[0],
                p01[1] - p00[1],
            ],
            uv_rect: [0.0, 0.0, 1.0, 1.0],
            tint: [1.0, 1.0, 1.0, self.state.opacity],
        });
        let end = start
            .checked_add(1)
            .ok_or(GpuRendererError::NonFiniteGeometry)?;
        let key = Arc::as_ptr(&image) as usize;
        let scissor = self.scissor();
        if let Some(&PreparedOperation::Image(prev_idx)) = self.operations.last() {
            let prev = &mut self.images[prev_idx];
            if prev.key == key && prev.scissor == scissor && prev.vertices.end == start {
                prev.vertices.end = end;
                return Ok(());
            }
        }
        let index = self.images.len();
        self.images.push(PreparedImage {
            image,
            key,
            vertices: start..end,
            scissor,
        });
        self.operations.push(PreparedOperation::Image(index));
        Ok(())
    }

    /// Records a gradient fill: one quad whose fragment shader computes the
    /// gradient coordinate and samples the cached stop-list ramp.
    fn add_gradient(
        &mut self,
        rect: Rect,
        corners: ShapeCorners,
        gradient: &Arc<Gradient>,
    ) -> Result<(), GpuRendererError> {
        validate_rect(rect)?;
        validate_corners(corners)?;
        if rect.size.width() == 0.0 || rect.size.height() == 0.0 {
            return Ok(());
        }
        let width = rect.size.width();
        let height = rect.size.height();
        let radii = corners.radii.clamped(width.min(height) * 0.5);
        let radii = [
            radii.top_left,
            radii.top_right,
            radii.bottom_right,
            radii.bottom_left,
        ];
        // Hoist the geometry math into vertex attributes so the fragment only
        // projects or measures a distance, matching `Gradient::sampler`.
        let (axis, radial) = match gradient.kind() {
            GradientKind::Linear { angle } => {
                let theta = angle.to_radians();
                let (dx, dy) = (theta.cos(), theta.sin());
                let half_extent = (width * 0.5) * dx.abs() + (height * 0.5) * dy.abs();
                ([dx, dy, half_extent, 0.0], [0.0; 4])
            }
            GradientKind::Radial {
                center,
                radius: fraction,
            } => {
                let radius_px = (fraction * width.max(height)).max(1.0);
                (
                    [0.0, 0.0, 0.0, 1.0],
                    [center.0 * width, center.1 * height, radius_px, 0.0],
                )
            }
        };
        let ramp = self.gradient_ramps.get_or_insert(gradient);
        let size = [width, height];
        let corner_ndc = |x: f32, y: f32| {
            let point = self.state.transform.transform_point(Point::new(
                rect.origin.x + x * width,
                rect.origin.y + y * height,
            ));
            self.ndc(point)
        };
        let p00 = corner_ndc(0.0, 0.0);
        let p10 = corner_ndc(1.0, 0.0);
        let p01 = corner_ndc(0.0, 1.0);
        let instance = GradientInstance {
            ndc_origin: p00,
            ndc_basis: [
                p10[0] - p00[0],
                p10[1] - p00[1],
                p01[0] - p00[0],
                p01[1] - p00[1],
            ],
            size,
            radii,
            squircle: corners.squircle,
            axis,
            radial,
            opacity: self.state.opacity,
        };
        let start = u32::try_from(self.gradient_instances.len())
            .map_err(|_| GpuRendererError::NonFiniteGeometry)?;
        self.gradient_instances.push(instance);
        let end = start
            .checked_add(1)
            .ok_or(GpuRendererError::NonFiniteGeometry)?;
        let key = Arc::as_ptr(&ramp) as usize;
        let scissor = self.scissor();
        if let Some(&PreparedOperation::Gradient(prev_idx)) = self.operations.last() {
            let prev = &mut self.gradients[prev_idx];
            if prev.key == key && prev.scissor == scissor && prev.vertices.end == start {
                prev.vertices.end = end;
                return Ok(());
            }
        }
        let index = self.gradients.len();
        self.gradients.push(PreparedGradient {
            ramp,
            key,
            vertices: start..end,
            scissor,
        });
        self.operations.push(PreparedOperation::Gradient(index));
        Ok(())
    }

    fn add_texture(
        &mut self,
        texture: TextureId,
        destination: Rect,
    ) -> Result<(), GpuRendererError> {
        validate_rect(destination)?;
        if destination.size.width() == 0.0 || destination.size.height() == 0.0 {
            return Ok(());
        }
        let p00 = self.ndc(self.state.transform.transform_point(destination.origin));
        let p10 = self.ndc(
            self.state
                .transform
                .transform_point(Point::new(destination.right(), destination.origin.y)),
        );
        let p01 = self.ndc(
            self.state
                .transform
                .transform_point(Point::new(destination.origin.x, destination.bottom())),
        );
        let start = u32::try_from(self.texture_vertices.len())
            .map_err(|_| GpuRendererError::NonFiniteGeometry)?;
        self.texture_vertices.push(TextInstance {
            ndc_origin: p00,
            ndc_basis: [
                p10[0] - p00[0],
                p10[1] - p00[1],
                p01[0] - p00[0],
                p01[1] - p00[1],
            ],
            uv_rect: [0.0, 0.0, 1.0, 1.0],
            tint: [1.0, 1.0, 1.0, self.state.opacity],
        });
        let end = start
            .checked_add(1)
            .ok_or(GpuRendererError::NonFiniteGeometry)?;
        let scissor = self.scissor();
        if let Some(&PreparedOperation::Texture(prev_idx)) = self.operations.last() {
            let prev = &mut self.textures[prev_idx];
            if prev.texture == texture && prev.scissor == scissor && prev.vertices.end == start {
                prev.vertices.end = end;
                return Ok(());
            }
        }
        let index = self.textures.len();
        self.textures.push(PreparedTexture {
            vertices: start..end,
            texture,
            scissor,
        });
        self.operations.push(PreparedOperation::Texture(index));
        Ok(())
    }

    #[cfg(feature = "cubex")]
    fn add_scene(
        &mut self,
        scene: Arc<cubex::Scene>,
        camera: cubex::Camera,
        destination: Rect,
    ) -> Result<(), GpuRendererError> {
        validate_rect(destination)?;
        if destination.size.width() == 0.0 || destination.size.height() == 0.0 {
            return Ok(());
        }
        if !camera.is_finite() {
            return Err(GpuRendererError::NonFiniteGeometry);
        }
        let width = logical_to_pixel(destination.size.width(), self.scale_factor)?
            .min(self.max_texture_dimension_2d)
            .max(1);
        let height = logical_to_pixel(destination.size.height(), self.scale_factor)?
            .min(self.max_texture_dimension_2d)
            .max(1);
        let positions = [
            destination.origin,
            Point::new(destination.right(), destination.origin.y),
            Point::new(destination.origin.x, destination.bottom()),
            Point::new(destination.origin.x, destination.bottom()),
            Point::new(destination.right(), destination.origin.y),
            Point::new(destination.right(), destination.bottom()),
        ];
        let uvs = [
            [0.0, 0.0],
            [1.0, 0.0],
            [0.0, 1.0],
            [0.0, 1.0],
            [1.0, 0.0],
            [1.0, 1.0],
        ];
        let start = u32::try_from(self.scene_vertices.len()).unwrap_or(u32::MAX);
        if start == u32::MAX {
            return Err(GpuRendererError::SceneTooLarge);
        }
        for (position, uv) in positions.into_iter().zip(uvs) {
            self.scene_vertices.push(TextVertex {
                position: self.ndc(self.state.transform.transform_point(position)),
                uv,
                tint: [1.0, 1.0, 1.0, self.state.opacity],
            });
        }
        let end = start
            .checked_add(6)
            .ok_or(GpuRendererError::SceneTooLarge)?;
        let scissor = self.scissor();
        let fullscreen_direct_eligible = self.state.opacity >= 1.0
            && self.state.transform == Affine::IDENTITY
            && destination.origin.x == 0.0
            && destination.origin.y == 0.0
            && width == self.target_width
            && height == self.target_height
            && scissor
                == Scissor {
                    x: 0,
                    y: 0,
                    width: self.target_width,
                    height: self.target_height,
                };
        let index = self.scenes.len();
        self.scenes.push(PreparedScene {
            scene,
            camera,
            vertices: start..end,
            scissor,
            target_size: (width, height),
            target: 0,
            globals_offset: 0,
            draw_start: 0,
            draw_count: 0,
            transparent_start: 0,
            transparent_count: 0,
            shadow_draw_start: 0,
            shadow_draw_count: 0,
            shadow_cascade_count: 0,
            shadow_globals_offset: 0,
            skybox_bind_group: None,
            line_start: 0,
            line_count: 0,
            fullscreen_direct_eligible,
            rendered_directly: false,
        });
        self.operations.push(PreparedOperation::Scene(index));
        Ok(())
    }

    fn ndc(&self, point: Point) -> [f32; 2] {
        let width = u32_to_f32(self.target_width);
        let height = u32_to_f32(self.target_height);
        [
            point.x * self.scale_factor / width * 2.0 - 1.0,
            1.0 - point.y * self.scale_factor / height * 2.0,
        ]
    }

    fn scissor(&self) -> Scissor {
        self.state.clips.iter().fold(
            Scissor::full(self.target_width, self.target_height),
            |current, clip| {
                current.intersect(Scissor::from_rect(
                    clip.rect,
                    clip.transform,
                    self.scale_factor,
                    self.target_width,
                    self.target_height,
                ))
            },
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Scissor {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl Scissor {
    const fn full(width: u32, height: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    fn from_rect(
        rect: Rect,
        transform: Affine,
        scale_factor: f32,
        width: u32,
        height: u32,
    ) -> Self {
        let points = [
            rect.origin,
            Point::new(rect.right(), rect.origin.y),
            Point::new(rect.origin.x, rect.bottom()),
            Point::new(rect.right(), rect.bottom()),
        ]
        .map(|point| transform.transform_point(point));
        let min_x = points
            .iter()
            .map(|point| point.x)
            .fold(f32::INFINITY, f32::min)
            * scale_factor;
        let min_y = points
            .iter()
            .map(|point| point.y)
            .fold(f32::INFINITY, f32::min)
            * scale_factor;
        let max_x = points
            .iter()
            .map(|point| point.x)
            .fold(f32::NEG_INFINITY, f32::max)
            * scale_factor;
        let max_y = points
            .iter()
            .map(|point| point.y)
            .fold(f32::NEG_INFINITY, f32::max)
            * scale_factor;
        let left = clamp_pixel(min_x.floor(), width);
        let top = clamp_pixel(min_y.floor(), height);
        let right = clamp_pixel(max_x.ceil(), width);
        let bottom = clamp_pixel(max_y.ceil(), height);
        Self {
            x: left,
            y: top,
            width: right.saturating_sub(left),
            height: bottom.saturating_sub(top),
        }
    }

    fn intersect(self, other: Self) -> Self {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self
            .x
            .saturating_add(self.width)
            .min(other.x.saturating_add(other.width));
        let bottom = self
            .y
            .saturating_add(self.height)
            .min(other.y.saturating_add(other.height));
        Self {
            x: left,
            y: top,
            width: right.saturating_sub(left),
            height: bottom.saturating_sub(top),
        }
    }

    const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// Intersects every prepared draw's scissor with the damage region so no
/// rasterization touches pixels outside it.
fn restrict_to_damage(
    prepared: &mut PreparedFrame,
    image_batch: &mut ImageBatch,
    gradient_batch: &mut GradientBatch,
    damage: Scissor,
) {
    // Draws inside an offscreen layer record into the layer's own pixel grid,
    // which starts cleared; only the composite meets the frame's damage.
    let mut depth = 0_usize;
    for operation_index in 0..prepared.operations.len() {
        match &mut prepared.operations[operation_index] {
            PreparedOperation::BeginLayer(_) => depth += 1,
            PreparedOperation::EndLayer(index) => {
                depth -= 1;
                if depth == 0 {
                    let layer = &mut prepared.layers[*index];
                    layer.composite_scissor = layer.composite_scissor.intersect(damage);
                }
            }
            PreparedOperation::Backdrop(index) => {
                // The blur chain renders into its own targets; only the
                // composite meets the frame's damage.
                if depth == 0 {
                    let backdrop = &mut prepared.backdrops[*index];
                    backdrop.composite_scissor = backdrop.composite_scissor.intersect(damage);
                }
            }
            PreparedOperation::Shape(draw)
            | PreparedOperation::Path(draw)
            | PreparedOperation::Text(draw) => {
                if depth == 0 {
                    draw.scissor = draw.scissor.intersect(damage);
                }
            }
            PreparedOperation::Image(index) => {
                if depth == 0 {
                    let draw = &mut image_batch.draws[*index];
                    draw.scissor = draw.scissor.intersect(damage);
                }
            }
            PreparedOperation::Gradient(index) => {
                if depth == 0 {
                    let draw = &mut gradient_batch.draws[*index];
                    draw.scissor = draw.scissor.intersect(damage);
                }
            }
            PreparedOperation::Texture(index) => {
                if depth == 0 {
                    let draw = &mut prepared.textures[*index];
                    draw.scissor = draw.scissor.intersect(damage);
                }
            }
            #[cfg(feature = "cubex")]
            PreparedOperation::Scene(index) => {
                if depth == 0 {
                    let draw = &mut prepared.scenes[*index];
                    draw.scissor = draw.scissor.intersect(damage);
                }
            }
        }
    }
}

/// Selects the surface composite alpha mode from `supported`.
///
/// When `transparent` is `true`, prefers `PreMultiplied` (matching Drawen's
/// premultiplied linear offscreen targets), then `PostMultiplied`, `Inherit`,
/// and finally `Opaque` as a safe fallback. When `transparent` is `false`,
/// prefers `Opaque`.
fn select_alpha_mode(
    supported: &[wgpu::CompositeAlphaMode],
    transparent: bool,
) -> wgpu::CompositeAlphaMode {
    let preferred: &[wgpu::CompositeAlphaMode] = if transparent {
        &[
            wgpu::CompositeAlphaMode::PreMultiplied,
            wgpu::CompositeAlphaMode::PostMultiplied,
            wgpu::CompositeAlphaMode::Inherit,
            wgpu::CompositeAlphaMode::Opaque,
        ]
    } else {
        &[
            wgpu::CompositeAlphaMode::Opaque,
            wgpu::CompositeAlphaMode::Auto,
            wgpu::CompositeAlphaMode::PreMultiplied,
            wgpu::CompositeAlphaMode::PostMultiplied,
            wgpu::CompositeAlphaMode::Inherit,
        ]
    };
    preferred
        .iter()
        .copied()
        .find(|mode| supported.contains(mode))
        .or_else(|| supported.first().copied())
        .unwrap_or(wgpu::CompositeAlphaMode::Opaque)
}

/// Converts an sRGBA [`Color`] into a premultiplied linear [`wgpu::Color`]
/// suitable for clearing an sRGB render target while preserving `alpha < 1.0`.
fn wgpu_clear_color(color: Color) -> wgpu::Color {
    let alpha = color.alpha.clamp(0.0, 1.0);
    if alpha <= 0.0 {
        return wgpu::Color::TRANSPARENT;
    }
    let to_linear = |channel: f32| -> f64 {
        let c = channel.clamp(0.0, 1.0);
        let linear = if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
        f64::from(linear * alpha)
    };
    wgpu::Color {
        r: to_linear(color.red),
        g: to_linear(color.green),
        b: to_linear(color.blue),
        a: f64::from(alpha),
    }
}

/// Builds a solid quad covering `scissor` with sRGB `color` for the unblended
/// clear pipeline, which resets the damaged region before it is repainted.
fn clear_quad_instance(
    scissor: Scissor,
    width: u32,
    height: u32,
    color: Color,
) -> [ShapeInstance; 1] {
    let width = u32_to_f32(width);
    let height = u32_to_f32(height);
    let left = u32_to_f32(scissor.x);
    let top = u32_to_f32(scissor.y);
    let right = u32_to_f32(scissor.x.saturating_add(scissor.width));
    let bottom = u32_to_f32(scissor.y.saturating_add(scissor.height));
    let size = [right - left, bottom - top];
    let ndc = |x: f32, y: f32| [x / width * 2.0 - 1.0, 1.0 - y / height * 2.0];
    let p00 = ndc(left, top);
    let p10 = ndc(right, top);
    let p01 = ndc(left, bottom);
    [ShapeInstance {
        ndc_origin: p00,
        ndc_basis: [
            p10[0] - p00[0],
            p10[1] - p00[1],
            p01[0] - p00[0],
            p01[1] - p00[1],
        ],
        local_origin: [0.0, 0.0],
        local_span: size,
        size,
        radii: [0.0; 4],
        squircle: 2.0,
        stroke_width: 0.0,
        color: [color.red, color.green, color.blue, color.alpha],
        blur: 0.0,
        inset: [0.0; 4],
    }]
}

fn create_shape_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    label: &str,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: None,
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<ShapeInstance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![
                    0 => Float32x2,
                    1 => Float32x4,
                    2 => Float32x2,
                    3 => Float32x2,
                    4 => Float32x2,
                    5 => Float32x4,
                    6 => Float32,
                    7 => Float32,
                    8 => Float32x4,
                    9 => Float32,
                    10 => Float32x4,
                ],
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn create_path_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Drawen path pipeline"),
        layout: None,
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<PathVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![
                    0 => Float32x2,
                    1 => Float32x4,
                ],
            })],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// The layer composite pipeline draws one rounded-clip quad sampling a
/// finished offscreen layer, with premultiplied source-over blending.
/// Appends one full-screen backdrop quad: NDC covers the destination target,
/// uv spans `uv_origin..uv_origin + uv_span` of the sampled source, and
/// `texel_size` carries one source texel in uv units for the Kawase offsets.
fn push_backdrop_quad(
    vertices: &mut Vec<BackdropVertex>,
    uv_origin: (f32, f32),
    uv_span: (f32, f32),
    texel_size: [f32; 2],
    uv_bounds: [f32; 4],
) -> Range<u32> {
    let start = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
    for (x, y) in [
        (0.0, 0.0),
        (1.0, 0.0),
        (0.0, 1.0),
        (0.0, 1.0),
        (1.0, 0.0),
        (1.0, 1.0),
    ] {
        vertices.push(BackdropVertex {
            position: [x * 2.0 - 1.0, 1.0 - y * 2.0],
            uv: [uv_origin.0 + x * uv_span.0, uv_origin.1 + y * uv_span.1],
            texel_size,
            uv_bounds,
        });
    }
    start..start.saturating_add(6)
}

fn create_layer_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    bind_group_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Drawen layer pipeline layout"),
        bind_group_layouts: &[Some(bind_group_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Drawen layer pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<LayerInstance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![
                    0 => Float32x2,
                    1 => Float32x4,
                    2 => Float32x2,
                    3 => Float32x4,
                    4 => Float32x2,
                    5 => Float32x4,
                    6 => Float32,
                    7 => Float32,
                    8 => Float32x4,
                    9 => Float32x2,
                ],
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// One backdrop pass pipeline: the shared full-screen vertex layout and a
/// fragment entry point (`blit`, `down`, or `up`). No blending — every pass
/// overwrites its whole target, storing premultiplied linear light through
/// the sRGB transfer exactly as the software reference round-trips it.
fn create_backdrop_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    bind_group_layout: &wgpu::BindGroupLayout,
    entry_point: &str,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Drawen backdrop pipeline layout"),
        bind_group_layouts: &[Some(bind_group_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Drawen backdrop pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<BackdropVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![
                    0 => Float32x2,
                    1 => Float32x2,
                    2 => Float32x2,
                    3 => Float32x4,
                ],
            })],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(entry_point),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// The blit pipeline copies the retained frame verbatim: no blending and no
/// color conversion, because the offscreen already holds premultiplied linear
/// values in the surface format.
fn create_blit_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    bind_group_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Drawen blit pipeline layout"),
        bind_group_layouts: &[Some(bind_group_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Drawen blit pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(feature = "cubex")]
fn create_scene_texture_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Drawen CubeX material texture bind group layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    multisampled: false,
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

#[cfg(feature = "cubex")]
fn create_scene_skybox_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Drawen CubeX skybox bind group layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    multisampled: false,
                    view_dimension: wgpu::TextureViewDimension::Cube,
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

#[cfg(feature = "cubex")]
fn create_scene_shadow_globals_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Drawen CubeX shadow globals bind group layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(
                        core::mem::size_of::<SceneShadowGlobals>() as u64,
                    ),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    })
}

#[cfg(feature = "cubex")]
fn create_scene_skybox_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    bind_group_layout: &wgpu::BindGroupLayout,
    skybox_bind_group_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Drawen CubeX skybox pipeline layout"),
        bind_group_layouts: &[Some(bind_group_layout), Some(skybox_bind_group_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Drawen CubeX skybox pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: SCENE_DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: sample_count,
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(feature = "cubex")]
fn create_scene_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Drawen CubeX scene bind group layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(
                        core::mem::size_of::<SceneGlobals>() as u64
                    ),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    })
}

#[cfg(feature = "cubex")]
#[allow(clippy::too_many_arguments)]
fn create_scene_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    bind_group_layout: &wgpu::BindGroupLayout,
    texture_bind_group_layout: &wgpu::BindGroupLayout,
    shadow_bind_group_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    sample_count: u32,
    transparent: bool,
    compact: bool,
) -> wgpu::RenderPipeline {
    const STANDARD_ATTRS: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
        0 => Float32x3,
        1 => Float32x3,
        2 => Float32x2,
        3 => Float32x4,
        4 => Uint32
    ];
    const COMPACT_ATTRS: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![
        0 => Float32x3,
        1 => Float16x2,
        2 => Unorm8x4,
        3 => Uint32
    ];
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Drawen CubeX scene pipeline layout"),
        bind_group_layouts: &[
            Some(bind_group_layout),
            Some(texture_bind_group_layout),
            Some(shadow_bind_group_layout),
        ],
        immediate_size: 0,
    });
    let (entry_point, array_stride, attributes): (&str, u64, &[wgpu::VertexAttribute]) = if compact
    {
        (
            "vertex_compact",
            std::mem::size_of::<CompactSceneVertex>() as u64,
            &COMPACT_ATTRS,
        )
    } else {
        (
            "vertex",
            std::mem::size_of::<SceneVertex>() as u64,
            &STANDARD_ATTRS,
        )
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(match (transparent, compact) {
            (false, false) => "Drawen CubeX scene pipeline",
            (false, true) => "Drawen CubeX compact scene pipeline",
            (true, false) => "Drawen CubeX transparent scene pipeline",
            (true, true) => "Drawen CubeX compact transparent scene pipeline",
        }),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(entry_point),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            // Culling is decided in the fragment shader so double-sided
            // materials share the same pipeline.
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: SCENE_DEPTH_FORMAT,
            depth_write_enabled: Some(!transparent),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: sample_count,
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: transparent.then_some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Unlit depth-tested 3D line-list pipeline for axes, grids, bounds, and
/// wireframes.
#[cfg(feature = "cubex")]
fn create_scene_line_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    bind_group_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Drawen CubeX scene line pipeline layout"),
        bind_group_layouts: &[Some(bind_group_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Drawen CubeX scene line pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<SceneLineVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4],
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::LineList,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: SCENE_DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: sample_count,
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Fullscreen gradient pipeline drawn before scene geometry. Depth writes stay
/// off and the compare always passes, so geometry renders over it unchanged.
#[cfg(feature = "cubex")]
fn create_scene_background_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    bind_group_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Drawen CubeX background pipeline layout"),
        bind_group_layouts: &[Some(bind_group_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Drawen CubeX background pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: SCENE_DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: sample_count,
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(feature = "cubex")]
fn create_scene_shadow_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Drawen CubeX shadow bind group layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    multisampled: false,
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    sample_type: wgpu::TextureSampleType::Depth,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                count: None,
            },
        ],
    })
}

/// Depth-only pipeline for the directional shadow pass. Both faces write
/// depth, matching the CPU shadow rasterizer; the receiver-side bias in the
/// main shader handles self-shadowing.
#[cfg(feature = "cubex")]
fn create_scene_shadow_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    bind_group_layout: &wgpu::BindGroupLayout,
    compact: bool,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Drawen CubeX shadow pipeline layout"),
        bind_group_layouts: &[Some(bind_group_layout)],
        immediate_size: 0,
    });
    let array_stride = if compact {
        std::mem::size_of::<CompactSceneVertex>() as u64
    } else {
        std::mem::size_of::<SceneVertex>() as u64
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if compact {
            "Drawen CubeX compact shadow pipeline"
        } else {
            "Drawen CubeX shadow pipeline"
        }),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x3],
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: SCENE_DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: None,
        multiview_mask: None,
        cache: None,
    })
}

/// The shared directional shadow map array (up to `SCENE_MAX_SHADOW_CASCADES`
/// layers). Scenes render their shadow cascades and main pass sequentially, so
/// one texture array serves every scene in a frame.
#[cfg(feature = "cubex")]
struct SceneShadowTarget {
    _texture: wgpu::Texture,
    layer_views: Vec<wgpu::TextureView>,
    bind_group: wgpu::BindGroup,
    byte_count: usize,
}

#[cfg(feature = "cubex")]
fn create_scene_shadow_target(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
) -> SceneShadowTarget {
    let size = cubex::SHADOW_MAP_SIZE;
    #[allow(clippy::cast_possible_truncation)]
    let layers = SCENE_MAX_SHADOW_CASCADES as u32;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Drawen CubeX shadow map"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: layers,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: SCENE_DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let layer_views = (0..layers)
        .map(|layer| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("Drawen CubeX shadow cascade layer"),
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: layer,
                array_layer_count: Some(1),
                ..Default::default()
            })
        })
        .collect();
    let array_view = texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some("Drawen CubeX shadow map array"),
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        base_array_layer: 0,
        array_layer_count: Some(layers),
        ..Default::default()
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Drawen CubeX shadow map"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&array_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&create_scene_shadow_sampler(device)),
            },
        ],
    });
    SceneShadowTarget {
        _texture: texture,
        layer_views,
        bind_group,
        byte_count: size as usize * size as usize * 4 * layers as usize,
    }
}

/// A 1x1 depth texture array cleared to the far plane, bound when a scene has
/// no shadow pass so the main pipeline always sees a valid depth binding.
#[cfg(feature = "cubex")]
fn create_default_scene_shadow(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
) -> wgpu::BindGroup {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Drawen CubeX default shadow"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: SCENE_DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let render_view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2),
        base_array_layer: 0,
        array_layer_count: Some(1),
        ..Default::default()
    });
    let array_view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        base_array_layer: 0,
        array_layer_count: Some(1),
        ..Default::default()
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("Drawen CubeX default shadow clear"),
    });
    {
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Drawen CubeX default shadow clear"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &render_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
    }
    queue.submit([encoder.finish()]);
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Drawen CubeX default shadow"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&array_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&create_scene_shadow_sampler(device)),
            },
        ],
    })
}

/// Nearest filtering keeps each comparison tap a single texel, so the manual
/// 2x2 PCF in the shader matches the CPU reference exactly.
#[cfg(feature = "cubex")]
fn create_scene_shadow_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("Drawen CubeX shadow sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        compare: Some(wgpu::CompareFunction::LessEqual),
        ..Default::default()
    })
}

fn create_texture_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Drawen textured quad bind group layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    multisampled: false,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

/// Allocates a square glyph atlas and its sampling bind group at `size`.
///
/// The atlas is repacked from scratch every frame, so growing it only requires
/// a fresh texture and bind group; no glyph content needs to be preserved.
fn create_text_atlas(
    device: &wgpu::Device,
    bind_group_layout: &wgpu::BindGroupLayout,
    size: u32,
) -> (wgpu::Texture, wgpu::BindGroup) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Drawen glyph atlas"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("Drawen glyph atlas sampler"),
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        ..Default::default()
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Drawen glyph atlas bind group"),
        layout: bind_group_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    (texture, bind_group)
}

fn create_text_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    bind_group_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Drawen text pipeline layout"),
        bind_group_layouts: &[Some(bind_group_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Drawen text pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<TextInstance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![
                    0 => Float32x2,
                    1 => Float32x4,
                    2 => Float32x4,
                    3 => Float32x4,
                ],
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn create_texture_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    bind_group_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    create_instanced_textured_pipeline(
        device,
        shader,
        format,
        bind_group_layout,
        "external texture",
    )
}

fn create_image_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    bind_group_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    create_instanced_textured_pipeline(device, shader, format, bind_group_layout, "raster image")
}

fn create_instanced_textured_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    bind_group_layout: &wgpu::BindGroupLayout,
    kind: &str,
) -> wgpu::RenderPipeline {
    let pipeline_label = format!("Drawen {kind} pipeline");
    let layout_label = format!("Drawen {kind} pipeline layout");
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(&layout_label),
        bind_group_layouts: &[Some(bind_group_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(&pipeline_label),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<TextInstance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![
                    0 => Float32x2,
                    1 => Float32x4,
                    2 => Float32x4,
                    3 => Float32x4
                ],
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..wgpu::PrimitiveState::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn create_gradient_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    bind_group_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Drawen gradient pipeline layout"),
        bind_group_layouts: &[Some(bind_group_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Drawen gradient pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<GradientInstance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![
                    0 => Float32x2,
                    1 => Float32x4,
                    2 => Float32x2,
                    3 => Float32x4,
                    4 => Float32,
                    5 => Float32x4,
                    6 => Float32x4,
                    7 => Float32,
                ],
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(feature = "cubex")]
fn create_textured_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    bind_group_layout: &wgpu::BindGroupLayout,
    kind: &str,
) -> wgpu::RenderPipeline {
    let pipeline_label = format!("Drawen {kind} pipeline");
    let layout_label = format!("Drawen {kind} pipeline layout");
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(&layout_label),
        bind_group_layouts: &[Some(bind_group_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(&pipeline_label),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<TextVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4],
            })],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn raster_image_fits_device(image: &RasterImage, limit: u32) -> bool {
    image.width() <= limit && image.height() <= limit
}

/// Uploads `values` into a persistent vertex buffer, growing it when needed.
///
/// Allocating a fresh buffer per batch per frame churns GPU memory and driver
/// staging allocations for as long as the UI animates. Reusing one buffer per
/// batch keeps the allocation count flat: a steady frame only writes bytes.
fn upload_vertices<T: Pod>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    slot: &mut Option<VertexUpload>,
    label: &str,
    values: &[T],
) {
    let bytes = bytemuck::cast_slice(values);
    let needs_growth = slot
        .as_ref()
        .is_none_or(|upload| upload.capacity < bytes.len());
    if needs_growth {
        let capacity = vertex_buffer_capacity(bytes.len());
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: capacity as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        *slot = Some(VertexUpload { buffer, capacity });
    }
    let upload = slot.as_mut().expect("vertex buffer was just ensured");
    queue.write_buffer(&upload.buffer, 0, bytes);
}

/// Rounds a vertex byte count up to a power-of-two capacity with a small
/// floor, so a slowly growing batch does not reallocate on every frame.
fn vertex_buffer_capacity(needed: usize) -> usize {
    needed.max(1024).next_power_of_two()
}

/// Uploads raw bytes into a persistent buffer, growing it when needed.
///
/// Returns whether the buffer was reallocated, so callers can rebuild any bind
/// group that references it.
#[cfg(feature = "cubex")]
fn upload_bytes(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    slot: &mut Option<VertexUpload>,
    label: &str,
    usage: wgpu::BufferUsages,
    bytes: &[u8],
) -> bool {
    let needed = bytes.len().max(4);
    let needs_growth = slot.as_ref().is_none_or(|upload| upload.capacity < needed);
    if needs_growth {
        let capacity = vertex_buffer_capacity(needed);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: capacity as u64,
            usage,
            mapped_at_creation: false,
        });
        *slot = Some(VertexUpload { buffer, capacity });
    }
    if !bytes.is_empty() {
        let upload = slot.as_mut().expect("buffer was just ensured");
        queue.write_buffer(&upload.buffer, 0, bytes);
    }
    needs_growth
}

#[cfg(feature = "cubex")]
fn scene_globals(
    scene: &cubex::Scene,
    camera: cubex::Camera,
    width: u32,
    height: u32,
    cascades: &[cubex::ShadowCascade],
) -> SceneGlobals {
    let aspect = u32_to_f32(width) / u32_to_f32(height);
    let view = camera.view_matrix();
    let view_projection = camera.view_projection(aspect);
    let inv_view_projection = view_projection.inverse().unwrap_or(cubex::Mat4::IDENTITY);
    let ambient = scene.ambient();
    let position = camera.position();
    let mut directional = [[0.0; 4]; SCENE_MAX_LIGHTS * 2];
    let mut directional_count = 0;
    for light in scene.lights().iter().take(SCENE_MAX_LIGHTS) {
        let direction = light.direction();
        let color = light.color();
        directional[directional_count * 2] =
            [direction.x, direction.y, direction.z, light.intensity()];
        directional[directional_count * 2 + 1] = [color.red, color.green, color.blue, 0.0];
        directional_count += 1;
    }
    let mut point = [[0.0; 4]; SCENE_MAX_POINT_LIGHTS * 2];
    let mut point_count = 0;
    for light in scene.point_lights().iter().take(SCENE_MAX_POINT_LIGHTS) {
        let position = light.position();
        let color = light.color();
        point[point_count * 2] = [position.x, position.y, position.z, light.range()];
        point[point_count * 2 + 1] = [color.red, color.green, color.blue, light.intensity()];
        point_count += 1;
    }
    let mut spot = [[0.0; 4]; SCENE_MAX_SPOT_LIGHTS * 4];
    let mut spot_count = 0;
    for light in scene.spot_lights().iter().take(SCENE_MAX_SPOT_LIGHTS) {
        let position = light.position();
        let direction = light.direction();
        let color = light.color();
        spot[spot_count * 4] = [position.x, position.y, position.z, light.range()];
        spot[spot_count * 4 + 1] = [
            direction.x,
            direction.y,
            direction.z,
            light.inner_angle().cos(),
        ];
        spot[spot_count * 4 + 2] = [color.red, color.green, color.blue, light.intensity()];
        spot[spot_count * 4 + 3] = [light.outer_angle().cos(), 0.0, 0.0, 0.0];
        spot_count += 1;
    }
    let mut light_view_projection = [mat4_columns(cubex::Mat4::IDENTITY); SCENE_MAX_SHADOW_CASCADES];
    let mut cascade_splits = [f32::MAX; 4];
    let cascade_count = cascades.len().min(SCENE_MAX_SHADOW_CASCADES);
    for (idx, cascade) in cascades.iter().take(cascade_count).enumerate() {
        light_view_projection[idx] = mat4_columns(cascade.view_projection);
        cascade_splits[idx] = if cascade.split_depth.is_finite() {
            cascade.split_depth
        } else {
            f32::MAX
        };
    }
    let (fog_color, fog_params) = match scene.fog() {
        Some(fog) => {
            let color = fog.color();
            let params = match fog.mode() {
                cubex::FogMode::Linear { start, end } => [1.0, start, end, 0.0],
                cubex::FogMode::Exponential { density } => [2.0, 0.0, 0.0, density],
            };
            ([color.red, color.green, color.blue, color.alpha], params)
        }
        None => ([0.0; 4], [0.0; 4]),
    };
    let (sky, horizon) = scene
        .background_gradient()
        .unwrap_or((scene.background(), scene.background()));
    SceneGlobals {
        view_projection: mat4_columns(view_projection),
        view: mat4_columns(view),
        inv_view_projection: mat4_columns(inv_view_projection),
        light_view_projection,
        cascade_splits,
        camera_position: [position.x, position.y, position.z, scene.time()],
        ambient: [ambient.red, ambient.green, ambient.blue, ambient.alpha],
        fog_color,
        sky: [sky.red, sky.green, sky.blue, sky.alpha],
        horizon: [horizon.red, horizon.green, horizon.blue, horizon.alpha],
        fog_params,
        counts: [
            u32_to_f32(u32::try_from(directional_count).unwrap_or(0)),
            u32_to_f32(u32::try_from(point_count).unwrap_or(0)),
            u32_to_f32(u32::try_from(spot_count).unwrap_or(0)),
            u32_to_f32(u32::try_from(cascade_count).unwrap_or(0)),
        ],
        directional,
        point,
        spot,
    }
}

#[cfg(feature = "cubex")]
fn mat4_columns(matrix: cubex::Mat4) -> [[f32; 4]; 4] {
    core::array::from_fn(|index| {
        let column = matrix.col(index);
        [column.x, column.y, column.z, column.w]
    })
}

#[cfg(feature = "cubex")]
fn vec3_column(vector: cubex::Vec3) -> [f32; 4] {
    [vector.x, vector.y, vector.z, 0.0]
}

#[cfg(feature = "cubex")]
fn align_up(value: u32, alignment: u32) -> u32 {
    if alignment == 0 {
        return value;
    }
    value.div_ceil(alignment) * alignment
}

/// Opens a backdrop pass over `view`. Scratch passes clear instead of loading
/// stale VRAM contents on tile-based GPUs; the composite pass loads the
/// parent's existing pixels.
fn begin_backdrop_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    label: &'static str,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}

fn set_subtarget_viewport(pass: &mut wgpu::RenderPass<'_>, width: u32, height: u32) {
    pass.set_viewport(0.0, 0.0, u32_to_f32(width), u32_to_f32(height), 0.0, 1.0);
    pass.set_scissor_rect(0, 0, width, height);
}

fn draw_in_damage(
    pass: &mut wgpu::RenderPass<'_>,
    current: &mut Option<Scissor>,
    scissor: Scissor,
    damage_regions: &[(Rect, Scissor)],
    vertices: Range<u32>,
    instances: Range<u32>,
) {
    if damage_regions.is_empty() {
        set_scissor(pass, current, scissor);
        pass.draw(vertices, instances);
        return;
    }
    for &(_, damage_scissor) in damage_regions {
        let clipped = scissor.intersect(damage_scissor);
        if !clipped.is_empty() {
            set_scissor(pass, current, clipped);
            pass.draw(vertices.clone(), instances.clone());
        }
    }
}

fn set_scissor(pass: &mut wgpu::RenderPass<'_>, current: &mut Option<Scissor>, scissor: Scissor) {
    if *current == Some(scissor) {
        return;
    }
    pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
    *current = Some(scissor);
}

fn validate_rect(rect: Rect) -> Result<(), GpuRendererError> {
    if rect.origin.x.is_finite()
        && rect.origin.y.is_finite()
        && rect.size.width().is_finite()
        && rect.size.height().is_finite()
    {
        Ok(())
    } else {
        Err(GpuRendererError::NonFiniteGeometry)
    }
}

fn validate_corners(corners: ShapeCorners) -> Result<(), GpuRendererError> {
    let radii = corners.radii;
    let radii_valid = [
        radii.top_left,
        radii.top_right,
        radii.bottom_right,
        radii.bottom_left,
    ]
    .iter()
    .all(|radius| radius.is_finite() && *radius >= 0.0);
    (radii_valid && corners.squircle.is_finite() && corners.squircle >= 2.0)
        .then_some(())
        .ok_or(GpuRendererError::NonFiniteGeometry)
}

fn validate_stroke_width(width: f32) -> Result<(), GpuRendererError> {
    (width.is_finite() && width >= 0.0)
        .then_some(())
        .ok_or(GpuRendererError::NonFiniteGeometry)
}

fn validate_blur(blur: f32) -> Result<(), GpuRendererError> {
    (blur.is_finite() && blur >= 0.0)
        .then_some(())
        .ok_or(GpuRendererError::NonFiniteGeometry)
}

fn validate_color(color: Color) -> Result<(), GpuRendererError> {
    (color.red.is_finite()
        && color.green.is_finite()
        && color.blue.is_finite()
        && color.alpha.is_finite())
    .then_some(())
    .ok_or(GpuRendererError::NonFiniteGeometry)
}

#[cfg(feature = "cubex")]
fn logical_to_pixel(value: f32, scale_factor: f32) -> Result<u32, GpuRendererError> {
    if !value.is_finite() || value < 0.0 {
        return Err(GpuRendererError::NonFiniteGeometry);
    }
    let value = (value * scale_factor).ceil();
    if !value.is_finite() || value >= 4_294_967_296.0 {
        return Err(GpuRendererError::NonFiniteGeometry);
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok(value as u32)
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
#[cfg(test)]
fn compose_text_bitmap(
    layout: &TextLayout,
    scale_factor: f32,
    width: u32,
    height: u32,
    offset_x: f32,
    offset_y: f32,
) -> Result<Vec<u8>, GpuRendererError> {
    let byte_count = usize::try_from(u64::from(width) * u64::from(height) * 4)
        .map_err(|_| GpuRendererError::NonFiniteGeometry)?;
    let mut pixels = vec![0; byte_count];
    let color = layout.color();
    let color_alpha = color.alpha.clamp(0.0, 1.0);
    let color_red = component_to_u8(color.red);
    let color_green = component_to_u8(color.green);
    let color_blue = component_to_u8(color.blue);
    for run in layout.glyph_runs() {
        let raster_size = run.font_size() * scale_factor;
        if !raster_size.is_finite() || raster_size <= 0.0 {
            return Err(GpuRendererError::NonFiniteGeometry);
        }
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

#[cfg(test)]
fn coordinate_to_pixel(value: f32, limit: u32) -> Option<u32> {
    (value.is_finite() && value >= 0.0 && value < u32_to_f32(limit)).then(|| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            value.floor() as u32
        }
    })
}

#[cfg(test)]
fn component_to_u8(value: f32) -> u8 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        (value.clamp(0.0, 1.0) * 255.0).round() as u8
    }
}

#[cfg(test)]
fn source_over_alpha(source: f32, destination: f32) -> f32 {
    source + destination * (1.0 - source)
}

#[cfg(test)]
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

fn clamp_pixel(value: f32, limit: u32) -> u32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        value.clamp(0.0, u32_to_f32(limit)) as u32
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

    #[cfg(feature = "cubex")]
    use cubex::{
        Camera, Color as CubeColor, DirectionalLight, Material, Scene, Transform, Vec3, primitives,
    };
    use drawen_core::{Affine, Color, Point, Rect, Size};
    use drawen_render::{
        FontdueTextShaper, Gradient, GradientStop, PaintContext, RasterImage, TextStyle,
    };

    use super::{
        Clip, ClipStack, DisplayList, GlyphAtlasKey, GpuRendererError, GradientBatch,
        GradientRampCache, IMAGE_SHADER, ImageBatch, PreparedFrame, PreparedOperation, Scissor,
        TEXT_ATLAS_INITIAL_SIZE, TEXT_ATLAS_MAX_SIZE, TEXTURE_SHADER, TextAtlas,
        TextureId, TexturePool, compose_text_bitmap, quantize_subpixel, raster_image_fits_device,
        restrict_to_damage, source_over_alpha, vertex_buffer_capacity,
    };

    #[test]
    fn select_alpha_mode_prefers_premultiplied_when_transparent_with_safe_fallback() {
        let all = [
            wgpu::CompositeAlphaMode::Opaque,
            wgpu::CompositeAlphaMode::PreMultiplied,
            wgpu::CompositeAlphaMode::PostMultiplied,
        ];
        assert_eq!(
            super::select_alpha_mode(&all, true),
            wgpu::CompositeAlphaMode::PreMultiplied
        );
        assert_eq!(
            super::select_alpha_mode(&all, false),
            wgpu::CompositeAlphaMode::Opaque
        );

        let post_only = [
            wgpu::CompositeAlphaMode::Opaque,
            wgpu::CompositeAlphaMode::PostMultiplied,
        ];
        assert_eq!(
            super::select_alpha_mode(&post_only, true),
            wgpu::CompositeAlphaMode::PostMultiplied
        );

        let opaque_only = [wgpu::CompositeAlphaMode::Opaque];
        assert_eq!(
            super::select_alpha_mode(&opaque_only, true),
            wgpu::CompositeAlphaMode::Opaque
        );
    }

    #[test]
    fn wgpu_clear_color_preserves_translucent_alpha_in_premultiplied_linear_light() {
        let transparent = super::wgpu_clear_color(Color::TRANSPARENT);
        assert_eq!(transparent, wgpu::Color::TRANSPARENT);

        let translucent = super::wgpu_clear_color(Color::rgba(1.0, 1.0, 1.0, 0.5));
        assert!((translucent.a - 0.5).abs() <= 1e-6);
        assert!((translucent.r - 0.5).abs() <= 1e-6);
        assert!((translucent.g - 0.5).abs() <= 1e-6);
        assert!((translucent.b - 0.5).abs() <= 1e-6);
    }

    #[test]
    fn texture_pool_reuses_retired_textures_only_after_recycle() {
        let mut pool = TexturePool::new(1024 * 1024);
        pool.give(64, 64, 16_384, "first");
        // Same-frame reuse would corrupt draws that still sample the old pixels.
        assert!(pool.take(64, 64).is_none());
        pool.recycle();
        assert_eq!(pool.take(64, 64), Some("first"));
        assert!(pool.take(64, 64).is_none());
        assert_eq!(pool.bytes(), 0);
    }

    #[test]
    fn texture_pool_matches_dimensions_and_trims_over_budget() {
        let mut pool = TexturePool::new(32_768);
        pool.give(64, 64, 16_384, "a");
        pool.give(32, 32, 4096, "b");
        pool.recycle();
        assert!(pool.take(128, 128).is_none());
        assert_eq!(pool.take(32, 32), Some("b"));

        // Retiring beyond the budget drops the oldest reusable texture first.
        pool.give(64, 64, 16_384, "c");
        pool.give(64, 64, 16_384, "d");
        pool.recycle();
        assert!(pool.bytes() <= 32_768);
        assert_eq!(pool.take(64, 64), Some("c"));
        assert_eq!(pool.take(64, 64), Some("d"));
        assert_eq!(pool.bytes(), 0);
    }

    fn atlas_key(id: u64) -> GlyphAtlasKey {
        (id, 0, 0, 0)
    }

    #[test]
    fn atlas_reuses_resident_pixels_for_repeated_keys() {
        let mut atlas = TextAtlas::new(TEXT_ATLAS_INITIAL_SIZE);
        atlas.begin_frame();
        let first = atlas.place(atlas_key(1), 100, 40).expect("bitmap fits");
        assert_eq!(first, (0, 0, true));

        atlas.begin_frame();
        let second = atlas.place(atlas_key(1), 100, 40).expect("resident hit");
        assert_eq!(second, (0, 0, false));
        // The same key drawn twice in one frame also uploads only once.
        let third = atlas.place(atlas_key(1), 100, 40).expect("same-frame hit");
        assert_eq!(third, (0, 0, false));
        assert_eq!(atlas.uploads, 1);
        assert_eq!(atlas.hits, 2);
        assert_eq!(atlas.evictions, 0);
    }

    #[test]
    fn atlas_shelf_packs_distinct_bitmaps_without_overlap() {
        let mut atlas = TextAtlas::new(TEXT_ATLAS_INITIAL_SIZE);
        atlas.begin_frame();
        let mut spots = Vec::new();
        for id in 0..25 {
            spots.push(
                atlas
                    .place(atlas_key(id), 100, 100)
                    .expect("25 tiles fit 512"),
            );
        }
        assert_eq!(spots[0].0, 0);
        assert_eq!(spots[0].1, 0);
        assert_eq!(spots[5].0, 0);
        assert_eq!(spots[5].1, 100);
        assert!(spots.iter().all(|&(_, _, upload)| upload));
        // Every placement is hot this frame, so a 26th tile cannot evict any
        // of them and reports that the atlas must grow.
        assert!(atlas.place(atlas_key(25), 100, 100).is_none());
        // A single bitmap wider than the maximum atlas can never fit.
        let mut max = TextAtlas::new(TEXT_ATLAS_MAX_SIZE);
        max.begin_frame();
        assert!(
            max.place(atlas_key(0), TEXT_ATLAS_MAX_SIZE + 1, 10)
                .is_none()
        );
    }

    #[test]
    fn atlas_evicts_cold_placements_to_fit_new_text() {
        let mut atlas = TextAtlas::new(TEXT_ATLAS_INITIAL_SIZE);
        atlas.begin_frame();
        for id in 0..25 {
            atlas.place(atlas_key(id), 100, 100).expect("tile fits");
        }
        atlas.begin_frame();
        // A full-atlas bitmap needs every old placement gone; eviction must
        // reclaim the whole shelf, not strand its consumed tail.
        let spot = atlas
            .place(
                atlas_key(100),
                TEXT_ATLAS_INITIAL_SIZE,
                TEXT_ATLAS_INITIAL_SIZE,
            )
            .expect("eviction makes room");
        assert_eq!(spot, (0, 0, true));
        assert_eq!(atlas.evictions, 25);
        assert_eq!(atlas.entries.len(), 1);
    }

    #[test]
    fn atlas_never_evicts_placements_drawn_this_frame() {
        let mut atlas = TextAtlas::new(TEXT_ATLAS_INITIAL_SIZE);
        atlas.begin_frame();
        for id in 0..25 {
            atlas.place(atlas_key(id), 100, 100).expect("tile fits");
        }
        // Overwriting a hot placement would corrupt a draw already recorded
        // in this frame, so the atlas refuses instead of evicting it.
        assert!(atlas.place(atlas_key(100), 200, 200).is_none());
        assert_eq!(atlas.evictions, 0);
        assert_eq!(atlas.entries.len(), 25);
    }

    #[test]
    fn atlas_merges_adjacent_holes_for_larger_bitmaps() {
        let mut atlas = TextAtlas::new(TEXT_ATLAS_INITIAL_SIZE);
        atlas.begin_frame();
        for id in 0..25 {
            atlas.place(atlas_key(id), 100, 100).expect("tile fits");
        }
        atlas.begin_frame();
        // Keep the last tile hot so the allocator cannot reset wholesale.
        atlas
            .place(atlas_key(24), 100, 100)
            .expect("tile stays hot");
        // The two coldest neighbours are evicted and their holes merge into
        // one 200×100 rectangle for the wider bitmap.
        let spot = atlas
            .place(atlas_key(25), 200, 100)
            .expect("merged hole fits the wider bitmap");
        assert_eq!(spot, (0, 0, true));
        assert_eq!(atlas.evictions, 2);
        assert_eq!(atlas.entries.len(), 24);
    }

    #[test]
    fn vertex_buffer_capacity_grows_with_headroom() {
        // A steady batch keeps its capacity; growth rounds up so the next
        // slightly larger frame does not reallocate again.
        assert_eq!(vertex_buffer_capacity(0), 1024);
        assert_eq!(vertex_buffer_capacity(6 * 52), 1024);
        assert_eq!(vertex_buffer_capacity(1024), 1024);
        assert_eq!(vertex_buffer_capacity(1025), 2048);
        assert_eq!(vertex_buffer_capacity(100_000), 131_072);
    }

    #[test]
    fn raster_image_shader_treats_pixels_as_straight_rgba() {
        // RasterImage is unpremultiplied sRGBA, while browser surfaces are
        // premultiplied. Keep the two shaders from collapsing back into one.
        assert!(IMAGE_SHADER.contains("srgb_to_linear(sample.rgb) * alpha"));
        assert!(!IMAGE_SHADER.contains("sample.rgb / alpha"));
        assert!(TEXTURE_SHADER.contains("sample.rgb / alpha"));
    }

    #[test]
    fn composes_overlapping_glyph_coverage_with_source_over_alpha() {
        let alpha = source_over_alpha(0.5, 0.5);

        assert!((alpha - 0.75).abs() < f32::EPSILON);
    }

    #[test]
    fn composes_subpixel_coverage_one_to_one_without_resampling() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let layout = shaper.layout("T", &TextStyle::new(16.0, Color::WHITE), None);
        let scale = 1.5;
        let pixels = compose_text_bitmap(&layout, scale, 48, 48, 0.0, 0.0)
            .expect("a small text layout composes");

        // Every painted alpha must be an exact coverage byte of the placed
        // subpixel raster: area resampling would invent intermediate values.
        let mut expected = std::collections::HashSet::new();
        for run in layout.glyph_runs() {
            let raster_size = run.font_size() * scale;
            for glyph in run.glyphs() {
                let pen = glyph.pen();
                let (_, phase_x) = quantize_subpixel(pen.x * scale);
                let (_, phase_y) = quantize_subpixel(pen.y * scale);
                let bitmap = run.font().rasterize_cached_subpixel(
                    glyph.glyph_id(),
                    raster_size,
                    phase_x,
                    phase_y,
                );
                expected.extend(bitmap.coverage().iter().copied().filter(|&value| value > 0));
            }
        }
        let mut painted = 0;
        for pixel in pixels.as_chunks::<4>().0 {
            if pixel[3] > 0 {
                painted += 1;
                assert!(
                    expected.contains(&pixel[3]),
                    "resampled alpha {} is not a raster coverage byte",
                    pixel[3]
                );
                assert_eq!([pixel[0], pixel[1], pixel[2]], [255, 255, 255]);
            }
        }
        assert!(painted > 0, "the glyph must paint something");
    }

    #[test]
    fn records_external_texture_geometry() {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).draw_texture(
            TextureId::new(1),
            Rect::new(
                Point::new(2.0, 3.0),
                Size::new(10.0, 20.0).expect("valid test size"),
            ),
        );
        let mut frame = PreparedFrame::new(100, 100, 1.0);

        frame.record(&list, None).expect("valid display list");

        assert_eq!(frame.textures.len(), 1);
        assert_eq!(frame.texture_vertices.len(), 1);
    }

    #[test]
    fn records_layer_opacity_into_every_draw_kind() {
        let rect = Rect::new(Point::ZERO, Size::new(10.0, 10.0).expect("valid size"));
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "T",
            &TextStyle::new(16.0, Color::WHITE),
            None,
        );
        let image = RasterImage::new(1, 1, vec![255, 255, 255, 255]).expect("valid image");
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.with_opacity(0.5, |paint| {
                paint.fill_rect(rect, Color::BLACK);
                paint.fill_gradient(rect, test_gradient(90.0));
                paint.draw_text(layout, Point::ZERO);
                paint.draw_image(image, rect);
                paint.draw_texture(TextureId::new(1), rect);
            });
            // The scope ended: this fill records at full alpha again.
            paint.fill_rect(rect, Color::BLACK);
        }
        let mut frame = PreparedFrame::new(100, 100, 1.0);

        frame.record(&list, None).expect("valid display list");

        assert!((frame.shape_vertices[0].color[3] - 0.5).abs() < f32::EPSILON);
        assert!((frame.shape_vertices[1].color[3] - 1.0).abs() < f32::EPSILON);
        assert!((frame.gradient_instances[0].opacity - 0.5).abs() < f32::EPSILON);
        assert!((frame.texts[0].tint[3] - 0.5).abs() < f32::EPSILON);
        assert!((frame.image_instances[0].tint[3] - 0.5).abs() < f32::EPSILON);
        assert!((frame.texture_vertices[0].tint[3] - 0.5).abs() < f32::EPSILON);
        assert_eq!(frame.opacities.len(), 0);
        assert!((frame.state.opacity - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn layer_opacity_nests_multiplicatively_and_save_restore_isolates_it() {
        let rect = Rect::new(Point::ZERO, Size::new(10.0, 10.0).expect("valid size"));
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.push_opacity(0.5);
            paint.push_opacity(0.5);
            paint.fill_rect(rect, Color::BLACK);
            paint.pop_opacity();
            paint.fill_rect(rect, Color::BLACK);
            paint.save();
            paint.push_opacity(0.5);
            paint.restore();
            paint.fill_rect(rect, Color::BLACK);
            // Zero opacity emits no fill vertices at all.
            paint.push_opacity(0.0);
            paint.fill_rect(rect, Color::BLACK);
            paint.pop_opacity();
            paint.pop_opacity();
        }
        let mut frame = PreparedFrame::new(100, 100, 1.0);

        frame.record(&list, None).expect("valid display list");

        assert_eq!(frame.shape_vertices.len(), 3);
        assert!((frame.shape_vertices[0].color[3] - 0.25).abs() < f32::EPSILON);
        assert!((frame.shape_vertices[1].color[3] - 0.5).abs() < f32::EPSILON);
        assert!((frame.shape_vertices[2].color[3] - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn reports_unmatched_and_non_finite_layer_opacity() {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).pop_opacity();
        let mut frame = PreparedFrame::new(100, 100, 1.0);
        assert_eq!(
            frame.record(&list, None),
            Err(GpuRendererError::UnmatchedOpacityPop)
        );

        let mut list = DisplayList::new();
        PaintContext::new(&mut list).push_opacity(f32::NAN);
        assert_eq!(
            frame.record(&list, None),
            Err(GpuRendererError::NonFiniteGeometry)
        );
    }

    #[test]
    fn square_opaque_layer_records_a_plain_clip() {
        let bounds = Rect::new(
            Point::new(10.0, 10.0),
            Size::new(20.0, 20.0).expect("valid size"),
        );
        let full = Rect::new(Point::ZERO, Size::new(100.0, 100.0).expect("valid size"));
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.with_layer(bounds, 0.0, 1.0, |paint| {
                paint.fill_rect(full, Color::BLACK);
            });
            paint.fill_rect(full, Color::WHITE);
        }
        let mut frame = PreparedFrame::new(100, 100, 1.0);

        frame.record(&list, None).expect("valid display list");

        // No offscreen target, no composite, no operations beyond the draws.
        assert!(frame.operations.iter().all(|operation| !matches!(
            operation,
            PreparedOperation::BeginLayer(_) | PreparedOperation::EndLayer(_)
        )));
        assert_eq!(frame.layers.len(), 1);
        assert!(!frame.layers[0].offscreen);
        assert!(frame.layer_vertices.is_empty());
        let PreparedOperation::Shape(inner) = &frame.operations[0] else {
            panic!("first draw should be a shape");
        };
        assert_eq!(
            inner.scissor,
            Scissor::from_rect(bounds, Affine::IDENTITY, 1.0, 100, 100)
        );
        let PreparedOperation::Shape(outer) = &frame.operations[1] else {
            panic!("second draw should be a shape");
        };
        assert_eq!(outer.scissor, Scissor::full(100, 100));
        assert_eq!(frame.state.clips.len(), 0);
    }

    #[test]
    fn rounded_layer_retargets_recording_and_composites_once() {
        let bounds = Rect::new(
            Point::new(10.0, 10.0),
            Size::new(20.0, 20.0).expect("valid size"),
        );
        let full = Rect::new(Point::ZERO, Size::new(100.0, 100.0).expect("valid size"));
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).with_layer(bounds, 4.0, 0.5, |paint| {
            paint.fill_rect(full, Color::WHITE);
            paint.fill_rect(full, Color::WHITE);
        });
        let mut frame = PreparedFrame::new(100, 100, 1.0);

        frame.record(&list, None).expect("valid display list");

        assert!(matches!(
            frame.operations[0],
            PreparedOperation::BeginLayer(0)
        ));
        // Adjacent shapes with one scissor merge into a single draw.
        assert!(matches!(frame.operations[1], PreparedOperation::Shape(_)));
        assert!(matches!(
            frame.operations[2],
            PreparedOperation::EndLayer(0)
        ));
        assert_eq!(frame.operations.len(), 3);
        assert_eq!(frame.shape_vertices.len(), 2);
        let layer = &frame.layers[0];
        assert!(layer.offscreen && !layer.culled);
        assert_eq!(layer.origin, (10, 10));
        assert_eq!((layer.width, layer.height), (20, 20));
        // Content records at full alpha into the layer's own pixel grid: the
        // origin translation moves (0,0) to (-10,-10) in a 20x20 target.
        assert!((frame.shape_vertices[0].color[3] - 1.0).abs() < f32::EPSILON);
        assert_eq!(frame.shape_vertices[0].ndc_origin, [-2.0, 2.0]);
        // The composite fades the composed group once, in the parent's NDC
        // space, sampling the layer one-to-one.
        assert_eq!(frame.layer_vertices.len(), 1);
        let first = frame.layer_vertices[0];
        assert!((first.opacity - 0.5).abs() < f32::EPSILON);
        assert_eq!(first.ndc_origin, [-0.8, 0.8]);
        assert_eq!(first.uv_origin, [0.0, 0.0]);
        assert_eq!(
            [
                first.uv_origin[0] + first.uv_basis[0] + first.uv_basis[2],
                first.uv_origin[1] + first.uv_basis[1] + first.uv_basis[3],
            ],
            [1.0, 1.0]
        );
        assert_eq!(first.radii, [4.0, 4.0, 4.0, 4.0]);
        assert_eq!(layer.composite_vertices, 0..1);
        // The parent state is restored exactly.
        assert_eq!(frame.target_width, 100);
        assert_eq!(frame.target_height, 100);
        assert_eq!(frame.state.clips.len(), 0);
        assert!((frame.state.opacity - 1.0).abs() < f32::EPSILON);
        assert_eq!(frame.state.transform, Affine::IDENTITY);
    }

    #[test]
    fn nested_layers_fade_once_per_level() {
        let outer = Rect::new(Point::ZERO, Size::new(40.0, 40.0).expect("valid size"));
        let inner = Rect::new(
            Point::new(10.0, 10.0),
            Size::new(20.0, 20.0).expect("valid size"),
        );
        let full = Rect::new(Point::ZERO, Size::new(100.0, 100.0).expect("valid size"));
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.push_opacity(0.5);
            paint.with_layer(outer, 0.0, 0.5, |paint| {
                paint.with_layer(inner, 4.0, 0.5, |paint| {
                    paint.fill_rect(full, Color::WHITE);
                });
            });
            paint.pop_opacity();
        }
        let mut frame = PreparedFrame::new(100, 100, 1.0);

        frame.record(&list, None).expect("valid display list");

        assert!(matches!(
            frame.operations[0],
            PreparedOperation::BeginLayer(0)
        ));
        assert!(matches!(
            frame.operations[1],
            PreparedOperation::BeginLayer(1)
        ));
        assert!(matches!(frame.operations[2], PreparedOperation::Shape(_)));
        assert!(matches!(
            frame.operations[3],
            PreparedOperation::EndLayer(1)
        ));
        assert!(matches!(
            frame.operations[4],
            PreparedOperation::EndLayer(0)
        ));
        // The inner layer's origin is relative to the outer layer's grid.
        assert_eq!(frame.layers[1].origin, (10, 10));
        assert_eq!((frame.layers[1].width, frame.layers[1].height), (20, 20));
        // Each composite carries only its own fade times the opacity in
        // effect at its push; the nesting multiplies them on the GPU.
        assert!((frame.layer_vertices[0].opacity - 0.5).abs() < f32::EPSILON);
        assert!((frame.layer_vertices[1].opacity - 0.25).abs() < f32::EPSILON);
        assert!((frame.shape_vertices[0].color[3] - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn culled_layers_run_state_commands_but_no_draws() {
        let bounds = Rect::new(Point::ZERO, Size::new(8.0, 8.0).expect("valid size"));
        let full = Rect::new(Point::ZERO, Size::new(100.0, 100.0).expect("valid size"));
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            // Zero opacity, an off-frame rectangle, and a culled parent all
            // skip draws while keeping the command stream balanced.
            paint.push_layer(bounds, 4.0, 0.0);
            paint.fill_rect(full, Color::WHITE);
            paint.pop_layer();
            paint.push_layer(
                Rect::new(
                    Point::new(200.0, 200.0),
                    Size::new(10.0, 10.0).expect("valid size"),
                ),
                4.0,
                0.5,
            );
            paint.fill_rect(full, Color::WHITE);
            paint.pop_layer();
            paint.push_layer(bounds, 4.0, 0.0);
            paint.with_layer(bounds, 4.0, 0.5, |paint| {
                paint.fill_rect(full, Color::WHITE);
            });
            paint.pop_layer();
        }
        let mut frame = PreparedFrame::new(100, 100, 1.0);

        frame.record(&list, None).expect("valid display list");

        assert!(frame.operations.is_empty());
        assert!(frame.shape_vertices.is_empty());
        assert!(frame.layer_vertices.is_empty());
        assert!(frame.layers.iter().all(|layer| layer.culled));

        // A state imbalance inside a culled layer still surfaces.
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.push_layer(bounds, 4.0, 0.0);
            paint.save();
            paint.pop_layer();
        }
        assert_eq!(
            frame.record(&list, None),
            Err(GpuRendererError::UnmatchedSave)
        );
    }

    #[test]
    fn reports_unmatched_and_invalid_layers() {
        let bounds = Rect::new(Point::ZERO, Size::new(8.0, 8.0).expect("valid size"));
        let mut frame = PreparedFrame::new(100, 100, 1.0);

        let mut list = DisplayList::new();
        PaintContext::new(&mut list).pop_layer();
        assert_eq!(
            frame.record(&list, None),
            Err(GpuRendererError::UnmatchedLayerPop)
        );

        let mut list = DisplayList::new();
        PaintContext::new(&mut list).push_layer(bounds, 4.0, 0.5);
        assert_eq!(
            frame.record(&list, None),
            Err(GpuRendererError::UnmatchedLayerPush)
        );

        let mut list = DisplayList::new();
        PaintContext::new(&mut list).push_layer(bounds, 4.0, f32::NAN);
        assert_eq!(
            frame.record(&list, None),
            Err(GpuRendererError::NonFiniteGeometry)
        );

        let mut list = DisplayList::new();
        PaintContext::new(&mut list).with_layer(bounds, 4.0, 0.5, |_| {});
        frame.max_texture_dimension_2d = 4;
        assert_eq!(
            frame.record(&list, None),
            Err(GpuRendererError::LayerTooLarge)
        );
    }

    #[test]
    fn layer_state_is_isolated_from_the_parent() {
        let bounds = Rect::new(Point::ZERO, Size::new(8.0, 8.0).expect("valid size"));
        let full = Rect::new(Point::ZERO, Size::new(100.0, 100.0).expect("valid size"));
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.push_opacity(0.5);
            paint.save();
            paint.with_layer(bounds, 4.0, 0.5, |paint| {
                paint.transform(Affine::translate(100.0, 100.0));
                paint.push_opacity(0.25);
                paint.fill_rect(full, Color::WHITE);
            });
            // The layer's transform and opacity never leak out; the outer
            // opacity applies to the composite and to this fill alike.
            paint.fill_rect(full, Color::BLACK);
            paint.restore();
            paint.pop_opacity();
            paint.fill_rect(full, Color::BLACK);
        }
        let mut frame = PreparedFrame::new(100, 100, 1.0);

        frame.record(&list, None).expect("valid display list");

        // The inner opacity push applies inside the layer's restarted stack.
        assert!((frame.shape_vertices[0].color[3] - 0.25).abs() < f32::EPSILON);
        assert!((frame.shape_vertices[1].color[3] - 0.5).abs() < f32::EPSILON);
        assert!((frame.shape_vertices[2].color[3] - 1.0).abs() < f32::EPSILON);
        assert!((frame.layer_vertices[0].opacity - 0.25).abs() < f32::EPSILON);
        assert_eq!(frame.state.transform, Affine::IDENTITY);
        assert_eq!(frame.saved_states.len(), 0);
        assert_eq!(frame.opacities.len(), 0);
    }

    #[test]
    fn damage_clips_the_composite_not_the_layer_content() {
        let bounds = Rect::new(
            Point::new(10.0, 10.0),
            Size::new(20.0, 20.0).expect("valid size"),
        );
        let full = Rect::new(Point::ZERO, Size::new(100.0, 100.0).expect("valid size"));
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).with_layer(bounds, 4.0, 0.5, |paint| {
            paint.fill_rect(full, Color::WHITE);
        });
        let mut frame = PreparedFrame::new(100, 100, 1.0);
        // Partially overlaps `bounds` (10..30), so the layer records in full
        // and only its composite is clipped to the damage region.
        let damage = Rect::new(
            Point::new(20.0, 20.0),
            Size::new(10.0, 10.0).expect("valid size"),
        );

        frame
            .record(&list, Some(damage))
            .expect("valid display list");

        // The layer target starts cleared, so its content records in full.
        let PreparedOperation::Shape(inner) = &frame.operations[1] else {
            panic!("layer content should be a shape");
        };
        let inner_scissor = inner.scissor;
        assert_eq!(inner_scissor, Scissor::full(20, 20));
        let damage_scissor = Scissor::from_rect(damage, Affine::IDENTITY, 1.0, 100, 100);
        restrict_to_damage(
            &mut frame,
            &mut ImageBatch::default(),
            &mut GradientBatch::default(),
            damage_scissor,
        );
        let PreparedOperation::Shape(inner) = &frame.operations[1] else {
            panic!("layer content should be a shape");
        };
        assert_eq!(inner.scissor, inner_scissor);
        assert_eq!(frame.layers[0].composite_scissor, damage_scissor);

        // A damage region disjoint from `bounds` culls the offscreen layer and
        // all of its children entirely.
        let disjoint = Rect::new(
            Point::new(60.0, 60.0),
            Size::new(10.0, 10.0).expect("valid size"),
        );
        frame.reset(100, 100, 1.0);
        frame
            .record(&list, Some(disjoint))
            .expect("valid display list");
        assert!(frame.layers[0].culled);
        assert!(frame.operations.is_empty());
        assert!(frame.shape_vertices.is_empty());
        assert!(frame.layer_vertices.is_empty());
    }

    #[test]
    fn transformed_layer_bakes_origin_uv_and_translated_clips() {
        let bounds = Rect::new(
            Point::new(10.0, 10.0),
            Size::new(20.0, 20.0).expect("valid size"),
        );
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.transform(Affine::scale(2.0, 2.0));
            paint.push_clip(Rect::new(
                Point::ZERO,
                Size::new(15.0, 15.0).expect("valid size"),
            ));
            paint.with_layer(bounds, 4.0, 0.5, |paint| {
                paint.fill_rect(bounds, Color::WHITE);
            });
            paint.pop_clip();
        }
        // 200x200 physical pixels at scale 2: the layer spans logical
        // (20,20)..(60,60), physical (40,40)..(120,120).
        let mut frame = PreparedFrame::new(200, 200, 2.0);

        frame.record(&list, None).expect("valid display list");

        let layer = &frame.layers[0];
        assert_eq!(layer.origin, (40, 40));
        assert_eq!((layer.width, layer.height), (80, 80));
        // The open clip keeps its rectangle but gains the origin translation
        // after the outer transform: physical (0,0)..(60,60) shifted by
        // (-40,-40) intersects the 80x80 target as (0,0)..(20,20).
        let PreparedOperation::Shape(inner) = &frame.operations[1] else {
            panic!("layer content should be a shape");
        };
        assert_eq!(
            inner.scissor,
            Scissor {
                x: 0,
                y: 0,
                width: 20,
                height: 20,
            }
        );
        // The composite samples the layer one-to-one in parent physical
        // pixels, despite the 2x transform.
        let instance = frame.layer_vertices[0];
        assert_eq!(instance.uv_origin, [0.0, 0.0]);
        assert_eq!(
            [
                instance.uv_origin[0] + instance.uv_basis[0] + instance.uv_basis[2],
                instance.uv_origin[1] + instance.uv_basis[1] + instance.uv_basis[3],
            ],
            [1.0, 1.0]
        );
        assert_eq!(instance.ndc_origin, [-0.6, 0.6]);
    }

    #[test]
    fn reset_restores_full_opacity_and_clears_the_opacity_stack() {
        let rect = Rect::new(Point::ZERO, Size::new(10.0, 10.0).expect("valid size"));
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.push_opacity(0.5);
            paint.fill_rect(rect, Color::BLACK);
        }
        let mut frame = PreparedFrame::new(100, 100, 1.0);
        frame.record(&list, None).expect("valid display list");
        assert_eq!(frame.opacities.len(), 1);

        frame.reset(100, 100, 1.0);

        assert_eq!(frame.opacities.len(), 0);
        assert!((frame.state.opacity - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn prepared_frame_reset_keeps_capacity_and_clears_content() {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).fill_rect(
            Rect::new(Point::ZERO, Size::new(10.0, 10.0).expect("valid size")),
            Color::BLACK,
        );
        let mut frame = PreparedFrame::new(100, 100, 1.0);
        frame.record(&list, None).expect("valid display list");
        let shape_capacity = frame.shape_vertices.capacity();
        let operation_capacity = frame.operations.capacity();
        assert!(shape_capacity > 0);

        frame.reset(200, 150, 2.0);

        assert_eq!(frame.width, 200);
        assert_eq!(frame.height, 150);
        assert!((frame.scale_factor - 2.0).abs() < f32::EPSILON);
        assert_eq!(frame.shape_vertices.len(), 0);
        assert_eq!(frame.operations.len(), 0);
        // The point of the reset: every buffer keeps its allocation.
        assert_eq!(frame.shape_vertices.capacity(), shape_capacity);
        assert_eq!(frame.operations.capacity(), operation_capacity);
        frame
            .record(&DisplayList::new(), None)
            .expect("reset frame records cleanly");
    }

    #[test]
    fn prepared_frame_reset_discards_unbalanced_save_state() {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).save();
        let mut frame = PreparedFrame::new(100, 100, 1.0);
        assert!(frame.record(&list, None).is_err());

        frame.reset(100, 100, 1.0);

        frame
            .record(&DisplayList::new(), None)
            .expect("recording state is clean after reset");
    }

    #[test]
    fn batches_consecutive_shapes_with_the_same_scissor() {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(
            Rect::new(Point::ZERO, Size::new(10.0, 10.0).expect("valid size")),
            Color::BLACK,
        );
        paint.fill_rect(
            Rect::new(
                Point::new(12.0, 0.0),
                Size::new(10.0, 10.0).expect("valid size"),
            ),
            Color::WHITE,
        );
        let mut frame = PreparedFrame::new(100, 100, 1.0);

        frame.record(&list, None).expect("valid display list");

        assert_eq!(frame.shape_vertices.len(), 2);
        assert_eq!(frame.operations.len(), 1);
        let PreparedOperation::Shape(draw) = &frame.operations[0] else {
            panic!("consecutive shapes should remain one shape operation");
        };
        assert_eq!(draw.vertices, 0..2);
    }

    #[test]
    fn culls_commands_outside_the_damage_region() {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(
            Rect::new(Point::ZERO, Size::new(10.0, 10.0).expect("valid size")),
            Color::BLACK,
        );
        paint.fill_rect(
            Rect::new(
                Point::new(50.0, 50.0),
                Size::new(10.0, 10.0).expect("valid size"),
            ),
            Color::WHITE,
        );

        let mut far = PreparedFrame::new(100, 100, 1.0);
        far.record(
            &list,
            Some(Rect::new(
                Point::new(40.0, 40.0),
                Size::new(30.0, 30.0).expect("valid size"),
            )),
        )
        .expect("valid display list");
        assert_eq!(far.shape_vertices.len(), 1);
        assert_eq!(far.operations.len(), 1);

        let mut near = PreparedFrame::new(100, 100, 1.0);
        near.record(
            &list,
            Some(Rect::new(
                Point::ZERO,
                Size::new(15.0, 15.0).expect("valid size"),
            )),
        )
        .expect("valid display list");
        assert_eq!(near.shape_vertices.len(), 1);

        let mut full = PreparedFrame::new(100, 100, 1.0);
        full.record(&list, None).expect("valid display list");
        assert_eq!(full.shape_vertices.len(), 2);
    }

    #[test]
    fn culling_keeps_state_commands_balanced() {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.save();
        paint.with_clip(
            Rect::new(Point::ZERO, Size::new(10.0, 10.0).expect("valid size")),
            |paint| {
                paint.fill_rect(
                    Rect::new(Point::ZERO, Size::new(10.0, 10.0).expect("valid size")),
                    Color::BLACK,
                );
            },
        );
        paint.restore();
        let mut frame = PreparedFrame::new(100, 100, 1.0);
        frame
            .record(
                &list,
                Some(Rect::new(
                    Point::new(50.0, 50.0),
                    Size::new(10.0, 10.0).expect("valid size"),
                )),
            )
            .expect("state commands stay balanced when draws are culled");
        assert!(frame.operations.is_empty());
    }

    #[test]
    fn clip_stack_snapshots_revive_popped_clips() {
        // Saved states share the clip stack instead of copying it, so a
        // snapshot must bring back even clips popped and replaced after the
        // save, not merely truncate the current stack.
        let left = Clip {
            rect: Rect::new(Point::ZERO, Size::new(20.0, 10.0).expect("valid size")),
            transform: Affine::IDENTITY,
        };
        let right = Clip {
            rect: Rect::new(
                Point::new(20.0, 0.0),
                Size::new(20.0, 10.0).expect("valid size"),
            ),
            transform: Affine::IDENTITY,
        };
        let mut stack = ClipStack::default();
        stack.push(left);
        let snapshot = stack.clone();
        stack.pop();
        stack.push(right);

        assert_eq!(stack.len(), 1);
        assert_eq!(stack.iter().next().expect("one clip").rect, right.rect);
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot.iter().next().expect("one clip").rect, left.rect);
    }

    #[test]
    fn restore_returns_to_the_saved_clip_snapshot() {
        let left = Rect::new(Point::ZERO, Size::new(20.0, 10.0).expect("valid size"));
        let overlap = Rect::new(
            Point::new(10.0, 0.0),
            Size::new(20.0, 10.0).expect("valid size"),
        );
        let whole = Rect::new(Point::ZERO, Size::new(40.0, 10.0).expect("valid size"));
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.clip_rect(left);
        paint.save();
        paint.clip_rect(overlap);
        paint.fill_rect(whole, Color::BLACK);
        paint.restore();
        paint.fill_rect(whole, Color::WHITE);
        let mut frame = PreparedFrame::new(100, 100, 1.0);

        frame.record(&list, None).expect("valid display list");

        assert_eq!(frame.operations.len(), 2);
        let PreparedOperation::Shape(black) = &frame.operations[0] else {
            panic!("first draw should be a shape");
        };
        let PreparedOperation::Shape(white) = &frame.operations[1] else {
            panic!("second draw should be a shape");
        };
        assert_eq!(
            black.scissor,
            Scissor {
                x: 10,
                y: 0,
                width: 10,
                height: 10,
            }
        );
        assert_eq!(
            white.scissor,
            Scissor {
                x: 0,
                y: 0,
                width: 20,
                height: 10,
            }
        );
    }

    #[test]
    fn restricts_every_draw_scissor_to_the_damage_region() {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).fill_rect(
            Rect::new(Point::ZERO, Size::new(100.0, 100.0).expect("valid size")),
            Color::BLACK,
        );
        let mut frame = PreparedFrame::new(100, 100, 1.0);
        frame.record(&list, None).expect("valid display list");
        let damage = Scissor {
            x: 20,
            y: 30,
            width: 10,
            height: 10,
        };
        restrict_to_damage(
            &mut frame,
            &mut ImageBatch::default(),
            &mut GradientBatch::default(),
            damage,
        );
        let PreparedOperation::Shape(draw) = &frame.operations[0] else {
            panic!("expected one shape operation");
        };
        assert_eq!(draw.scissor, damage);
    }

    fn test_gradient(angle: f32) -> Arc<Gradient> {
        Arc::new(Gradient::linear(
            angle,
            GradientStop::even(&[Color::rgb(1.0, 0.0, 0.0), Color::rgb(0.0, 0.0, 1.0)]),
        ))
    }

    #[test]
    fn records_gradients_with_geometry_and_a_ramp() {
        let rect = Rect::new(Point::ZERO, Size::new(100.0, 100.0).expect("valid size"));
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).fill_rounded_gradient(rect, 8.0, test_gradient(90.0));
        let mut frame = PreparedFrame::new(100, 100, 1.0);
        frame.record(&list, None).expect("valid display list");
        assert!(matches!(
            frame.operations[0],
            PreparedOperation::Gradient(0)
        ));
        let prepared = &frame.gradients[0];
        assert_eq!((prepared.ramp.width(), prepared.ramp.height()), (256, 1));
        let vertex = frame.gradient_instances[0];
        assert_eq!(vertex.size, [100.0, 100.0]);
        assert_eq!(vertex.radii, [8.0, 8.0, 8.0, 8.0]);
        assert_eq!(vertex.squircle, 2.0);
        // A vertical ramp on a square rect: dy=1, half extent 50, kind linear.
        assert!(vertex.axis[0].abs() < 1.0e-5, "{:?}", vertex.axis);
        assert!((vertex.axis[1] - 1.0).abs() < 1.0e-5, "{:?}", vertex.axis);
        assert!((vertex.axis[2] - 50.0).abs() < 1.0e-4, "{:?}", vertex.axis);
        assert!(vertex.axis[3].abs() < f32::EPSILON);
        assert_eq!(frame.gradient_ramps.entries.len(), 1);
        assert_eq!(frame.gradient_ramps.bytes, 256 * 4);
    }

    #[test]
    fn radial_gradient_vertices_carry_center_and_radius() {
        let rect = Rect::new(Point::ZERO, Size::new(40.0, 20.0).expect("valid size"));
        let gradient = Arc::new(
            Gradient::radial(GradientStop::even(&[Color::WHITE, Color::BLACK]))
                .with_center(0.25, 0.5)
                .with_radius(0.5),
        );
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).fill_gradient(rect, gradient);
        let mut frame = PreparedFrame::new(40, 20, 1.0);
        frame.record(&list, None).expect("valid display list");
        let vertex = frame.gradient_instances[0];
        assert!((vertex.axis[3] - 1.0).abs() < f32::EPSILON, "radial kind");
        assert!(
            (vertex.radial[0] - 10.0).abs() < 1.0e-4,
            "{:?}",
            vertex.radial
        );
        assert!(
            (vertex.radial[1] - 10.0).abs() < 1.0e-4,
            "{:?}",
            vertex.radial
        );
        // Radius is a fraction of the longer side: 0.5 * 40 = 20.
        assert!(
            (vertex.radial[2] - 20.0).abs() < 1.0e-4,
            "{:?}",
            vertex.radial
        );
    }

    #[test]
    fn gradient_ramps_reuse_identity_and_evict_over_budget() {
        let mut cache = GradientRampCache::default();
        let gradient = test_gradient(0.0);
        let first = cache.get_or_insert(&gradient);
        let second = cache.get_or_insert(&gradient);
        assert!(
            Arc::ptr_eq(&first, &second),
            "same gradient reuses its ramp"
        );
        assert_eq!(cache.entries.len(), 1);

        // Two ramps fit the budget; a third evicts the least recently used.
        cache.budget = 2 * 256 * 4;
        let other = test_gradient(45.0);
        let third = test_gradient(90.0);
        cache.get_or_insert(&other);
        cache.get_or_insert(&third);
        assert_eq!(cache.entries.len(), 2);
        assert!(cache.bytes <= cache.budget);
        // The first gradient was used longest ago, so its ramp was evicted.
        let rebuilt = cache.get_or_insert(&gradient);
        assert!(!Arc::ptr_eq(&first, &rebuilt));
    }

    #[test]
    fn restricts_gradient_scissors_to_the_damage_region() {
        let rect = Rect::new(Point::ZERO, Size::new(100.0, 100.0).expect("valid size"));
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).fill_gradient(rect, test_gradient(0.0));
        let mut frame = PreparedFrame::new(100, 100, 1.0);
        frame.record(&list, None).expect("valid display list");
        let mut batch = GradientBatch {
            draws: vec![super::ShapeDraw {
                vertices: 0..6,
                scissor: Scissor::full(100, 100),
            }],
            ..GradientBatch::default()
        };
        let damage = Scissor {
            x: 20,
            y: 30,
            width: 10,
            height: 10,
        };
        restrict_to_damage(
            &mut frame,
            &mut ImageBatch::default(),
            &mut batch,
            damage,
        );
        assert_eq!(batch.draws[0].scissor, damage);
    }

    #[test]
    fn preserves_order_across_shape_and_texture_operations() {
        let rect = Rect::new(Point::ZERO, Size::new(10.0, 10.0).expect("valid size"));
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect, Color::BLACK);
        paint.draw_texture(TextureId::new(1), rect);
        paint.fill_rect(rect, Color::WHITE);
        let mut frame = PreparedFrame::new(100, 100, 1.0);

        frame.record(&list, None).expect("valid display list");

        assert_eq!(frame.operations.len(), 3);
        assert!(matches!(frame.operations[0], PreparedOperation::Shape(_)));
        assert!(matches!(frame.operations[1], PreparedOperation::Texture(0)));
        assert!(matches!(frame.operations[2], PreparedOperation::Shape(_)));
    }

    #[test]
    fn preserves_order_across_shape_and_raster_image_operations() {
        let rect = Rect::new(Point::ZERO, Size::new(10.0, 10.0).expect("valid size"));
        let image = Arc::new(RasterImage::new(1, 1, vec![255; 4]).expect("valid image"));
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect, Color::BLACK);
        paint.draw_image(image, rect);
        paint.fill_rect(rect, Color::WHITE);
        let mut frame = PreparedFrame::new(100, 100, 1.0);

        frame.record(&list, None).expect("valid display list");

        assert_eq!(frame.operations.len(), 3);
        assert!(matches!(frame.operations[0], PreparedOperation::Shape(_)));
        assert!(matches!(frame.operations[1], PreparedOperation::Image(0)));
        assert!(matches!(frame.operations[2], PreparedOperation::Shape(_)));
        assert_eq!(frame.texts.len(), 0);
        assert_eq!(frame.images.len(), 1);
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn records_a_scene_draw_with_destination_vertices() {
        let mut scene = Scene::new();
        scene.add(
            primitives::cube(1.0),
            Transform::IDENTITY,
            Material::new(cubex::Color::WHITE),
        );
        let destination = Rect::new(
            Point::new(10.0, 20.0),
            Size::new(30.0, 40.0).expect("valid size"),
        );
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).draw_scene(
            Arc::new(scene),
            Camera::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO),
            destination,
        );
        let mut frame = PreparedFrame::new(100, 100, 2.0);
        frame.record(&list, None).expect("valid display list");

        assert_eq!(frame.scenes.len(), 1);
        assert_eq!(frame.scene_vertices.len(), 6);
        assert!(matches!(
            frame.operations.last(),
            Some(PreparedOperation::Scene(0))
        ));
        // The scene renders at the destination's physical size.
        assert_eq!(frame.scenes[0].target_size, (60, 80));
        let top_left = frame.scene_vertices[0].position;
        assert!((top_left[0] + 0.6).abs() < 1.0e-5, "{top_left:?}");
        assert!((top_left[1] - 0.2).abs() < 1.0e-5, "{top_left:?}");
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn restricts_scene_scissors_to_the_damage_region() {
        let destination = Rect::new(Point::ZERO, Size::new(40.0, 40.0).expect("valid size"));
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).draw_scene(
            Arc::new(Scene::new()),
            Camera::default(),
            destination,
        );
        let mut frame = PreparedFrame::new(100, 100, 1.0);
        frame.record(&list, None).expect("valid display list");
        let damage = Scissor {
            x: 5,
            y: 6,
            width: 10,
            height: 12,
        };
        restrict_to_damage(
            &mut frame,
            &mut ImageBatch::default(),
            &mut GradientBatch::default(),
            damage,
        );
        assert_eq!(frame.scenes[0].scissor, damage);
    }

    #[test]
    fn merges_consecutive_text_draws_into_one_operation_until_barrier_or_clip_change() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "Hello",
            &TextStyle::new(12.0, Color::BLACK),
            None,
        );
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.draw_text(layout.clone(), Point::ZERO);
        paint.draw_text(layout.clone(), Point::ZERO);
        paint.fill_rect(
            Rect::new(Point::ZERO, Size::new(8.0, 8.0).expect("valid size")),
            Color::BLACK,
        );
        paint.draw_text(layout, Point::ZERO);
        let mut frame = PreparedFrame::new(64, 64, 1.0);

        frame.record(&list, None).expect("valid display list");

        // 15 glyphs total: first two DrawTexts merge into one Text operation,
        // separated by Shape from the third DrawText.
        assert_eq!(frame.texts.len(), 15);
        assert_eq!(frame.operations.len(), 3);
        assert!(matches!(
            &frame.operations[0],
            PreparedOperation::Text(draw) if draw.vertices == (0..10)
        ));
        assert!(matches!(frame.operations[1], PreparedOperation::Shape(_)));
        assert!(matches!(
            &frame.operations[2],
            PreparedOperation::Text(draw) if draw.vertices == (10..15)
        ));
    }

    #[test]
    fn resident_atlas_hit_skips_cpu_glyph_rasterization_in_add_text() {
        let layout = Arc::new(FontdueTextShaper::ubuntu_light().layout(
            "Drawen",
            &TextStyle::new(12.0, Color::BLACK),
            None,
        ));
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).draw_text(layout, Point::ZERO);

        // Cold pass: atlas has no entries, so bitmaps are rasterized and placed.
        let mut atlas = TextAtlas::new(TEXT_ATLAS_INITIAL_SIZE);
        atlas.begin_frame();
        let mut cold = PreparedFrame::new(128, 64, 1.0);
        cold.record_with_atlas(&list, &[], Some(&atlas))
            .expect("cold record succeeds");
        assert!(!cold.texts.is_empty());
        for text in &cold.texts {
            assert!(text.bitmap.is_some());
            let (_, _, uploaded) = atlas
                .place_with_offset(text.key, text.width, text.height, text.offset_x, text.offset_y)
                .expect("glyph fits in atlas");
            assert!(uploaded);
        }

        // Warm pass: every glyph is resident in `atlas`, so `add_text` skips
        // CPU rasterization (`bitmap.is_none()`) while keeping identical geometry.
        atlas.begin_frame();
        let mut warm = PreparedFrame::new(128, 64, 1.0);
        warm.record_with_atlas(&list, &[], Some(&atlas))
            .expect("warm record succeeds");
        assert_eq!(warm.texts.len(), cold.texts.len());
        for (cold_g, warm_g) in cold.texts.iter().zip(warm.texts.iter()) {
            assert!(warm_g.bitmap.is_none(), "resident glyph must skip CPU rasterization");
            assert_eq!(warm_g.key, cold_g.key);
            assert_eq!(warm_g.ndc_origin, cold_g.ndc_origin);
            assert_eq!(warm_g.ndc_basis, cold_g.ndc_basis);
        }
    }

    #[test]
    fn coalesces_non_overlapping_shape_and_text_across_widgets() {
        let layout = Arc::new(FontdueTextShaper::ubuntu_light().layout(
            "Btn",
            &TextStyle::new(12.0, Color::WHITE),
            None,
        ));
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            for i in 0u16..8 {
                let x = f32::from(i) * 80.0;
                paint.fill_rect(
                    Rect::new(Point::new(x, 10.0), Size::wh(60.0, 28.0)),
                    Color::rgb(0.2, 0.3, 0.4),
                );
                paint.draw_text(Arc::clone(&layout), Point::new(x + 8.0, 16.0));
            }
        }
        let mut frame = PreparedFrame::new(800, 100, 1.0);
        frame.record(&list, None).expect("valid display list");

        // 8 buttons (Shape -> Text repeated 8 times) coalesce into just 2
        // draw calls: 1 Shape batch (8 instances) + 1 Text batch (all glyphs).
        assert_eq!(frame.operations.len(), 2);
        assert!(matches!(
            &frame.operations[0],
            PreparedOperation::Shape(draw) if draw.vertices == (0..8)
        ));
        assert!(matches!(
            &frame.operations[1],
            PreparedOperation::Text(draw) if draw.vertices == (0..u32::try_from(frame.texts.len()).unwrap())
        ));
    }

    #[test]
    fn batches_adjacent_images_gradients_and_textures_with_instancing() {
        let img = Arc::new(RasterImage::new(2, 2, vec![255; 16]).expect("valid image"));
        let grad = Arc::new(Gradient::linear(
            90.0,
            GradientStop::even(&[Color::WHITE, Color::BLACK]),
        ));
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            for i in 0u16..3 {
                let rect = Rect::new(Point::new(f32::from(i) * 20.0, 0.0), Size::wh(16.0, 16.0));
                paint.draw_image(Arc::clone(&img), rect);
            }
            for i in 0u16..3 {
                let rect = Rect::new(Point::new(f32::from(i) * 20.0, 20.0), Size::wh(16.0, 16.0));
                paint.fill_gradient(rect, Arc::clone(&grad));
            }
            for i in 0u16..3 {
                let rect = Rect::new(Point::new(f32::from(i) * 20.0, 40.0), Size::wh(16.0, 16.0));
                paint.draw_texture(TextureId::new(7), rect);
            }
        }
        let mut frame = PreparedFrame::new(128, 128, 1.0);
        frame.record(&list, None).expect("valid display list");

        assert_eq!(frame.operations.len(), 3);
        assert_eq!(frame.image_instances.len(), 3);
        assert_eq!(frame.images.len(), 1);
        assert_eq!(frame.images[0].vertices, 0..3);

        assert_eq!(frame.gradient_instances.len(), 3);
        assert_eq!(frame.gradients.len(), 1);
        assert_eq!(frame.gradients[0].vertices, 0..3);

        assert_eq!(frame.texture_vertices.len(), 3);
        assert_eq!(frame.textures.len(), 1);
        assert_eq!(frame.textures[0].vertices, 0..3);
    }

    #[test]
    fn multi_region_damage_culls_commands_between_disjoint_regions() {
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            // Top-left corner (inside damage 0)
            paint.fill_rect(
                Rect::new(Point::new(4.0, 4.0), Size::wh(12.0, 12.0)),
                Color::WHITE,
            );
            // Center of screen (between the two damage rects — must be culled!)
            paint.fill_rect(
                Rect::new(Point::new(400.0, 300.0), Size::wh(80.0, 40.0)),
                Color::WHITE,
            );
            // Bottom-right corner (inside damage 1)
            paint.fill_rect(
                Rect::new(Point::new(770.0, 570.0), Size::wh(20.0, 20.0)),
                Color::WHITE,
            );
        }
        let damage = [
            Rect::new(Point::new(0.0, 0.0), Size::wh(24.0, 24.0)),
            Rect::new(Point::new(760.0, 560.0), Size::wh(40.0, 40.0)),
        ];
        let mut frame = PreparedFrame::new(800, 600, 1.0);
        frame
            .record_with_atlas(&list, &damage, None)
            .expect("multi-region record succeeds");

        // Only the 2 corner shapes are recorded; the center shape is culled.
        assert_eq!(frame.shape_vertices.len(), 2);
    }

    #[test]
    fn stroke_arc_reuses_cached_segments_across_frames() {
        use drawen_render::StrokeStyle;

        let mut list = DisplayList::new();
        PaintContext::new(&mut list).stroke_arc(
            Point::new(50.0, 50.0),
            20.0,
            0.0,
            std::f32::consts::PI,
            StrokeStyle::new(3.0),
            Color::WHITE,
        );
        let mut frame = PreparedFrame::new(128, 128, 1.0);
        frame.record(&list, None).expect("first arc record");
        let count_first = frame.shape_vertices.len();
        assert!(count_first > 0);
        assert_eq!(frame.arc_cache.entries.len(), 1);

        frame.reset(128, 128, 1.0);
        frame.record(&list, None).expect("second arc record");
        assert_eq!(frame.shape_vertices.len(), count_first);
        assert_eq!(frame.arc_cache.entries.len(), 1);
    }

    #[test]
    fn text_bitmap_cache_reuses_composed_pixels_for_the_same_layout() {
        let layout = Arc::new(FontdueTextShaper::ubuntu_light().layout(
            "A",
            &TextStyle::new(12.0, Color::BLACK),
            None,
        ));
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).draw_text(layout.clone(), Point::ZERO);
        let mut first = PreparedFrame::new(64, 64, 1.0);
        first.record(&list, None).expect("valid display list");
        let mut second = PreparedFrame::new(64, 64, 1.0);
        second.record(&list, None).expect("valid display list");
        assert!(Arc::ptr_eq(
            first.texts[0].bitmap.as_ref().expect("cold bitmap"),
            second.texts[0].bitmap.as_ref().expect("cold bitmap"),
        ));

        // A fresh Arc wrapping a clone keeps the same glyph rasters and atlas
        // key even though the layout pointer changed.
        let mut cloned_list = DisplayList::new();
        PaintContext::new(&mut cloned_list)
            .draw_text(Arc::new(layout.as_ref().clone()), Point::ZERO);
        let mut cloned = PreparedFrame::new(64, 64, 1.0);
        cloned
            .record(&cloned_list, None)
            .expect("valid display list");
        assert!(Arc::ptr_eq(
            first.texts[0].bitmap.as_ref().expect("cold"),
            cloned.texts[0].bitmap.as_ref().expect("cloned"),
        ));

        // A different scale factor rasterizes a different glyph bitmap.
        let mut scaled = PreparedFrame::new(64, 64, 2.0);
        scaled.record(&list, None).expect("valid display list");
        assert!(!Arc::ptr_eq(
            first.texts[0].bitmap.as_ref().expect("cold"),
            scaled.texts[0].bitmap.as_ref().expect("scaled"),
        ));

        // Recoloring the same layout reuses the exact same per-glyph coverage
        // bitmap and atlas key, updating only the vertex tint.
        let mut recolored_list = DisplayList::new();
        PaintContext::new(&mut recolored_list).draw_text(
            Arc::new(layout.as_ref().clone().with_color(Color::WHITE)),
            Point::ZERO,
        );
        let mut recolored = PreparedFrame::new(64, 64, 1.0);
        recolored
            .record(&recolored_list, None)
            .expect("valid display list");
        assert!(Arc::ptr_eq(
            first.texts[0].bitmap.as_ref().expect("cold"),
            recolored.texts[0].bitmap.as_ref().expect("recolored"),
        ));
        assert_eq!(first.texts[0].key, recolored.texts[0].key);
        assert_ne!(first.texts[0].tint, recolored.texts[0].tint);
    }

    #[test]
    fn rejects_raster_images_above_the_device_texture_limit() {
        let image = RasterImage::new(64, 32, vec![0; 64 * 32 * 4]).expect("valid image");

        assert!(raster_image_fits_device(&image, 64));
        assert!(!raster_image_fits_device(&image, 63));
        assert!(!raster_image_fits_device(&image, 31));
    }

    /// Renders one lit cube through the real scene pipeline and reads the
    /// result back. The test skips itself when no adapter is available, so
    /// headless CI without a GPU still passes.
    #[test]
    #[cfg(feature = "cubex")]
    #[allow(clippy::too_many_lines, clippy::used_underscore_binding)]
    fn headless_scene_pipeline_renders_lit_geometry() {
        let instance = wgpu::Instance::default();
        let Ok(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        else {
            return;
        };
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };
        let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test CubeX scene shader"),
            source: wgpu::ShaderSource::Wgsl(super::SCENE_SHADER.into()),
        });
        let layout = super::create_scene_bind_group_layout(&device);
        let scene_texture_layout = super::create_scene_texture_bind_group_layout(&device);
        let texture_layout = super::create_texture_bind_group_layout(&device);
        let shadow_layout = super::create_scene_shadow_bind_group_layout(&device);
        let pipeline = super::create_scene_pipeline(
            &device,
            &shader,
            &layout,
            &scene_texture_layout,
            &shadow_layout,
            super::SCENE_TARGET_FORMAT,
            1,
            false,
            false,
        );
        let default_texture =
            super::create_default_scene_texture(&device, &queue, &scene_texture_layout);
        let default_shadow = super::create_default_scene_shadow(&device, &queue, &shadow_layout);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let target = super::create_scene_target(
            &device,
            &sampler,
            &texture_layout,
            64,
            64,
            super::SCENE_TARGET_FORMAT,
            1,
            0,
        );

        let mut scene = Scene::new().with_background(CubeColor::from_srgb8(10, 20, 30, 255));
        scene.clear_lights();
        scene.add_light(DirectionalLight::new(
            Vec3::new(0.0, 0.0, 1.0),
            CubeColor::WHITE,
        ));
        scene.add(
            primitives::cube(1.0),
            Transform::IDENTITY,
            Material::new(CubeColor::from_srgb8(230, 120, 40, 255)),
        );
        let camera = Camera::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
        let cascades = scene.shadow_cascades(camera, 1.0);
        let globals = super::scene_globals(&scene, camera, 64, 64, &cascades);
        let globals_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test scene globals"),
            size: core::mem::size_of::<super::SceneGlobals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&globals_buffer, 0, bytemuck::bytes_of(&globals));

        let mesh = primitives::cube(1.0);
        let vertices: Vec<super::SceneVertex> = mesh
            .vertices()
            .iter()
            .map(|vertex| super::SceneVertex {
                position: [vertex.position.x, vertex.position.y, vertex.position.z],
                normal: [vertex.normal.x, vertex.normal.y, vertex.normal.z],
                uv: [vertex.uv.x, vertex.uv.y],
                color: [
                    vertex.color.red,
                    vertex.color.green,
                    vertex.color.blue,
                    vertex.color.alpha,
                ],
                texture_layer: vertex.texture_layer,
            })
            .collect();
        let vertex_bytes = bytemuck::cast_slice(&vertices);
        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test scene vertices"),
            size: vertex_bytes.len() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&vertex_buffer, 0, vertex_bytes);
        let index_bytes = bytemuck::cast_slice(mesh.indices());
        let index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test scene indices"),
            size: index_bytes.len() as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&index_buffer, 0, index_bytes);

        let cube = &scene.instances()[0];
        let model = cube.transform().matrix();
        let normal = model.normal_matrix();
        let base = cube.material().base_color();
        let instance_data = super::SceneInstance {
            model: super::mat4_columns(model),
            normal_x: super::vec3_column(normal.col(0)),
            normal_y: super::vec3_column(normal.col(1)),
            normal_z: super::vec3_column(normal.col(2)),
            base_color: [base.red, base.green, base.blue, base.alpha],
            emissive: [0.0; 4],
            params: [0.0, 1.0, 1.0, 0.0],
            flags: [0.0, 0.0, 0.0, 0.0],
            uv_transform: [0.0, 0.0, 1.0, 1.0],
            anim_params: [0.0; 4],
        };
        let instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test scene instances"),
            size: core::mem::size_of::<super::SceneInstance>() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&instance_buffer, 0, bytemuck::bytes_of(&instance_data));

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("test scene bind group"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &globals_buffer,
                        offset: 0,
                        size: wgpu::BufferSize::new(
                            core::mem::size_of::<super::SceneGlobals>() as u64
                        ),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: instance_buffer.as_entire_binding(),
                },
            ],
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test scene encoder"),
        });
        let background = scene.background();
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("test scene pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: f64::from(background.red),
                            g: f64::from(background.green),
                            b: f64::from(background.blue),
                            a: f64::from(background.alpha),
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind_group, &[0]);
            pass.set_bind_group(1, &default_texture, &[]);
            pass.set_bind_group(2, &default_shadow, &[]);
            pass.set_vertex_buffer(0, vertex_buffer.slice(..));
            pass.set_index_buffer(index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            #[allow(clippy::cast_possible_truncation)]
            let index_count = mesh.indices().len() as u32;
            pass.draw_indexed(0..index_count, 0, 0..1);
        }
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test scene readback"),
            size: 64 * 64 * 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target._texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(64 * 4),
                    rows_per_image: Some(64),
                },
            },
            wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |result| {
            result.expect("scene readback maps");
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("device poll");
        let data = readback
            .slice(..)
            .get_mapped_range()
            .expect("scene readback is mapped");
        let center = &data[(32 * 64 + 32) * 4..][..4];
        let corner = &data[0..4];
        assert!(
            center[0] > 150,
            "the lit cube should cover the center: {center:?}"
        );
        assert!(
            (i32::from(corner[0]) - 10).abs() <= 1
                && (i32::from(corner[1]) - 20).abs() <= 1
                && (i32::from(corner[2]) - 30).abs() <= 1,
            "the background should fill the corners: {corner:?}"
        );
        drop(data);
        readback.unmap();
        let error = pollster::block_on(error_scope.pop());
        assert!(
            error.is_none(),
            "scene pipeline validation failed: {error:?}"
        );
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn headless_scene_texture_cache_evicts_over_budget() {
        let instance = wgpu::Instance::default();
        let Ok(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        else {
            return;
        };
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };
        let layout = super::create_scene_texture_bind_group_layout(&device);
        let mut cache = super::SceneTextureCache::new(16);
        let first =
            Arc::new(cubex::Texture::from_rgba8(2, 2, vec![255; 16]).expect("valid 2x2 texture"));
        let second =
            Arc::new(cubex::Texture::from_rgba8(2, 2, vec![128; 16]).expect("valid 2x2 texture"));
        let _ = cache.get_or_insert(&first, &device, &queue, &layout);
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.bytes, 16);
        let _ = cache.get_or_insert(&second, &device, &queue, &layout);
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.bytes, 16);
        assert!(cache.entries.contains_key(&(Arc::as_ptr(&second) as usize)));
    }

    /// Renders a whole scene through the real scene pipeline and reads sRGBA
    /// pixels back. Returns `None` when no adapter is available so headless CI
    /// without a GPU skips the assertions.
    #[cfg(feature = "cubex")]
    #[allow(
        clippy::too_many_lines,
        clippy::cast_possible_truncation,
        clippy::used_underscore_binding
    )]
    fn headless_scene_pixels(
        scene: &Scene,
        camera: Camera,
        size: u32,
        sample_count: u32,
    ) -> Option<Vec<u8>> {
        struct Draw {
            vertex_buffer: wgpu::Buffer,
            index_buffer: wgpu::Buffer,
            index_count: u32,
            instance_index: u32,
            texture_bind_group: wgpu::BindGroup,
            casts_shadows: bool,
            compact: bool,
        }

        let instance = wgpu::Instance::default();
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .ok()?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
        let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test CubeX scene shader"),
            source: wgpu::ShaderSource::Wgsl(super::SCENE_SHADER.into()),
        });
        let layout = super::create_scene_bind_group_layout(&device);
        let scene_texture_layout = super::create_scene_texture_bind_group_layout(&device);
        let texture_layout = super::create_texture_bind_group_layout(&device);
        let shadow_layout = super::create_scene_shadow_bind_group_layout(&device);
        let shadow_globals_layout = super::create_scene_shadow_globals_bind_group_layout(&device);
        let pipeline = super::create_scene_pipeline(
            &device,
            &shader,
            &layout,
            &scene_texture_layout,
            &shadow_layout,
            super::SCENE_TARGET_FORMAT,
            sample_count,
            false,
            false,
        );
        let compact_pipeline = super::create_scene_pipeline(
            &device,
            &shader,
            &layout,
            &scene_texture_layout,
            &shadow_layout,
            super::SCENE_TARGET_FORMAT,
            sample_count,
            false,
            true,
        );
        let default_texture =
            super::create_default_scene_texture(&device, &queue, &scene_texture_layout);
        let default_shadow = super::create_default_scene_shadow(&device, &queue, &shadow_layout);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let target = super::create_scene_target(
            &device,
            &sampler,
            &texture_layout,
            size,
            size,
            super::SCENE_TARGET_FORMAT,
            sample_count,
            0,
        );

        let cascades = scene.shadow_cascades(camera, 1.0);
        let globals = super::scene_globals(scene, camera, size, size, &cascades);
        let globals_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test scene globals"),
            size: core::mem::size_of::<super::SceneGlobals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&globals_buffer, 0, bytemuck::bytes_of(&globals));

        let mut meshes = super::SceneMeshCache::new(16 * 1024 * 1024);
        let mut textures = super::SceneTextureCache::new(16 * 1024 * 1024);
        let mut instances: Vec<super::SceneInstance> = Vec::new();
        let mut draws: Vec<Draw> = Vec::new();
        for placed in scene.instances() {
            let handle = meshes.get_or_insert(placed.shared_mesh(), &device, &queue);
            let vertex_buffer = handle.vertex_buffer;
            let index_buffer = handle.index_buffer;
            let index_count = handle.index_count;
            let compact = handle.compact;
            let model = placed.transform().matrix();
            let normal = model.normal_matrix();
            let material = placed.material();
            let base = material.base_color();
            let emissive = material.emissive();
            let texture_bind_group = if let Some(array) = material.base_color_texture_array() {
                textures.get_or_insert_array(array, &device, &queue, &scene_texture_layout)
            } else if let Some(texture) = material.base_color_texture() {
                textures.get_or_insert(texture, &device, &queue, &scene_texture_layout)
            } else {
                default_texture.clone()
            };
            let instance_index = instances.len() as u32;
            let uv_offset = material.uv_offset();
            let uv_scale = material.uv_scale();
            let uv_scroll = material.uv_scroll();
            instances.push(super::SceneInstance {
                model: super::mat4_columns(model),
                normal_x: super::vec3_column(normal.col(0)),
                normal_y: super::vec3_column(normal.col(1)),
                normal_z: super::vec3_column(normal.col(2)),
                base_color: [base.red, base.green, base.blue, base.alpha],
                emissive: [emissive.red, emissive.green, emissive.blue, 0.0],
                params: [
                    material.metallic(),
                    material.roughness(),
                    if placed.effective_receives_shadows() {
                        1.0
                    } else {
                        0.0
                    },
                    0.0,
                ],
                flags: [
                    match material.shading_mode() {
                        cubex::ShadingMode::Lambert => 0.0,
                        cubex::ShadingMode::Pbr => 1.0,
                        cubex::ShadingMode::Unlit => 2.0,
                        cubex::ShadingMode::Baked => 3.0,
                    },
                    if material.is_double_sided() { 1.0 } else { 0.0 },
                    0.0,
                    material.alpha_cutoff().unwrap_or(-1.0),
                ],
                uv_transform: [uv_offset.x, uv_offset.y, uv_scale.x, uv_scale.y],
                anim_params: [
                    uv_scroll.x,
                    uv_scroll.y,
                    material.sway_amplitude(),
                    material.sway_frequency(),
                ],
            });
            draws.push(Draw {
                vertex_buffer,
                index_buffer,
                index_count,
                instance_index,
                texture_bind_group,
                casts_shadows: placed.effective_casts_shadows(),
                compact,
            });
        }
        let instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test scene instances"),
            size: (instances.len() * core::mem::size_of::<super::SceneInstance>()).max(4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if !instances.is_empty() {
            queue.write_buffer(&instance_buffer, 0, bytemuck::cast_slice(&instances));
        }
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("test scene bind group"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &globals_buffer,
                        offset: 0,
                        size: wgpu::BufferSize::new(
                            core::mem::size_of::<super::SceneGlobals>() as u64
                        ),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: instance_buffer.as_entire_binding(),
                },
            ],
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test scene encoder"),
        });
        let shadow_bind_group = if cascades.is_empty() {
            default_shadow.clone()
        } else {
            let shadow_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("test CubeX shadow shader"),
                source: wgpu::ShaderSource::Wgsl(super::SCENE_SHADOW_SHADER.into()),
            });
            let shadow_pipeline = super::create_scene_shadow_pipeline(
                &device,
                &shadow_shader,
                &shadow_globals_layout,
                false,
            );
            let compact_shadow_pipeline = super::create_scene_shadow_pipeline(
                &device,
                &shadow_shader,
                &shadow_globals_layout,
                true,
            );
            let shadow_target = super::create_scene_shadow_target(&device, &shadow_layout);
            let stride = super::align_up(
                core::mem::size_of::<super::SceneShadowGlobals>() as u32,
                device.limits().min_uniform_buffer_offset_alignment,
            ) as usize;
            let sg_size = core::mem::size_of::<super::SceneShadowGlobals>();
            let mut sg_bytes = Vec::new();
            for cascade in &cascades {
                let sg = super::SceneShadowGlobals {
                    light_view_projection: super::mat4_columns(cascade.view_projection),
                    params: [scene.time(), 0.0, 0.0, 0.0],
                };
                sg_bytes.extend_from_slice(bytemuck::bytes_of(&sg));
                sg_bytes.resize(sg_bytes.len() + (stride - sg_size), 0);
            }
            let sg_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("test shadow globals"),
                size: sg_bytes.len() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&sg_buffer, 0, &sg_bytes);
            let sg_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("test shadow globals bind group"),
                layout: &shadow_globals_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &sg_buffer,
                            offset: 0,
                            size: wgpu::BufferSize::new(sg_size as u64),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: instance_buffer.as_entire_binding(),
                    },
                ],
            });
            for (cascade_idx, _) in cascades.iter().enumerate() {
                let mut shadow_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("test shadow pass"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &shadow_target.layer_views[cascade_idx],
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                let mut active_compact = false;
                shadow_pass.set_pipeline(&shadow_pipeline);
                shadow_pass.set_bind_group(0, &sg_bind_group, &[(cascade_idx * stride) as u32]);
                for draw in &draws {
                    if !draw.casts_shadows {
                        continue;
                    }
                    if draw.compact != active_compact {
                        active_compact = draw.compact;
                        shadow_pass.set_pipeline(if active_compact {
                            &compact_shadow_pipeline
                        } else {
                            &shadow_pipeline
                        });
                    }
                    shadow_pass.set_vertex_buffer(0, draw.vertex_buffer.slice(..));
                    shadow_pass
                        .set_index_buffer(draw.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                    shadow_pass.draw_indexed(
                        0..draw.index_count,
                        0,
                        draw.instance_index..draw.instance_index + 1,
                    );
                }
            }
            shadow_target.bind_group.clone()
        };
        let background = scene.background();
        let (color_view, resolve_target) = match &target.msaa_color {
            Some((_, msaa_view)) => (msaa_view, Some(&target.view)),
            None => (&target.view, None),
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("test scene pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    depth_slice: None,
                    resolve_target,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: f64::from(background.red),
                            g: f64::from(background.green),
                            b: f64::from(background.blue),
                            a: f64::from(background.alpha),
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind_group, &[0]);
            pass.set_bind_group(2, &shadow_bind_group, &[]);
            if let Some(cubemap) = scene.skybox() {
                let skybox_layout = super::create_scene_skybox_bind_group_layout(&device);
                let skybox_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("test CubeX skybox shader"),
                    source: wgpu::ShaderSource::Wgsl(super::SCENE_SKYBOX_SHADER.into()),
                });
                let skybox_pipeline = super::create_scene_skybox_pipeline(
                    &device,
                    &skybox_shader,
                    &layout,
                    &skybox_layout,
                    super::SCENE_TARGET_FORMAT,
                    sample_count,
                );
                let mut skybox_cache = super::SceneSkyboxCache::new(16 * 1024 * 1024);
                let skybox_bg =
                    skybox_cache.get_or_insert(cubemap, &device, &queue, &skybox_layout);
                pass.set_pipeline(&skybox_pipeline);
                pass.set_bind_group(1, &skybox_bg, &[]);
                pass.draw(0..3, 0..1);
                pass.set_pipeline(&pipeline);
            } else if scene.background_gradient().is_some() {
                let background_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("test CubeX background shader"),
                    source: wgpu::ShaderSource::Wgsl(super::SCENE_BACKGROUND_SHADER.into()),
                });
                let background_pipeline = super::create_scene_background_pipeline(
                    &device,
                    &background_shader,
                    &layout,
                    super::SCENE_TARGET_FORMAT,
                    sample_count,
                );
                pass.set_pipeline(&background_pipeline);
                pass.draw(0..3, 0..1);
                pass.set_pipeline(&pipeline);
            }
            let mut active_compact = false;
            for draw in &draws {
                if draw.compact != active_compact {
                    active_compact = draw.compact;
                    pass.set_pipeline(if active_compact {
                        &compact_pipeline
                    } else {
                        &pipeline
                    });
                }
                pass.set_bind_group(1, &draw.texture_bind_group, &[]);
                pass.set_vertex_buffer(0, draw.vertex_buffer.slice(..));
                pass.set_index_buffer(draw.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(
                    0..draw.index_count,
                    0,
                    draw.instance_index..draw.instance_index + 1,
                );
            }
        }
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test scene readback"),
            size: u64::from(size) * u64::from(size) * 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target._texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size * 4),
                    rows_per_image: Some(size),
                },
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |result| {
            result.expect("scene readback maps");
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("device poll");
        let data = readback
            .slice(..)
            .get_mapped_range()
            .expect("scene readback is mapped");
        let pixels = data.to_vec();
        drop(data);
        readback.unmap();
        let error = pollster::block_on(error_scope.pop());
        assert!(
            error.is_none(),
            "scene pipeline validation failed: {error:?}"
        );
        Some(pixels)
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn headless_scene_emissive_material_reads_back() {
        let mut scene = Scene::new()
            .with_background(CubeColor::from_srgb8(10, 20, 30, 255))
            .with_ambient(CubeColor::linear_rgb(0.0, 0.0, 0.0));
        scene.clear_lights();
        scene.add(
            primitives::cube(1.0),
            Transform::IDENTITY,
            Material::new(CubeColor::BLACK).with_emissive(CubeColor::from_srgb8(200, 40, 20, 255)),
        );
        let camera = Camera::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
        let Some(pixels) = headless_scene_pixels(&scene, camera, 64, 1) else {
            return;
        };
        let center = &pixels[(32 * 64 + 32) * 4..][..4];
        assert!(
            (i32::from(center[0]) - 200).abs() <= 1
                && (i32::from(center[1]) - 40).abs() <= 1
                && (i32::from(center[2]) - 20).abs() <= 1,
            "the emissive cube should read back its glow: {center:?}"
        );
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn headless_scene_point_light_falls_off_with_distance() {
        let mut scene = Scene::new()
            .with_background(CubeColor::from_srgb8(10, 20, 30, 255))
            .with_ambient(CubeColor::linear_rgb(0.0, 0.0, 0.0));
        scene.clear_lights();
        scene.add(
            primitives::cube(1.0),
            Transform::IDENTITY,
            Material::new(CubeColor::WHITE),
        );
        let camera = Camera::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let mut near = scene.clone();
        near.add_point_light(
            cubex::PointLight::new(Vec3::new(0.0, 0.0, 2.0), CubeColor::WHITE).with_intensity(4.0),
        );
        let mut far = scene.clone();
        far.add_point_light(
            cubex::PointLight::new(Vec3::new(0.0, 0.0, 8.0), CubeColor::WHITE).with_intensity(4.0),
        );
        let Some(near_pixels) = headless_scene_pixels(&near, camera, 64, 1) else {
            return;
        };
        let far_pixels = headless_scene_pixels(&far, camera, 64, 1).expect("adapter available");
        let near_center = near_pixels[(32 * 64 + 32) * 4];
        let far_center = far_pixels[(32 * 64 + 32) * 4];
        assert!(
            near_center > far_center,
            "the near point light should beat the far one: {near_center} vs {far_center}"
        );
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn headless_scene_fog_blends_toward_the_fog_color() {
        let fog_color = CubeColor::from_srgb8(200, 40, 20, 255);
        let mut scene = Scene::new()
            .with_background(CubeColor::from_srgb8(10, 20, 30, 255))
            .with_fog(cubex::Fog::linear(fog_color, 0.0, 1.0));
        scene.add(
            primitives::cube(1.0),
            Transform::IDENTITY,
            Material::new(CubeColor::WHITE).with_unlit(true),
        );
        let camera = Camera::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
        let Some(pixels) = headless_scene_pixels(&scene, camera, 64, 1) else {
            return;
        };
        let center = &pixels[(32 * 64 + 32) * 4..][..4];
        assert!(
            (i32::from(center[0]) - 200).abs() <= 1
                && (i32::from(center[1]) - 40).abs() <= 1
                && (i32::from(center[2]) - 20).abs() <= 1,
            "the fully fogged cube should read back the fog color: {center:?}"
        );
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn headless_scene_background_gradient_reads_back() {
        let sky = CubeColor::from_srgb8(40, 80, 160, 255);
        let horizon = CubeColor::from_srgb8(220, 140, 60, 255);
        let scene = Scene::new().with_background_gradient(sky, horizon);
        let camera = Camera::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
        let Some(pixels) = headless_scene_pixels(&scene, camera, 64, 1) else {
            return;
        };
        for (y, t) in [(0_usize, 0.5 / 64.0), (63, 63.5 / 64.0)] {
            let expected = CubeColor::linear_rgba(
                sky.red + (horizon.red - sky.red) * t,
                sky.green + (horizon.green - sky.green) * t,
                sky.blue + (horizon.blue - sky.blue) * t,
                1.0,
            )
            .to_srgb8();
            let pixel = &pixels[y * 64 * 4..][..4];
            assert!(
                (i32::from(pixel[0]) - i32::from(expected[0])).abs() <= 1
                    && (i32::from(pixel[1]) - i32::from(expected[1])).abs() <= 1
                    && (i32::from(pixel[2]) - i32::from(expected[2])).abs() <= 1,
                "row {y} should match the gradient: {pixel:?} vs {expected:?}"
            );
        }
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn headless_scene_msaa_smooths_the_silhouette() {
        let mut scene = Scene::new().with_background(CubeColor::from_srgb8(10, 10, 10, 255));
        scene.add(
            primitives::cube(1.0),
            Transform::from_rotation(cubex::Quat::from_axis_angle(Vec3::Y, 0.3)),
            Material::new(CubeColor::WHITE).with_unlit(true),
        );
        let camera = Camera::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
        let Some(hard) = headless_scene_pixels(&scene, camera, 64, 1) else {
            return;
        };
        let Some(smooth) = headless_scene_pixels(&scene, camera, 64, 4) else {
            return;
        };
        // A rotated silhouette has diagonal edges: 4x MSAA resolves partial
        // coverage the single-sample pass cannot produce.
        let partial = |pixels: &[u8]| {
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[0] > 15 && pixel[0] < 250)
        };
        assert!(partial(&smooth), "MSAA should blend the silhouette edge");
        assert!(!partial(&hard), "single-sample edges stay binary");
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn scene_shadow_constants_match_cubex() {
        // The WGSL shadow literals are hard-coded; this guards the pair.
        assert_eq!(cubex::SHADOW_MAP_SIZE, 1024);
        assert_eq!(cubex::SHADOW_DEPTH_BIAS, 0.0025);
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn headless_scene_shadow_darkens_the_ground() {
        let mut scene = Scene::new()
            .with_background(CubeColor::from_srgb8(10, 20, 30, 255))
            .with_ambient(CubeColor::linear_rgb(0.1, 0.1, 0.1));
        scene.clear_lights();
        scene.add_light(DirectionalLight::new(
            Vec3::new(1.0, 1.0, 0.0),
            CubeColor::WHITE,
        ));
        scene.add(
            primitives::plane(8.0),
            Transform::IDENTITY,
            Material::new(CubeColor::WHITE),
        );
        scene.add(
            primitives::cube(1.0),
            Transform::from_translation(Vec3::new(1.5, 0.5, 0.0)),
            Material::new(CubeColor::WHITE),
        );
        let camera = Camera::new(Vec3::new(0.0, 7.0, 3.0), Vec3::new(0.5, 0.0, 0.0));
        let Some(lit) = headless_scene_pixels(&scene, camera, 64, 1) else {
            return;
        };
        let Some(shadowed) =
            headless_scene_pixels(&scene.clone().with_shadows(true), camera, 64, 1)
        else {
            return;
        };
        // The ground point (0.5, 0, 0) sits inside the cube's cast shadow.
        let clip = camera
            .view_projection(1.0)
            .transform_point(Vec3::new(0.5, 0.0, 0.0));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let x = ((clip.x / clip.w * 0.5 + 0.5) * 64.0) as usize;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let y = ((0.5 - clip.y / clip.w * 0.5) * 64.0) as usize;
        let index = (y * 64 + x) * 4;
        assert!(
            shadowed[index] < lit[index],
            "the cast shadow should darken the ground: {} vs {}",
            shadowed[index],
            lit[index]
        );

        // Disabling cast_shadows on the cube removes its shadow from the ground.
        let mut no_cast_scene = Scene::new()
            .with_background(CubeColor::from_srgb8(10, 20, 30, 255))
            .with_ambient(CubeColor::linear_rgb(0.1, 0.1, 0.1))
            .with_shadows(true);
        no_cast_scene.clear_lights();
        no_cast_scene.add_light(DirectionalLight::new(
            Vec3::new(1.0, 1.0, 0.0),
            CubeColor::WHITE,
        ));
        no_cast_scene.add_instance(
            cubex::Instance::new(primitives::plane(8.0), Material::new(CubeColor::WHITE))
                .with_cast_shadows(false),
        );
        no_cast_scene.add_instance(
            cubex::Instance::new(
                primitives::cube(1.0),
                Material::new(CubeColor::WHITE).with_cast_shadows(false),
            )
            .with_transform(Transform::from_translation(Vec3::new(1.5, 0.5, 0.0))),
        );
        let Some(no_cast) = headless_scene_pixels(&no_cast_scene, camera, 64, 1) else {
            return;
        };
        assert_eq!(no_cast[index], lit[index], "cast_shadows=false should not darken ground");

        // Disabling receive_shadows on the ground ignores the cube's cast shadow.
        let mut no_recv_scene = Scene::new()
            .with_background(CubeColor::from_srgb8(10, 20, 30, 255))
            .with_ambient(CubeColor::linear_rgb(0.1, 0.1, 0.1))
            .with_shadows(true);
        no_recv_scene.clear_lights();
        no_recv_scene.add_light(DirectionalLight::new(
            Vec3::new(1.0, 1.0, 0.0),
            CubeColor::WHITE,
        ));
        no_recv_scene.add_instance(
            cubex::Instance::new(
                primitives::plane(8.0),
                Material::new(CubeColor::WHITE).with_receive_shadows(false),
            )
            .with_cast_shadows(false),
        );
        no_recv_scene.add_instance(
            cubex::Instance::new(primitives::cube(1.0), Material::new(CubeColor::WHITE))
                .with_transform(Transform::from_translation(Vec3::new(1.5, 0.5, 0.0))),
        );
        let Some(no_recv) = headless_scene_pixels(&no_recv_scene, camera, 64, 1) else {
            return;
        };
        assert_eq!(no_recv[index], lit[index], "receive_shadows=false should ignore shadow map");
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn headless_scene_baked_shading_matches_vertex_color_fog_and_optional_shadows() {
        let baked_color = CubeColor::from_srgb8(180, 120, 60, 255);
        let quad = cubex::Mesh::new(
            vec![
                cubex::Vertex::new(Vec3::new(-4.0, 0.0, -4.0), Vec3::Y).with_color(baked_color),
                cubex::Vertex::new(Vec3::new(-4.0, 0.0, 4.0), Vec3::Y).with_color(baked_color),
                cubex::Vertex::new(Vec3::new(4.0, 0.0, 4.0), Vec3::Y).with_color(baked_color),
                cubex::Vertex::new(Vec3::new(4.0, 0.0, -4.0), Vec3::Y).with_color(baked_color),
            ],
            vec![0, 1, 2, 0, 2, 3],
        )
        .expect("quad");

        let camera = Camera::new(Vec3::new(0.0, 7.0, 3.0), Vec3::new(0.5, 0.0, 0.0));
        let mut scene = Scene::new()
            .with_background(CubeColor::from_srgb8(10, 20, 30, 255))
            .with_ambient(CubeColor::linear_rgb(0.2, 0.2, 0.2));
        scene.clear_lights();
        scene.add_point_light(
            cubex::PointLight::new(Vec3::new(0.5, 1.0, 0.0), CubeColor::WHITE)
                .with_intensity(20.0)
                .with_range(10.0),
        );
        scene.add(
            quad.clone(),
            Transform::IDENTITY,
            Material::baked(CubeColor::WHITE).with_receive_shadows(false),
        );

        let clip = camera
            .view_projection(1.0)
            .transform_point(Vec3::new(0.5, 0.0, 0.0));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let x = ((clip.x / clip.w * 0.5 + 0.5) * 64.0) as usize;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let y = ((0.5 - clip.y / clip.w * 0.5) * 64.0) as usize;
        let index = (y * 64 + x) * 4;

        let Some(unshadowed) = headless_scene_pixels(&scene, camera, 64, 1) else {
            return;
        };
        assert!((i16::from(unshadowed[index]) - 180).abs() <= 1);
        assert!((i16::from(unshadowed[index + 1]) - 120).abs() <= 1);
        assert!((i16::from(unshadowed[index + 2]) - 60).abs() <= 1);

        let Some(fogged) = headless_scene_pixels(
            &scene
                .clone()
                .with_fog(cubex::Fog::linear(CubeColor::WHITE, 0.0, 20.0)),
            camera,
            64,
            1,
        ) else {
            return;
        };
        assert!(fogged[index] > unshadowed[index]);

        let mut shadowed_scene = Scene::new()
            .with_background(CubeColor::from_srgb8(10, 20, 30, 255))
            .with_ambient(CubeColor::linear_rgb(0.2, 0.2, 0.2))
            .with_shadows(true);
        shadowed_scene.clear_lights();
        shadowed_scene.add_light(DirectionalLight::new(
            Vec3::new(1.0, 1.0, 0.0),
            CubeColor::WHITE,
        ));
        shadowed_scene.add_instance(
            cubex::Instance::new(quad, Material::baked(CubeColor::WHITE)).with_cast_shadows(false),
        );
        shadowed_scene.add(
            primitives::cube(1.0),
            Transform::from_translation(Vec3::new(1.5, 0.5, 0.0)),
            Material::new(CubeColor::WHITE),
        );
        let Some(shadowed) = headless_scene_pixels(&shadowed_scene, camera, 64, 1) else {
            return;
        };
        assert!(
            shadowed[index] < unshadowed[index] && shadowed[index] > 0,
            "baked shadow on GPU should darken toward ambient: {} vs {}",
            shadowed[index],
            unshadowed[index]
        );
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn headless_scene_compact_mesh_matches_standard_rendering_and_halves_vram() {
        assert_eq!(core::mem::size_of::<super::CompactSceneVertex>(), 24);
        assert_eq!(core::mem::size_of::<super::SceneVertex>(), 52);

        let standard_cube = primitives::cube(1.6);
        let compact_cube = standard_cube.to_compact();
        assert!(compact_cube.is_compact());
        assert_eq!(compact_cube.vertex_bytes(), compact_cube.vertex_count() * 24);

        let build_scene = |mesh: cubex::Mesh| {
            let mut scene = Scene::new()
                .with_background(CubeColor::from_srgb8(10, 20, 30, 255))
                .with_ambient(CubeColor::linear_rgb(0.15, 0.15, 0.15))
                .with_shadows(true);
            scene.clear_lights();
            scene.add_light(DirectionalLight::new(
                Vec3::new(0.6, 0.8, 0.5),
                CubeColor::WHITE,
            ));
            scene.add(
                primitives::plane(8.0).to_compact(),
                Transform::from_translation(Vec3::new(0.0, -1.0, 0.0)),
                Material::new(CubeColor::from_srgb8(160, 170, 180, 255)),
            );
            scene.add(
                mesh,
                Transform::IDENTITY,
                Material::new(CubeColor::from_srgb8(210, 120, 50, 255)),
            );
            scene
        };

        let camera = Camera::new(Vec3::new(2.5, 2.2, 3.5), Vec3::ZERO);
        let Some(std_pixels) = headless_scene_pixels(&build_scene(standard_cube), camera, 64, 1)
        else {
            return;
        };
        let Some(compact_pixels) = headless_scene_pixels(&build_scene(compact_cube), camera, 64, 1)
        else {
            return;
        };

        let max_diff = std_pixels
            .iter()
            .zip(&compact_pixels)
            .map(|(&a, &b)| (i16::from(a) - i16::from(b)).abs())
            .max()
            .unwrap_or(0);
        assert!(
            max_diff <= 1,
            "compact cube GPU render should match standard cube within 1 LSB, got max_diff={max_diff}"
        );
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn headless_scene_uv_scroll_and_sway_animate_with_time() {
        let tex = Arc::new(
            cubex::Texture::from_rgba8(2, 1, vec![220, 30, 30, 255, 30, 30, 220, 255])
                .expect("2x1 texture")
                .with_sampler(cubex::Sampler::new().with_wrap(cubex::WrapMode::Repeat)),
        );
        let mat = Material::new(CubeColor::WHITE)
            .with_base_color_texture(tex)
            .with_unlit(true)
            .with_uv_scroll(cubex::Vec2::new(0.5, 0.0))
            .with_sway(0.05, 2.0);
        let quad = cubex::Mesh::new(
            vec![
                cubex::Vertex::new(Vec3::new(-1.0, -1.0, 0.0), Vec3::Z)
                    .with_uv(cubex::Vec2::new(0.25, 0.5)),
                cubex::Vertex::new(Vec3::new(1.0, -1.0, 0.0), Vec3::Z)
                    .with_uv(cubex::Vec2::new(0.25, 0.5)),
                cubex::Vertex::new(Vec3::new(1.0, 1.0, 0.0), Vec3::Z)
                    .with_uv(cubex::Vec2::new(0.25, 0.5)),
                cubex::Vertex::new(Vec3::new(-1.0, 1.0, 0.0), Vec3::Z)
                    .with_uv(cubex::Vec2::new(0.25, 0.5)),
            ],
            vec![0, 1, 2, 0, 2, 3],
        )
        .expect("quad");
        let camera = Camera::new(Vec3::new(0.0, 0.0, 2.5), Vec3::ZERO);
        let mut scene = Scene::new()
            .with_background(CubeColor::from_srgb8(10, 20, 30, 255))
            .with_time(0.0);
        scene.add(quad, Transform::IDENTITY, mat);

        let Some(p0) = headless_scene_pixels(&scene, camera, 64, 1) else {
            return;
        };
        scene.set_time(1.0);
        let Some(p1) = headless_scene_pixels(&scene, camera, 64, 1) else {
            return;
        };
        let center = (32 * 64 + 32) * 4;
        assert!(p0[center] > p0[center + 2], "t=0 GPU should sample red");
        assert!(p1[center + 2] > p1[center], "t=1 GPU should scroll to blue");
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn headless_scene_vertex_color_and_texture_array_and_skybox() {
        // 1. Vertex color multiplies with white material.
        let quad = cubex::Mesh::new(
            vec![
                cubex::Vertex::new(Vec3::new(-1.0, -1.0, 0.0), Vec3::Z)
                    .with_uv(cubex::Vec2::new(0.0, 1.0))
                    .with_color(CubeColor::linear_rgb(0.2, 0.8, 0.2))
                    .with_texture_layer(1),
                cubex::Vertex::new(Vec3::new(1.0, -1.0, 0.0), Vec3::Z)
                    .with_uv(cubex::Vec2::new(1.0, 1.0))
                    .with_color(CubeColor::linear_rgb(0.2, 0.8, 0.2))
                    .with_texture_layer(1),
                cubex::Vertex::new(Vec3::new(1.0, 1.0, 0.0), Vec3::Z)
                    .with_uv(cubex::Vec2::new(1.0, 0.0))
                    .with_color(CubeColor::linear_rgb(0.2, 0.8, 0.2))
                    .with_texture_layer(1),
                cubex::Vertex::new(Vec3::new(-1.0, 1.0, 0.0), Vec3::Z)
                    .with_uv(cubex::Vec2::new(0.0, 0.0))
                    .with_color(CubeColor::linear_rgb(0.2, 0.8, 0.2))
                    .with_texture_layer(1),
            ],
            vec![0, 1, 2, 0, 2, 3],
        )
        .expect("valid quad");
        // Layer 0 is red, layer 1 is white (so vertex green should come through).
        let layer0 = cubex::Texture::from_rgba8(2, 2, [255, 0, 0, 255].repeat(4))
            .expect("valid layer 0");
        let layer1 = cubex::Texture::from_rgba8(2, 2, [255, 255, 255, 255].repeat(4))
            .expect("valid layer 1");
        let array = Arc::new(
            cubex::TextureArray::new(vec![layer0, layer1])
                .expect("valid array")
                .with_mipmaps(),
        );
        // Skybox with distinct blue -Z face (where the camera looks).
        let solid = |r: u8, g: u8, b: u8| {
            cubex::Texture::from_rgba8(2, 2, [r, g, b, 255].repeat(4)).expect("face")
        };
        let skybox = Arc::new(
            cubex::Cubemap::new([
                solid(255, 0, 0),
                solid(0, 255, 0),
                solid(255, 255, 0),
                solid(255, 0, 255),
                solid(0, 255, 255),
                solid(40, 80, 240), // -Z
            ])
            .expect("valid cubemap"),
        );

        let mut scene = Scene::new().with_skybox(skybox);
        scene.add(
            quad,
            Transform::IDENTITY,
            Material::new(CubeColor::WHITE)
                .with_base_color_texture_array(array)
                .with_unlit(true),
        );
        let camera = Camera::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
        let Some(pixels) = headless_scene_pixels(&scene, camera, 64, 1) else {
            return;
        };
        // Center hits the quad: layer 1 (white) * vertex color (0.2, 0.8, 0.2) -> green dominant.
        let center = (32 * 64 + 32) * 4;
        assert!(
            pixels[center + 1] > pixels[center] && pixels[center + 1] > pixels[center + 2],
            "expected green-dominant center from vertex color + layer 1, got {:?}",
            &pixels[center..center + 4]
        );
        // Corner hits the skybox (-Z face -> blue dominant).
        assert!(
            pixels[2] > pixels[0] && pixels[2] > pixels[1],
            "expected blue skybox at corner, got {:?}",
            &pixels[0..4]
        );
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn headless_scene_cascaded_shadows_and_many_point_lights() {
        let mut scene = Scene::new()
            .with_background(CubeColor::BLACK)
            .with_ambient(CubeColor::BLACK)
            .with_shadow_config(cubex::ShadowConfig::cascaded(3, 40.0));
        scene.clear_lights();
        scene.add_light(DirectionalLight::new(
            Vec3::new(1.0, 1.0, 0.0),
            CubeColor::WHITE,
        ));
        // Add 20 point lights (> old limit of 8); the 16th sits right in front of the plane.
        for i in 0u16..20 {
            let pos = if i == 15 {
                Vec3::new(0.0, 1.0, 0.0)
            } else {
                Vec3::new(100.0 + f32::from(i) * 5.0, 1.0, 0.0)
            };
            scene.add_point_light(
                cubex::PointLight::new(pos, CubeColor::linear_rgb(1.0, 0.5, 0.1))
                    .with_range(6.0)
                    .with_intensity(2.0),
            );
        }
        scene.add(
            primitives::plane(10.0),
            Transform::IDENTITY,
            Material::new(CubeColor::WHITE),
        );
        scene.add(
            primitives::cube(1.0),
            Transform::from_translation(Vec3::new(1.5, 0.5, 0.0)),
            Material::new(CubeColor::WHITE),
        );
        let camera = Camera::new(Vec3::new(0.0, 6.0, 4.0), Vec3::ZERO);
        let Some(pixels) = headless_scene_pixels(&scene, camera, 64, 1) else {
            return;
        };
        let center = (32 * 64 + 32) * 4;
        assert!(
            pixels[center] > 100,
            "16th point light should illuminate the plane, got {:?}",
            &pixels[center..center + 4]
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn headless_layer_composites_overlaps_once_through_a_rounded_clip() {
        let instance = wgpu::Instance::default();
        let Ok(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        else {
            return;
        };
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };
        let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

        // A black backdrop, then two coincident white fills inside a rounded
        // half-opacity layer: the group must fade once, not per draw.
        let full = Rect::new(Point::ZERO, Size::new(64.0, 64.0).expect("valid size"));
        let bounds = Rect::new(
            Point::new(16.0, 16.0),
            Size::new(32.0, 32.0).expect("valid size"),
        );
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.fill_rect(full, Color::BLACK);
            paint.with_layer(bounds, 8.0, 0.5, |paint| {
                paint.fill_rect(bounds, Color::WHITE);
                paint.fill_rect(bounds, Color::WHITE);
            });
        }
        let mut frame = PreparedFrame::new(64, 64, 1.0);
        frame.record(&list, None).expect("valid display list");

        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let shape_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test layer shape shader"),
            source: wgpu::ShaderSource::Wgsl(super::SHAPE_SHADER.into()),
        });
        let shape_pipeline = super::create_shape_pipeline(
            &device,
            &shape_shader,
            format,
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            "test layer shape pipeline",
        );
        let layer_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test layer shader"),
            source: wgpu::ShaderSource::Wgsl(super::LAYER_SHADER.into()),
        });
        let texture_layout = super::create_texture_bind_group_layout(&device);
        let layer_pipeline =
            super::create_layer_pipeline(&device, &layer_shader, format, &texture_layout);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let max_dim = device.limits().max_texture_dimension_2d;
        let mut pool = super::LayerTargetPool::new(super::LAYER_TARGET_BUDGET_BYTES);
        super::assign_layer_targets(
            &mut frame,
            &mut pool,
            &device,
            &sampler,
            &texture_layout,
            format,
            max_dim,
        );
        let mut shape_buffer = None;
        super::upload_vertices(
            &device,
            &queue,
            &mut shape_buffer,
            "test layer shape vertices",
            &frame.shape_vertices,
        );
        let mut layer_buffer = None;
        super::upload_vertices(
            &device,
            &queue,
            &mut layer_buffer,
            "test layer composite vertices",
            &frame.layer_vertices,
        );
        let shape_buffer = shape_buffer.expect("shape vertices uploaded");
        let layer_buffer = layer_buffer.expect("layer vertices uploaded");

        let target_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test layer frame target"),
            size: wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test layer encoder"),
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("test layer frame pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        let mut current_scissor = None;
        for operation in &frame.operations {
            match operation {
                PreparedOperation::Shape(draw) => {
                    pass.set_pipeline(&shape_pipeline);
                    pass.set_vertex_buffer(0, shape_buffer.buffer.slice(..));
                    super::set_scissor(&mut pass, &mut current_scissor, draw.scissor);
                    pass.draw(0..4, draw.vertices.clone());
                }
                PreparedOperation::BeginLayer(index) => {
                    let layer = &frame.layers[*index];
                    let view = &pool.targets[layer.target].view;
                    drop(pass);
                    pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("test layer offscreen pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    });
                    current_scissor = None;
                }
                PreparedOperation::EndLayer(index) => {
                    let layer = &frame.layers[*index];
                    let target = &pool.targets[layer.target];
                    let vertices = layer.composite_vertices.clone();
                    let scissor = layer.composite_scissor;
                    drop(pass);
                    pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("test layer composite pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &target_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    });
                    current_scissor = None;
                    pass.set_pipeline(&layer_pipeline);
                    pass.set_vertex_buffer(0, layer_buffer.buffer.slice(..));
                    pass.set_bind_group(0, &target.bind_group, &[]);
                    super::set_scissor(&mut pass, &mut current_scissor, scissor);
                    pass.draw(0..4, vertices);
                }
                _ => panic!("unexpected operation in a shape-only layer scene"),
            }
        }
        drop(pass);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test layer readback"),
            size: 64 * 64 * 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(64 * 4),
                    rows_per_image: Some(64),
                },
            },
            wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |result| {
            result.expect("layer readback maps");
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("device poll");
        let data = readback
            .slice(..)
            .get_mapped_range()
            .expect("layer readback is mapped");
        let pixel = |x: usize, y: usize| &data[(y * 64 + x) * 4..][..4];
        // White at half coverage over black is linear 0.5, sRGB byte 188.
        // Per-draw fading would compose 0.75 (byte 225) instead.
        let center = pixel(32, 32);
        assert!(
            (186..=190).contains(&center[0]) && center[0] == center[1] && center[1] == center[2],
            "the group should fade exactly once: {center:?}"
        );
        assert_eq!(
            pixel(4, 4),
            [0, 0, 0, 255].as_slice(),
            "the backdrop stays black"
        );
        // The corner pixel sits beyond the arc's fwidth antialiasing band.
        assert_eq!(
            pixel(16, 16),
            [0, 0, 0, 255].as_slice(),
            "the rounded clip cuts the corner"
        );
        let inside_corner = pixel(24, 24);
        assert!(
            (186..=190).contains(&inside_corner[0]),
            "the clip interior keeps the fade: {inside_corner:?}"
        );
        drop(data);
        readback.unmap();
        let error = pollster::block_on(error_scope.pop());
        assert!(
            error.is_none(),
            "layer pipeline validation failed: {error:?}"
        );

        // The pool recycles targets across frames and trims to its budget
        // while keeping the most recently used target resident.
        let bytes = pool.bytes;
        pool.begin_frame();
        let reused = pool.acquire(&device, &sampler, &texture_layout, format, 32, 32, max_dim);
        assert_eq!(reused, 0);
        assert_eq!(pool.bytes, bytes);
        let mut small = super::LayerTargetPool::new(32 * 32 * 4);
        small.acquire(&device, &sampler, &texture_layout, format, 32, 32, max_dim);
        small.begin_frame();
        small.acquire(&device, &sampler, &texture_layout, format, 64, 64, max_dim);
        assert_eq!(small.targets.len(), 2);
        small.begin_frame();
        assert_eq!(small.targets.len(), 1);
        assert_eq!(small.targets[0].width, 64);
    }

    #[test]
    fn backdrop_blur_records_a_kawase_chain() {
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.fill_rect(
                Rect::new(Point::ZERO, Size::new(8.0, 16.0).expect("valid size")),
                Color::BLACK,
            );
            paint.fill_rect(
                Rect::new(
                    Point::new(8.0, 0.0),
                    Size::new(8.0, 16.0).expect("valid size"),
                ),
                Color::WHITE,
            );
            paint.backdrop_blur(
                Rect::new(
                    Point::new(4.0, 0.0),
                    Size::new(8.0, 16.0).expect("valid size"),
                ),
                0.0,
                4.0,
            );
        }
        let mut frame = PreparedFrame::new(16, 16, 1.0);
        frame.record(&list, None).expect("valid display list");

        assert_eq!(frame.backdrops.len(), 1);
        let backdrop = &frame.backdrops[0];
        assert!(!backdrop.culled);
        assert_eq!(backdrop.passes, 2);
        // Pyramid starts at half-res: fused capture+down produces (4, 8), then
        // one extra down/up pair to (2, 4).
        assert_eq!(backdrop.sizes, [(4, 8), (2, 4)]);
        // One fused capture+downsample, one extra downsample, one upsample.
        assert_eq!(backdrop.quads.len(), 3);
        assert!(backdrop.quads.iter().all(|quad| quad.len() == 6));
        assert_eq!(backdrop.composite_vertices.len(), 1);
        assert_eq!(frame.backdrop_vertices.len(), 18);
        // Targets are assigned at render time, not record time.
        assert_eq!(backdrop.targets, [] as [usize; 0]);
        assert!(
            frame
                .operations
                .iter()
                .any(|operation| matches!(operation, PreparedOperation::Backdrop(0)))
        );

        // A NaN radius reaches the backend, which reports it.
        let mut invalid = DisplayList::new();
        PaintContext::new(&mut invalid).backdrop_blur(
            Rect::new(Point::ZERO, Size::new(8.0, 8.0).expect("valid size")),
            0.0,
            f32::NAN,
        );
        let mut frame = PreparedFrame::new(16, 16, 1.0);
        assert_eq!(
            frame.record(&invalid, None),
            Err(GpuRendererError::NonFiniteGeometry)
        );

        // Zero opacity culls the effect: no chain, no operation. The explicit
        // push reaches the recorder (`with_opacity` would discard the scope).
        let mut faded = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut faded);
            paint.push_opacity(0.0);
            paint.backdrop_blur(
                Rect::new(Point::ZERO, Size::new(8.0, 8.0).expect("valid size")),
                0.0,
                4.0,
            );
            paint.pop_opacity();
        }
        let mut frame = PreparedFrame::new(16, 16, 1.0);
        frame.record(&faded, None).expect("valid display list");
        assert!(frame.backdrops[0].culled);
        assert!(
            frame
                .operations
                .iter()
                .all(|operation| !matches!(operation, PreparedOperation::Backdrop(_)))
        );

        // A backdrop inside a culled layer is culled with it. The explicit
        // push reaches the recorder (`with_layer` would discard the scope).
        let bounds = Rect::new(Point::ZERO, Size::new(8.0, 8.0).expect("valid size"));
        let mut nested = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut nested);
            paint.push_layer(bounds, 0.0, 0.0);
            paint.backdrop_blur(bounds, 0.0, 4.0);
            paint.pop_layer();
        }
        let mut frame = PreparedFrame::new(16, 16, 1.0);
        frame.record(&nested, None).expect("valid display list");
        assert!(frame.backdrops[0].culled);
        assert!(
            frame
                .operations
                .iter()
                .all(|operation| !matches!(operation, PreparedOperation::Backdrop(_)))
        );
    }

    /// Renders a split black/white frame through a real Kawase chain and reads
    /// the result back. Skips itself when no adapter is available.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn headless_backdrop_blur_spreads_a_hard_edge() {
        let instance = wgpu::Instance::default();
        let Ok(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        else {
            return;
        };
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };
        let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

        let half = Rect::new(Point::ZERO, Size::new(32.0, 64.0).expect("valid size"));
        let bounds = Rect::new(
            Point::new(16.0, 16.0),
            Size::new(32.0, 32.0).expect("valid size"),
        );
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.fill_rect(half, Color::BLACK);
            paint.fill_rect(
                Rect::new(
                    Point::new(32.0, 0.0),
                    Size::new(32.0, 64.0).expect("valid size"),
                ),
                Color::WHITE,
            );
            paint.backdrop_blur(bounds, 0.0, 8.0);
        }
        let mut frame = PreparedFrame::new(64, 64, 1.0);
        frame.record(&list, None).expect("valid display list");
        assert_eq!(frame.backdrops[0].passes, 3);

        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let shape_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test backdrop shape shader"),
            source: wgpu::ShaderSource::Wgsl(super::SHAPE_SHADER.into()),
        });
        let shape_pipeline = super::create_shape_pipeline(
            &device,
            &shape_shader,
            format,
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            "test backdrop shape pipeline",
        );
        let layer_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test backdrop layer shader"),
            source: wgpu::ShaderSource::Wgsl(super::LAYER_SHADER.into()),
        });
        let texture_layout = super::create_texture_bind_group_layout(&device);
        let layer_pipeline =
            super::create_layer_pipeline(&device, &layer_shader, format, &texture_layout);
        let backdrop_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test backdrop shader"),
            source: wgpu::ShaderSource::Wgsl(super::BACKDROP_SHADER.into()),
        });
        let down_pipeline = super::create_backdrop_pipeline(
            &device,
            &backdrop_shader,
            format,
            &texture_layout,
            "down",
        );
        let up_pipeline = super::create_backdrop_pipeline(
            &device,
            &backdrop_shader,
            format,
            &texture_layout,
            "up",
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let max_dim = device.limits().max_texture_dimension_2d;
        let mut pool = super::LayerTargetPool::new(super::LAYER_TARGET_BUDGET_BYTES);
        super::assign_layer_targets(
            &mut frame,
            &mut pool,
            &device,
            &sampler,
            &texture_layout,
            format,
            max_dim,
        );
        let mut shape_buffer = None;
        super::upload_vertices(
            &device,
            &queue,
            &mut shape_buffer,
            "test backdrop shape vertices",
            &frame.shape_vertices,
        );
        let mut layer_buffer = None;
        super::upload_vertices(
            &device,
            &queue,
            &mut layer_buffer,
            "test backdrop composite vertices",
            &frame.layer_vertices,
        );
        let mut backdrop_buffer = None;
        super::upload_vertices(
            &device,
            &queue,
            &mut backdrop_buffer,
            "test backdrop chain vertices",
            &frame.backdrop_vertices,
        );
        let shape_buffer = shape_buffer.expect("shape vertices uploaded");
        let layer_buffer = layer_buffer.expect("layer vertices uploaded");
        let backdrop_buffer = backdrop_buffer.expect("backdrop vertices uploaded");

        let target_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test backdrop frame target"),
            size: wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let target_view = target_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let frame_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("test backdrop frame bind group"),
            layout: &texture_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&target_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test backdrop encoder"),
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("test backdrop frame pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        let mut current_scissor = None;
        for operation in &frame.operations {
            match operation {
                PreparedOperation::Shape(draw) => {
                    pass.set_pipeline(&shape_pipeline);
                    pass.set_vertex_buffer(0, shape_buffer.buffer.slice(..));
                    super::set_scissor(&mut pass, &mut current_scissor, draw.scissor);
                    pass.draw(0..4, draw.vertices.clone());
                }
                PreparedOperation::Backdrop(index) => {
                    let backdrop = &frame.backdrops[*index];
                    let targets = &pool.targets;
                    let scratch_clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
                    let (half_w, half_h) = backdrop.sizes[0];
                    drop(pass);
                    let mut chain = super::begin_backdrop_pass(
                        &mut encoder,
                        &targets[backdrop.targets[0]].view,
                        scratch_clear,
                        "test backdrop capture+down pass",
                    );
                    super::set_subtarget_viewport(&mut chain, half_w, half_h);
                    chain.set_pipeline(&down_pipeline);
                    chain.set_vertex_buffer(0, backdrop_buffer.buffer.slice(..));
                    chain.set_bind_group(0, &frame_bind_group, &[]);
                    chain.draw(backdrop.quads[0].clone(), 0..1);
                    let extra_passes = backdrop.passes.saturating_sub(1);
                    for step in 0..extra_passes {
                        let (dst_w, dst_h) = backdrop.sizes[step + 1];
                        let src_target = backdrop.targets[step % 2];
                        let dst_target = backdrop.targets[(step + 1) % 2];
                        drop(chain);
                        chain = super::begin_backdrop_pass(
                            &mut encoder,
                            &targets[dst_target].view,
                            scratch_clear,
                            "test backdrop downsample pass",
                        );
                        super::set_subtarget_viewport(&mut chain, dst_w, dst_h);
                        chain.set_pipeline(&down_pipeline);
                        chain.set_vertex_buffer(0, backdrop_buffer.buffer.slice(..));
                        chain.set_bind_group(0, &targets[src_target].bind_group, &[]);
                        chain.draw(backdrop.quads[1 + step].clone(), 0..1);
                    }
                    for (index, step) in (1..=extra_passes).rev().enumerate() {
                        let (dst_w, dst_h) = backdrop.sizes[step - 1];
                        let src_target = backdrop.targets[step % 2];
                        let dst_target = backdrop.targets[(step - 1) % 2];
                        drop(chain);
                        chain = super::begin_backdrop_pass(
                            &mut encoder,
                            &targets[dst_target].view,
                            scratch_clear,
                            "test backdrop upsample pass",
                        );
                        super::set_subtarget_viewport(&mut chain, dst_w, dst_h);
                        chain.set_pipeline(&up_pipeline);
                        chain.set_vertex_buffer(0, backdrop_buffer.buffer.slice(..));
                        chain.set_bind_group(0, &targets[src_target].bind_group, &[]);
                        chain.draw(backdrop.quads[1 + extra_passes + index].clone(), 0..1);
                    }
                    drop(chain);
                    pass = super::begin_backdrop_pass(
                        &mut encoder,
                        &target_view,
                        wgpu::LoadOp::Load,
                        "test backdrop composite pass",
                    );
                    super::set_subtarget_viewport(&mut pass, 64, 64);
                    current_scissor = None;
                    pass.set_pipeline(&layer_pipeline);
                    pass.set_vertex_buffer(0, layer_buffer.buffer.slice(..));
                    pass.set_bind_group(0, &targets[backdrop.targets[0]].bind_group, &[]);
                    super::set_scissor(&mut pass, &mut current_scissor, backdrop.composite_scissor);
                    pass.draw(0..4, backdrop.composite_vertices.clone());
                }
                _ => panic!("unexpected operation in a backdrop scene"),
            }
        }
        drop(pass);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test backdrop readback"),
            size: 64 * 64 * 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(64 * 4),
                    rows_per_image: Some(64),
                },
            },
            wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |result| {
            result.expect("backdrop readback maps");
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("device poll");
        let data = readback
            .slice(..)
            .get_mapped_range()
            .expect("backdrop readback is mapped");
        let pixel = |x: usize, y: usize| &data[(y * 64 + x) * 4..][..4];
        // Outside the bounds the split stays hard.
        assert_eq!(pixel(4, 4), [0, 0, 0, 255].as_slice());
        assert_eq!(pixel(60, 60), [255, 255, 255, 255].as_slice());
        // The bounds sit symmetrically over the split, so its centre mixes
        // black and white into mid grey, darker on the black side. The two
        // fills' antialiased seam leaves a hair of transparency in the
        // capture, which the blur spreads but never amplifies.
        let center = pixel(32, 32);
        assert!(
            (150..=225).contains(&center[0])
                && center[0] == center[1]
                && center[1] == center[2]
                && center[3] >= 250,
            "the centre should blur to mid grey: {center:?}"
        );
        assert!(pixel(28, 32)[0] < pixel(36, 32)[0]);
        // The bounds' top-left corner stays deep in the black half.
        assert!(pixel(16, 16)[0] <= 16, "corner: {:?}", pixel(16, 16));
        drop(data);
        readback.unmap();
        let error = pollster::block_on(error_scope.pop());
        assert!(
            error.is_none(),
            "backdrop pipeline validation failed: {error:?}"
        );

        // The chain uses only two ping-pong targets and recycles them across frames.
        assert_eq!(pool.targets.len(), 2);
        let bytes = pool.bytes;
        pool.begin_frame();
        for (index, &(width, height)) in frame.backdrops[0].sizes.iter().take(2).enumerate() {
            assert_eq!(
                pool.acquire(
                    &device,
                    &sampler,
                    &texture_layout,
                    format,
                    width,
                    height,
                    max_dim,
                ),
                index
            );
        }
        assert_eq!(pool.bytes, bytes);
    }

    fn headless_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::default(),
            compatible_surface: None,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .ok()?;
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
    }

    #[test]
    fn headless_layer_target_pool_sets_last_used_on_new_targets() {
        let Some((device, _queue)) = headless_device() else {
            return;
        };
        let format = wgpu::TextureFormat::Bgra8UnormSrgb;
        let texture_layout = super::create_texture_bind_group_layout(&device);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let max_dim = device.limits().max_texture_dimension_2d;

        // Budget fits one 32x32 target. Reuse 32x32 so its `last_used` is
        // non-zero, then allocate a fresh 64x64 target. Trimming must evict
        // the older 32x32 target rather than the newly created 64x64 target.
        let mut pool = super::LayerTargetPool::new(32 * 32 * 4);
        pool.acquire(&device, &sampler, &texture_layout, format, 32, 32, max_dim);
        pool.begin_frame();
        pool.acquire(&device, &sampler, &texture_layout, format, 32, 32, max_dim);
        pool.begin_frame();
        pool.acquire(&device, &sampler, &texture_layout, format, 64, 64, max_dim);
        assert_eq!(pool.targets.len(), 2);
        assert!(pool.targets[1].last_used > pool.targets[0].last_used);

        pool.begin_frame();
        assert_eq!(pool.targets.len(), 1);
        assert_eq!(pool.targets[0].width, 64);
        assert_eq!(pool.targets[0].height, 64);

        pool.clear();
        assert!(pool.targets.is_empty());
        assert_eq!(pool.bytes, 0);
    }

    #[cfg(feature = "cubex")]
    #[test]
    fn headless_scene_target_pool_sets_last_used_and_clears() {
        let Some((device, _queue)) = headless_device() else {
            return;
        };
        let texture_layout = super::create_texture_bind_group_layout(&device);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());

        // Budget fits one 32x32 single-sample scene target (8 bytes/px).
        let mut pool = super::SceneTargetPool::new(32 * 32 * 8);
        pool.acquire(
            &device,
            &sampler,
            &texture_layout,
            32,
            32,
            super::SCENE_TARGET_FORMAT,
            1,
        );
        pool.begin_frame();
        pool.acquire(
            &device,
            &sampler,
            &texture_layout,
            32,
            32,
            super::SCENE_TARGET_FORMAT,
            1,
        );
        pool.begin_frame();
        pool.acquire(
            &device,
            &sampler,
            &texture_layout,
            64,
            64,
            super::SCENE_TARGET_FORMAT,
            1,
        );
        assert_eq!(pool.targets.len(), 2);
        assert!(pool.targets[1].last_used > pool.targets[0].last_used);

        pool.begin_frame();
        assert_eq!(pool.targets.len(), 1);
        assert_eq!(pool.targets[0].width, 64);
        assert_eq!(pool.targets[0].height, 64);

        pool.clear();
        assert!(pool.targets.is_empty());
        assert_eq!(pool.bytes, 0);
    }

    #[test]
    fn headless_backdrop_blurs_reuse_bucketed_ping_pong_targets() {
        let Some((device, _queue)) = headless_device() else {
            return;
        };
        let format = wgpu::TextureFormat::Bgra8UnormSrgb;
        let texture_layout = super::create_texture_bind_group_layout(&device);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let max_dim = device.limits().max_texture_dimension_2d;

        // 20 glass cards of slightly different sizes (110..150 x 38..46) plus
        // one backdrop nested inside an open offscreen layer.
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            for i in 0..20_u16 {
                let w = 110.0 + f32::from(i) * 2.0;
                let h = 38.0 + f32::from(i % 5) * 2.0;
                paint.backdrop_blur(
                    Rect::new(
                        Point::new(8.0, 8.0 + f32::from(i) * 4.0),
                        Size::new(w, h).expect("valid card size"),
                    ),
                    8.0,
                    12.0,
                );
            }
            paint.push_layer(
                Rect::new(
                    Point::new(10.0, 10.0),
                    Size::new(120.0, 44.0).expect("valid layer size"),
                ),
                8.0,
                0.8,
            );
            paint.backdrop_blur(
                Rect::new(
                    Point::new(12.0, 12.0),
                    Size::new(116.0, 40.0).expect("valid nested backdrop size"),
                ),
                4.0,
                12.0,
            );
            paint.pop_layer();
        }
        let mut frame = PreparedFrame::new(512, 512, 1.0);
        frame.record(&list, None).expect("valid display list");

        let mut pool = super::LayerTargetPool::new(super::LAYER_TARGET_BUDGET_BYTES);
        super::assign_layer_targets(
            &mut frame,
            &mut pool,
            &device,
            &sampler,
            &texture_layout,
            format,
            max_dim,
        );

        // Sequential release + 2-target ping-pong + size bucketing keeps the
        // entire 20-card + nested-layer frame to a handful of textures instead
        // of ~100+.
        assert!(
            pool.targets.len() <= 5,
            "expected <= 5 pooled targets, got {}",
            pool.targets.len()
        );
        // Every backdrop uses exactly two distinct ping-pong targets.
        for backdrop in &frame.backdrops {
            assert_eq!(backdrop.targets.len(), 2);
            assert_ne!(backdrop.targets[0], backdrop.targets[1]);
        }
        // The nested backdrop must never collide with its open parent layer.
        let parent_target = frame.layers[0].target;
        let nested_backdrop = frame.backdrops.last().expect("nested backdrop recorded");
        assert!(!nested_backdrop.targets.contains(&parent_target));
        // Every backdrop target is at most half-resolution (<= 96x32 for cards
        // up to 150x46), eliminating the full-resolution level-0 allocation.
        for backdrop in &frame.backdrops {
            for &target_index in &backdrop.targets {
                let target = &pool.targets[target_index];
                assert!(target.width <= 96 && target.height <= 32);
            }
        }
    }

    #[test]
    fn headless_backdrop_blur_single_pass_uses_one_half_res_target() {
        let Some((device, _queue)) = headless_device() else {
            return;
        };
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let texture_layout = super::create_texture_bind_group_layout(&device);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let max_dim = device.limits().max_texture_dimension_2d;

        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.backdrop_blur(
                Rect::new(
                    Point::new(8.0, 8.0),
                    Size::new(64.0, 32.0).expect("valid size"),
                ),
                0.0,
                2.0,
            );
        }
        let mut frame = PreparedFrame::new(128, 128, 1.0);
        frame.record(&list, None).expect("valid display list");
        assert_eq!(frame.backdrops[0].passes, 1);
        assert_eq!(frame.backdrops[0].sizes, [(32, 16)]);
        assert_eq!(frame.backdrops[0].quads.len(), 1);

        let mut pool = super::LayerTargetPool::new(super::LAYER_TARGET_BUDGET_BYTES);
        super::assign_layer_targets(
            &mut frame,
            &mut pool,
            &device,
            &sampler,
            &texture_layout,
            format,
            max_dim,
        );
        assert_eq!(pool.targets.len(), 1);
        assert_eq!(pool.targets[0].width, 32);
        assert_eq!(pool.targets[0].height, 16);
    }

    #[test]
    fn partial_damage_culls_unrelated_backdrops() {
        let top_bar = Rect::new(Point::ZERO, Size::new(400.0, 40.0).expect("valid size"));
        let card_left = Rect::new(
            Point::new(20.0, 80.0),
            Size::new(120.0, 60.0).expect("valid size"),
        );
        let card_right = Rect::new(
            Point::new(240.0, 80.0),
            Size::new(120.0, 60.0).expect("valid size"),
        );
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.backdrop_blur(top_bar, 0.0, 12.0);
            paint.backdrop_blur(card_left, 8.0, 12.0);
            paint.backdrop_blur(card_right, 8.0, 12.0);
        }

        // Caret blink away from all glass surfaces: zero backdrops recorded.
        let caret = Rect::new(
            Point::new(180.0, 200.0),
            Size::new(2.0, 16.0).expect("valid size"),
        );
        let damage = list.expand_damage_rect_for_backdrops(caret);
        let mut frame = PreparedFrame::new(400, 300, 1.0);
        frame
            .record(&list, Some(damage))
            .expect("valid display list");
        assert!(frame.backdrops.is_empty());

        // Hover inside card_left: only card_left is recorded; top_bar and
        // card_right are culled.
        let hover = Rect::new(
            Point::new(40.0, 90.0),
            Size::new(30.0, 20.0).expect("valid size"),
        );
        let damage = list.expand_damage_rect_for_backdrops(hover);
        frame.reset(400, 300, 1.0);
        frame
            .record(&list, Some(damage))
            .expect("valid display list");
        assert_eq!(frame.backdrops.len(), 1);
        assert_eq!(frame.backdrops[0].sizes[0], (60, 30));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn headless_backdrop_blur_reuses_oversized_target_without_bleeding() {
        let Some((device, queue)) = headless_device() else {
            return;
        };
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let max_dim = device.limits().max_texture_dimension_2d;

        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            // Top half: white background with a large backdrop blur (56x28 ->
            // bucket 64x32) that fills the pooled target with white.
            paint.fill_rect(
                Rect::new(Point::ZERO, Size::new(64.0, 32.0).expect("valid size")),
                Color::WHITE,
            );
            paint.backdrop_blur(
                Rect::new(
                    Point::new(4.0, 2.0),
                    Size::new(56.0, 28.0).expect("valid size"),
                ),
                0.0,
                8.0,
            );
            // Bottom half: black background with a smaller backdrop blur
            // (40x20) that reuses the same 64x32 target. Without UV clamping
            // in the Kawase passes, stale white texels at x >= 40 / y >= 20
            // would bleed into the black blur's right and bottom edges.
            paint.fill_rect(
                Rect::new(
                    Point::new(0.0, 32.0),
                    Size::new(64.0, 32.0).expect("valid size"),
                ),
                Color::BLACK,
            );
            paint.backdrop_blur(
                Rect::new(
                    Point::new(4.0, 36.0),
                    Size::new(40.0, 20.0).expect("valid size"),
                ),
                0.0,
                8.0,
            );
        }
        let mut frame = PreparedFrame::new(64, 64, 1.0);
        frame.record(&list, None).expect("valid display list");

        let shape_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test reuse shape shader"),
            source: wgpu::ShaderSource::Wgsl(super::SHAPE_SHADER.into()),
        });
        let shape_pipeline = super::create_shape_pipeline(
            &device,
            &shape_shader,
            format,
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            "test reuse shape pipeline",
        );
        let layer_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test reuse layer shader"),
            source: wgpu::ShaderSource::Wgsl(super::LAYER_SHADER.into()),
        });
        let backdrop_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test reuse backdrop shader"),
            source: wgpu::ShaderSource::Wgsl(super::BACKDROP_SHADER.into()),
        });
        let texture_layout = super::create_texture_bind_group_layout(&device);
        let layer_pipeline =
            super::create_layer_pipeline(&device, &layer_shader, format, &texture_layout);
        let down_pipeline = super::create_backdrop_pipeline(
            &device,
            &backdrop_shader,
            format,
            &texture_layout,
            "down",
        );
        let up_pipeline = super::create_backdrop_pipeline(
            &device,
            &backdrop_shader,
            format,
            &texture_layout,
            "up",
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let mut pool = super::LayerTargetPool::new(super::LAYER_TARGET_BUDGET_BYTES);
        super::assign_layer_targets(
            &mut frame,
            &mut pool,
            &device,
            &sampler,
            &texture_layout,
            format,
            max_dim,
        );
        // Both blurs must share the exact same two pooled targets.
        assert_eq!(pool.targets.len(), 2);
        assert_eq!(frame.backdrops[0].targets, frame.backdrops[1].targets);

        let mut shape_buffer = None;
        super::upload_vertices(
            &device,
            &queue,
            &mut shape_buffer,
            "test reuse shape vertices",
            &frame.shape_vertices,
        );
        let mut layer_buffer = None;
        super::upload_vertices(
            &device,
            &queue,
            &mut layer_buffer,
            "test reuse layer vertices",
            &frame.layer_vertices,
        );
        let mut backdrop_buffer = None;
        super::upload_vertices(
            &device,
            &queue,
            &mut backdrop_buffer,
            "test reuse backdrop vertices",
            &frame.backdrop_vertices,
        );
        let shape_buffer = shape_buffer.expect("shape vertices uploaded");
        let layer_buffer = layer_buffer.expect("layer vertices uploaded");
        let backdrop_buffer = backdrop_buffer.expect("backdrop vertices uploaded");

        let target_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test reuse frame target"),
            size: wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let target_view = target_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let frame_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("test reuse frame bind group"),
            layout: &texture_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&target_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test reuse encoder"),
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("test reuse frame pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        let mut current_scissor = None;
        for operation in &frame.operations {
            match operation {
                PreparedOperation::Shape(draw) => {
                    pass.set_pipeline(&shape_pipeline);
                    pass.set_vertex_buffer(0, shape_buffer.buffer.slice(..));
                    super::set_scissor(&mut pass, &mut current_scissor, draw.scissor);
                    pass.draw(0..4, draw.vertices.clone());
                }
                PreparedOperation::Backdrop(index) => {
                    let backdrop = &frame.backdrops[*index];
                    let targets = &pool.targets;
                    let scratch_clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
                    let (half_w, half_h) = backdrop.sizes[0];
                    drop(pass);
                    let mut chain = super::begin_backdrop_pass(
                        &mut encoder,
                        &targets[backdrop.targets[0]].view,
                        scratch_clear,
                        "test reuse capture+down pass",
                    );
                    super::set_subtarget_viewport(&mut chain, half_w, half_h);
                    chain.set_pipeline(&down_pipeline);
                    chain.set_vertex_buffer(0, backdrop_buffer.buffer.slice(..));
                    chain.set_bind_group(0, &frame_bind_group, &[]);
                    chain.draw(backdrop.quads[0].clone(), 0..1);
                    let extra_passes = backdrop.passes.saturating_sub(1);
                    for step in 0..extra_passes {
                        let (dst_w, dst_h) = backdrop.sizes[step + 1];
                        let src_target = backdrop.targets[step % 2];
                        let dst_target = backdrop.targets[(step + 1) % 2];
                        drop(chain);
                        chain = super::begin_backdrop_pass(
                            &mut encoder,
                            &targets[dst_target].view,
                            scratch_clear,
                            "test reuse down pass",
                        );
                        super::set_subtarget_viewport(&mut chain, dst_w, dst_h);
                        chain.set_pipeline(&down_pipeline);
                        chain.set_vertex_buffer(0, backdrop_buffer.buffer.slice(..));
                        chain.set_bind_group(0, &targets[src_target].bind_group, &[]);
                        chain.draw(backdrop.quads[1 + step].clone(), 0..1);
                    }
                    for (idx, step) in (1..=extra_passes).rev().enumerate() {
                        let (dst_w, dst_h) = backdrop.sizes[step - 1];
                        let src_target = backdrop.targets[step % 2];
                        let dst_target = backdrop.targets[(step - 1) % 2];
                        drop(chain);
                        chain = super::begin_backdrop_pass(
                            &mut encoder,
                            &targets[dst_target].view,
                            scratch_clear,
                            "test reuse up pass",
                        );
                        super::set_subtarget_viewport(&mut chain, dst_w, dst_h);
                        chain.set_pipeline(&up_pipeline);
                        chain.set_vertex_buffer(0, backdrop_buffer.buffer.slice(..));
                        chain.set_bind_group(0, &targets[src_target].bind_group, &[]);
                        chain.draw(backdrop.quads[1 + extra_passes + idx].clone(), 0..1);
                    }
                    drop(chain);
                    pass = super::begin_backdrop_pass(
                        &mut encoder,
                        &target_view,
                        wgpu::LoadOp::Load,
                        "test reuse composite pass",
                    );
                    super::set_subtarget_viewport(&mut pass, 64, 64);
                    current_scissor = None;
                    pass.set_pipeline(&layer_pipeline);
                    pass.set_vertex_buffer(0, layer_buffer.buffer.slice(..));
                    pass.set_bind_group(0, &targets[backdrop.targets[0]].bind_group, &[]);
                    super::set_scissor(&mut pass, &mut current_scissor, backdrop.composite_scissor);
                    pass.draw(0..4, backdrop.composite_vertices.clone());
                }
                _ => panic!("unexpected operation"),
            }
        }
        drop(pass);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test reuse readback"),
            size: 64 * 64 * 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(64 * 4),
                    rows_per_image: Some(64),
                },
            },
            wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |result| {
            result.expect("reuse readback maps");
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("device poll");
        let data = readback
            .slice(..)
            .get_mapped_range()
            .expect("reuse readback is mapped");
        let pixel = |x: usize, y: usize| &data[(y * 64 + x) * 4..][..4];
        // The bottom-right corner of the smaller black blur sits immediately
        // adjacent to stale white pixels in the reused 64x32 target.
        for &(x, y) in &[(43, 55), (43, 46), (24, 55), (24, 46)] {
            let p = pixel(x, y);
            assert!(
                p[0] <= 2 && p[1] <= 2 && p[2] <= 2 && p[3] >= 250,
                "stale white texels bled into ({x}, {y}): {p:?}"
            );
        }
        drop(data);
        readback.unmap();
        let error = pollster::block_on(error_scope.pop());
        assert!(
            error.is_none(),
            "reuse backdrop pipeline validation failed: {error:?}"
        );
    }

    #[test]
    fn draw_line_stroke_arc_and_stroke_path_compose_transforms_in_drawing_order() {
        use drawen_render::{Path, StrokeStyle};

        let ndc_to_px = |position: [f32; 2], width: f32, height: f32| {
            Point::new(
                f32::midpoint(position[0], 1.0) * width,
                f32::midpoint(-position[1], 1.0) * height,
            )
        };

        // Non-zero origin + non-axis-aligned segment + outer translation catches
        // both swapped rotate/translate order and applying `saved` before the
        // segment transform.
        let mut line_list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut line_list);
            paint.transform(Affine::translate(10.0, 20.0));
            paint.draw_line(
                Point::new(30.0, 40.0),
                Point::new(30.0, 60.0),
                4.0,
                Color::WHITE,
            );
        }
        let mut frame = PreparedFrame::new(200, 200, 1.0);
        frame.record(&line_list, None).expect("valid display list");
        assert_eq!(frame.shape_vertices.len(), 1);
        let inst = frame.shape_vertices[0];
        let points: Vec<Point> = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)]
            .into_iter()
            .map(|(u, v)| {
                ndc_to_px(
                    [
                        inst.ndc_origin[0] + u * inst.ndc_basis[0] + v * inst.ndc_basis[2],
                        inst.ndc_origin[1] + u * inst.ndc_basis[1] + v * inst.ndc_basis[3],
                    ],
                    200.0,
                    200.0,
                )
            })
            .collect();
        let min_x = points.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let max_x = points.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
        let min_y = points.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        let max_y = points.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
        // Expected segment runs from (40, 60) to (40, 80) with width 4.
        assert!((min_x - 38.0).abs() < 1.0e-3, "min_x={min_x}");
        assert!((max_x - 42.0).abs() < 1.0e-3, "max_x={max_x}");
        assert!((min_y - 60.0).abs() < 1.0e-3, "min_y={min_y}");
        assert!((max_y - 80.0).abs() < 1.0e-3, "max_y={max_y}");

        // StrokeArc centered at (50, 60) with radius 10 under translate(10, 20)
        // must stay around (60, 80), never rotated around the origin.
        let mut arc_list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut arc_list);
            paint.transform(Affine::translate(10.0, 20.0));
            paint.stroke_arc(
                Point::new(50.0, 60.0),
                10.0,
                0.0,
                std::f32::consts::FRAC_PI_2,
                StrokeStyle::new(2.0),
                Color::WHITE,
            );
        }
        let mut frame = PreparedFrame::new(200, 200, 1.0);
        frame.record(&arc_list, None).expect("valid display list");
        assert!(!frame.shape_vertices.is_empty());
        for inst in &frame.shape_vertices {
            for (u, v) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
                let p = ndc_to_px(
                    [
                        inst.ndc_origin[0] + u * inst.ndc_basis[0] + v * inst.ndc_basis[2],
                        inst.ndc_origin[1] + u * inst.ndc_basis[1] + v * inst.ndc_basis[3],
                    ],
                    200.0,
                    200.0,
                );
                assert!(
                    (58.0..=72.0).contains(&p.x) && (78.0..=92.0).contains(&p.y),
                    "arc vertex out of bounds: {p:?}"
                );
            }
        }

        // StrokePath with a vertical segment at x = 30 under translate(10, 20).
        let mut path = Path::new();
        path.move_to(Point::new(30.0, 40.0));
        path.line_to(Point::new(30.0, 60.0));
        let mut path_list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut path_list);
            paint.transform(Affine::translate(10.0, 20.0));
            paint.stroke_path(Arc::new(path), StrokeStyle::new(4.0), Color::WHITE);
        }
        let mut frame = PreparedFrame::new(200, 200, 1.0);
        frame.record(&path_list, None).expect("valid display list");
        assert_eq!(frame.path_vertices.len(), 6);
        for vertex in &frame.path_vertices {
            let p = ndc_to_px(vertex.position, 200.0, 200.0);
            assert!(
                (37.9..=42.1).contains(&p.x) && (59.9..=80.1).contains(&p.y),
                "path vertex out of bounds: {p:?}"
            );
        }
    }
}
