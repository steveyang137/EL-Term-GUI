const vec2 POSITIONS[3] = vec2[3](
    vec2(-1.0, -1.0),
    vec2( 3.0, -1.0),
    vec2(-1.0,  3.0)
);

out vec2 v_uv;

void main() {
    vec2 position = POSITIONS[gl_VertexID];
    gl_Position = vec4(position, 0.0, 1.0);
    // Frame rows are stored top-to-bottom, while OpenGL texture coordinates start at the bottom.
    v_uv = vec2(position.x * 0.5 + 0.5, 0.5 - position.y * 0.5);
}
