// camera {"eye":[-3.7,1.5,9.0],"at":[0.0,-0.18,0.0],"fov":22,"bound":2.5,"size":[760,600],"exposure":1.0}
// Desktop monitor on a metal stand.
vec2 map(vec3 p) {
  vec3 s = p - vec3(0.0, 0.30, 0.0);
  float panel = extrude(rbox2(s.xy, vec2(1.62, 0.93), 0.035), s.z, 0.032, 0.012);
  panel = min(panel, extrude(rbox2(s.xy, vec2(1.0, 0.52), 0.12), s.z + 0.09, 0.07, 0.03));
  vec2 res = vec2(panel, 1.0);
  res = un(res, vec2(extrude(rbox2(s.xy, vec2(1.605, 0.915), 0.025), s.z - 0.030, 0.005, 0.002), 2.0));
  // Stand
  float neck = rbox(p - vec3(0.0, -0.45, -0.22), vec3(0.17, 0.75, 0.045), 0.03);
  float foot = extrude(chamfer2(p.xz - vec2(0.0, -0.02), vec2(0.62, 0.42), 0.16), p.y + 1.19, 0.024, 0.012);
  res = un(res, vec2(min(neck, foot), 3.0));
  return res;
}
Mat material(float id, vec3 p, inout vec3 n) {
  if (id < 1.5) return Mat(vec3(0.030, 0.031, 0.035), 0.42, 0.0, vec3(0));
  if (id < 2.5) {
    vec2 s = p.xy - vec2(0.0, 0.32), b = vec2(1.58, 0.872);
    return Mat(vec3(0.006), 0.14, 0.0, box2(s, b) < 0.0 ? wallpaper(0.5 + 0.5 * s / b) * 1.15 : vec3(0));
  }
  n = normalize(n + vec3(0.04 * (vnoise(vec2(p.x * 300.0, p.y * 6.0)) - 0.5), 0.0, 0.0));
  return Mat(vec3(0.17, 0.175, 0.19), 0.38, 0.9, vec3(0));
}
