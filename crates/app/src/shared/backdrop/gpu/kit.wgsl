// What every layer is drawn with: the uniforms, the quad a layer covers and
// the helpers a theme's shader calls. A helper is written here as `kit_name`
// and offered to the shader as `name` (`wgsl.rs`), unless it has its own.

struct Scene {
  size: vec2f,       // the window in logical pixels
  time: f32,         // seconds of scene time
  aspect: f32,       // width / height
  pointer: vec2f,    // -1 to 1 from the middle, eased; y is down
  context: f32,      // the share of the context window in use, 0 to 1
  compacting: f32,   // 1 while a compaction runs
  picture: vec4f,    // where the theme's picture is: x, y, w, h in window shares
  cycles: array<vec4f, 4>, // how far each effect on the picture is
  look: vec4f,       // the window's veil and fade, where nothing comes after
}

struct Theme {
  bg: vec3f,
  text: vec3f,
  muted: vec3f,
  accent: vec3f,
  info: vec3f,
  success: vec3f,
  warning: vec3f,
  danger: vec3f,
}

struct KitLayer {
  area: vec4f,
  opacity: f32,
  feather: f32,
  depth: f32,
  multiply: f32,
  pinned: f32,
  pad0: f32,
  pad1: f32,
  pad2: f32,
  values: array<vec4f, 16>,
}

@group(0) @binding(0) var<uniform> scene: Scene;
@group(0) @binding(1) var kit_smooth: sampler;
@group(0) @binding(2) var kit_under: texture_2d<f32>;
@group(0) @binding(3) var<uniform> theme: Theme;
@group(1) @binding(0) var<uniform> kit_layer: KitLayer;
@group(1) @binding(1) var kit_art: texture_2d<f32>;
@group(1) @binding(2) var kit_mask: texture_2d<f32>;

const TAU: f32 = 6.283185307;
/// How far the nearest layer moves against the pointer, in window shares.
const KIT_DRIFT: f32 = 0.03;

// The layer's area in window shares.
fn kit_area() -> vec4f {
  let a = kit_layer.area;
  if (kit_layer.pinned > 0.5) {
    let p = scene.picture;
    return vec4f(p.xy + a.xy * p.zw, a.zw * p.zw);
  }
  return a;
}

fn kit_clip(at: vec2f) -> vec4f {
  return vec4f(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0);
}

struct KitSpot {
  @builtin(position) at: vec4f,
  @location(0) uv: vec2f,
}

@vertex
fn kit_quad(@builtin(vertex_index) i: u32) -> KitSpot {
  let corner = vec2f(f32(i & 1u), f32(i >> 1u));
  let area = kit_area();
  return KitSpot(kit_clip(area.xy + corner * area.zw), corner);
}

// The whole window, whatever the layer's area.
@vertex
fn kit_whole(@builtin(vertex_index) i: u32) -> KitSpot {
  let corner = vec2f(f32(i & 1u), f32(i >> 1u));
  return KitSpot(kit_clip(corner), corner);
}

// 0 outside the area, 1 inside, softened over the feather.
fn kit_edge(uv: vec2f) -> f32 {
  let reach = min(uv, 1.0 - uv) * kit_area().zw * vec2f(scene.aspect, 1.0);
  let inside = min(reach.x, reach.y);
  if (kit_layer.feather <= 0.0) {
    return step(0.0, inside);
  }
  return smoothstep(0.0, kit_layer.feather, inside);
}

// A layer's color (straight alpha) as the pipeline blends it.
fn kit_laid(color: vec4f, uv: vec2f) -> vec4f {
  let c = clamp(color, vec4f(0.0), vec4f(16.0, 16.0, 16.0, 1.0));
  let a = c.a * kit_layer.opacity * kit_edge(uv);
  if (kit_layer.multiply > 0.5) {
    return vec4f(mix(vec3f(1.0), c.rgb, a), 1.0);
  }
  return vec4f(c.rgb * a, a);
}

// ── Helpers ────────────────────────────────────────────────────────────────

fn kit_mix_bits(p: vec2u) -> vec2u {
  var v = p * 1664525u + 1013904223u;
  v.x += v.y * 1664525u;
  v.y += v.x * 1664525u;
  v = v ^ (v >> vec2u(16u));
  v.x += v.y * 1664525u;
  v.y += v.x * 1664525u;
  return v ^ (v >> vec2u(16u));
}

fn kit_hash2(p: vec2f) -> vec2f {
  return vec2f(kit_mix_bits(bitcast<vec2u>(p + 0.0)) >> vec2u(8u)) / 16777216.0;
}

fn kit_hash(p: vec2f) -> f32 {
  return kit_hash2(p).x;
}

fn kit_noise(p: vec2f) -> f32 {
  let i = floor(p);
  let f = p - i;
  let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
  let a = dot(kit_hash2(i) * 2.0 - 1.0, f);
  let b = dot(kit_hash2(i + vec2f(1.0, 0.0)) * 2.0 - 1.0, f - vec2f(1.0, 0.0));
  let c = dot(kit_hash2(i + vec2f(0.0, 1.0)) * 2.0 - 1.0, f - vec2f(0.0, 1.0));
  let d = dot(kit_hash2(i + vec2f(1.0, 1.0)) * 2.0 - 1.0, f - vec2f(1.0, 1.0));
  return mix(mix(a, b, u.x), mix(c, d, u.x), u.y) * 1.5;
}

// Two slices of 2D noise crossfaded: smooth in z too, at a quarter of what
// true 3D noise costs.
fn kit_noise3(p: vec3f) -> f32 {
  let slice = floor(p.z);
  let k = p.z - slice;
  let a = kit_noise(p.xy + kit_hash2(vec2f(slice, 7.0)) * 61.0);
  let b = kit_noise(p.xy + kit_hash2(vec2f(slice + 1.0, 7.0)) * 61.0);
  let s = k * k * (3.0 - 2.0 * k);
  return mix(a, b, s) / sqrt(s * s + (1.0 - s) * (1.0 - s));
}

fn kit_fbm(p: vec2f, octaves: i32) -> f32 {
  var sum = 0.0;
  var amp = 0.5;
  var q = p;
  for (var i = 0; i < min(octaves, 8); i++) {
    sum += amp * kit_noise(q);
    // Turned a little each time, so the octaves' grids don't line up.
    q = mat2x2f(1.6, 1.2, -1.2, 1.6) * q + 17.3;
    amp *= 0.5;
  }
  return sum;
}

fn kit_fbm3(p: vec3f, octaves: i32) -> f32 {
  var sum = 0.0;
  var amp = 0.5;
  var q = p;
  for (var i = 0; i < min(octaves, 8); i++) {
    sum += amp * kit_noise3(q);
    q = vec3f(mat2x2f(1.6, 1.2, -1.2, 1.6) * q.xy + 17.3, q.z * 1.4 + 5.1);
    amp *= 0.5;
  }
  return sum;
}

// Distance to the nearest and second nearest cell point, and the nearest
// cell's own random number.
fn kit_cells(p: vec2f) -> vec3f {
  let i = floor(p);
  let f = p - i;
  var near = vec3f(8.0, 8.0, 0.0);
  for (var y = -1; y <= 1; y++) {
    for (var x = -1; x <= 1; x++) {
      let o = vec2f(f32(x), f32(y));
      let h = kit_hash2(i + o);
      let d = length(o + h - f);
      if (d < near.x) {
        near = vec3f(d, near.x, h.x);
      } else if (d < near.y) {
        near.y = d;
      }
    }
  }
  return near;
}

fn kit_turn(p: vec2f, angle: f32) -> vec2f {
  let c = cos(angle);
  let s = sin(angle);
  return vec2f(c * p.x - s * p.y, s * p.x + c * p.y);
}

fn kit_smin(a: f32, b: f32, k: f32) -> f32 {
  let h = max(k - abs(a - b), 0.0) / k;
  return min(a, b) - h * h * k * 0.25;
}

fn kit_segment(p: vec2f, a: vec2f, b: vec2f) -> f32 {
  let ab = b - a;
  let h = clamp(dot(p - a, ab) / max(dot(ab, ab), 1e-9), 0.0, 1.0);
  return length(p - a - ab * h);
}

fn kit_box(p: vec2f, half: vec2f) -> f32 {
  let d = abs(p) - half;
  return length(max(d, vec2f(0.0))) + min(max(d.x, d.y), 0.0);
}

fn kit_luma(c: vec3f) -> f32 {
  return dot(c, vec3f(0.2126, 0.7152, 0.0722));
}

fn kit_to_lab(c: vec3f) -> vec3f {
  let l = pow(max(c, vec3f(0.0)), vec3f(2.2));
  let m = mat3x3f(
    0.4122214708, 0.2119034982, 0.0883024619,
    0.5363325363, 0.6806995451, 0.2817188376,
    0.0514459929, 0.1073969566, 0.6299787005) * l;
  let r = pow(m, vec3f(1.0 / 3.0));
  return mat3x3f(
    0.2104542553, 1.9779984951, 0.0259040371,
    0.7936177850, -2.4285922050, 0.7827717662,
    -0.0040720468, 0.4505937099, -0.8086757660) * r;
}

fn kit_from_lab(c: vec3f) -> vec3f {
  let r = mat3x3f(
    1.0, 1.0, 1.0,
    0.3963377774, -0.1055613458, -0.0894841775,
    0.2158037573, -0.0638541728, -1.2914855480) * c;
  let l = mat3x3f(
    4.0767416621, -1.2684380046, -0.0041960863,
    -3.3077115913, 2.6097574011, -0.7034186147,
    0.2309699292, -0.3413193965, 1.7076147010) * (r * r * r);
  return pow(max(l, vec3f(0.0)), vec3f(1.0 / 2.2));
}

// Two colors mixed as the eye sees them (OKLab): no gray in the middle.
fn kit_blend(a: vec3f, b: vec3f, k: f32) -> vec3f {
  return kit_from_lab(mix(kit_to_lab(a), kit_to_lab(b), k));
}

// Three colors along k, 0 to 1.
fn kit_ramp(k: f32, a: vec3f, b: vec3f, c: vec3f) -> vec3f {
  let t = clamp(k, 0.0, 1.0) * 2.0;
  if (t < 1.0) {
    return kit_blend(a, b, t);
  }
  return kit_blend(b, c, t - 1.0);
}

// `top` over `under`, both with straight alpha.
fn kit_over(under: vec4f, top: vec4f) -> vec4f {
  let a = top.a + under.a * (1.0 - top.a);
  return vec4f((top.rgb * top.a + under.rgb * under.a * (1.0 - top.a)) / max(a, 1e-4), a);
}

// The theme's picture's coordinates (0 to 1 across it) at a point of the layer.
fn kit_on_picture(uv: vec2f) -> vec2f {
  let area = kit_area();
  return (area.xy + uv * area.zw - scene.picture.xy) / max(scene.picture.zw, vec2f(1e-4));
}
