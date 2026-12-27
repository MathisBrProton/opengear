// camera {"eye":[-3.6,3.6,7.0],"at":[0.0,0.0,-0.02],"fov":19,"bound":1.8,"size":[640,520],"exposure":1.0,"rim":0.22,"key":0.8}
// Neutral USB hub, for devices without a picture of their own.
vec2 map(vec3 p) {
  float o = rbox2(p.xz, vec2(1.12, 0.92), 0.30);
  float body = extrude(o, p.y, 0.25, 0.055);
  body = max(body, -max(abs(o + 0.0) - 0.014, abs(p.y + 0.05) - 0.010));
  float r = length(p.xz);
  body = max(body, -max(abs(r - 0.47) - 0.022, 0.232 - p.y));
  // Ports on the front face
  vec2 res;
  vec2 a = vec2(p.x + 0.62, p.y - 0.075), c = vec2(p.x + 0.10, p.y - 0.075);
  float cx = c.x - 0.36 * clamp(round(c.x / 0.36), 0.0, 1.0);
  float ports = min(box2(a, vec2(0.165, 0.065)) - 0.006, rbox2(vec2(cx, c.y), vec2(0.105, 0.040), 0.039));
  body = max(body, -max(ports, 0.70 - p.z));
  res = vec2(body, 1.0);
  res = un(res, vec2(max(abs(ports - 0.004) - 0.006, abs(p.z - 0.86) - 0.062), 3.0));
  res = un(res, vec2(rbox(vec3(a.x, a.y + 0.02, p.z - 0.83), vec3(0.135, 0.018, 0.08), 0.004), 5.0));
  res = un(res, vec2(extrude(abs(r - 0.47) - 0.018, p.y - 0.236, 0.008, 0.003), 2.0));
  res = un(res, vec2(length(p - vec3(0.74, 0.075, 0.915)) - 0.020, 2.0));
  return res;
}
Mat material(float id, vec3 p, inout vec3 n) {
  if (id < 1.5) {
    if (n.y > 0.98) n = normalize(n + vec3(normalize(p.xz) * 0.05 * (vnoise(vec2(length(p.xz) * 230.0, 2.0)) - 0.5), 0.0).xzy);
    return Mat(vec3(0.020, 0.021, 0.024), 0.42, 0.0, vec3(0));
  }
  if (id < 2.5) return Mat(vec3(0.08), 0.35, 0.0, spectrum(0.5 + 0.9 * p.x) * 1.1);
  if (id < 3.5) return Mat(vec3(0.45, 0.46, 0.49), 0.28, 1.0, vec3(0));
  return Mat(vec3(0.012, 0.03, 0.09), 0.4, 0.0, vec3(0));
}
