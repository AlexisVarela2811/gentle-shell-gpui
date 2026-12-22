// Heaped clouds lit from one side, bright-rimmed near the sun, drifting.
// See-through between them, so the sky under it shows.
// @param light #fff6ea The lit side
// @param shade #7f8fb8 The side in shadow
// @param cover 0.5 How much of the sky they fill, 0 to 1
// @param speed 0.4 How fast they drift
// @param scale 1.0 Larger numbers show more, smaller clouds
// @param sun [0.8, 0.1] Where the light comes from
// @param top 0.0 Where they begin, down the window
// @param bottom 0.85 Where they end

fn puff(p: vec2f, t: f32, octaves: i32) -> f32 {
  let big = noise(p * 0.75 + vec2f(3.0, t * 0.1)) * 0.62;
  // Billows: round lumps upon lumps, the opposite of ridges.
  var sum = 0.0;
  var amp = 0.42;
  var q = p * 1.5 + vec2f(t * 0.15, 0.0);
  for (var i = 0; i < octaves; i++) {
    sum += amp * (abs(noise(q)) * 2.0 - 0.52);
    q = mat2x2f(1.6, 1.2, -1.2, 1.6) * q + vec2f(4.1, t * 0.2);
    amp *= 0.5;
  }
  return big + sum;
}

fn paint(uv: vec2f) -> vec4f {
  let t = scene.time * params.speed * 0.1;
  // Lower ones are farther: smaller and flatter.
  let far = mix(1.0, 2.5, smoothstep(params.top, params.bottom, uv.y));
  let p = vec2f((uv.x - 0.5) * scene.aspect * far + t, uv.y * far * 1.75) * 1.55 * params.scale;
  let line = mix(0.5, -0.38, params.cover);
  let here = puff(p, t, 6) - line;
  let much = smoothstep(0.0, 0.16, here);
  if (much <= 0.0) { return vec4f(0.0); }
  let to_sun = normalize((params.sun - uv) * vec2f(scene.aspect, 1.0) + 1e-4);
  var thick = 0.0;
  for (var i = 1; i <= 4; i++) {
    thick += max(puff(p + to_sun * f32(i) * 0.1, t, 4) - line, 0.0);
  }
  let lit = exp(-thick * 0.85);
  // Undersides are darker whichever way the sun is.
  let belly = clamp((puff(p + vec2f(0.0, -0.2), t, 3) - line) * 0.9, 0.0, 1.0);
  var color = blend(params.shade, params.light, clamp(lit * 1.15 - belly * 0.38 + 0.12, 0.0, 1.0));
  let near_sun = exp(-length((uv - params.sun) * vec2f(scene.aspect, 1.0)) * 2.4);
  let rim = 1.0 - smoothstep(0.0, 0.2, here);
  color += params.light * rim * near_sun * 0.55;
  let ends = smoothstep(params.top - 0.05, params.top + 0.1, uv.y) * (1.0 - smoothstep(params.bottom - 0.3, params.bottom, uv.y));
  return vec4f(color, much * ends);
}
