struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct CompositeParams {
    values: vec4<f32>,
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

@group(0) @binding(0) var emission_texture: texture_2d<f32>;
@group(0) @binding(1) var near_glow_texture: texture_2d<f32>;
@group(0) @binding(2) var far_glow_texture: texture_2d<f32>;
@group(0) @binding(3) var light_sampler: sampler;
@group(0) @binding(4) var<uniform> params: CompositeParams;

fn phosphor_grain(pixel_position: vec2<f32>) -> f32 {
    let noise = fract(sin(dot(pixel_position, vec2<f32>(12.9898, 78.233))) * 43758.5453);
    return noise - 0.5;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    let core = textureSample(emission_texture, light_sampler, input.uv).r;
    let near_field = textureSample(near_glow_texture, light_sampler, input.uv).r;
    let far_field = textureSample(far_glow_texture, light_sampler, input.uv).r;
    let halo = max(near_field * 0.70 + far_field * 0.30 - core * 0.56, 0.0);

    let emission = pow(core, 0.78);
    let diffuse = pow(halo, 0.72) * params.values.x;
    let grain = phosphor_grain(input.position.xy) * 0.025;

    let dark_panel = vec3<f32>(0.004, 0.005, 0.0015);
    let phosphor_yellow = vec3<f32>(1.0, 0.72, 0.12);
    let bright_core = vec3<f32>(1.0, 0.91, 0.46);
    let linear_color = dark_panel
        + bright_core * emission * (0.98 + grain)
        + phosphor_yellow * diffuse * 0.78;
    return vec4<f32>(vec3<f32>(1.0) - exp(-linear_color * 1.38), 1.0);
}
