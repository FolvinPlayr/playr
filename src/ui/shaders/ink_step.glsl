// Ink: three inks that creep along their own edges and set each other off, so patches of one
// keep growing into the others. Stirred by three whirls; beats drop glowing pentagons in.
// u[0].xyz / u[1].xyz: the window of each ink's strength in which it feeds the next one.
// u[2]: the latest pentagon (x, y, size, angle). u[3].x: its strength now.
vec2 asp;

vec2 whirl(vec2 p, vec2 at, float size, float power) {
    vec2 d = p - at * asp;
    return vec2(d.y, -d.x) * power * (1.0 - smoothstep(size * 0.5, size, length(d)));
}

void main() {
    asp = vec2(res.x / res.y, 1.0);
    vec2 p = uv * asp;
    float side = max(1.0, asp.x * 0.45);
    // Everything slowly grows, away from a wandering point.
    vec2 move = (vec2(0.5 + 0.45 * sin(time * 0.13), 0.5 + 0.8 * cos(time * 0.21)) * asp - p) * 0.008;
    move += whirl(p, vec2(0.5 + 0.3 * sin(time * 0.62), 0.5 + 0.2 * cos(time * 1.6)), 0.42 * side, 0.05 * loud.x);
    move -= whirl(p, vec2(0.5 + 0.38 * sin(time * 1.9), 0.5 + 0.3 * cos(time * 2.4)), 0.3 * side, 0.09 * loud.y);
    move += whirl(p, vec2(0.5 - 0.42 * sin(time * 1.3), 0.5 + 0.4 * cos(time * 1.1)), 0.22 * side, 0.13 * loud.z);
    move /= asp;

    // Where the picture stands out from its surroundings it moves a lot, elsewhere hardly.
    float edge = lum(texture(prev, uv + move * 4.0).rgb) - lum(texture(near, uv - move * 8.0).rgb);
    vec3 dust = grain(time * 60.0) - 0.5;
    vec3 c = texture(prev, uv + move * edge * 8.0 + dust.xy * 0.2 / res).rgb + dust * 0.0035;

    vec3 q = vec3(p * 3.0, time * 0.25);
    vec3 feed = smoothstep(0.35, 0.8, vec3(cloud(q), cloud(q + 19.0), cloud(q + 47.0))) * vec3(0.3, 0.22, 0.3);
    c.g += c.r > u[0].x && c.r <= u[1].x ? feed.x : 0.0;
    c.b += c.g > u[0].y && c.g <= u[1].y ? feed.y : 0.0;
    c.r += c.b > u[0].z && c.b <= u[1].z ? feed.z : 0.0;
    // They dry up again, each in its own rhythm.
    c -= vec3(0.02, 0.022, 0.05) * (0.5 + 0.5 * sin(time * vec3(0.31, 0.23, 0.41) + vec3(0.0, 2.0, 4.0))) + vec3(0.002, 0.002, 0.02);

    vec2 d = turn(u[2].w) * (p - u[2].xy * asp) / u[2].z;
    float inside = 1.0 - polygon(d, 5.0);
    c = mix(c, vec3(1.0), smoothstep(0.0, 0.9, inside) * u[3].x);
    result = vec4(clamp(c, 0.0, 1.0), 1.0);
}
