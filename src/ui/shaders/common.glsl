// Shared by all the visualizer's shaders. `prev` is the picture so far, `near` and `wide` the
// same picture blurred a little and a lot.
precision highp float;
in vec2 uv;
out vec4 result;
uniform sampler2D prev, near, wide;
uniform vec2 res;      // size of the picture
uniform float time;    // seconds of music shown so far
uniform float hit;     // 1 in the step a beat falls on
uniform float pulse;   // 1 on a beat, then fading
uniform float seed;    // changes with every beat
uniform vec3 loud;     // bass, middle, treble: about 1 is usual for the song
uniform vec4 u[4];     // the style's own numbers, see vizgl.rs

const float TAU = 6.2831853;

float lum(vec3 c) { return dot(c, vec3(0.3, 0.5, 0.2)); }

mat2 turn(float a) { float c = cos(a), s = sin(a); return mat2(c, s, -s, c); }

float hash(vec3 p) {
    p = fract(p * vec3(0.1031, 0.1030, 0.0973));
    p += dot(p, p.yzx + 33.33);
    return fract((p.x + p.y) * p.z);
}

vec3 grain(float salt) {
    vec3 p = vec3(floor(uv * res), mod(salt, 977.0));
    return vec3(hash(p), hash(p + 71.7), hash(p + 153.1));
}

// Soft random clouds, drifting with z.
float cloud(vec3 p) {
    vec3 i = floor(p), f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    vec4 a = vec4(hash(i), hash(i + vec3(1, 0, 0)), hash(i + vec3(0, 1, 0)), hash(i + vec3(1, 1, 0)));
    vec4 b = vec4(hash(i + vec3(0, 0, 1)), hash(i + vec3(1, 0, 1)), hash(i + vec3(0, 1, 1)), hash(i + vec3(1, 1, 1)));
    vec4 m = mix(a, b, f.z);
    vec2 n = mix(m.xz, m.yw, f.x);
    return mix(n.x, n.y, f.y);
}

// How far out `p` is in a regular polygon with `n` corners: 0 in the middle, 1 on its edge.
float polygon(vec2 p, float n) {
    float part = TAU / n;
    float a = atan(p.y, p.x);
    return length(p) * cos(a - part * floor(a / part + 0.5)) / cos(part * 0.5);
}
