// Neon: copies of the picture fly past one behind the other, only their outlines glowing,
// with small lamps hanging between them.
// u[2]: how far the flight is, sideways drift x, y, all bands' loudness.
vec3 show() {
    vec2 asp = vec2(res.x / res.y, 1.0);
    vec2 q = (uv - 0.5) * asp;
    vec3 col = vec3(0.0);
    for (int i = 0; i < 4; i++) {
        float n = float(i);
        float far = 1.0 - fract(0.25 * n + u[2].x);
        float bright = sqrt(far) * (1.0 - far) * 4.0;
        vec2 at = fract(turn(n * TAU / 4.0) * q * 1.5 * far + 0.5 + u[2].yz * (n - 1.5));
        // 1 / 255 steps in the picture show up as bands without a little noise.
        vec3 line = mix(texture(prev, at).rgb, texture(near, at).rgb, 0.45) - 0.9 * texture(wide, at).rgb;
        // The faintest leftovers would only be speckles.
        col = max(col, max(line - 0.05, 0.0) * bright);
    }
    vec2 s = 0.4 * cos(q * 13.0 + time) - lum(col);
    vec3 tint = 0.6 + 0.4 * cos(time * 0.21 + vec3(0.0, 2.1, 4.2));
    float lamp = 0.018 / max(length(s), 0.018);
    vec3 haze = 0.3 * texture(wide, uv).rgb;
    return haze + col * (1.55 + 0.5 * pulse) + lamp * u[2].w * tint;
}
