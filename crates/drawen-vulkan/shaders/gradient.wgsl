// Gradient shader: shades a gradient-filled rounded rect (instanced: one
// instance per quad, 4 vertices in a triangle strip).
//
// The fragment computes the gradient coordinate analytically and samples a
// small 256x1 ramp texture holding the stop list, so a gradient stays sharp at
// any size without a widget-side raster. Corner coverage reuses the shape
// shader's signed-distance test. Matches drawen-wgpu's GRADIENT_SHADER; the
// ramp stores straight sRGBA bytes in a linear-format texture, so the sampled
// color is linearized and premultiplied before source-over blending into the
// sRGB target. A 4x4 ordered dither of half a quantization step breaks the
// banding an 8-bit ramp leaves on slow gradients; it needs no memory.

struct PushConstants {
    inv_target_size: vec2<f32>,
    sdr_white_level: f32,
    hdr_output: f32,
};

var<immediate> pc: PushConstants;

struct InstanceInput {
    @location(0) origin: vec2<f32>,
    @location(1) xform: vec4<f32>,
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
    let local = corner * input.size;
    let phys = input.origin + vec2<f32>(
        input.xform.x * local.x + input.xform.y * local.y,
        input.xform.z * local.x + input.xform.w * local.y,
    );
    var output: VertexOutput;
    output.position = vec4<f32>(
        phys.x * pc.inv_target_size.x * 2.0 - 1.0,
        1.0 - phys.y * pc.inv_target_size.y * 2.0,
        0.0,
        1.0,
    );
    output.local_position = local;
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
    return vec4(srgb_to_linear(dithered) * pc.sdr_white_level * alpha, alpha);
}
