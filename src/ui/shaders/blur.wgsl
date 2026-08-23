struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct BlurParams {
    texel_step: vec2<f32>,
    _padding: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VertexOutput {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 3.0, -1.0),
        vec2<f32>(-1.0,  3.0),
    );
    let position = positions[vertex_index];
    var output: VertexOutput;
    output.position = vec4<f32>(position, 0.0, 1.0);
    output.uv = vec2<f32>(position.x * 0.5 + 0.5, 0.5 - position.y * 0.5);
    return output;
}

@group(0) @binding(0) var source_texture: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;
@group(0) @binding(2) var<uniform> params: BlurParams;

fn light_sample(uv: vec2<f32>) -> f32 {
    return textureSample(source_texture, source_sampler, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0))).r;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    var light = light_sample(input.uv) * 0.2270270270;
    light += light_sample(input.uv + params.texel_step * 1.3846153846) * 0.3162162162;
    light += light_sample(input.uv - params.texel_step * 1.3846153846) * 0.3162162162;
    light += light_sample(input.uv + params.texel_step * 3.2307692308) * 0.0702702703;
    light += light_sample(input.uv - params.texel_step * 3.2307692308) * 0.0702702703;
    return vec4<f32>(light, light, light, 1.0);
}
