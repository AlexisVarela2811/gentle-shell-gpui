// Banks of fog drifting past at two speeds, thickest low down.
// @param color muted The fog's color
// @param density 0.5 How thick it is, 0 to 1
// @param speed 0.4 How fast it drifts
// @param top 0.4 Where it begins, down the window
// @param full 0.95 Where it is thickest
// @detail 0.5

fn paint(uv: vec2f) -> vec4f {
  let t = scene.time * params.speed * 0.06;
  let p = vec2f(uv.x * scene.aspect, uv.y * 2.6);
  let back = fbm3(vec3f(p * 1.1 + vec2f(t, 0.0), t * 1.5), 5);
  let front = fbm3(vec3f(p * 1.9 + vec2f(t * 2.4, 5.0) + back * 0.8, t * 2.0), 5);
  let bank = smoothstep(-0.42, 0.55, back * 0.7 + front * 0.6);
  let low = smoothstep(params.top, params.full, uv.y + front * 0.1);
  return vec4f(params.color * (0.9 + 0.2 * bank), clamp(bank * low * params.density * 1.5, 0.0, 1.0));
}
