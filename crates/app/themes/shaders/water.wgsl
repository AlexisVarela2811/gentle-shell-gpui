// Still water from the horizon down, mirroring everything drawn under this
// layer, broken by ripples that lengthen toward the viewer.
// @param horizon 0.68 Where the water begins, down the window
// @param color #06121f The water's own color, deeper toward the viewer
// @param depth 0.45 How much of its own color shows, 0 to 1
// @param ripple 0.5 How rough it is, 0 to 1
// @param speed 0.5 How fast it moves
// @param shine 0.5 The glints on the ripples, 0 to 1

fn paint(uv: vec2f) -> vec4f {
  let down = uv.y - params.horizon;
  if (down <= 0.0) { return vec4f(0.0); }
  let t = scene.time * params.speed;
  // Perspective: rows of ripples crowd toward the horizon.
  let away = 1.0 / (down + 0.035);
  let p = vec2f((uv.x - 0.5) * scene.aspect * away * 0.55, away * 1.7);
  let slow = noise3(vec3f(p * vec2f(1.1, 1.6) + vec2f(0.0, t * 0.5), t * 0.35));
  let quick = noise3(vec3f(p * vec2f(3.1, 4.2) + vec2f(t * 0.2, t * 0.9), t * 0.6));
  let wave = slow * 0.65 + quick * 0.35;
  let room = down / (down + 0.12);
  let shift = vec2f(wave * 0.02, (wave * 0.085 + 0.02 * quick) * (0.3 + room)) * params.ripple * (0.25 + 1.6 * room);
  let seen = vec2f(uv.x + shift.x, params.horizon - down * 0.94 - 0.004 + shift.y);
  let up = clamp(seen, vec2f(0.001), vec2f(0.999, params.horizon - 0.002));
  // A reflection is smeared up and down more than sideways.
  let smear = 0.003 + 0.016 * room * params.ripple;
  var mirror = below(up) * 0.4;
  mirror += below(vec2f(up.x, clamp(up.y - smear, 0.001, 0.999))) * 0.3;
  mirror += below(vec2f(up.x, clamp(up.y + smear, 0.001, params.horizon - 0.002))) * 0.3;
  let own = clamp(params.depth * (0.35 + 0.9 * room), 0.0, 1.0);
  var color = mix(mirror * 0.95, params.color, own * own);
  let glint = smoothstep(0.32, 0.75, wave) * params.shine;
  color += mirror * glint * 1.1;
  // A thin bright seam where the water meets the land.
  color += mirror * exp(-down * 160.0) * 0.35;
  return vec4f(color, smoothstep(0.0, 0.0025, down));
}
