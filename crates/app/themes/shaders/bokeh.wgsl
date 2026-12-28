// A city's lights out of focus: overlapping discs in warm and cold colors,
// crowded along the street and climbing in columns above it. Best blended
// "add" or "screen".
// @param warm #ffb050 Street lamps and windows
// @param hot #ff5a4a Tail lights and signs
// @param cold #59b8ff Screens and far windows
// @param street 0.72 Where the street is, down the window
// @param size 1.0 How far out of focus they are
// @param amount 0.6 How many there are, 0 to 1
// @param speed 0.4 How fast the traffic goes by

fn hue(k: f32) -> vec3f {
  if (k < 0.52) { return mix(params.warm, vec3f(1.0, 0.92, 0.78), fract(k * 7.0) * 0.6); }
  if (k < 0.76) { return params.hot; }
  return params.cold;
}

fn disc(d: f32, r: f32) -> f32 {
  let inside = smoothstep(r, r * 0.93, d);
  // Out of focus lenses draw a disc a little brighter at its rim.
  return inside * (0.62 + 0.38 * smoothstep(r * 0.55, r * 0.95, d)) + 0.12 * pow(max(1.0 - d / (r * 3.0), 0.0), 3.0);
}

fn lights(p: vec2f, every: f32, r: f32, seed: f32, way: f32) -> vec3f {
  let q = p / every + vec2f(way, 0.0);
  let cell = floor(q);
  var sum = vec3f(0.0);
  for (var y = -1; y <= 1; y++) {
    for (var x = -1; x <= 1; x++) {
      let at = cell + vec2f(f32(x), f32(y));
      let h = hash2(at + seed);
      let more = hash2(at + seed + 19.3);
      let spot = (at + h - vec2f(way, 0.0)) * every;
      // Buildings: some columns are lit high up, most only near the street.
      let tower = pow(hash(vec2f(at.x, seed + 3.0)), 2.0) * 0.55;
      let above = params.street - spot.y;
      let there = step(-0.03, above) * (1.0 - smoothstep(tower * 0.8 + 0.05, tower + 0.12, above));
      if (more.x > params.amount || there <= 0.0) { continue; }
      let bright = (0.25 + 0.75 * more.y * more.y) * (0.85 + 0.15 * sin(scene.time * (0.4 + h.x) + h.y * TAU));
      sum += hue(more.y) * disc(length(p - spot), r * (0.7 + 0.5 * h.x)) * bright * there;
    }
  }
  return sum;
}

fn paint(uv: vec2f) -> vec4f {
  let p = vec2f(uv.x * scene.aspect, uv.y);
  let t = scene.time * params.speed;
  var light = lights(p, 0.075, 0.020 * params.size, 1.0, 0.0) * 0.55;
  light += lights(p, 0.13, 0.034 * params.size, 7.0, 0.0) * 0.6;
  light += lights(p, 0.24, 0.062 * params.size, 13.0, 0.0) * 0.42;
  // Traffic: two streams along the street, white one way and red the other.
  for (var lane = 0; lane < 2; lane++) {
    let own = f32(lane);
    let way = select(-1.0, 1.0, lane == 0);
    let q = p.x / 0.17 + way * t * 0.55 + own * 40.0;
    for (var n = -1; n <= 1; n++) {
      let id = floor(q) + f32(n);
      let h = hash2(vec2f(id, 77.0 + own));
      if (h.y > params.amount + 0.15) { continue; }
      let at = vec2f((id + h.x - own * 40.0 - way * t * 0.55) * 0.17, params.street + 0.035 + 0.045 * own);
      let r = (0.024 + 0.02 * own) * params.size;
      let color = select(params.hot, vec3f(1.0, 0.93, 0.8), lane == 0);
      light += color * disc(length(p - at), r) * 0.75;
    }
  }
  // The wet road gives some of it back.
  let glow = exp(-abs(uv.y - params.street) * 7.0) * 0.1;
  light += mix(params.warm, params.hot, 0.3) * glow;
  let top = max(light.r, max(light.g, light.b));
  return vec4f(light / max(top, 1e-4) * max(top, 1.0), clamp(top, 0.0, 1.0));
}
