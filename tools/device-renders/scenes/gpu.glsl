// camera {"eye":[-3.6,2.3,8.4],"at":[0.0,-0.02,0.0],"fov":23.5,"bound":2.1,"size":[800,560],"exposure":1.0}
// Triple-fan graphics card, fans towards the viewer.
const float R = 0.485;
float outline(vec2 p) {
  float d = chamfer2(p, vec2(1.66, 0.62), 0.16);
  // Notches of the top edge between the fans
  float x = abs(p.x) - 0.52;
  return max(d, -(max(abs(x) - 0.13 - 0.6 * max(p.y - 0.58, 0.0), 0.575 - p.y)));
}
vec2 map(vec3 p) {
  float fx = clamp(round(p.x / 1.04), -1.0, 1.0) * 1.04;
  vec2 c = p.xy - vec2(fx, 0.0);
  float r = length(c), o = outline(p.xy);
  // Shroud: front shell opened around each fan, with a stepped lip
  float shell = extrude(o, p.z - 0.12, 0.17, 0.028);
  shell = max(shell, -max(r - R - 0.030, 0.02 - p.z));
  shell = max(shell, -(length(vec2(r - R - 0.075, p.z - 0.29)) - 0.011));
  // Facets carved between the fans
  float mx = min(abs(abs(p.x) - 0.52), 0.55);
  float facet = dot(vec3(mx, abs(p.y) - 0.60, p.z - 0.29), normalize(vec3(-0.62, 0.50, 1.0)));
  shell = max(shell, facet - 0.012);
  vec2 res = vec2(shell * 0.9, 1.0);
  // Brushed inlays in the four hollows left between the fans, and at both ends
  float inlay = max(0.055 + R - r, max(abs(p.y) - 0.52, abs(abs(p.x) - 0.52) - 0.16));
  inlay = max(inlay, 0.25 - abs(p.y));
  res = un(res, vec2(max(extrude(inlay, p.z - 0.283, 0.016, 0.005), facet - 0.026) * 0.9, 1.4));
  // Rotors
  vec2 f = rotor(vec3(fx > 0.5 ? c : vec2(-c.x, c.y), p.z - 0.17), R, 0.155, 9.0, 0.045);
  res = un(res, vec2(f.x, 2.0 + f.y));
  res = un(res, vec2(extrude(abs(r - 0.118) - 0.004, p.z - 0.262, 0.004, 0.002), 4.0));
  // Heatsink fins behind the fans, and on the visible top side
  float cell = abs(p.x - 0.036 * round(p.x / 0.036)) - 0.006;
  float sink = max(cell, box2(vec2(p.y, p.z + 0.12), vec2(0.565, 0.10)));
  res = un(res, vec2(max(sink, abs(p.x) - 1.60), 5.0));
  res = un(res, vec2(rbox(p - vec3(0.0, 0.0, -0.13), vec3(1.58, 0.50, 0.075), 0.01), 6.0));
  // Backplate and its board
  res = un(res, vec2(extrude(chamfer2(p.xy, vec2(1.66, 0.62), 0.10), p.z + 0.265, 0.026, 0.010), 1.0));
  res = un(res, vec2(rbox(p - vec3(0.0, -0.03, -0.215), vec3(1.55, 0.60, 0.012), 0.003), 6.0));
  // Edge connector
  vec2 e = p.xy - vec2(-0.72, -0.665);
  res = un(res, vec2(extrude(max(box2(e, vec2(0.44, 0.075)), -box2(e - vec2(-0.27, -0.05), vec2(0.018, 0.06))), p.z + 0.215, 0.012, 0.003), 6.0));
  float ex = e.x - 0.030 * round(e.x / 0.030);
  res = un(res, vec2(max(rbox(vec3(ex, e.y + 0.012, p.z + 0.2025), vec3(0.010, 0.048, 0.003), 0.001), max(abs(e.x) - 0.42, 0.03 - abs(e.x + 0.27))), 7.0));
  // Light line along the top of the shroud
  res = un(res, vec2(rbox(p - vec3(0.0, 0.622, 0.115), vec3(0.36, 0.014, 0.040), 0.008), 8.0));
  // Bracket
  vec3 b = p - vec3(-1.715, -0.04, -0.02);
  float br = rbox(b, vec3(0.012, 0.70, 0.27), 0.004);
  br = max(br, -max(abs(b.y - 0.10 * round(b.y / 0.10)) - 0.028, box2(b.yz, vec2(0.52, 0.20))));
  res = un(res, vec2(br, 9.0));
  return res;
}
Mat material(float id, vec3 p, inout vec3 n) {
  if (id > 1.2 && id < 1.5) return Mat(vec3(0.50, 0.51, 0.54), 0.36, 1.0, vec3(0));
  if (id < 1.5) return Mat(vec3(0.115, 0.118, 0.128), 0.38, 0.8, vec3(0));
  if (id < 2.5) return Mat(vec3(0.020, 0.021, 0.024), 0.36, 0.0, vec3(0));
  if (id < 3.5) return Mat(vec3(0.030, 0.031, 0.035), 0.30, 0.0, vec3(0));
  if (id < 4.5) return Mat(vec3(0.45, 0.46, 0.50), 0.25, 1.0, vec3(0));
  if (id < 5.5) return Mat(vec3(0.30, 0.31, 0.33), 0.35, 1.0, vec3(0));
  if (id < 6.5) return Mat(vec3(0.010, 0.011, 0.013), 0.5, 0.0, vec3(0));
  if (id < 7.5) return Mat(vec3(1.0, 0.72, 0.33), 0.45, 1.0, vec3(0));
  if (id < 8.5) return Mat(vec3(0.10), 0.35, 0.0, spectrum((p.x + 0.36) / 0.72) * 1.3);
  return Mat(vec3(0.42, 0.43, 0.46), 0.33, 1.0, vec3(0));
}
