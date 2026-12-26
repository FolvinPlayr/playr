// Puts a style's picture (its `show`) on screen, with round corners. What's black is see-through.
uniform float corner;   // radius, in the picture's pixels
void main() {
    vec3 c = clamp(show(), 0.0, 1.0);
    vec2 d = abs(uv - 0.5) * res - res * 0.5 + corner;
    float cover = clamp(0.5 + corner - length(max(d, 0.0)), 0.0, 1.0);
    float a = clamp(max(c.r, max(c.g, c.b)) * 1.6, 0.0, 1.0);
    result = vec4(c, a) * cover;
}
