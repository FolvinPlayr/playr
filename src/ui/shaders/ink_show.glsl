// Ink, lit from the side: slopes shine like wet paint, and the inks take slowly turning colours.
// u[3].yzw: the warm colour of the thick ink.
vec3 show() {
    vec2 px = 1.0 / res;
    vec3 c = texture(prev, uv).rgb;
    vec3 n = texture(near, uv).rgb;
    vec2 fine = vec2(texture(prev, uv + vec2(px.x, 0)).g - texture(prev, uv - vec2(px.x, 0)).g,
                     texture(prev, uv + vec2(0, px.y)).g - texture(prev, uv - vec2(0, px.y)).g);
    vec2 soft = vec2(texture(near, uv + vec2(px.x * 2.0, 0)).g - texture(near, uv - vec2(px.x * 2.0, 0)).g,
                     texture(near, uv + vec2(0, px.y * 2.0)).g - texture(near, uv - vec2(0, px.y * 2.0)).g);
    vec2 slope = fine * 2.5 + soft;
    float shine = 1.7 * pow(length(slope) * 0.8, 0.7) + 1.6 * n.g;
    vec3 warm = u[3].yzw;
    vec3 cool = mix(vec3(0.22, 0.32, 0.6), warm.bgr, 0.35);
    vec3 far = texture(wide, uv - soft).rgb;
    vec3 col = mix(shine * cool, warm * 2.2, far.r);
    col *= (1.0 - 0.75 * texture(near, uv - slope).r) * (1.0 - 0.6 * c.r);
    col = mix(col, col.gbr, smoothstep(0.25, 0.8, n.g) * 0.6);
    col *= 1.0 - min(1.0, 2.6 * n.b) * 0.8;
    // The third ink is the white, glossy one.
    vec2 b = vec2(texture(near, uv + vec2(px.x * 3.0, 0)).b - texture(near, uv - vec2(px.x * 3.0, 0)).b,
                  texture(near, uv + vec2(0, px.y * 3.0)).b - texture(near, uv - vec2(0, px.y * 3.0)).b);
    float lit = clamp(0.62 + dot(soft * 2.0 + b, vec2(1.6, 2.6)), 0.0, 1.0);
    vec3 gloss = mix(vec3(0.1, 0.1, 0.13), vec3(1.15), smoothstep(0.1, 0.95, lit)) + 0.25 * warm * (1.0 - lit);
    return mix(col, gloss, smoothstep(0.25, 0.7, c.b));
}
