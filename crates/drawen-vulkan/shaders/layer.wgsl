// Layer-composite shader (instanced: one instance per quad, 4 vertices in a
// triangle strip).

struct PushConstants {
    inv_target_size: vec2<f32>,
    sdr_white_level: f32,
    hdr_output: f32,
};

var<immediate> pc: PushConstants;

struct InstanceInput {
    @location(0) origin: vec2<f32>,
    @location(1) xform: vec4<f32>,
    // (layer_origin_x, layer_origin_y, inv_layer_width, inv_layer_height)
    @location(2) uv_rect: vec4<f32>,
    @location(3) size: vec2<f32>,
    // Corner radii in screen order: top-left, top-right, bottom-right,
    // bottom-left.
    @location(4) radii: vec4<f32>,
    @location(5) squircle: f32,
    @location(6) opacity: f32,
    // Liquid-glass parameters in logical pixels: (refraction, chromatic).
    // Both zero keeps the single-sample plain composite path.
    @location(7) glass: vec2<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) local_position: vec2<f32>,
    @location(2) @interpolate(flat) size: vec2<f32>,
    @location(3) @interpolate(flat) radii: vec4<f32>,
    @location(4) @interpolate(flat) squircle: f32,
    @location(5) @interpolate(flat) opacity: f32,
    @location(6) @interpolate(flat) glass: vec2<f32>,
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
    output.uv = (phys - input.uv_rect.xy) * input.uv_rect.zw;
    output.local_position = local;
    output.size = input.size;
    output.radii = input.radii;
    output.squircle = input.squircle;
    output.opacity = input.opacity;
    output.glass = input.glass;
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
    if (refraction <= 0.0 && chromatic <= 0.0) {
        let sample = textureSampleLevel(layer_texture, layer_sampler, input.uv, 0.0);
        return sample * (coverage * input.opacity);
    }

    let rim_width = clamp(min(input.size.x, input.size.y) * 0.22, 6.0, 32.0);
    let edge = clamp(1.0 + distance / rim_width, 0.0, 1.0);
    let lens = edge * edge;
    let normal = grad_raw / max(length(grad_raw), 0.0001);
    let uv_per_px = vec2(1.0) / max(input.size, vec2(1.0));
    let refract_uv = -normal * (refraction * lens) * uv_per_px;
    let base_uv = clamp(input.uv + refract_uv, vec2(0.001), vec2(0.999));
    let sample_g = textureSampleLevel(layer_texture, layer_sampler, base_uv, 0.0);

    var rgb = sample_g.rgb;
    if (chromatic > 0.0) {
        let chroma_uv = -normal * (chromatic * lens) * uv_per_px;
        let uv_r = clamp(input.uv + refract_uv + chroma_uv, vec2(0.001), vec2(0.999));
        let uv_b = clamp(input.uv + refract_uv - chroma_uv, vec2(0.001), vec2(0.999));
        let sample_r = textureSampleLevel(layer_texture, layer_sampler, uv_r, 0.0);
        let sample_b = textureSampleLevel(layer_texture, layer_sampler, uv_b, 0.0);
        rgb = vec3(sample_r.r, sample_g.g, sample_b.b);
    }

    let fresnel = edge * edge * edge;
    let light_dir = normalize(vec2(-0.35, -0.94));
    let specular = max(dot(normal, light_dir), 0.0) * fresnel;
    let gain = clamp(refraction / 8.0, 0.25, 1.0);
    let sheen = (fresnel * 0.08 + specular * 0.22) * gain;
    rgb = min(rgb + vec3(sheen) * sample_g.a, vec3(sample_g.a));
    return vec4(rgb, sample_g.a) * (coverage * input.opacity);
}
