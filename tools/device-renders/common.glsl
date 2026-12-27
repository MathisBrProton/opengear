#version 300 es
// Unidirectional path tracer over signed distance fields.
// A scene provides: vec2 map(vec3 p) -> (distance, material id)
//                   Mat material(float id, vec3 p, inout vec3 n)
precision highp float;
precision highp int;
uniform vec2 uRes;
uniform int uSample;
uniform vec3 uEye, uAt;
uniform float uFov, uBound, uKey, uRim;
out vec4 outColor;

const float PI = 3.14159265;
struct Mat { vec3 base; float rough; float metal; vec3 emit; };

// ---- random ----
uint seed;
float rnd() {
  seed = seed * 747796405u + 2891336453u;
  uint w = ((seed >> ((seed >> 28u) + 4u)) ^ seed) * 277803737u;
  return float((w >> 22u) ^ w) / 4294967296.0;
}
float hash1(vec2 p) { return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453); }
float vnoise(vec2 p) {
  vec2 i = floor(p), f = fract(p); f = f * f * (3.0 - 2.0 * f);
  return mix(mix(hash1(i), hash1(i + vec2(1, 0)), f.x), mix(hash1(i + vec2(0, 1)), hash1(i + vec2(1, 1)), f.x), f.y);
}

// ---- shapes ----
mat2 rot(float a) { float c = cos(a), s = sin(a); return mat2(c, -s, s, c); }
float box2(vec2 p, vec2 b) { vec2 q = abs(p) - b; return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0); }
float rbox2(vec2 p, vec2 b, float r) { return box2(p, b - r) - r; }
float rbox(vec3 p, vec3 b, float r) { vec3 q = abs(p) - b + r; return length(max(q, 0.0)) + min(max(q.x, max(q.y, q.z)), 0.0) - r; }
// Extrudes a 2D distance along an axis coordinate z, with rounded edges.
float extrude(float d2, float z, float h, float r) { vec2 w = vec2(d2, abs(z) - h) + r; return min(max(w.x, w.y), 0.0) + length(max(w, 0.0)) - r; }
float capsule(vec3 p, vec3 a, vec3 b, float r) { vec3 pa = p - a, ba = b - a; return length(pa - ba * clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0)) - r; }
float smin(float a, float b, float k) { float h = max(k - abs(a - b), 0.0) / k; return min(a, b) - h * h * k * 0.25; }
// 45 degree cut of the corners of a box.
float chamfer2(vec2 p, vec2 b, float c) { vec2 q = abs(p) - b; return max(max(q.x, q.y), (q.x + q.y + c) * 0.70711); }
vec2 un(vec2 a, vec2 b) { return a.x < b.x ? a : b; }

// Brand light: cyan to blue to violet.
vec3 spectrum(float t) {
  t = clamp(t, 0.0, 1.0);
  vec3 a = vec3(0.02, 0.72, 0.86), b = vec3(0.10, 0.24, 1.0), c = vec3(0.56, 0.14, 0.98);
  return t < 0.5 ? mix(a, b, smoothstep(0.0, 1.0, t * 2.0)) : mix(b, c, smoothstep(0.0, 1.0, t * 2.0 - 1.0));
}

// Fan rotor facing +z, radius R. Returns (distance, 0 blade / 1 hub).
vec2 rotor(vec3 p, float R, float hub, float count, float ring) {
  float r = length(p.xy), step_ = 2.0 * PI / count, k = clamp(r / R, 0.0, 1.0);
  float a0 = mod(atan(p.y, p.x) + k * 0.95, step_) - 0.5 * step_;
  float wide = mix(0.17, 0.30, smoothstep(0.25, 1.0, k)) * R * (9.0 / count);
  mat2 tilt = rot(mix(0.85, 0.48, k));
  float blade = 1e3;
  // Blades overlap once tilted: the two neighbours count as well.
  for (int i = -1; i <= 1; i++) {
    vec2 q = tilt * vec2((a0 + float(i) * step_) * max(r, 0.3 * R), p.z);
    q.y += 0.06 * R * (q.x * q.x) / (wide * wide);
    vec2 w = vec2(abs(q.x) - wide, abs(q.y) - 0.016 * R);
    blade = min(blade, length(max(w, 0.0)) + min(max(w.x, w.y), 0.0));
  }
  blade = max(blade * 0.6 - 0.004 * R, max(r - R, hub * 0.8 - r));
  vec2 res = vec2(blade, 0.0);
  float h = extrude(r - hub, p.z - 0.02 * R, 0.17 * R, 0.035 * R);
  res = un(res, vec2(h, 1.0));
  if (ring > 0.0) res = un(res, vec2(extrude(abs(r - R) - 0.02 * R, p.z, ring, 0.012 * R), 0.0));
  return res;
}

// Dark aurora shown on screens, uv in 0..1.
vec3 wallpaper(vec2 uv) {
  vec3 c = mix(vec3(0.004, 0.006, 0.016), vec3(0.010, 0.012, 0.034), uv.y);
  for (int i = 0; i < 5; i++) {
    float f = float(i), x = uv.x * 2.2 + f * 0.37;
    float y = 0.30 + 0.09 * f + 0.17 * sin(x * 1.7 + f * 0.8) + 0.06 * sin(x * 3.9 - f);
    float d = uv.y - y;
    float glow = d > 0.0 ? exp(-d * (5.0 + f)) : exp(d * 42.0);
    c += spectrum(uv.x * 0.75 + 0.10 * f) * glow * (0.34 - 0.035 * f);
  }
  return c;
}
