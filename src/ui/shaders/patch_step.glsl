// Patchwork: bright shapes wander over a quilt whose squares soak up whatever touches them.
// u[0].x: the size of a square in pixels. u[1].xyz: colour of the shapes' rims.
vec3 paint(vec3 c, vec2 p, vec2 at, float size, float angle, float corners, vec3 mid, vec3 rim, float solid) {
    float d = polygon(turn(angle) * (p - at) / size, corners);
    float px = 1.0 / (size * res.y);
    c = mix(c, mix(mid, rim, clamp(d, 0.0, 1.0)), smoothstep(1.0 + px, 1.0 - px, d) * mix(solid, 1.0, clamp(d, 0.0, 1.0)));
    return mix(c, u[1].xyz, smoothstep(2.0 * px, 0.6 * px, abs(d - 1.0)));
}

vec3 tone(vec3 speed, vec3 start) { return 0.5 + 0.5 * sin(time * speed + start); }

void main() {
    // Everything is drawn towards the edges of its square, and stuck in a jagged pattern.
    vec2 g = (uv - 0.5) * res * TAU * 0.5 / u[0].x;
    vec2 pull = clamp(tan(g), -60.0, 60.0) * 3.0 / res;
    vec3 c = texture(prev, uv - pull).rgb + lum(grain(time * 60.0)) / 30.0;
    c = mix(c, 1.0 - c.bgr, 0.01) - 0.029;

    float asp = res.x / res.y;
    vec2 p = vec2(uv.x * asp, uv.y);
    vec2 m = vec2(asp, 1.0);
    vec2 a = vec2(0.5 + 0.13 * sin(time * 0.9) + 0.25 * sin(time * 0.31), 0.5 + 0.22 * sin(time * 0.5));
    vec2 b = vec2(0.5 + 0.16 * cos(time) + 0.28 * sin(time * 0.42), 0.5 + 0.18 * sin(time * 1.2) + 0.2 * cos(time * 0.45));
    vec2 d = vec2(0.5 + 0.24 * cos(time * 2.3) + 0.18 * cos(time * 0.8), 0.5 + 0.26 * sin(time * 2.1) + 0.13 * sin(time * 1.7));
    vec2 e = vec2(0.5 + 0.07 * cos(time * 0.5) + 0.36 * sin(time * 1.4), 0.5 + 0.33 * cos(time * 1.4));
    c = paint(c, p, a * m, 0.1 + 0.05 * loud.x, time * 0.4, 9.0, c.brg, tone(vec3(0.7, 0.9, 1.1), vec3(1.0, 3.0, 5.0)), 0.6);
    c = paint(c, p, b * m, 0.05 + 0.1 * loud.x, 3.0 * abs(tan(time)), 3.0, tone(vec3(1.1, 1.5, 0.6), vec3(0.0, 1.6, 0.0)), 1.0 - tone(vec3(1.1, 1.5, 0.6), vec3(0.0, 1.6, 0.0)), 1.0);
    c = paint(c, p, d * m, 0.06 + 0.06 * loud.y, time * 2.4, 4.0, tone(vec3(1.01, 1.06, 1.05), vec3(5.0, 2.0, 1.0)), tone(vec3(1.09, 1.06, 1.04), vec3(3.0, 1.0, 4.0)), 1.0);
    c = paint(c, p, e * m, 0.05 + 0.06 * loud.z, time, 5.0, tone(vec3(1.01, 0.86, 1.05), vec3(2.0, 3.0, 1.0)), tone(vec3(1.19, 1.36, 0.74), vec3(3.0, 2.0, 4.0)), 1.0);

    // A ring in the middle, shaken by the sound.
    vec2 q = p - 0.5 * m;
    float t = atan(q.y, q.x);
    float ring = 0.3 + 0.07 * (loud.x - 0.8) + 0.02 * loud.y * sin(t * 5.0 + time * 7.0) + 0.012 * loud.z * sin(t * 13.0 - time * 11.0);
    c = mix(c, vec3(0.55), 0.6 * smoothstep(2.0, 0.8, abs(length(q) - ring) * res.y));
    result = vec4(clamp(c, 0.0, 1.0), 1.0);
}
