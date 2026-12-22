// The effects on the theme's picture (`effects.rs`), after `kit.wgsl`: water
// that flows, leaves that sway, lamps that flicker. Each covers its region
// of the picture; `kit_mask` holds the region's soft edge in its alpha and a
// light's lit pixels in its colors.
// values[0]: kind, strength, waves across, ratio or flicker; [1]: direction,
// which effect it is, the region's height over its width; [2]: the picture's
// width over its height, whether the mask's red and green lead the flow.

fn odds(x: i32, y: i32) -> f32 {
  var h = (bitcast<u32>(x) * 374761393u) ^ (bitcast<u32>(y) * 668265263u);
  h = (h ^ (h >> 13u)) * 1274126177u;
  return f32(h ^ (h >> 16u)) / 4294967295.0;
}

// Smooth noise in 0 to 1, the same as the CPU's.
fn wander(p: vec2f) -> f32 {
  let i = vec2i(floor(p));
  let k = smoothstep(vec2f(0.0), vec2f(1.0), fract(p));
  let top = mix(odds(i.x, i.y), odds(i.x + 1, i.y), k.x);
  let bottom = mix(odds(i.x, i.y + 1), odds(i.x + 1, i.y + 1), k.x);
  return mix(top, bottom, k.y);
}

@fragment
fn effect_fs(in: KitSpot) -> @location(0) vec4f {
  let v0 = kit_layer.values[0];
  let v1 = kit_layer.values[1];
  let shape = kit_layer.values[2].x;
  let map = textureSampleLevel(kit_mask, kit_smooth, in.uv, 0.0);
  if (map.a <= 0.0) { discard; }
  let area = kit_layer.area;
  let at = area.xy + in.uv * area.zw;
  let which = u32(v1.z);
  let cycles = scene.cycles[which / 4u][which % 4u];
  var color: vec4f;
  if (v0.x < 0.5) {
    // Two copies slide along the direction half a cycle apart, each faded
    // out as it jumps back, so the loop never shows a seam.
    let time = cycles + wander(in.uv * 3.1) * 0.8;
    let a = fract(time);
    let b = fract(time + 0.5);
    let way = select(v1.xy, map.rg * 2.0 - 1.0, kit_layer.values[2].y > 0.5);
    let travel = way * vec2f(1.0 / shape, 1.0) * v0.y;
    let first = textureSampleLevel(kit_art, kit_smooth, at - travel * (a - 0.5), 0.0);
    let second = textureSampleLevel(kit_art, kit_smooth, at - travel * (b - 0.5), 0.0);
    color = mix(second, first, 1.0 - abs(2.0 * a - 1.0));
  } else if (v0.x < 1.5) {
    // Each spot swings on its own phase; the swing grows and fades with a
    // slower wave, like gusts.
    let angle = TAU * (cycles + wander(in.uv * v0.z * vec2f(1.0, v1.w)));
    let gust = 0.65 + 0.35 * sin(angle * 0.23 + 1.3);
    let swing = v0.y * gust * vec2f(sin(angle), v0.w * cos(angle * 1.3) * shape);
    color = textureSampleLevel(kit_art, kit_smooth, at + swing, 0.0);
  } else {
    // The region lit, dipping on a slow wave with a quicker one on top.
    let phase = wander(in.uv * 2.3 * vec2f(1.0, v1.w));
    let time = cycles + phase * 9.7;
    let wave = 0.7 * wander(vec2f(time, phase * 31.0)) + 0.3 * wander(vec2f(time * 3.7, 7.0));
    color = vec4f(map.rgb, 1.0 - v0.w * wave);
  }
  let a = color.a * map.a;
  return vec4f(color.rgb * a, a);
}
