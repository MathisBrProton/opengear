
// ---- studio lighting, attached to the camera so every device is lit alike ----
vec3 camR, camU, camB;
float softbox(vec3 d, vec3 c, vec2 size, float roll, float edge) {
  c = normalize(c);
  float k = dot(d, c);
  if (k <= 0.0) return 0.0;
  vec3 r = normalize(cross(abs(c.y) > 0.9 ? vec3(0, 0, 1) : vec3(0, 1, 0), c)), u = cross(c, r);
  vec2 p = rot(roll) * (vec2(dot(d, r), dot(d, u)) / k);
  return 1.0 - smoothstep(-edge, edge, box2(p, size));
}
vec3 env(vec3 w) {
  vec3 d = vec3(dot(w, camR), dot(w, camU), dot(w, camB));
  vec3 c = mix(vec3(0.010, 0.011, 0.014), vec3(0.055, 0.060, 0.072), smoothstep(-0.6, 0.9, d.y));
  c += uKey * 7.0 * vec3(1.0, 0.985, 0.96) * softbox(d, vec3(-0.55, 0.95, 0.75), vec2(0.55, 0.38), 0.25, 0.10);
  c += uRim * 9.0 * vec3(0.92, 0.96, 1.0) * softbox(d, vec3(0.15, 0.95, -0.55), vec2(1.1, 0.22), 0.0, 0.07);
  c += 3.4 * vec3(0.50, 0.86, 1.0) * softbox(d, vec3(-1.0, 0.10, -0.25), vec2(0.20, 0.95), 0.0, 0.08);
  c += 3.0 * vec3(0.74, 0.66, 1.0) * softbox(d, vec3(1.0, 0.05, -0.10), vec2(0.18, 0.9), 0.0, 0.08);
  // Wide soft gradient in front: gives flat faces a slope of light instead of a single grey.
  c += uKey * 1.1 * vec3(0.95, 0.97, 1.0) * softbox(d, vec3(-0.75, 0.35, 1.0), vec2(0.45, 0.6), 0.35, 0.45);
  return c;
}

vec3 normalAt(vec3 p) {
  vec3 n = vec3(0.0);
  for (int i = min(uSample, 0); i < 4; i++) {
    vec3 e = 0.5773 * (2.0 * vec3(float(((i + 3) >> 1) & 1), float((i >> 1) & 1), float(i & 1)) - 1.0);
    n += e * map(p + e * 0.0005).x;
  }
  return normalize(n);
}
void basis(vec3 n, out vec3 t, out vec3 b) {
  t = normalize(abs(n.y) < 0.99 ? cross(vec3(0, 1, 0), n) : cross(vec3(1, 0, 0), n));
  b = cross(n, t);
}

void main() {
  uvec2 px = uvec2(gl_FragCoord.xy);
  seed = px.x * 1973u + px.y * 9277u + uint(uSample) * 26699u + 1u;
  for (int i = 0; i < 3; i++) rnd();
  camB = normalize(uEye - uAt); camR = normalize(cross(vec3(0, 1, 0), camB)); camU = cross(camB, camR);
  vec2 uv = (gl_FragCoord.xy - 0.5 + vec2(rnd(), rnd()) - 0.5 * uRes) / uRes.y;
  vec3 ro = uEye, rd = normalize(uv.x * camR + uv.y * camU - camB * (0.5 / tan(uFov * 0.5)));
  vec3 thr = vec3(1.0), sum = vec3(0.0);
  float alpha = 0.0;

  for (int bounce = 0; bounce < 6; bounce++) {
    // Clip the march to the bounding sphere.
    float hb = dot(ro - uAt, rd), hc = dot(ro - uAt, ro - uAt) - uBound * uBound, disc = hb * hb - hc;
    float id = -1.0, t = 0.0, tEnd = -1.0;
    if (disc > 0.0) { disc = sqrt(disc); t = max(0.0, -hb - disc); tEnd = -hb + disc; }
    for (int i = 0; i < 420 && t < tEnd; i++) {
      vec2 h = map(ro + rd * t);
      if (h.x < 0.00025) { id = h.y; break; }
      t += h.x * 0.9;
    }
    if (id < 0.0) { if (bounce > 0) sum += thr * env(rd); break; }
    if (bounce == 0) alpha = 1.0;

    vec3 p = ro + rd * t, n = normalAt(p);
    if (dot(n, rd) > 0.0) n = -n;
    vec3 gn = n;
    Mat m = material(id, p, n);
    if (dot(n, rd) > -0.02) n = gn;
    sum += thr * m.emit;

    vec3 f0 = mix(vec3(0.04), m.base, m.metal), v = -rd, tx, by;
    basis(n, tx, by);
    // GGX, sampling the visible normals.
    float a = max(m.rough * m.rough, 0.002);
    vec3 ve = normalize(vec3(a * dot(v, tx), a * dot(v, by), max(dot(v, n), 1e-3)));
    float l2 = dot(ve.xy, ve.xy);
    vec3 T1 = l2 > 0.0 ? vec3(-ve.y, ve.x, 0) / sqrt(l2) : vec3(1, 0, 0), T2 = cross(ve, T1);
    float rr = sqrt(rnd()), ph = 2.0 * PI * rnd(), t1 = rr * cos(ph), t2 = rr * sin(ph), sk = 0.5 * (1.0 + ve.z);
    t2 = (1.0 - sk) * sqrt(max(0.0, 1.0 - t1 * t1)) + sk * t2;
    vec3 nh = t1 * T1 + t2 * T2 + sqrt(max(0.0, 1.0 - t1 * t1 - t2 * t2)) * ve;
    vec3 hv = normalize(vec3(a * nh.xy, max(0.0, nh.z)));
    vec3 hw = hv.x * tx + hv.y * by + hv.z * n;
    vec3 F = f0 + (1.0 - f0) * pow(1.0 - max(dot(v, hw), 0.0), 5.0);
    float pSpec = clamp(max(F.r, max(F.g, F.b)), 0.15, 0.95);
    if (m.metal > 0.95) pSpec = 1.0;
    if (rnd() < pSpec) {
      rd = reflect(-v, hw);
      float nl = dot(n, rd);
      if (nl <= 0.0 || dot(gn, rd) <= 0.0) break;
      float g = 2.0 * nl / (nl + sqrt(a * a + (1.0 - a * a) * nl * nl));
      thr *= F * g / pSpec;
    } else {
      float r1 = 2.0 * PI * rnd(), r2 = rnd();
      rd = normalize(sqrt(r2) * (cos(r1) * tx + sin(r1) * by) + sqrt(1.0 - r2) * n);
      if (dot(gn, rd) <= 0.0) break;
      thr *= m.base * (1.0 - m.metal) * (1.0 - F) / (1.0 - pSpec);
    }
    ro = p + gn * 0.0012;
    float q = max(thr.r, max(thr.g, thr.b));
    if (bounce > 1) { if (rnd() > q) break; thr /= max(q, 1e-3); }
  }
  // Fireflies are clamped; NaN never reaches the accumulation buffer.
  sum = min(sum, vec3(12.0));
  if (any(isnan(sum))) sum = vec3(0.0);
  outColor = vec4(sum, alpha);
}
