// Shafts of light from a source, broken by what drifts through them. Best
// blended "add" or "screen".
// @param color #ffe2b0 The light's color
// @param source [0.82, -0.08] Where it comes from; outside the window is fine
// @param strength 0.6 How bright it is
// @param speed 0.3 How fast the shafts shift
// @param reach 1.3 How far they go, in window heights
// @param fine 1.0 How many shafts there are
// @detail 0.5

fn paint(uv: vec2f) -> vec4f {
  let p = (uv - params.source) * vec2f(scene.aspect, 1.0);
  let far = length(p);
  // The way itself and not its angle, which jumps from one end to the other
  // on the left of the source.
  let way = p / max(far, 0.0001) * params.fine;
  let t = scene.time * params.speed;
  let broad = noise3(vec3f(way * 5.0, t * 0.22)) * 0.5 + 0.5;
  let thin = noise3(vec3f(way * 17.0 + 4.0, t * 0.35 + far * 0.25)) * 0.5 + 0.5;
  let shafts = smoothstep(0.32, 0.95, broad * 0.65 + thin * 0.45);
  let dust = 0.75 + 0.35 * fbm3(vec3f(p * 3.0 - vec2f(t * 0.2, 0.0), t * 0.3), 4);
  let fade = pow(clamp(1.0 - far / params.reach, 0.0, 1.0), 1.5);
  let glow = exp(-far * 4.5) * 0.7;
  return vec4f(params.color, clamp((shafts * dust * fade * 0.55 + glow) * params.strength, 0.0, 1.0));
}
