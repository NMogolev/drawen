// Textured-quad shader shared by text and raster images.
//
// Both sources store straight (unpremultiplied) sRGBA bytes in a linear-format
// texture: the glyph atlas bakes the run color with coverage as alpha, and a
// RasterImage is straight sRGBA by contract. The fragment therefore linearizes
// the sampled sRGB color and premultiplies by alpha, matching drawen-wgpu's
// TEXT_SHADER and IMAGE_SHADER (which are identical apart from a transparent
// early-out). The premultiplied result is blended source-over into the sRGB
// target, which encodes it on write.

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
    let alpha = clamp(sample.a, 0.0, 1.0) * input.opacity;
    if (alpha <= 0.0) {
        return vec4(0.0);
    }
    return vec4(srgb_to_linear(sample.rgb) * alpha, alpha);
}
