// A cloud of glowing gas around a bright heart, wispy at its rim, with dark
// dust drifting in front. It fills the window: a first layer.
// @param deep bg The empty space
// @param gas #3b4fd0 The thin outer gas
// @param heart #ff6fa8 The dense gas
// @param core #ffe6c4 The hottest light
// @param speed 0.35 How fast it churns
// @param scale 1.0 Larger numbers show more, smaller clouds
// @param density 0.5 How much gas there is, 0 to 1
// @param dust 0.6 How much dark dust lies in front, 0 to 1
// @param center [0.72, 0.38] Where its heart is
// @detail 0.7

fn paint(uv: vec2f) -> vec4f {
  let t = scene.time * params.speed * 0.02;
  let q = (uv - params.center) * vec2f(scene.aspect, 1.0);
  let p = q * 1.5 * params.scale + 4.0;
  let bend = vec2f(fbm3(vec3f(p * 0.8, t), 4), fbm3(vec3f(p * 0.8 + 5.2, t + 2.0), 4));
  // Filaments: sharp-edged at small scale, soft at large.
  let soft = fbm3(vec3f(p + bend * 0.9, t), 6);
  var threads = 0.0;
  var amp = 0.5;
  var r = p * 1.6 + bend * 1.3;
  for (var i = 0; i < 5; i++) {
    let n = 1.0 - abs(noise(r));
    threads += amp * n * n;
    r = mat2x2f(1.7, 1.1, -1.1, 1.7) * r + 3.7;
    amp *= 0.52;
  }
  // An uneven body, not a disc: its reach depends on the way out.
  let far = length(q * vec2f(0.8, 1.15) + bend * 0.32);
  let body = exp(-far * far * mix(7.0, 2.2, params.density));
  let heart = exp(-far * far * 16.0);
  let gas = clamp(body * (0.34 + 1.1 * soft + 1.5 * (threads - 0.5)), 0.0, 1.3);
  let haze = exp(-far * 1.7) * 0.22 * (0.8 + soft);

  var color = params.deep + params.gas * haze;
  color += params.gas * gas * 0.9 * (1.0 - 0.7 * heart);
  color += params.heart * pow(gas, 1.6) * (0.35 + 0.75 * heart);
  color += params.core * pow(clamp(gas * heart * 1.2, 0.0, 1.0), 2.6) * 0.8;
  // Bright threads at the edge of the hot gas.
  color += mix(params.heart, params.core, 0.4) * pow(max(threads - 0.52, 0.0) * 2.6, 3.0) * body * 0.5;
  // Dust in front swallows the light, a little redder at its edges.
  let veil = fbm(p * 1.3 + bend * 1.1 + 21.0, 7) + 0.1 * fbm(p * 7.0 + 3.0, 3);
  let dark = smoothstep(0.03, 0.2, veil) * params.dust * smoothstep(0.02, 0.35, body);
  color *= mix(vec3f(1.0), vec3f(0.13, 0.06, 0.07), dark);
  // The heart keeps its color instead of burning out.
  color *= 1.0 / (1.0 + 0.5 * pow(luma(color), 2.0));
  return vec4f(max(color, params.deep * 0.7), 1.0);
}
