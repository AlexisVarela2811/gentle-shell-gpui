// A night sky's stars in three depths, a few of them with a glint, and a
// milky band across. See-through: it goes over any sky.
// @param density 0.5 How many stars, 0 to 1
// @param size 1.0 How large they are
// @param twinkle 0.6 How much they flicker, 0 to 1
// @param band 0.5 How strong the milky band is, 0 for none
// @param tilt -0.5 The band's slant, in radians
// @param tint #dce6ff Their color; some lean warm
// @param horizon 1.0 Where they fade out, down the window

fn field(p: vec2f, scale: f32, chance: f32, seed: f32) -> vec4f {
  let q = p * scale;
  let cell = floor(q);
  let h = hash2(cell + seed);
  if (h.x > chance) { return vec4f(0.0); }
  let more = hash2(cell + seed + 40.7);
  let at = 0.2 + 0.6 * hash2(cell + seed + 11.3);
  let d = length(q - cell - at) / scale * 1000.0;
  let bright = pow(more.x, 4.0);
  let r = (0.75 + 1.25 * bright) * params.size;
  let flick = 1.0 - params.twinkle * (0.5 + 0.5 * sin(scene.time * (0.6 + 2.2 * more.y) + h.y * TAU));
  let core = exp(-d * d / (r * r)) + 0.2 * bright * exp(-d / (r * 3.0));
  let warm = mix(params.tint, vec3f(1.0, 0.82, 0.62), step(0.8, more.y) * 0.7);
  return vec4f(warm, core * (0.32 + 1.1 * bright) * flick);
}

fn paint(uv: vec2f) -> vec4f {
  let p = vec2f(uv.x * scene.aspect, uv.y);
  let q = turn(p - vec2f(scene.aspect * 0.5, 0.42), params.tilt);
  let lane = exp(-q.y * q.y * 22.0);
  let dust = fbm(q * vec2f(2.2, 4.5) + 3.1, 5);
  let milk = lane * smoothstep(-0.25, 0.6, dust + 0.25) * params.band;
  let dark = lane * smoothstep(0.05, 0.4, fbm(q * vec2f(3.0, 8.0) + 9.0, 4)) * params.band;

  let chance = params.density * (0.35 + 0.9 * lane * params.band);
  var light = vec3f(0.0);
  let a = field(p, 95.0, chance, 1.0);
  let b = field(p, 48.0, chance * 0.55, 23.0);
  let c = field(p, 15.0, chance * 0.4, 57.0);
  light += a.rgb * a.a * 0.7 + b.rgb * b.a + c.rgb * c.a * 1.6;
  light *= 1.0 - 0.6 * dark;
  light += mix(params.tint, vec3f(0.62, 0.52, 0.85), 0.45) * milk * 0.16 * (1.0 - 0.7 * dark);
  light *= 1.0 - smoothstep(params.horizon - 0.3, params.horizon, uv.y);
  let top = max(light.r, max(light.g, light.b));
  return vec4f(light / max(top, 1e-4) * max(top, 1.0), clamp(top, 0.0, 1.0));
}
