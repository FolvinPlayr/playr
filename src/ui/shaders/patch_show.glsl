// Patchwork: frayed by a fine zigzag, and only what stands out from its surroundings shows.
vec3 show() {
    vec2 at = uv + 2.0 / res * vec2(cos(uv.y * res.y / 2.0), sin(uv.x * res.x / 2.0));
    vec3 c = clamp(texture(near, at).rgb, 0.0, 1.0) * max(texture(prev, at).rgb - texture(wide, at).rgb, 0.0);
    return (1.55 + 0.5 * pulse) * sqrt(c);
}
