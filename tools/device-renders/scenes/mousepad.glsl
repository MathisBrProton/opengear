// camera {"eye":[-3.0,5.2,7.2],"at":[0.0,0.0,0.05],"fov":22,"bound":2.2,"size":[800,520],"exposure":1.0,"rim":0.5}
// Desk mat with a lit edge.
vec2 map(vec3 p) {
  float o = rbox2(p.xz, vec2(1.85, 0.92), 0.13);
  vec2 res = vec2(extrude(o + 0.035, p.y, 0.030, 0.010), 1.0);
  res = un(res, vec2(length(vec2(o + 0.022, p.y + 0.004)) - 0.026, 2.0));
  // Control pod at the back
  res = un(res, vec2(extrude(chamfer2(p.xz - vec2(-1.25, -0.88), vec2(0.30, 0.11), 0.05), p.y - 0.035, 0.065, 0.016), 3.0));
  return res;
}
Mat material(float id, vec3 p, inout vec3 n) {
  if (id < 1.5) {
    // Woven cloth
    vec2 q = p.xz * 95.0; float c = mod(floor(q.x) + floor(q.y), 2.0);
    n = normalize(n + 0.30 * vec3((fract(q.x) - 0.5) * c, 0.0, (fract(q.y) - 0.5) * (1.0 - c)));
    float line = smoothstep(0.006, 0.0, abs(abs(p.x * 0.8 + p.z - 0.55) - 0.10) - 0.012) + smoothstep(0.006, 0.0, abs(p.x * 0.8 + p.z - 1.02) - 0.16);
    return Mat(mix(vec3(0.0045, 0.0048, 0.006), vec3(0.016, 0.017, 0.021), clamp(line, 0.0, 1.0)), 0.95, 0.0, vec3(0));
  }
  if (id < 2.5) return Mat(vec3(0.10), 0.4, 0.0, spectrum(0.5 + 0.27 * p.x + 0.06 * p.z) * 1.1);
  return Mat(vec3(0.030, 0.031, 0.035), 0.40, 0.0, vec3(0));
}
