precision highp float;

in vec2 v_uv;
out vec4 out_color;

uniform sampler2D u_frame;

void main() {
    // The source contains byte values 0 and 1. NEAREST filtering makes each logical EL cell a
    // stable physical-pixel aperture instead of a scale-dependent linear ramp.
    float emission = clamp(texture(u_frame, clamp(v_uv, vec2(0.0), vec2(1.0))).r * 255.0, 0.0, 1.0);
    out_color = vec4(emission, emission, emission, 1.0);
}
