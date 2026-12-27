// Tessellated vector-path shader (triangle list: 3 vertices per triangle).
//
// Positions arrive in physical target pixels; color is straight sRGBA with
// layer opacity already folded into alpha. The fragment linearizes RGB and
// premultiplies by alpha for source-over blending into the sRGB target.

struct PushConstants {
    inv_target_size: vec2<f32>,
    sdr_white_level: f32,
    hdr_output: f32,
};

var<immediate> pc: PushConstants;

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
    output.position = vec4<f32>(
        input.position.x * pc.inv_target_size.x * 2.0 - 1.0,
        1.0 - input.position.y * pc.inv_target_size.y * 2.0,
        0.0,
        1.0,
    );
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
    if (alpha <= 0.0) {
        return vec4(0.0);
    }
    return vec4(srgb_to_linear(input.color.rgb) * pc.sdr_white_level * alpha, alpha);
}
