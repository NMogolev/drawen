// Shape SDF shader, kept verbatim in sync with drawen-wgpu's SHAPE_SHADER so
// both executors rasterize identical geometry. Regenerate the SPIR-V blob with
// `cargo run -p drawen-vulkan --example compile_shaders`.

struct VertexInput {
    @location(0) position: vec2<f32>,
    @location(1) local_position: vec2<f32>,
    @location(2) size: vec2<f32>,
    // Corner radii in screen order: top-left, top-right, bottom-right,
    // bottom-left.
    @location(3) radii: vec4<f32>,
    @location(4) squircle: f32,
    @location(5) stroke_width: f32,
    @location(6) color: vec4<f32>,
    @location(7) blur: f32,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) local_position: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) radii: vec4<f32>,
    @location(3) squircle: f32,
    @location(4) stroke_width: f32,
    @location(5) color: vec4<f32>,
    @location(6) blur: f32,
};

@vertex
fn vertex(input: VertexInput) -> VertexOutput {
    var output: VertexOutput;
    output.position = vec4(input.position, 0.0, 1.0);
    output.local_position = input.local_position;
    output.size = input.size;
    output.radii = input.radii;
    output.squircle = input.squircle;
    output.stroke_width = input.stroke_width;
    output.color = input.color;
    output.blur = input.blur;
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
    if (input.blur > 0.0) {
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
