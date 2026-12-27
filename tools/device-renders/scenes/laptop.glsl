// camera {"eye":[-4.4,3.9,8.6],"at":[0.05,0.72,-0.25],"fov":24,"bound":2.6,"size":[800,620],"exposure":1.0}
// Graphite laptop, screen on.
const float W = 1.72, D = 1.18, OPEN = 0.24;
vec3 lid(vec3 p) { p -= vec3(0.0, 0.085, -D + 0.02); p.yz = rot(OPEN) * p.yz; return p; }
vec2 map(vec3 p) {
  float deck = extrude(rbox2(p.xz, vec2(W, D), 0.11), p.y, 0.075, 0.022);
  // Taper towards the front
  deck = max(deck, dot(p - vec3(0.0, -0.075, 0.2), normalize(vec3(0.0, -1.0, 0.055))));
  vec2 k = p.xz - vec2(0.0, -0.30);
  deck = max(deck, -extrude(rbox2(k, vec2(1.50, 0.545), 0.05), p.y - 0.085, 0.028, 0.004));
  deck = max(deck, -(max(abs(rbox2(p.xz - vec2(0.0, 0.70), vec2(0.56, 0.34), 0.05)) - 0.004, 0.066 - p.y)));
  deck = max(deck, -(length(vec3(p.x * 0.35, p.y - 0.085, p.z - D)) - 0.045));
  vec2 res = vec2(deck, 1.0);
  // Keys: 15 columns, 6 rows, space bar on the last row
  vec2 g = vec2(0.196, 0.174), i = vec2(clamp(round(k.x / g.x), -7.0, 7.0), clamp(round((k.y) / g.y - 0.5), -3.0, 2.0) + 0.5);
  vec2 q = k - i * g, half_ = vec2(0.086, 0.075);
  if (i.y > 2.0 && abs(k.x + 0.0) < 0.49) { q.x = k.x; half_.x = 0.478; }
  res = un(res, vec2(extrude(rbox2(q, half_, 0.018), p.y - 0.062, 0.017, 0.006) * 0.9, 2.0));
  res = un(res, vec2(rbox(vec3(k.x, p.y - 0.050, k.y), vec3(1.51, 0.006, 0.55), 0.002), 3.0));
  // Hinge and lid
  res = un(res, vec2(capsule(p, vec3(-1.25, 0.085, -D + 0.03), vec3(1.25, 0.085, -D + 0.03), 0.042), 4.0));
  vec3 l = lid(p) - vec3(0.0, 1.12, 0.0);
  res = un(res, vec2(extrude(rbox2(l.xy, vec2(W, 1.09), 0.09), l.z, 0.030, 0.012), 1.0));
  res = un(res, vec2(extrude(rbox2(l.xy, vec2(W - 0.025, 1.065), 0.07), l.z - 0.027, 0.0055, 0.002), 5.0));
  return res;
}
Mat material(float id, vec3 p, inout vec3 n) {
  if (id < 1.5) {
    n = normalize(n + 0.035 * (vec3(vnoise(p.xz * 340.0), vnoise(p.zx * 340.0 + 7.0), vnoise(p.xy * 340.0)) - 0.5));
    return Mat(vec3(0.150, 0.155, 0.170), 0.42, 0.9, vec3(0));
  }
  if (id < 2.5) return Mat(vec3(0.018, 0.019, 0.022), 0.45, 0.0, vec3(0));
  if (id < 3.5) return Mat(vec3(0.02), 0.5, 0.0, spectrum((p.x + 1.5) / 3.0) * 0.75);
  if (id < 4.5) return Mat(vec3(0.02), 0.4, 0.0, vec3(0));
  vec2 s = lid(p).xy - vec2(0.0, 1.14), b = vec2(W - 0.075, 1.0);
  vec3 e = box2(s, b) < 0.0 ? wallpaper(0.5 + 0.5 * s / b) * 1.15 : vec3(0);
  return Mat(vec3(0.006), 0.12, 0.0, e);
}
