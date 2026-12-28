// Northern lights: tall curtains hanging in depth, folded like cloth, sharp
// and bright along their lower edge and fading upward into another color.
// Best blended "add" or "screen" over a dark sky.
// @param low #58ffb4 The color of the lower edge
// @param high #8a4dff The color it fades into
// @param speed 0.5 How fast the curtains move
// @param strength 1.0 How bright they are
// @param folds 1.0 How tightly they fold
// @param tall 1.0 How high they reach
// @param horizon 0.72 Where the sky ends, down the window
// @detail 0.5

// Seen from above, a curtain is a winding line; this is how far along the
// view it lies at x.
fn line(x: f32, own: f32, t: f32) -> f32 {
  let slow = noise(vec2f(x * 0.42 * params.folds + own * 7.0, t * 0.10 + own));
  let fold = sin(x * 2.3 * params.folds + own * 4.0 + slow * 5.0 - t * 0.22);
  let frill = sin(x * 7.1 * params.folds - t * 0.5 + fold * 1.3);
  return slow * 0.9 + fold * 0.2 + frill * 0.035;
}

fn paint(uv: vec2f) -> vec4f {
  let up = params.horizon - uv.y;
  if (up <= 0.0) { return vec4f(0.0); }
  let t = scene.time * params.speed;
  let side = (uv.x - 0.5) * scene.aspect * 1.15;
  let jitter = hash(uv * scene.size);
  let lowest = 0.42;
  let highest = 0.62 + params.tall * 1.35;
  var light = vec3f(0.0);
  // Each curtain is crossed by walking away from the viewer through the
  // depth it winds in. What is far is low in the sky, so depth reads as
  // height.
  for (var c = 0; c < 3; c++) {
    let own = f32(c);
    let middle = 1.55 + 1.2 * own;
    for (var i = 0; i < 26; i++) {
      let far = middle + ((f32(i) + 0.25 + 0.5 * jitter) / 26.0 - 0.5) * 2.0;
      let height = up * far;
      if (far < 0.7 || height < lowest || height > highest) { continue; }
      let x = side * far;
      let off = far - middle - line(x, own + 0.3, t);
      let sheet = exp(-off * off * 105.0);
      if (sheet < 0.015) { continue; }
      // Rays: upright streaks of every width that travel along the cloth.
      let broad = noise(vec2f(x * 3.1 - t * 0.35, own * 9.0 + t * 0.1));
      let fine = noise(vec2f(x * 13.0 + t * 0.6, own * 3.0 + broad));
      let ray = clamp(0.55 + 0.45 * broad + 0.4 * fine, 0.0, 1.4);
      let alive = smoothstep(-0.5, 0.3, noise(vec2f(x * 0.35 + t * 0.09, own * 4.0 + 2.0)));
      let base = 0.52 + 0.06 * noise(vec2f(x * 0.8, own + t * 0.06));
      let h = (height - base) / (params.tall * (0.3 + 0.75 * ray));
      if (h < -0.05 || h > 1.6) { continue; }
      let hem = smoothstep(-0.03, 0.03, h);
      let body = hem * (0.95 * exp(-max(h, 0.0) * 5.0) + 0.55 * exp(-max(h, 0.0) * 1.5) * ray);
      let color = blend(params.low, params.high, smoothstep(0.1, 0.62, h));
      let rim = (h - 0.03) * 13.0;
      let hot = exp(-rim * rim) * 0.35;
      light += (color * body + vec3f(0.85, 1.0, 0.8) * hot) * sheet * alive * (1.0 - 0.18 * own);
    }
  }
  light *= 0.4 * smoothstep(0.0, 0.08, up);
  // Where a curtain is seen along its length its light piles up: ease it.
  light *= params.strength / (1.0 + 0.55 * luma(light));
  let top = max(light.r, max(light.g, light.b));
  return vec4f(light / max(top, 1e-4) * max(top, 1.0), clamp(top, 0.0, 1.0));
}
