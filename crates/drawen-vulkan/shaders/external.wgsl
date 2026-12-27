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
    sdr_white_level: f32,
    hdr_output: f32,
};

var<immediate> pc: PushConstants;

struct InstanceInput {
    @location(0) origin: vec2<f32>,
    @location(1) xform: vec4<f32>,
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

// SMPTE ST 2084 PQ EOTF -> linear scRGB (1.0 = 80 nits, peak PQ 10000 nits = 125.0).
fn pq_to_linear_scrgb(pq: vec3<f32>) -> vec3<f32> {
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let c1 = 0.8359375;
    let c2 = 18.8515625;
    let c3 = 18.6875;
    let p = pow(max(pq, vec3<f32>(0.0)), vec3<f32>(1.0 / m2));
    let num = max(p - vec3<f32>(c1), vec3<f32>(0.0));
    let den = max(vec3<f32>(c2) - vec3<f32>(c3) * p, vec3<f32>(0.000001));
    return pow(num / den, vec3<f32>(1.0 / m1)) * 125.0;
}

// Smooth luminance-preserving Reinhard tone-mapping for compositing HDR
// surfaces onto an SDR render target without harsh highlight clipping.
fn tonemap_to_sdr(rgb: vec3<f32>) -> vec3<f32> {
    let clamped = max(rgb, vec3<f32>(0.0));
    let luma = dot(clamped, vec3<f32>(0.2126, 0.7152, 0.0722));
    if (luma <= 0.0001) {
        return vec3<f32>(0.0);
    }
    let mapped = luma / (1.0 + luma);
    return clamp(clamped * (mapped / luma), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn sample_crisp(uv: vec2<f32>, tex_size: vec2<f32>, fw: vec2<f32>) -> vec4<f32> {
    let texel = uv * tex_size;
    let base = floor(texel - vec2<f32>(0.5)) + vec2<f32>(0.5);
    let frac = texel - base;
    let sharp_frac = clamp((frac - vec2<f32>(0.5)) / fw + vec2<f32>(0.5), vec2<f32>(0.0), vec2<f32>(1.0));
    let crisp_uv = (base + sharp_frac) / tex_size;
    return textureSampleLevel(source_texture, source_sampler, crisp_uv, 0.0);
}

fn sample_cas(uv: vec2<f32>, tex_size: vec2<f32>, sharpness: f32) -> vec4<f32> {
    let inv = vec2<f32>(1.0) / max(tex_size, vec2<f32>(1.0));
    let c = textureSampleLevel(source_texture, source_sampler, uv, 0.0);
    let n = textureSampleLevel(source_texture, source_sampler, uv + vec2<f32>(0.0, -inv.y), 0.0).rgb;
    let s = textureSampleLevel(source_texture, source_sampler, uv + vec2<f32>(0.0, inv.y), 0.0).rgb;
    let w = textureSampleLevel(source_texture, source_sampler, uv + vec2<f32>(-inv.x, 0.0), 0.0).rgb;
    let e = textureSampleLevel(source_texture, source_sampler, uv + vec2<f32>(inv.x, 0.0), 0.0).rgb;
    let mn = min(c.rgb, min(min(n, s), min(w, e)));
    let mx = max(c.rgb, max(max(n, s), max(w, e)));
    let amp = clamp(
        min(mn, vec3<f32>(1.0) - mx) / max(mx, vec3<f32>(0.0001)),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
    let peak = -1.0 / mix(8.0, 5.0, clamp(sharpness, 0.0, 1.0));
    let weight = sqrt(amp) * peak;
    let sharpened = (c.rgb + (n + s + w + e) * weight) / (vec3<f32>(1.0) + 4.0 * weight);
    return vec4<f32>(max(sharpened, vec3<f32>(0.0)), c.a);
}

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    // Compute derivatives in uniform control flow before branching on upscale mode.
    let tex_size = vec2<f32>(textureDimensions(source_texture, 0));
    let fw = max(fwidth(input.uv * tex_size), vec2<f32>(0.0001));
    // input.tint.z selects the upscaling filter:
    //   0.0      = standard hardware sampler (Linear or Nearest)
    //   < 0.0    = anti-aliased pixel-art crisp scaling (sharp-bilinear)
    //   > 0.0    = 1-pass Contrast Adaptive Sharpening (CAS), strength = tint.z
    var sample: vec4<f32>;
    if (input.tint.z < -0.5) {
        sample = sample_crisp(input.uv, tex_size, fw);
    } else if (input.tint.z > 0.001) {
        sample = sample_cas(input.uv, tex_size, input.tint.z);
    } else {
        sample = textureSampleLevel(source_texture, source_sampler, input.uv, 0.0);
    }
    // input.tint.x >= 0.5 forces opaque alpha = 1.0 (for Wayland XRGB/XBGR
    // buffers whose X channel may contain uninitialized garbage).
    let force_opaque = input.tint.x >= 0.5;
    let alpha = select(clamp(sample.a, 0.0, 1.0), 1.0, force_opaque);
    if (alpha <= 0.0) {
        return vec4(0.0);
    }
    let faded = alpha * input.tint.a;
    // input.tint.y selects the color-space convention:
    //   0.0 = premultiplied sRGB (default, Wayland ARGB8888 / browser)
    //   1.0 = straight sRGB
    //   2.0 = premultiplied linear SDR
    //   3.0 = HDR10 PQ ST2084 (10-bit game/video surface)
    //   4.0 = scRGB extended linear HDR (FP16 surface, 1.0 = 80 nits)
    if (input.tint.y >= 3.5) {
        var linear = select(sample.rgb / alpha, sample.rgb, force_opaque);
        if (pc.hdr_output < 0.5) {
            linear = tonemap_to_sdr(linear);
        }
        return vec4(linear * faded, faded);
    }
    if (input.tint.y >= 2.5) {
        let straight_pq = select(sample.rgb / alpha, sample.rgb, force_opaque);
        var linear = pq_to_linear_scrgb(straight_pq);
        if (pc.hdr_output < 0.5) {
            linear = tonemap_to_sdr(linear);
        }
        return vec4(linear * faded, faded);
    }
    if (input.tint.y >= 1.5) {
        let rgb = select(sample.rgb * input.tint.a, sample.rgb * faded, force_opaque);
        return vec4(rgb * pc.sdr_white_level, faded);
    }
    let straight = select(sample.rgb / alpha, sample.rgb, force_opaque || input.tint.y >= 0.5);
    return vec4(srgb_to_linear(straight) * pc.sdr_white_level * faded, faded);
}
