// Mountain ridges one behind another, each paler with distance, mist in the
// valleys between and pines along the nearest. See-through above them.
// @param near #070b14 The nearest ridge
// @param far #4a5f86 The farthest, close to the sky's own color
// @param light #8fa6cc The light that catches the crests
// @param mist 0.35 How much mist lies between them, 0 to 1
// @param count 5 How many ridges, 1 to 7
// @param top 0.5 Where the farthest one's peaks are, down the window
// @param bottom 0.95 Where the nearest one's are
// @param rough 1.0 How jagged they are
// @param pines 1.0 The pines' height, 0 for none
// @param seed 0 Another range for every number
// @still

fn crest(x: f32, k: f32) -> f32 {
  let s = params.seed * 13.7 + k * 31.1;
  let wide = mix(3.2, 1.1, k);
  let hill = fbm(vec2f(x * wide + s, s), 3);
  let rock = 1.0 - abs(noise(vec2f(x * wide * 2.3 + s, s + 4.0)));
  let grit = fbm(vec2f(x * wide * 9.0 + s, s + 9.0), 4);
  return (hill * 0.15 + (rock - 0.6) * 0.09 + grit * 0.022) * params.rough;
}

// How high the pines stand above the ground at x: rows of trees of their own
// width and height, in stands with clearings between.
fn pines(x: f32, tall: f32) -> f32 {
  var top = 0.0;
  for (var row = 0; row < 3; row++) {
    let every = 0.011 + 0.006 * f32(row);
    let q = x / every + f32(row) * 0.37;
    for (var n = -2; n <= 2; n++) {
      let id = floor(q) + f32(n);
      let h = hash2(vec2f(id, params.seed + f32(row) * 9.0));
      let more = hash(vec2f(id, params.seed + 50.0 + f32(row)));
      let stand = smoothstep(-0.5, 0.35, noise(vec2f(id * every * 3.1, params.seed + 2.0)));
      let height = tall * (0.3 + 0.85 * h.y * h.y) * (0.25 + 0.75 * stand);
      let half = height * (0.17 + 0.07 * more);
      let across = abs(q - id - h.x) * every / max(half, 1e-4);
      if (across >= 1.0) { continue; }
      // Branches stick out in tiers, wider toward the ground.
      let up = 1.0 - across;
      let tier = 0.13 * abs(fract(up * 6.0 + more) - 0.5) * 2.0 * (1.0 - up * 0.7);
      top = max(top, height * max(up - tier, 0.0));
    }
  }
  return top;
}

fn paint(uv: vec2f) -> vec4f {
  let count = i32(clamp(params.count, 1.0, 7.0));
  let last = max(f32(count - 1), 1.0);
  let px = 1.2 / scene.size.y;
  var out = vec4f(0.0);
  for (var i = 0; i < count; i++) {
    let k = select(f32(i) / last, 1.0, count == 1);
    let x = (uv.x - 0.5) * scene.aspect;
    var line = mix(params.top, params.bottom, pow(k, 1.15)) - crest(x, k);
    if (i == count - 1 && params.pines > 0.0) {
      line -= pines(x, 0.1 * params.pines);
    }
    let inside = smoothstep(-px, px, uv.y - line);
    if (inside <= 0.0) { continue; }
    let base = blend(params.far, params.near, pow(k, 0.8));
    let down = uv.y - line;
    // Mist gathers at each ridge's foot, where the next one starts.
    let veil = params.mist * (1.0 - k) * smoothstep(0.0, 0.2, down + 0.05 * noise(vec2f(x * 3.0, k * 9.0)));
    // A little light catches the crest.
    let face = 0.6 + 0.8 * noise(vec2f(x * 14.0 + k * 9.0, uv.y * 20.0));
    let rim = exp(-down * 26.0) * 0.3 * (1.0 - 0.75 * k) * face;
    let color = mix(blend(base, params.far * 1.1, veil), params.light, clamp(rim, 0.0, 1.0));
    out = over(out, vec4f(color, inside));
  }
  return out;
}
