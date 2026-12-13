struct VertexInput {
    @location(0) position: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) local_position: vec2<f32>,
    @location(3) size: vec2<f32>,
    // Corner radii in screen order: top-left, top-right, bottom-right,
    // bottom-left.
    @location(4) radii: vec4<f32>,
    @location(5) squircle: f32,
    @location(6) opacity: f32,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) local_position: vec2<f32>,
    @location(2) size: vec2<f32>,
    @location(3) radii: vec4<f32>,
    @location(4) squircle: f32,
    @location(5) opacity: f32,
};

@vertex
fn vertex(input: VertexInput) -> VertexOutput {
    var output: VertexOutput;
    output.position = vec4(input.position, 0.0, 1.0);
    output.uv = input.uv;
    output.local_position = input.local_position;
    output.size = input.size;
    output.radii = input.radii;
    output.squircle = input.squircle;
    output.opacity = input.opacity;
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
    let antialias_width = max(fwidth(distance), 0.001);
    let coverage = 1.0 - smoothstep(-antialias_width, antialias_width, distance);
    if (coverage <= 0.0) {
        discard;
    }
    let sample = textureSample(layer_texture, layer_sampler, input.uv);
    return sample * (coverage * input.opacity);
}
