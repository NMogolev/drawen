struct VertexInput {
    @location(0) position: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) texel_size: vec2<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) texel_size: vec2<f32>,
};

@vertex
fn vertex(input: VertexInput) -> VertexOutput {
    var output: VertexOutput;
    output.position = vec4(input.position, 0.0, 1.0);
    output.uv = input.uv;
    output.texel_size = input.texel_size;
    return output;
}

@group(0) @binding(0) var source_texture: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;

@fragment
fn blit(input: VertexOutput) -> @location(0) vec4<f32> {
    return textureSample(source_texture, source_sampler, input.uv);
}

@fragment
fn down(input: VertexOutput) -> @location(0) vec4<f32> {
    let hp = input.texel_size * 0.5;
    var sum = textureSample(source_texture, source_sampler, input.uv) * 4.0;
    sum += textureSample(source_texture, source_sampler, input.uv + vec2(-hp.x, -hp.y));
    sum += textureSample(source_texture, source_sampler, input.uv + vec2(hp.x, hp.y));
    sum += textureSample(source_texture, source_sampler, input.uv + vec2(hp.x, -hp.y));
    sum += textureSample(source_texture, source_sampler, input.uv + vec2(-hp.x, hp.y));
    return sum / 8.0;
}

@fragment
fn up(input: VertexOutput) -> @location(0) vec4<f32> {
    let hp = input.texel_size * 0.5;
    var sum = textureSample(source_texture, source_sampler, input.uv + vec2(-2.0 * hp.x, 0.0));
    sum += textureSample(source_texture, source_sampler, input.uv + vec2(-hp.x, hp.y)) * 2.0;
    sum += textureSample(source_texture, source_sampler, input.uv + vec2(0.0, 2.0 * hp.y));
    sum += textureSample(source_texture, source_sampler, input.uv + vec2(hp.x, hp.y)) * 2.0;
    sum += textureSample(source_texture, source_sampler, input.uv + vec2(2.0 * hp.x, 0.0));
    sum += textureSample(source_texture, source_sampler, input.uv + vec2(hp.x, -hp.y)) * 2.0;
    sum += textureSample(source_texture, source_sampler, input.uv + vec2(0.0, -2.0 * hp.y));
    sum += textureSample(source_texture, source_sampler, input.uv + vec2(-hp.x, -hp.y)) * 2.0;
    return sum / 12.0;
}
