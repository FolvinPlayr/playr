// One direction of a blur: `u[0].xy` is the step between samples.
void main() {
    vec3 c = texture(prev, uv).rgb * 0.227;
    for (int i = 1; i < 5; i++) {
        float w = i == 1 ? 0.194 : i == 2 ? 0.122 : i == 3 ? 0.054 : 0.0165;
        vec2 d = u[0].xy * float(i);
        c += (texture(prev, uv + d).rgb + texture(prev, uv - d).rgb) * w;
    }
    result = vec4(c, 1.0);
}
