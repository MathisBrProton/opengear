// camera {"eye":[-3.0,3.7,7.2],"at":[-0.22,-0.02,0.1],"fov":21,"bound":2.1,"size":[720,560],"exposure":1.0}
// Coil of addressable LED strip under a frosted sleeve.
const float R0 = 0.46, PITCH = 0.150, TURNS = 5.0, H = 0.24;
// Signed distance to the ribbon centre line (outwards positive), and the unrolled angle.
vec2 coil(vec2 p) {
  float a = atan(p.y, p.x) - PI * 0.5; if (a < 0.0) a += 2.0 * PI;
  float r = length(p), n = clamp(round((r - R0) / PITCH - a / (2.0 * PI)), 0.0, TURNS - 1.0);
  return vec2(r - R0 - PITCH * (n + a / (2.0 * PI)), a + 2.0 * PI * n);
}
vec2 map(vec3 p) {
  vec2 c = coil(p.xz);
  vec2 res = vec2(extrude(abs(c.x + 0.022) - 0.010, p.y, H, 0.006) * 0.8, 1.0);
  res = un(res, vec2(extrude(abs(c.x - 0.014) - 0.022, p.y, H - 0.045, 0.016) * 0.8, 2.0));
  // Loose end, leaving the coil towards the left
  float ze = R0 + PITCH * TURNS;
  vec3 e = p - vec3(-0.72, 0.0, ze);
  res = un(res, vec2(rbox(e + vec3(0, 0, 0.022), vec3(0.72, H, 0.012), 0.006), 1.0));
  res = un(res, vec2(rbox(e - vec3(0.02, 0, 0.014), vec3(0.72, H - 0.045, 0.022), 0.016), 3.0));
  // Plug
  res = un(res, vec2(rbox(p - vec3(-1.52, 0.0, ze), vec3(0.13, 0.19, 0.065), 0.025), 4.0));
  float wy = p.y - 0.09 * clamp(round(p.y / 0.09), -1.0, 1.0);
  res = un(res, vec2(max(length(vec2(wy, p.z - ze)) - 0.026, abs(p.x + 1.72) - 0.12), 5.0));
  return res;
}
Mat material(float id, vec3 p, inout vec3 n) {
  if (id < 1.5) return Mat(vec3(0.020, 0.021, 0.024), 0.45, 0.0, vec3(0));
  if (id < 3.5) {
    float s = id < 2.5 ? 1.17 * coil(p.xz).y : 1.17 * 2.0 * PI * TURNS - p.x;
    float dot_ = 0.45 + 0.55 * pow(0.5 + 0.5 * cos(s * 2.0 * PI / 0.24), 2.0);
    float t = id < 2.5 ? 0.5 + 0.42 * p.x / 1.2 + 0.12 * p.z : 0.5 + 0.42 * p.x / 1.2 + 0.14;
    return Mat(vec3(0.12), 0.35, 0.0, spectrum(t) * 1.25 * dot_);
  }
  if (id < 4.5) return Mat(vec3(0.022, 0.023, 0.027), 0.4, 0.0, vec3(0));
  return Mat(vec3(0.05), 0.45, 0.0, vec3(0));
}
