// What is done to the finished picture: its light gathered in a small copy
// and spread in a smaller one, then one pass for the lens, the grade, the grain and the dither.

struct Post {
  light: vec4f, // bloom, threshold, vignette, grain
  grade: vec4f, // exposure, contrast, saturation, temperature
  lens: vec4f,  // aberration, opaque, time, 0
  bg: vec4f,
  look: vec4f,  // veil, fade
}

@group(0) @binding(0) var<uniform> post: Post;
@group(0) @binding(1) var smooth_at: sampler;
@group(0) @binding(2) var picture: texture_2d<f32>;
@group(0) @binding(3) var light: texture_2d<f32>;
@group(0) @binding(4) var wide: texture_2d<f32>;

struct Spot {
  @builtin(position) at: vec4f,
  @location(0) uv: vec2f,
}

@vertex
fn whole(@builtin(vertex_index) i: u32) -> Spot {
  let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
  return Spot(vec4f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0), uv);
}

fn near4(uv: vec2f) -> vec3f {
  let px = 1.0 / vec2f(textureDimensions(picture));
  return 0.25 * (
    textureSampleLevel(picture, smooth_at, uv + px * vec2f(-1.0, -1.0), 0.0).rgb +
    textureSampleLevel(picture, smooth_at, uv + px * vec2f(1.0, -1.0), 0.0).rgb +
    textureSampleLevel(picture, smooth_at, uv + px * vec2f(-1.0, 1.0), 0.0).rgb +
    textureSampleLevel(picture, smooth_at, uv + px * vec2f(1.0, 1.0), 0.0).rgb);
}

// The parts past the threshold, with a soft knee.
@fragment
fn bright(in: Spot) -> @location(0) vec4f {
  let c = near4(in.uv);
  let top = max(c.r, max(c.g, c.b));
  let knee = 0.2;
  let over = clamp(top - post.light.y + knee, 0.0, 2.0 * knee);
  let k = max(over * over / (4.0 * knee), top - post.light.y) / max(top, 1e-4);
  return vec4f(c * max(k, 0.0), 1.0);
}

// The light spread far, by samples on a spiral turned at each pixel: what
// is left of the turning is finer than the scaled-up picture shows.
@fragment
fn spread(in: Spot) -> @location(0) vec4f {
  let px = 1.0 / vec2f(textureDimensions(picture));
  let start = chance(in.at.xy) * 6.2831853;
  var sum = vec3f(0.0);
  var total = 0.0;
  for (var i = 0; i < 28; i++) {
    let k = (f32(i) + 0.5) / 28.0;
    let way = start + f32(i) * 2.399963;
    let weight = exp(-k * 2.6);
    sum += textureSampleLevel(picture, smooth_at, in.uv + vec2f(cos(way), sin(way)) * sqrt(k) * 22.0 * px, 0.0).rgb * weight;
    total += weight;
  }
  return vec4f(sum / total, 1.0);
}

fn chance(p: vec2f) -> f32 {
  let q = fract(vec3f(p.xyx) * vec3f(0.1031, 0.1030, 0.0973));
  let r = q + dot(q, q.yzx + 33.33);
  return fract((r.x + r.y) * r.z);
}

fn finished(in: Spot) -> vec4f {
  let from_middle = in.uv - 0.5;
  var c = textureSampleLevel(picture, smooth_at, in.uv, 0.0);
  if (post.lens.x > 0.0) {
    let part = from_middle * dot(from_middle, from_middle) * post.lens.x * 0.05;
    c.r = textureSampleLevel(picture, smooth_at, in.uv + part, 0.0).r;
    c.b = textureSampleLevel(picture, smooth_at, in.uv - part, 0.0).b;
  }
  if (post.light.x > 0.0) {
    // Close to its source, and far around it.
    let px = 1.0 / vec2f(textureDimensions(light));
    let close = 0.25 * (
      textureSampleLevel(light, smooth_at, in.uv + px * vec2f(-0.8, -0.8), 0.0).rgb +
      textureSampleLevel(light, smooth_at, in.uv + px * vec2f(0.8, -0.8), 0.0).rgb +
      textureSampleLevel(light, smooth_at, in.uv + px * vec2f(-0.8, 0.8), 0.0).rgb +
      textureSampleLevel(light, smooth_at, in.uv + px * vec2f(0.8, 0.8), 0.0).rgb);
    let glow = (close * 0.6 + textureSampleLevel(wide, smooth_at, in.uv, 0.0).rgb * 1.3) * post.light.x;
    c = vec4f(c.rgb + glow, max(c.a, clamp(max(glow.r, max(glow.g, glow.b)), 0.0, 1.0)));
  }
  var rgb = c.rgb;
  var a = 1.0;
  if (post.lens.y < 0.5) {
    a = clamp(c.a, 0.0, 1.0);
    rgb = rgb / max(a, 1e-3);
  }
  rgb *= exp2(post.grade.x);
  rgb *= vec3f(1.0 + 0.12 * post.grade.w, 1.0, 1.0 - 0.12 * post.grade.w);
  rgb = max((rgb - 0.5) * post.grade.y + 0.5, vec3f(0.0));
  rgb = max(mix(vec3f(dot(rgb, vec3f(0.2126, 0.7152, 0.0722))), rgb, post.grade.z), vec3f(0.0));
  // Up to white a color stays exactly itself; light past it keeps its hue
  // and turns to white little by little instead of clipping.
  let top = max(rgb.r, max(rgb.g, rgb.b));
  if (top > 1.0) {
    rgb = mix(rgb / top, vec3f(1.0), 1.0 - 1.0 / (1.0 + (top - 1.0) * 0.6));
  }
  let corner = smoothstep(0.25, 0.85, length(from_middle * vec2f(1.15, 1.0)));
  rgb = mix(rgb, post.bg.rgb * 0.6, corner * post.light.z);
  // Softened toward the background, then its middle calmed where the
  // conversation is: clear at the sides, with soft shoulders.
  rgb = mix(rgb, post.bg.rgb, post.look.y);
  let calm = min(smoothstep(0.1, 0.36, in.uv.x), smoothstep(0.1, 0.36, 1.0 - in.uv.x));
  rgb = mix(rgb, post.bg.rgb, calm * 0.85 * post.look.x);
  // Two chances make a triangle: grain without a pattern, and always at
  // least the half step that hides the bands of a dark gradient.
  let tick = floor(post.lens.z * 12.0) % 64.0;
  let grain = chance(in.at.xy + tick * 17.0) + chance(in.at.yx + tick * 31.0 + 91.7) - 1.0;
  rgb += grain * (1.0 / 255.0 + post.light.w * 0.07);
  return clamp(vec4f(rgb, a), vec4f(0.0), vec4f(1.0));
}

// Straight to the screen.
@fragment
fn finish_screen(in: Spot) -> @location(0) vec4f {
  return finished(in);
}

// To be read back: GPUI's images are BGRA.
@fragment
fn finish_pixels(in: Spot) -> @location(0) vec4f {
  return finished(in).bgra;
}
