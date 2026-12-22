// The layers the app draws itself, after `kit.wgsl`: gradients (the sky
// too), pictures and particles.

// ── Gradient ───────────────────────────────────────────────────────────────
// values[0]: radial, angle, center x, y; [1]: radius, colors, eye-even mix;
// [2..8]: color and stop.

@fragment
fn gradient_fs(in: KitSpot) -> @location(0) vec4f {
  let shape = kit_layer.values[0];
  let more = kit_layer.values[1];
  let area = kit_area();
  let uv = in.uv + scene.pointer * kit_layer.depth * KIT_DRIFT;
  var k: f32;
  if (shape.x > 0.5) {
    let q = (uv - shape.zw) * vec2f(scene.aspect * area.z / area.w, 1.0);
    k = length(q) / more.x;
  } else {
    let way = vec2f(sin(shape.y), -cos(shape.y));
    k = dot(uv - 0.5, way) / (abs(way.x) + abs(way.y)) + 0.5;
  }
  var color = kit_layer.values[2].rgb;
  let count = i32(more.y);
  for (var i = 1; i < count; i++) {
    let lower = kit_layer.values[1 + i];
    let upper = kit_layer.values[2 + i];
    if (k >= lower.w) {
      let along = clamp((k - lower.w) / max(upper.w - lower.w, 1e-4), 0.0, 1.0);
      if (more.z > 0.5) {
        color = kit_blend(lower.rgb, upper.rgb, along);
      } else {
        color = mix(lower.rgb, upper.rgb, along);
      }
    }
  }
  return kit_laid(vec4f(color, 1.0), in.uv);
}

// ── A shader drawn smaller ─────────────────────────────────────────────────
// Its picture is already as the pipeline blends it. One kept from frame to
// frame moves against the pointer here, drawn a little larger so its edges
// never show.

@fragment
fn soft_fs(in: KitSpot) -> @location(0) vec4f {
  let reach = kit_layer.values[0].x * KIT_DRIFT;
  let uv = (in.uv - 0.5 + scene.pointer * reach) / (1.0 + 2.0 * reach) + 0.5;
  return textureSampleLevel(kit_art, kit_smooth, uv, 0.0);
}

// ── Picture ────────────────────────────────────────────────────────────────
// values[0]: width / height, whole picture, sway, plain (fills the area).

@fragment
fn image_fs(in: KitSpot) -> @location(0) vec4f {
  let v = kit_layer.values[0];
  if (v.w > 0.5) {
    return kit_laid(textureSampleLevel(kit_art, kit_smooth, in.uv, 0.0), in.uv);
  }
  let area = kit_area();
  let shape = scene.aspect * area.z / area.w;
  // How much of the picture the area shows on each axis.
  var share = vec2f(min(shape / v.x, 1.0), min(v.x / shape, 1.0));
  if (v.y > 0.5) {
    share = vec2f(max(shape / v.x, 1.0), max(v.x / shape, 1.0));
  }
  // Drawn a little larger when it drifts, so its edges never show.
  let room = 1.0 + 2.0 * KIT_DRIFT * kit_layer.depth;
  let drift = scene.pointer * kit_layer.depth * KIT_DRIFT;
  var uv = (in.uv - 0.5 + drift) * share / room + 0.5;
  let lift = 1.0 - uv.y;
  let wind = sin(scene.time * 0.7 + uv.y * 1.8) + 0.4 * sin(scene.time * 1.7 + uv.x * 3.0);
  uv.x += v.z * lift * lift * wind;
  let inside = step(0.0, uv.x) * step(uv.x, 1.0) * step(0.0, uv.y) * step(uv.y, 1.0);
  return kit_laid(textureSampleLevel(kit_art, kit_smooth, uv, 0.0) * vec4f(1.0, 1.0, 1.0, inside), in.uv);
}

// ── The window's own choices ───────────────────────────────────────────────
// What `post.wgsl` ends with, for a picture that needs nothing else of it:
// all of it faded toward the background, its middle calmed.

@fragment
fn calm_fs(in: KitSpot) -> @location(0) vec4f {
  let calm = min(smoothstep(0.1, 0.36, in.uv.x), smoothstep(0.1, 0.36, 1.0 - in.uv.x));
  let a = 1.0 - (1.0 - scene.look.y) * (1.0 - calm * 0.85 * scene.look.x);
  return vec4f(theme.bg * a, a);
}

// ── Particles ──────────────────────────────────────────────────────────────
// values[0]: size far, near, speed far, near; [1]: direction, spread, sway;
// [2]: spin, twinkle, softness, shape; [3]: alpha far, near, colors, seed;
// [4..10]: colors. Nothing is kept between frames: where a particle is
// follows from its number and the time, so the CPU never touches them.

struct Speck {
  @builtin(position) at: vec4f,
  @location(0) q: vec2f,
  @location(1) color: vec4f,
  @location(2) @interpolate(flat) look: vec4f, // shape, a pixel in q, softness, shade
  @location(3) spot: vec2f,
}

@vertex
fn speck_vs(@builtin(vertex_index) corner: u32, @builtin(instance_index) index: u32) -> Speck {
  let v0 = kit_layer.values[0];
  let v1 = kit_layer.values[1];
  let v2 = kit_layer.values[2];
  let v3 = kit_layer.values[3];
  let n = f32(index);
  let a = kit_hash2(vec2f(n, v3.w + 0.13));
  let b = kit_hash2(vec2f(n, v3.w + 1.37));
  let c = kit_hash2(vec2f(n, v3.w + 2.71));
  let d = kit_hash2(vec2f(n, v3.w + 3.19));
  let t = scene.time;
  let shape = v2.w;
  // Most are far: small, slow and faint.
  let near = pow(a.x, 2.2);
  let unit = scene.size.y / 1000.0;
  let radius = mix(v0.x, v0.y, near) * unit * 0.5;
  let way = kit_turn(v1.xy, (b.x - 0.5) * 2.0 * v1.z);
  let swing = v1.w * unit * (0.4 + 0.6 * near);

  let area = kit_area();
  let place = vec4f(area.xy, area.zw) * scene.size.xyxy;
  let margin = radius + swing;
  let span = place.zw + 2.0 * margin;
  let gone = way * mix(v0.z, v0.w, near) * unit * t;
  var p = fract(vec2f(a.y, b.y) + gone / span) * span - margin;
  let across = vec2f(-way.y, way.x);
  p += across * swing * sin(t * (0.4 + 0.8 * c.x) + c.y * TAU);
  p -= scene.pointer * kit_layer.depth * KIT_DRIFT * (0.3 + 0.7 * near) * scene.size.y;

  let q = vec2f(f32(corner & 1u), f32(corner >> 1u)) * 2.0 - 1.0;
  var half = vec2f(radius);
  var angle = 0.0;
  var shade = 1.0;
  if (shape == 2.0) {
    // A streak lies along its way.
    half = vec2f(radius, max(radius * 0.05, 0.6));
    angle = atan2(way.y, way.x);
  } else {
    angle = d.x * TAU + t * v2.x * TAU * (0.5 + c.x) * sign(d.y - 0.5);
    if (shape == 3.0 || shape == 4.0) {
      // Petals and leaves tumble: seen edge on, then flat.
      let flip = cos(t * (0.6 + 1.1 * c.x) + d.y * TAU);
      half.y *= mix(0.22, 1.0, abs(flip));
      shade = 0.86 + 0.14 * flip;
    }
  }
  let at = p + kit_turn(q * half, angle);

  let count = max(v3.z, 1.0);
  let color = kit_layer.values[4 + i32(floor(c.y * count))].rgb;
  let fade = 1.0 - v2.y * (0.5 + 0.5 * sin(t * (0.7 + 2.0 * c.y) + c.x * TAU));
  var out: Speck;
  out.at = kit_clip((place.xy + at) / scene.size);
  out.q = q;
  out.color = vec4f(color, mix(v3.x, v3.y, near) * fade);
  out.look = vec4f(shape, 1.5 / max(half.y, 0.75), v2.z, shade);
  out.spot = at / place.zw;
  return out;
}

@fragment
fn speck_fs(in: Speck) -> @location(0) vec4f {
  let q = in.q;
  let r = length(q);
  let soft = clamp(max(in.look.y, in.look.z), 0.02, 1.0);
  var a = 0.0;
  var color = in.color.rgb * in.look.w;
  switch (i32(in.look.x)) {
    case 1: { // glow
      let k = max(1.0 - r, 0.0);
      a = k * k * (0.35 + 0.65 * k);
    }
    case 2: { // streak: bright at its head, fading behind
      let along = q.x * 0.5 + 0.5;
      a = along * along * (1.0 - smoothstep(0.2, 1.0, abs(q.y))) * smoothstep(1.0, 0.96, q.x);
    }
    case 3: { // petal: narrow where it grew, wide past its middle, notched
      let u = q.x * 0.5 + 0.5;
      let wide = 0.86 * pow(u, 0.62) * sqrt(max(1.0 - pow(u, 5.0), 0.0));
      let notch = 0.98 - 0.2 * (1.0 - smoothstep(0.0, 0.32, abs(q.y)));
      let blur = max(in.look.y, in.look.z * 0.5);
      a = (1.0 - smoothstep(wide - blur, wide + 0.01, abs(q.y))) * (1.0 - smoothstep(notch - blur * 0.5, notch, u));
      // Deeper where it grew, pale at its rim, a fold down its middle.
      color = mix(color * vec3f(0.96, 0.62, 0.72), mix(color, vec3f(1.0), 0.35), smoothstep(0.0, 0.7, u));
      color *= 1.0 - 0.13 * (1.0 - smoothstep(0.0, 0.16, abs(q.y + 0.06))) * (1.0 - u * 0.6);
      color *= 1.0 + 0.1 * q.y;
    }
    case 4: { // leaf: pointed at both ends, with a vein
      let wide = 0.5 * (1.0 - q.x * q.x);
      a = 1.0 - smoothstep(wide - soft * 0.4, wide + 0.01, abs(q.y));
      color *= 1.0 - 0.3 * (1.0 - smoothstep(0.0, 0.07, abs(q.y)));
      color *= 0.85 + 0.25 * step(0.0, q.y);
    }
    case 5: { // flake: six arms, a soft dot when small
      let turn = atan2(q.y, q.x);
      let arm = abs(sin(turn * 3.0)) * r;
      let twig = abs(fract(r * 3.0) - 0.5) + arm;
      let crystal = (1.0 - smoothstep(0.05, 0.05 + in.look.y, arm)) + 0.6 * (1.0 - smoothstep(0.18, 0.3, twig));
      let small = smoothstep(0.1, 0.35, in.look.y);
      a = mix(clamp(crystal, 0.0, 1.0) * step(r, 0.95), exp(-r * r * 3.5) * step(r, 1.0), small);
    }
    case 6: { // star: a core with four thin rays
      let rays = max(1.0 - 14.0 * abs(q.x * q.y) - r, 0.0);
      a = clamp(exp(-r * r * 90.0) * 1.4 + exp(-r * 7.0) * 0.35 * (1.0 - r) + rays * rays * 0.8, 0.0, 1.0) * step(r, 1.0);
    }
    case 7: { // ring
      a = 1.0 - smoothstep(0.03, 0.05 + soft * 0.4, abs(r - 0.8));
      a = max(a * 0.8, 0.12 * step(r, 0.8));
    }
    default: { // dot
      a = 1.0 - smoothstep(1.0 - soft, 1.0, r);
    }
  }
  return kit_laid(vec4f(color, in.color.a * a), in.spot);
}
