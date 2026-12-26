// Neon: a wire frame tumbles through and leaves its trail; each beat throws in a new one of
// another colour, and every few beats tear the picture into rings.
// u[1].w: 1 in the step that tears.
// u[0]: the frame (x, y, size, angle). u[1].xyz: its colour.
void main() {
    vec2 asp = vec2(res.x / res.y, 1.0);
    vec2 q = (uv - 0.5) * asp;
    vec3 c = texture(prev, uv).rgb;
    if (u[1].w > 0.5) {
        float r = max(length(q), 1e-3);
        vec2 tear = clamp(tan(r * 1.1 + seed * 64.0) * q / r, -16.0, 16.0) / 20.0;
        vec2 at = uv + tear / asp;
        vec2 s = 0.4 * sin(q * 12.0);
        vec3 spark = (0.5 + 0.5 * cos(seed * 9.0 + vec3(0.0, 2.1, 4.2))) * 0.015 / max(length(s), 0.01);
        c = texture(prev, fract(at)).rgb - 0.04 * texture(near, fract(at)).rgb + spark - 0.05;
    }
    // Inside the frame: the picture again, smaller and turned, in the frame's colour.
    vec2 local = turn(u[0].w) * (q - (u[0].xy - 0.5) * asp) / u[0].z;
    float d = polygon(local, 4.0);
    if (d < 1.0) {
        vec3 inner = texture(prev, fract(0.5 + turn(time) * local * 0.36 / asp)).rgb;
        c = mix(c, inner * (0.25 + 0.75 * u[1].xyz), 0.85 * (1.0 - d));
    }
    float wire = smoothstep(1.6, 0.4, abs(d - 1.0) * u[0].z * res.y * 0.707);
    c = mix(c, u[1].xyz, wire * 0.3);
    c += (grain(time * 60.0) - 0.5) / 255.0 - 0.0015;
    result = vec4(clamp(c, 0.0, 1.0), 1.0);
}
