// Rain on a window: beads gather in the mist, grow heavy and run down,
// weaving, leaving a clear wet track with small beads in it. Every drop is a
// lens that shows what is drawn under this layer sharp and upside down.
// @param amount 0.6 How hard it rains, 0 to 1
// @param speed 0.5 How fast drops run
// @param mist 0.6 How fogged the glass is, 0 to 1
// @param bend 1.0 How strongly drops bend what is behind them
// @param scale 1.0 Larger numbers show more, smaller drops
// @param fog #9fb4cf The color the mist takes from the light outside

struct Wet {
  way: vec2f,   // where in the drop: -1 to 1 from its middle
  drop: f32,    // how much of the pixel a drop covers
  clear: f32,   // how much of the mist is wiped
}

fn drop_at(d: vec2f, r: f32) -> Wet {
  let n = d / max(r, 1e-5);
  let l = length(n);
  return Wet(n, smoothstep(1.0, 0.9, l) * step(1e-4, r), smoothstep(1.35, 1.0, l) * step(1e-4, r));
}

// Two drops at a pixel: the one whose middle is nearer, so drops that touch
// run together instead of one cutting the other.
fn wetter(a: Wet, b: Wet) -> Wet {
  if (b.drop > 0.0 && (a.drop <= 0.0 || dot(b.way, b.way) < dot(a.way, a.way))) { return Wet(b.way, b.drop, max(a.clear, b.clear)); }
  return Wet(a.way, a.drop, max(a.clear, b.clear));
}

// How far a drop has run at a moment of its life: it hangs, slips a little,
// hangs, then goes.
fn run_down(k: f32) -> f32 {
  return 0.12 * smoothstep(0.08, 0.2, k) + 0.2 * smoothstep(0.34, 0.46, k) + 0.9 * smoothstep(0.55, 1.0, k);
}

fn weave(y: f32, own: vec2f, wide: f32) -> f32 {
  return wide * (0.42 * noise(vec2f(y * 5.5, own.y * 40.0)) + 0.16 * noise(vec2f(y * 17.0, own.x * 60.0)));
}

// Drops running down a column `wide` across: one at a time, each with a
// life of its own, from a random height.
fn column(p: vec2f, t: f32, wide: f32, seed: f32) -> Wet {
  var wet = Wet(vec2f(0.0), 0.0, 0.0);
  for (var side = -1; side <= 1; side++) {
    let id = floor(p.x / wide) + f32(side);
    let lane = hash2(vec2f(id, seed));
    let clock = t * (0.045 + 0.05 * lane.x) + lane.y * 13.0;
    let life = floor(clock);
    let k = fract(clock);
    let own = hash2(vec2f(id + life * 7.3, seed + 3.7));
    if (own.x > params.amount * 0.95) { continue; }
    let start = own.y * 0.75 - 0.12;
    let head_y = start + run_down(k);
    let middle = (id + 0.3 + 0.4 * lane.y) * wide;
    let grown = smoothstep(0.0, 0.06, k);
    let r = wide * (0.13 + 0.1 * lane.x) * grown;
    var d = p - vec2f(middle + weave(head_y, own, wide), head_y);
    // Fast, it is long and pointed behind; hanging, nearly round.
    let fast = smoothstep(0.55, 0.75, k);
    let above = step(d.y, 0.0);
    d.x *= 1.0 + above * smoothstep(0.0, -2.2 * r, d.y) * (0.5 + 0.7 * fast);
    d.y *= mix(0.94, 0.8 - 0.28 * fast, above);
    wet = wetter(wet, drop_at(d, r));

    // Its track: wiped clear, closing up again from the top.
    let off = p.x - middle - weave(p.y, own, wide);
    let from_top = p.y - start;
    let behind = step(0.0, from_top) * step(p.y, head_y);
    let age = clamp((head_y - p.y) / 0.75, 0.0, 1.0);
    let track = r * mix(0.86, 0.3, age) * (0.85 + 0.5 * noise(vec2f(p.y * 21.0, own.x * 31.0)));
    let wiped = behind * smoothstep(track, track * 0.7, abs(off)) * (1.0 - smoothstep(0.55, 1.0, age));
    wet.clear = max(wet.clear, wiped);
    // Beads it leaves behind.
    let every = wide * 0.3;
    let n = floor(p.y / every);
    let h = hash2(vec2f(n, id * 3.1 + life + seed));
    let bead_y = (n + 0.3 + 0.4 * h.y) * every;
    let bead_r = r * (0.14 + 0.24 * h.x) * step(0.42, h.y) * step(start, bead_y) * smoothstep(head_y - r, head_y - 2.5 * r, bead_y) * (1.0 - age * 0.6);
    let bead_x = middle + weave(bead_y, own, wide) + (h.x - 0.5) * r * 0.7;
    wet = wetter(wet, drop_at(p - vec2f(bead_x, bead_y), bead_r));
  }
  return wet;
}

// Beads that condense where they are and dry up, thick in some places and
// absent in others.
fn beads(p: vec2f, t: f32, every: f32, seed: f32) -> Wet {
  let q = p / every;
  let cell = floor(q);
  let h = hash2(cell + seed);
  let more = hash2(cell + seed + 5.7);
  let patchy = smoothstep(-0.25, 0.55, noise(p * 2.3 + seed * 3.0));
  if (h.y > params.amount * patchy * 1.2) { return Wet(vec2f(0.0), 0.0, 0.0); }
  let life = fract(t * 0.02 * (0.5 + h.x) + more.x);
  // At most 0.3 across the flat way, 0.36 the other: with 0.14 off the
  // middle it stays whole within its cell.
  let r = every * (0.08 + 0.22 * pow(more.y, 2.5)) * smoothstep(0.0, 0.3, life) * (1.0 - smoothstep(0.94, 1.0, life));
  let d = (q - cell - 0.5 - (vec2f(h.x, more.x) - 0.5) * 0.28) * every;
  return drop_at(turn(d, h.x * 3.0) * vec2f(1.0, 0.84 + 0.3 * h.x), r);
}

fn paint(uv: vec2f) -> vec4f {
  let t = scene.time * params.speed * 2.0 + 60.0;
  let p = vec2f(uv.x * scene.aspect, uv.y) * params.scale;
  var wet = beads(p, t, 0.017, 2.0);
  wet = wetter(wet, beads(p + 0.37, t, 0.034, 6.0));
  wet = wetter(wet, beads(p + 0.71, t, 0.07, 9.0));
  wet = wetter(wet, column(p + vec2f(0.05, 0.0), t * 1.25, 0.075, 8.0));
  wet = wetter(wet, column(p, t, 0.16, 1.0));

  // The mist: what is behind it, scattered wide and pale, thicker low down
  // and in drifting patches.
  let patchy = 0.75 + 0.45 * noise(vec2f(uv.x * 2.2, uv.y * 1.7) + scene.time * 0.004) + 0.2 * (uv.y - 0.5);
  let foggy = clamp(params.mist * patchy, 0.0, 1.0) * (1.0 - wet.clear);
  // An even pattern of turns, not chance: its grain is too fine to see.
  let at = uv * scene.size;
  let start = fract(52.9829189 * fract(dot(at, vec2f(0.06711056, 0.00583715)))) * TAU;
  let wide = 0.0015 + 0.034 * foggy;
  var behind = vec3f(0.0);
  var total = 0.0;
  for (var i = 0; i < 20; i++) {
    let k = (f32(i) + 0.5) / 20.0;
    let way = start + f32(i) * 2.399963;
    let off = vec2f(cos(way) / scene.aspect, sin(way)) * sqrt(k) * wide;
    let weight = 1.0 - 0.6 * k;
    behind += below(clamp(uv + off, vec2f(0.001), vec2f(0.999))) * weight;
    total += weight;
  }
  behind /= total;
  let lit = 0.16 + 0.6 * luma(behind);
  var color = mix(behind, behind * 0.62 + params.fog * lit * 0.62, foggy);
  // A wet track is a shade darker at its edges.
  let edge = wet.clear * (1.0 - wet.clear) * 4.0 * (1.0 - wet.drop);
  color *= 1.0 - 0.1 * edge;

  if (wet.drop > 0.0) {
    let n = wet.way;
    let l = min(length(n), 1.0);
    // Seen through its curve the street is small, sharp and upside down.
    let far = n * (0.45 + 0.75 * l * l) * vec2f(0.24 / scene.aspect, 0.36) * params.bend;
    // What a drop squeezes together is averaged, or small lights would break
    // up into specks.
    var inside = vec3f(0.0);
    for (var i = 0; i < 9; i++) {
      let way = start + f32(i) * 2.399963;
      let off = vec2f(cos(way) / scene.aspect, sin(way)) * sqrt(f32(i) / 9.0) * 0.012;
      inside += below(clamp(uv - far + off, vec2f(0.001), vec2f(0.999)));
    }
    inside /= 9.0;
    inside = inside * 1.7 + behind * 0.12;
    // Dark toward its rim, a crescent of light low and a glint high.
    inside *= 1.0 - 0.7 * smoothstep(0.72, 1.0, l);
    let crescent = smoothstep(0.45, 0.85, l) * smoothstep(1.0, 0.86, l) * smoothstep(0.1, 0.9, n.y);
    inside += (behind * 1.1 + params.fog * 0.1) * crescent * 0.4;
    let glint = smoothstep(0.2, 0.06, length(n - vec2f(-0.32, -0.44)));
    inside += vec3f(0.9, 0.95, 1.0) * glint * 0.65;
    color = mix(color, inside, wet.drop);
  }
  return vec4f(max(color, vec3f(0.0)), 1.0);
}
