// Textured-quad shader for registered external textures (instanced: one
// instance per quad, 4 vertices in a triangle strip).
//
// Browser compositors and other GPU producers publish premultiplied sRGB
// values, while Drawen's blend state expects premultiplied linear values. The
// fragment therefore recovers the straight color (rgb / alpha), linearizes it,
// and premultiplies again — a verbatim port of drawen-wgpu's TEXTURE_SHADER.
// The vertex stage and descriptor layout are identical to quad.wgsl, so both
// pipelines share one instance buffer and one descriptor set layout.

struct PushConstants {
    inv_target_size: vec2<f32>,
};

var<immediate> pc: PushConstants;

struct InstanceInput {
    @location(0) origin: vec2<f32>,
    @location(1) xform: vec4<f32>,
    @location(2) uv_rect: vec4<f32>,
    @location(3) opacity: f32,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) opacity: f32,
};

@vertex
fn vertex(@builtin(vertex_index) vertex_index: u32, input: InstanceInput) -> VertexOutput {
    let corner = vec2<f32>(f32(vertex_index & 1u), f32((vertex_index >> 1u) & 1u));
    let phys = input.origin + vec2<f32>(
        input.xform.x * corner.x + input.xform.y * corner.y,
        input.xform.z * corner.x + input.xform.w * corner.y,
    );
    var output: VertexOutput;
    output.position = vec4<f32>(
        phys.x * pc.inv_target_size.x * 2.0 - 1.0,
        1.0 - phys.y * pc.inv_target_size.y * 2.0,
        0.0,
        1.0,
    );
    output.uv = input.uv_rect.xy + corner * input.uv_rect.zw;
    output.opacity = input.opacity;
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
    let faded = alpha * input.opacity;
    return vec4(srgb_to_linear(straight) * faded, faded);
}
