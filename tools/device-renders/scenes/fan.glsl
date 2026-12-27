// camera {"eye":[-3.7,1.9,7.2],"at":[0.0,0.0,0.0],"fov":20,"bound":1.75,"size":[640,600],"exposure":1.0}
// 120 mm case fan with a light ring.
vec2 map(vec3 p) {
  float r = length(p.xy);
  float frame = extrude(rbox2(p.xy, vec2(1.0), 0.13), p.z, 0.21, 0.022);
  float bore = r - 0.925;
  frame = max(frame, -bore);
  // Waist between the two flanges
  frame = max(frame, -max(0.985 - r, abs(p.z) - 0.135));
  vec2 q = abs(p.xy) - 0.875;
  frame = max(frame, -(length(q) - 0.036));
  vec2 res = vec2(frame * 0.95, 1.0);
  // Rubber pads around the screws
  float pad = extrude(max(rbox2(p.xy, vec2(1.004), 0.13), 1.135 - r), abs(p.z) - 0.200, 0.016, 0.006);
  res = un(res, vec2(max(pad, 0.050 - length(q)), 2.0));
  // Light ring in the bore, rotor, struts at the back
  res = un(res, vec2(extrude(abs(r - 0.915) - 0.020, p.z - 0.155, 0.030, 0.010), 3.0));
  vec2 f = rotor(p - vec3(0.0, 0.0, 0.03), 0.862, 0.27, 7.0, 0.0);
  res = un(res, vec2(f.x, 4.0 + f.y));
  res = un(res, vec2(extrude(abs(r - 0.205) - 0.005, p.z - 0.196, 0.004, 0.002), 6.0));
  vec2 s = rot(floor((atan(p.y, p.x) + 0.4) / (PI * 0.5) + 0.5) * PI * 0.5 - 0.4) * p.xy;
  res = un(res, vec2(max(rbox(vec3(s.x - 0.5, s.y, p.z + 0.19), vec3(0.45, 0.022, 0.018), 0.008) * 0.8, r - 0.94), 1.0));
  return res;
}
Mat material(float id, vec3 p, inout vec3 n) {
  if (id < 1.5) return Mat(vec3(0.028, 0.029, 0.033), 0.42, 0.0, vec3(0));
  if (id < 2.5) return Mat(vec3(0.012, 0.012, 0.014), 0.7, 0.0, vec3(0));
  if (id < 3.5) return Mat(vec3(0.10), 0.35, 0.0, spectrum(0.5 + 0.5 * dot(normalize(p.xy), normalize(vec2(1.0, -0.6)))) * 1.15);
  if (id < 4.5) return Mat(vec3(0.030, 0.032, 0.037), 0.33, 0.0, vec3(0));
  if (id < 5.5) {
    n = normalize(n + vec3(0.03 * (vnoise(vec2(length(p.xy) * 260.0, 1.0)) - 0.5) * normalize(p.xy), 0.0));
    return Mat(vec3(0.10, 0.102, 0.112), 0.36, 0.85, vec3(0));
  }
  return Mat(vec3(0.5, 0.51, 0.55), 0.25, 1.0, vec3(0));
}
