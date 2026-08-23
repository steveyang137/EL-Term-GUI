precision highp float;

in vec2 v_uv;
out vec4 out_color;

uniform sampler2D u_source;
uniform vec2 u_texel_step;

float light_sample(vec2 uv) {
    // Render targets use conventional OpenGL orientation; v_uv is top-down for the Frame input.
    vec2 target_uv = vec2(v_uv.x, 1.0 - v_uv.y);
    return texture(u_source, clamp(target_uv + uv, vec2(0.0), vec2(1.0))).r;
}

void main() {
    // Bilinear-optimized nine-tap Gaussian kernel, evaluated as five texture reads per axis.
    float light = light_sample(vec2(0.0)) * 0.2270270270;
    light += light_sample( u_texel_step * 1.3846153846) * 0.3162162162;
    light += light_sample(-u_texel_step * 1.3846153846) * 0.3162162162;
    light += light_sample( u_texel_step * 3.2307692308) * 0.0702702703;
    light += light_sample(-u_texel_step * 3.2307692308) * 0.0702702703;
    out_color = vec4(light, light, light, 1.0);
}
