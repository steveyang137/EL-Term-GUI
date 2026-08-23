precision highp float;

in vec2 v_uv;
out vec4 out_color;

uniform sampler2D u_emission;
uniform sampler2D u_near_glow;
uniform sampler2D u_far_glow;
uniform float u_glow_strength;

float phosphor_grain(vec2 pixel_position) {
    float noise = fract(sin(dot(pixel_position, vec2(12.9898, 78.233))) * 43758.5453);
    return noise - 0.5;
}

void main() {
    vec2 target_uv = vec2(v_uv.x, 1.0 - v_uv.y);
    float core = texture(u_emission, target_uv).r;
    float near_field = texture(u_near_glow, target_uv).r;
    float far_field = texture(u_far_glow, target_uv).r;
    float halo = max(near_field * 0.70 + far_field * 0.30 - core * 0.56, 0.0);

    // ZnS:Mn panels have a warm yellow emission and a steep luminance onset above their drive
    // threshold. Both optical scales were convolved before this full-resolution composite pass.
    float emission = pow(core, 0.78);
    float diffuse = pow(halo, 0.72) * u_glow_strength;
    float grain = phosphor_grain(gl_FragCoord.xy) * 0.025;

    vec3 dark_panel = vec3(0.004, 0.005, 0.0015);
    vec3 phosphor_yellow = vec3(1.0, 0.72, 0.12);
    vec3 bright_core = vec3(1.0, 0.91, 0.46);
    vec3 linear_color = dark_panel
        + bright_core * emission * (0.98 + grain)
        + phosphor_yellow * diffuse * 0.78;
    // No temporal history: energized and de-energized cells follow the current Frame immediately.
    out_color = vec4(vec3(1.0) - exp(-linear_color * 1.38), 1.0);
}
