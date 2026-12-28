// Shape SDF shader (instanced: one instance per quad, 4 vertices in a
// triangle strip). Regenerate the SPIR-V blob with
// `cargo run -p drawen-vulkan --example compile_shaders`.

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
    @location(5) stroke_width: f32,
    @location(6) color: vec4<f32>,
    @location(7) blur: f32,
    // Inset shadow parameters: (offset_x, offset_y, spread, is_inset).
    @location(8) inset: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) local_position: vec2<f32>,
    @location(1) @interpolate(flat) size: vec2<f32>,
    @location(2) @interpolate(flat) radii: vec4<f32>,
    @location(3) @interpolate(flat) squircle: f32,
    @location(4) @interpolate(flat) stroke_width: f32,
    // Linear RGB + clamped straight alpha, computed once per vertex.
    @location(5) @interpolate(flat) color: vec4<f32>,
    @location(6) @interpolate(flat) blur: f32,
    @location(7) @interpolate(flat) inset: vec4<f32>,
};

fn srgb_to_linear(color: vec3<f32>) -> vec3<f32> {
    return select(
        color / 12.92,
        pow((color + vec3(0.055)) / 1.055, vec3(2.4)),
        color > vec3(0.04045),
    );
}

@vertex
fn vertex(@builtin(vertex_index) vertex_index: u32, input: InstanceInput) -> VertexOutput {
    let corner = vec2<f32>(f32(vertex_index & 1u), f32((vertex_index >> 1u) & 1u));
    let expand = select(input.blur, 0.0, input.inset.w > 0.5);
    let local = corner * (input.size + vec2<f32>(expand * 2.0)) - vec2<f32>(expand);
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
    output.stroke_width = input.stroke_width;
    output.color = vec4<f32>(
        srgb_to_linear(clamp(input.color.rgb, vec3(0.0), vec3(1.0))) * pc.sdr_white_level,
        clamp(input.color.a, 0.0, 1.0),
    );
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
    let alpha = input.color.a * coverage;
    return vec4<f32>(input.color.rgb * alpha, alpha);
}
