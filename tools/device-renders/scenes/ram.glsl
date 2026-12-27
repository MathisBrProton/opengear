// camera {"eye":[-2.7,2.0,7.5],"at":[0.02,0.0,0.0],"fov":22,"bound":1.9,"size":[720,560],"exposure":1.05}
// Kit of two DDR5 modules: low black heat spreader, brushed centre band, full-width light bar.
// One unit is 50 mm: a module is 2.66 wide and 0.88 high.

// Top edge of the metal: lower at both ends, where the light bar wraps down.
float shoulder(float x) { return mix(0.285, 0.205, smoothstep(0.0, 1.0, clamp((abs(x) - 0.88) / 0.13, 0.0, 1.0))); }
float line(vec2 p, vec2 a, vec2 n) { return dot(p - a, normalize(n)); }

vec2 module(vec3 p) {
  float ax = abs(p.x), az = abs(p.z);
  // PCB and gold contacts
  float notch = box2(p.xy - vec2(0.10, -0.47), vec2(0.022, 0.06));
  vec2 r = vec2(extrude(max(box2(p.xy - vec2(0.0, -0.1), vec2(1.33, 0.355)), -notch), p.z, 0.014, 0.003), 1.0);
  float cx = p.x - 0.036 * round(p.x / 0.036);
  float pin = max(rbox(vec3(cx, p.y + 0.408, az - 0.0145), vec3(0.0125, 0.034, 0.0022), 0.001), ax - 1.28);
  r = un(r, vec2(max(pin, 0.045 - abs(p.x - 0.10)), 2.0));

  // Light bar: runs the full width, ends cut at an angle
  float outer = max(box2(p.xy - vec2(0.0, 0.14), vec2(1.33, 0.262)), line(vec2(ax, p.y), vec2(1.33, 0.315), vec2(1.0, 0.95)));
  float bar = max(outer, 0.10 - p.y);
  r = un(r, vec2(extrude(bar, p.z, 0.066, 0.026) * 0.95, 4.0));

  // Heat spreader over it
  float metal = max(box2(p.xy - vec2(0.0, -0.05), vec2(1.33, 0.32)), (p.y - shoulder(p.x)) * 0.80);
  float body = extrude(metal, az - 0.050, 0.032, 0.007);
  // Centre band: set into the body between two fine grooves, slanted on both ends
  vec2 q = vec2(p.x, p.y - 0.035);
  float band = max(abs(q.y) - 0.120, abs(q.x - 0.45 * q.y) - 1.225);
  body = max(body, -max(abs(band) - 0.007, 0.066 - az));
  body = max(body, -max(band, 0.077 - az));
  // Long relief lines under and over the band
  body = max(body, -max(max(abs(p.y + 0.170) - 0.006, ax - 0.98), 0.072 - az));
  body = max(body, -max(max(abs(p.y - 0.225) - 0.005, ax - 0.80), 0.072 - az));
  r = un(r, vec2(body * 0.85, 3.0));
  r = un(r, vec2(extrude(band + 0.008, az - 0.060, 0.026, 0.006) * 0.95, 3.5));
  // Three slanted marks inlaid in the band
  float s = q.x + 1.02 - 0.45 * q.y, m = s - 0.062 * clamp(round(s / 0.062), 0.0, 2.0);
  r = un(r, vec2(extrude(max(abs(m) - 0.015, abs(q.y) - 0.062), az - 0.080, 0.008, 0.002) * 0.9, 5.0));
  return r;
}
vec2 map(vec3 p) {
  vec2 a = module(p - vec3(-0.17, 0.0, 0.42)), b = module(p - vec3(0.17, 0.0, -0.42));
  return un(a, vec2(b.x, b.y + 10.0));
}
Mat material(float id, vec3 p, inout vec3 n) {
  p.x += id > 9.0 ? -0.17 : 0.17;
  if (id > 9.0) id -= 10.0;
  if (id < 1.5) return Mat(vec3(0.010, 0.012, 0.014), 0.45, 0.0, vec3(0));
  if (id < 2.5) return Mat(vec3(1.0, 0.72, 0.33), 0.50, 1.0, vec3(0));
  if (id < 3.2) return Mat(vec3(0.080, 0.082, 0.090), 0.46, 0.85, vec3(0));
  if (id < 3.8) {
    // Hairline finish
    n = normalize(n + vec3(0.0, 0.10 * (vnoise(vec2(p.x * 4.0, p.y * 520.0)) - 0.5), 0.0));
    return Mat(vec3(0.80, 0.81, 0.85), 0.42, 1.0, vec3(0));
  }
  if (id < 4.5) {
    float led = 0.93 + 0.07 * cos(p.x * 2.0 * PI / 0.30);
    return Mat(vec3(0.10), 0.30, 0.0, spectrum((p.x + 1.30) / 2.5) * 1.05 * led + 0.03);
  }
  return Mat(vec3(0.62, 0.63, 0.66), 0.40, 0.0, vec3(0.16));
}
