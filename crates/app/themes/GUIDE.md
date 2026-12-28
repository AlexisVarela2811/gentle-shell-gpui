# Making a Gentle Shell app theme

An app theme changes the desktop app's colors and can put an animated scene
behind the panes (the panes are glass, so it shows through them). Themes live
in this folder; the app notices new or edited files within two seconds, no
restart. The person picks one in Configuration › Theme › Animated backgrounds.

Never put these files in Pi's own `themes` folder: Pi's theme schema rejects
the `background` and `solid` keys.

## Choose how to draw it

| The request | Draw it with |
|---|---|
| Skies, light, water, weather, space, landscapes, abstract motion, anything atmospheric | **`layers`**, on the GPU ([below](#layers)): the richest look at the least cost. Start here. |
| A photo, a painting, a film still, a real place, a scene with buildings or people | the user's picture with `"effects": "auto"` and a `camera` ("Realistic themes start from a picture"), and `layers` over it for rain, light or mist. Ask for a picture: a landscape drawn in code looks basic beside it. |
| Characters, pixel art, ASCII, text, something that acts out the conversation | a JavaScript `scene` ([Scenes](#scenes)), over `layers` if it needs a sky |

They stack, bottom to top: `sky`, `image` or `video` with its `effects`,
`layers`, `scene`, then the `veil`.

## Workflow

1. Read two shipped examples close to the request in `examples/`: the theme
   `<name>.json` with the shaders (`<shader>.wgsl`) or the scene
   (`<name>.js`) it names. `boreal`, `deep-field`, `rainy-window` and
   `hanami` (a light theme) are made of layers. They are references only:
   the app doesn't load themes from that folder.
2. Sketch the idea in words before writing code: one subject (koi, lanterns,
   an aurora), two or three supporting elements (lily pads, ripples, stars),
   where each one sits, how it moves, and a palette of 3–5 colors.
3. Write `<stem>.json` here, with its `<shader>.wgsl` or `<stem>.js`.
4. Wait a few seconds and look at `previews/<stem>.png`; read
   `previews/<stem>.txt`: every `Fix:` line names the exact value that is
   wrong. Check the picture against "Common failures" below.
5. Fix and look again. Iterate at least once, even when the first preview
   seems fine; stop when it looks good and runs at full rate.

`<stem>` is the theme's name lowercased with dashes for everything else:
"Rainy Cafe" → `rainy-cafe`.

## Files

- `<stem>.json`: the theme.
- `<name>.wgsl`: a shader of its own for a layer (optional).
- `<stem>.js`: its scene, if it has its own (optional).
- An image beside it, if it uses one (optional: png, jpg, gif, webp).
- `previews/<stem>.png`: written by the app a few seconds after the theme or
  its scene is saved, active or not. A 2×2 grid of four moments of the scene
  (scene time 2, 8, 20 and 45 s), each a 1280×800 window shown at half size,
  with the sky, image and veil as the app draws them. Open it with your file
  reading tool; it shows images.
- `previews/<stem>.txt`: the theme, when it was rendered, the frame cost
  (average and worst ms), commands and points per frame, the frame rate it
  will run at, the cost and frame rate on a 3840 × 2160 window, the layers'
  GPU time, a `Fix:` line for each mistake in the layers, and the error with
  its line if the scene failed.
- `previews/<stem>.grid.png` (a theme with a picture): the picture with a
  labeled 0.1 grid and its effect regions outlined and numbered.
- `previews/<stem>.effects.png` (a picture with effects): each effect's
  region at four moments a quarter cycle apart, one row per effect.
- `scene-error.txt` appears here when the active theme's scene fails or a
  layer can't be drawn, with the error and the line; it goes away once it
  draws.

## The theme file

```json
{
  "name": "Rainy Cafe",
  "bg": "#2a211c",
  "text": "#f2e6d8",
  "accent": "#e0a458",
  "background": {
    "scene": "rainy-cafe.js",
    "sky": ["#1c1512", "#2a211c", "#3a2a20"],
    "speed": 1,
    "veil": 0.5
  }
}
```

- `name`: shown in the picker; unique (a theme with the same name as a
  shipped example replaces it).
- `bg`, `text`, `accent`: `#rrggbb`. Every other UI color is derived from
  them. Keep `text` readable on `bg` (contrast 7:1 or more) and the accent
  3:1 or more. Pi's full format (`vars`, `colors` with `muted`, `dim`,
  `border`, `success`, `error`, `warning`, `toolTitle`, `userMessageBg`,
  `selectedBg`, …, and `export.pageBg`) also works when you want finer control.
  The app keeps every theme's text at WCAG AA on its glass: a text color
  that reads below 4.5:1 (3:1 for `dim` and status colors) is brightened or
  darkened just enough, so pick readable colors to keep exactly yours.
- `solid`: `true` keeps every pane opaque at any transparency, in the
  theme's own colors (like *Studio* or *Clay*), so the Transparency and
  Opacity sliders have no visible effect on it.
- `background` (all optional):
  - `scene`: a built-in scene's name (see below) or a `.js` file beside the
    theme (plain file name, no folders). The examples name built-in scenes;
    your own theme names its own file, `<stem>.js`.
  - `image`: an image file beside the theme (animated GIFs play). `dim`
    (0–0.9) darkens it toward `bg`.
  - `video`: a video file beside the theme (`.mp4`, `.mov`, `.m4v`; `.webm`
    where the system decodes it), played silently in a loop under the
    scene. `videoSpeed` (0.25–2) is its playback rate, `loop: false` holds
    the last frame. Keep it short and small (a few seconds, 1080p or less,
    64 MB at most): it is decoded by the system (AVFoundation on macOS,
    Media Foundation on Windows, GStreamer on Linux). With an `image` too,
    the image shows until the first frame, and instead of the video where
    it can't play.
  - `fit`: how the image or video fills the window: `cover` (default, fills
    and crops), `contain` (whole, letterboxed in `bg`), `center` (actual
    size) or `tile` (repeated). `position` (`[x, y]`, 0–1 each, default
    `[0.5, 0.5]`) is where it anchors, or which part stays when `cover`
    crops.
  - `parallax` (0–0.08, default 0): how far the image or video drifts
    against the pointer, as a share of the window, for depth. 0.01–0.03
    reads as depth; more feels seasick.
  - `camera` (with an image and `fit: cover`): a slow "Ken Burns" move over it, so a still
    picture feels filmed: `{"zoom": 0.06, "pan": 0.02, "period": 90,
    "focus": [0.5, 0.5]}`. `zoom` (0–0.3) is how much further in it goes,
    `pan` (0–0.15) how far it drifts sideways (a share of the window
    width), `period` (10–900) the seconds per cycle, `focus` the image
    point (0–1 across, 0–1 down) it moves toward. The image always covers
    the window. Keep it subtle: zoom 0.04–0.1, pan 0.01–0.03, period 60–180.
  - `sky`: colors of a vertical gradient under everything, top to bottom.
  - `speed`: seconds of scene time per second (0 holds it still; up to 16).
  - `cell`: the ASCII cell size in pixels for cell scenes (default 22).
  - `layers`, `post`: drawn on the GPU, see [Layers](#layers).
  - `veil`: how much the middle of the window, where the conversation is,
    is calmed toward `bg` (0–1, default 0.5). The sides stay lively.

Built-in scenes: BUILTIN_SCENES.

## Layers

```json
"background": {
  "sky": ["#040814", "#10293a", "#1c4048"],
  "layers": [
    { "type": "shader", "shader": "stars", "depth": 0.1 },
    { "type": "shader", "shader": "aurora", "blend": "add", "params": { "low": "#5cffb0", "high": "#8a48ff" } },
    { "type": "shader", "shader": "ridges", "area": [0, 0.4, 1, 0.6], "params": { "near": "#04080f", "far": "#1d3f4c" } },
    { "type": "shader", "shader": "water", "params": { "horizon": 0.74 } },
    { "type": "particles", "shape": "flake", "count": 110, "size": [2, 9], "speed": [12, 42], "depth": 0.8 }
  ],
  "post": { "bloom": 0.5, "threshold": 0.6, "vignette": 0.35, "grain": 0.12 }
}
```

`"layers": "auto"`, or an `"auto"` in the list, adds under yours what the
theme's picture calls for. Up to 12 layers, drawn in order, the first at the
bottom. Every layer takes:

- `type`: `shader`, `particles`, `image` or `gradient`.
- `blend`: `normal` (default), `add` (light: auroras, sparks, lamps),
  `screen` (light that never burns out; the choice on light themes) or
  `multiply` (shadow, tint).
- `opacity`: 0–1.
- `area`: `[x, y, w, h]` in shares of the window, default all of it. Only
  the area is drawn, so a tight one is cheaper. `feather` (0–0.5, a share of
  the window's height) softens its edge.
- `depth`: 0–1, how far it moves against the pointer. Give far layers
  0.1–0.2 and near ones 0.6–1 and the scene gains real depth, for free.
- `pinned`: `true` puts `area` on the theme's `image` (0–1 across it) and
  makes it follow the camera: a light or steam that stays on its spot.
- `ground`: `true` marks a layer the user's own background replaces. The
  first layer already is when it fills the window.

### `particles`

Rain, snow, petals, leaves, dust, embers, fireflies, bubbles, stars. The GPU
places them: 4000 cost about what 40 do, unless they are large.

- `shape`: `dot`, `glow` (soft light), `streak` (rain; lies along its way),
  `petal`, `leaf` (both tumble), `flake`, `star` (with rays), `ring`.
- `count`: 1–4000, default 120.
- `size`, `speed`, `alpha`: `[far, near]`. Each particle has its own distance
  and most are far, so depth comes by itself; a wide range (`[4, 40]`) looks
  deep, a single number looks flat. Sizes are thousandths of the window's
  height across (a streak's length), speeds the same per second. Snow
  12–42, petals 22–74, rain 900–1600, embers 10–40, still things 0.
- `direction`: `[x, y]`, y is down: `[0, 1]` falls, `[0.3, -1]` rises.
  `spread` strays each one by up to that many degrees.
- `sway` (how far they swing across their way, in the same units), `spin`
  (turns per second), `twinkle` (0–1), `softness` (0–1; 0.5–0.8 looks out of
  focus).
- `colors`: up to 6, default the theme's accent. `seed`: another scatter.

Use two or three: a few large, soft, fast ones in front (`count` 6–12) make
the many small ones behind them read as far.

### `gradient`

`colors` (1–6), `stops` (0–1 each), `kind` `linear` with `angle` (180 is
top to bottom) or `radial` with `center` and `radius`. Mixed as the eye
sees color, without bands. A radial one ending in `#000000` with `blend`
`add` or `screen` is a pool of light.

### `image`

`image` (a png, jpg or webp beside the theme, see-through if it is),
`fit` (`cover` or `contain`, in `area`) and `sway` (0–0.1: its top swings as
in wind, its foot stays). Cutouts on layers of growing `depth` turn a
painting into a stage.

### `shader`

`shader` names a built-in one or a `.wgsl` file beside the theme; `params`
sets its values. `detail` (0.25–1) draws it at that share of the window's
size: soft things look the same at 0.5 and cost a quarter. A shader that
says `// @still` never changes: it is drawn once and kept, so it can be as
detailed as you like (it can't read `scene.time`, `pointer` or `below`).
Neither helps a shader that calls `below` (`water`, `rain-glass`) or is
blended `multiply`: those are drawn in full on every frame. A `pinned` one
isn't kept either, as it moves with the picture.

Built-in shaders and their params:

SHADER_REFERENCE
Set at least their colors: a theme that leaves every default looks like
everyone else's.

#### Writing a shader

A shader is WGSL with one function, called for every pixel:

```wgsl
// Embers glowing in the dark.
// @param hot #ff7a2e Their color
// @param speed 0.4 How fast they breathe
// @detail 0.5
fn paint(uv: vec2f) -> vec4f {
  let p = vec2f(uv.x * scene.aspect, uv.y);
  let t = scene.time * params.speed;
  let heat = smoothstep(0.1, 0.7, fbm3(vec3f(p * 3.0, t * 0.3), 5) + uv.y * 0.5);
  let cracks = pow(1.0 - abs(noise3(vec3f(p * 6.0, t * 0.2))), 9.0);
  return vec4f(params.hot * (0.4 + 1.8 * cracks), heat * (0.3 + 0.7 * cracks));
}
```

- `uv` is 0–1 across the layer's area, y down. Return color and alpha, not
  premultiplied. Colors are as on the screen (`#808080` is 0.5); light may go
  past 1, and what does blooms.
- `// @param name default What it is` declares a value the theme can set: a
  number, `#rrggbb`, `[x, y]`, or a theme color (`accent`, `bg`, `text`…).
  Read it as `params.name`. `// @detail 0.5` is the default `detail`.
- `scene`: `time` (seconds), `size` (pixels), `aspect`, `pointer` (-1 to 1),
  `picture` (x, y, w, h), `context` (0–1 of the agent's context in use) and
  `compacting` (1 while it is). `theme`: `bg`, `text`, `muted`, `accent`,
  `info`, `success`, `warning`, `danger`.
- `below(uv)`: the color of everything drawn under this layer. Mirror it for
  water, bend it for glass, heat or lenses, blur it for mist.
- Helpers: `hash(vec2f)`, `hash2(vec2f)` (random 0–1); `noise(vec2f)`,
  `noise3(vec3f)` (smooth, -1 to 1; give time as z); `fbm(p, octaves)`,
  `fbm3(p, octaves)`; `cells(vec2f)` (distance to the nearest and second
  point, and the cell's random number); `turn(p, angle)`; `smin(a, b, k)`,
  `segment(p, a, b)`, `box(p, half)` (distances); `luma(c)`;
  `blend(a, b, k)`, `ramp(k, a, b, c)` (colors, without a gray middle);
  `over(under, top)`; `on_picture(uv)`; `TAU`. Your own function of the same
  name wins.
- There are no textures, buffers or entry points to declare. `from`, `target`,
  `filter`, `active`, `common` and `mod` are among WGSL's reserved words.

What makes a shader look made and not generated:

- Structure at three scales: one large shape that composes the frame, a
  middle one that moves, a fine one that holds up close. A bare `fbm` is fog.
- Warp the domain: `noise(p + 0.8 * vec2f(noise(p + 3.0), noise(p + 9.0)))`.
  Past about 1.2 it turns to marble.
- Ridges (`1.0 - abs(noise(p))`, raised to a power) for filaments, folds
  and lightning; billows (`abs(noise(p))`) for clouds and foam.
- Light it: sample the density again a step toward the sun, and darken by it.
- Fade with distance toward the sky's own color, and give the scene one
  light source that everything answers to.
- Loop over cells for repeated things and look at the neighbors too, or
  they are cut at the cell's edge.
- Speeds of 0.02–0.1 for the sky, 0.2–0.6 for water and cloth.

### `post`

Applied to the finished picture, all optional: `bloom` (0–2; 0.3–0.7) from
what is brighter than `threshold` (0–1.5, default 0.7; 0.95 on light
themes), `vignette` (0–1), `grain` (0–1; 0.1–0.2 feels filmed), `exposure`
(-2–2 stops), `contrast` (0.5–1.5), `saturation` (0–2), `temperature` (-1 cold
to 1 warm), `aberration` (0–1). Dark gradients are always dithered.

### What layers cost

They are drawn off the window's thread, at most 1.4 million pixels a frame
whatever the screen, and smaller when the GPU can't keep up. Aim for under
4 ms in `previews/<stem>.txt`. What costs, most first: octaves × loop turns ×
area. So: `@detail 0.5` for anything soft, a tight `area`, `continue` before
the expensive part of a loop, and no more than 5–6 octaves. A pixel may take
8192 loop turns in all; a layer far too heavy is left out, and the report
says which.

## Scenes

A scene is JavaScript, run sandboxed: no files, network, timers, DOM or
modules, only computing and drawing. A frame may take at most 500 ms and
memory is capped. A frame that takes 2 ms or less runs at the full rate of
the person's Scene motion (20 fps at Smooth, 12 at Calm; Fluid's 60 needs
8 ms or less); a heavier one is shown less often to limit CPU use (at
Smooth or Calm, which keep a scene's script to 4% of a core, a 20 ms frame
runs at 2 fps and a 100 ms one every 2.5 s). The interval is capped at 4 s,
so extremely heavy scenes can still exceed their selected CPU share and
look choppy: keep frames cheap, also on a large screen. The file registers
itself:

```js
SCENES['rainy-cafe'] = {
  draw(g, t) { /* pixels */ },
  cell(x, y, cols, rows, t) { /* ASCII cells */ },
  sprites(cols, rows, t) { /* ASCII sprites */ },
  size: 22, // optional: the largest cell size the scene allows
};
```

Use `draw`, the ASCII pair, or both (`draw` paints first). `t` is seconds.
Pixel scenes (`draw`) give the smoothest shapes; `aurora` and `petals` are
pixel examples, the rest are ASCII.

### Pixels: `draw(g, t)`

`g.width`, `g.height` (logical pixels), `g.theme` (`bg`, `text`, `muted`,
`accent`, `info`, `success`, `warning`, `danger`, `light`). Colors are
`'#rgb'`, `'#rrggbb'`, `'#rrggbbaa'` or `'rgba(r, g, b, a)'`; `alpha` is
0–1 and multiplies the color's own.

Shapes:

- `g.rect(x, y, w, h, color, alpha = 1, radius = 0)`
- `g.circle(x, y, r, color, alpha = 1)`
- `g.ellipse(x, y, rx, ry, color, alpha = 1)`
- `g.line(x1, y1, x2, y2, color, alpha = 1, width = 1)`
- `g.poly(points, color, alpha = 1)`: filled and closed; `points` is a flat
  array `[x0, y0, x1, y1, …]`.
- `g.polyline(points, color, alpha = 1, width = 1)`: an open stroke.
- `g.text(x, y, text, color, alpha = 1, size = 13, bold = false)`: centered
  on (x, y), monospace; emoji work too.
- `g.glow(x, y, r, color, alpha = 1)`: a soft radial light.
- `g.gradient(x, y, w, h, angle, from, to, alpha = 1)`: linear; 180 is top
  to bottom, 90 left to right.

Paths: `path()` (anywhere, also at the top of the file) and `g.path()`
return the same builder; every step returns it, so calls chain.

- `moveTo(x, y)`, `lineTo(x, y)`, `quadTo(cx, cy, x, y)`,
  `curveTo(c1x, c1y, c2x, c2y, x, y)`, `close()`.
- `arc(cx, cy, r, from, to)`: angles in radians; joins the current subpath.
- `ellipse(cx, cy, rx, ry)`, `rect(x, y, w, h)`: each its own closed subpath.
- Draw it with `p.fill(color, alpha = 1)`, `p.stroke(color, alpha = 1,
  width = 1)` or `p.fillGradient(angle, from, to, alpha = 1)` (linear over
  the path's bounds; 180 is top to bottom).

Transforms apply to everything drawn after them:

- The transform resets to none at the start of every frame.
- `g.save()`, `g.restore()`: push and pop the current transform.
- `g.translate(x, y)`, `g.rotate(radians)`, `g.scale(sx, sy = sx)`,
  `g.resetTransform()`.
- Text keeps upright glyphs: its position moves and its size scales.
- `g.gradient` follows translate and scale but not rotation.
- Under rotation or uneven scale, `rect` and `ellipse` are drawn as polygons.

A path is in its own coordinates; the current transform applies when it is
drawn. Build a shape once in unit size and draw it many times:

```js
// A petal 1 unit long, pointing right, notched at the tip; built once.
const PETAL = path()
  .moveTo(0, 0).curveTo(.3, -.45, .75, -.35, 1, -.1).lineTo(.88, 0).lineTo(1, .1)
  .curveTo(.75, .35, .3, .45, 0, 0).close();

SCENES['petal-wind'] = {
  draw(g, t) {
    const W = g.width, H = g.height;
    for (let i = 0; i < 70; i++) {
      const near = hash(i, 1) > .7, size = near ? 22 : 9 + 6 * hash(i, 2);
      const fall = near ? 34 : 14, span = H + 80;
      const y = (hash(i, 3) * span + t * fall) % span - 40;
      const x = (hash(i, 4) * (W + 80) + t * fall * .6 + 50 * noise(i, t * .08)) % (W + 80) - 40;
      g.save();
      g.translate(x, y);
      g.rotate(t * (.4 + hash(i, 5)) + i);
      g.scale(size, size * (.35 + .65 * Math.abs(Math.sin(t * .9 + i)))); // tumbling
      PETAL.fillGradient(180, '#ffe1ec', '#f08cb4', near ? .9 : .45);
      g.restore();
    }
  },
};
```

A shape that changes every frame (a stalk bending, a wave line) is built in
`draw`:

```js
// Seaweed at both edges, bent by a current; each stalk has its own phase.
for (let i = 0; i < 10; i++) {
  const x0 = i < 5 ? W * (.02 + i * .035) : W * (.82 + (i - 5) * .035);
  const h = H * (.25 + .2 * hash(i, 1)), pts = [];
  for (let k = 0; k <= 10; k++) {
    const u = k / 10;
    pts.push(x0 + fbm(i * 3.7, u * 1.4 - t * .12) * 70 * u, H - h * u);
  }
  g.polyline(pts, '#3f8a5a', .8, 5 - 3 * hash(i, 2));
}
```

Helpers for both kinds of scene:

- `hash(a, b, c?)`: stable random 0–1 per input; use it to give each element
  its own size, speed and phase.
- `noise(x, y, z = 0)`: smooth Perlin noise, -1…1. Continuous, unlike
  `hash`: feed it time for wandering motion.
- `fbm(x, y, z = 0, octaves = 4)`: layered noise for clouds, water, wind.
- `lerp(a, b, k)`, `clamp(v, lo, hi)`, `smoothstep(e0, e1, x)`, `TAU` (2π).
- Colors: `rgb(color)` gives `[r, g, b]` in 0–1, `hex([r, g, b])` the
  reverse, `mix(a, b, k)` blends two such arrays, `shade(color, k)` moves a
  color toward white (k > 0) or black (k < 0).

There are no blend modes (no additive light) in a scene; use `glow` for
light, or put the light in a `layers` entry.

### Reacting to the conversation

`g.app` describes the shown tab's conversation, read fresh every frame:

- `g.app.context`: the share of the context window in use, 0–1.
- `g.app.tokens`, `g.app.window`: tokens in use and the window's size.
- `g.app.compacting`: `true` while a compaction runs.
- `g.app.compactions`: one more each time a compaction finishes; 0 at start.
  Each tab counts its own, so it also changes when another tab is shown.

`context`, `tokens` and `window` are `null` while unknown (no agent in the
tab, or no data yet). Previews always get the defaults: `null`s, `false`
and 0. A change redraws a still scene; time doesn't move for it.

```js
let level = 0, seen = 0, flash = 0;
SCENES['tide'] = {
  draw(g, t) {
    level = lerp(level, g.app.context ?? 0, .05);       // ease toward the use
    if (g.app.compactions !== seen) { seen = g.app.compactions; flash = 1; }
    flash *= .9;
    g.rect(0, g.height * (1 - level), g.width, g.height * level, g.theme.accent, .2 + .5 * flash);
    if (g.app.compacting) g.glow(g.width / 2, g.height * (1 - level), 80, g.theme.info, .4);
  },
};
```

### Pixel art (8-bit, 16-bit)

`pixels(rows, palette)` (at the top of the file) turns rows of characters
into pixel art, one character per pixel looked up in `palette`; `.` and
space are see-through. `g.pixels(art, x, y, size = 4, alpha = 1, flip =
false)` draws it with its top-left at (x, y), each art pixel `size` window
pixels, mirrored when `flip`; `art.w` and `art.h` are its size in art
pixels. A run of one color in a row is one rect, so sprites are cheap.

```js
const P = { k: '#2b2140', w: '#fff4f8', p: '#ff9ec7' };
const CAT = [
  pixels(['.k...k.', 'kpk.kpk', 'kwwwwwk', 'kwkwkwk', 'kwpwpwk', '.kwwwk.'], P),
  pixels(['.k...k.', 'kpk.kpk', 'kwwwwwk', 'kwwwwwk', 'kwpwpwk', '.kwwwk.'], P), // blink
];
SCENES['pixel-cat'] = {
  draw(g, t) {
    const S = 6, frame = (t % 4) < 0.25 ? 1 : 0;           // blinks once every 4 s
    // The art stays on its grid; where it sits glides a window pixel at a time.
    g.pixels(CAT[frame], g.width * 0.15 + 40 * Math.sin(t * 0.3), g.height * 0.7, S);
  },
};
```

What makes it read as 8-bit, and still move smoothly:

- One pixel size for every sprite (3–6). The drawing never shows half an
  art pixel, but where a sprite sits moves smoothly: `g.pixels` snaps it to
  whole window pixels, which is what modern pixel-art games do. Don't round
  positions to the art pixel (`Math.round(x / S) * S`): slow things then
  jump `S` pixels at a time and look stuck, then jerky.
- Slow, continuous drift for things that float (clouds 4–15 px/s, a cat's
  cloud bobbing 2–4 px on a sine); stepped frames only for the drawing
  itself.
- A small palette: 8–16 colors, chosen once, with no gradients; shading is
  a darker color from the palette, and soft transitions are dithered (a
  checkerboard of two colors) or banded.
- Light in pixel art is drawn, not blurred: a moon or lantern gets two or
  three rings of dithered pixels in lighter sky colors around it, a glint
  of white on its rim, and the clouds near it lit on the side facing it
  (their top edge one palette step lighter). A faint `g.glow` under the
  rings is allowed for warmth; keep it under alpha 0.25.
- Animation in frames: two to four drawings swapped every 0.15–0.5 s
  (`Math.floor(t * 4) % 2`), not tweened.
- Depth and detail: three layers at least (far, middle, near), each with
  its own size, speed and palette step; far clouds and hills small, pale
  and slow, near ones big and saturated. Fill the edges and the bottom:
  a skyline of hills or rooftops, plenty of clouds of different shapes (6–12
  on screen, four or five distinct sprites, some flipped), stars in three
  sizes. A sky with three sprites on it looks empty.
- Sprites 8–48 art pixels across, with an outline, a highlight and a shadow
  color each. Draw sprites once with `pixels()`, never per frame.

### ASCII: `cell` and `sprites`

The window is a grid of `cols` × `rows` cells. This is the format of
claude-desktop-themes' live wallpapers: their scene files work unchanged.

- `cell(x, y, cols, rows, t)` returns, for one cell, a tile
  `{ bg, fg, a }` (a rounded square with a glyph), a loose character
  `{ fg, a, ch? }`, or nothing. Without `ch` the glyph is picked and
  shimmers on its own.
- `sprites(cols, rows, t)` returns pictures placed in cell units:
  `{ x, y, key, art, pal }` where `art` is rows of characters and `pal` maps
  each character to a cell (`.` is empty), or `{ x, y, key, w, h, field }`
  where `field(gx, gy)` returns `{ c: cell }` or nothing. Optional: `a`
  (opacity), `shadow` (a color), `glow: { r, color, a }`, and for `art`
  sprites `halo` (a color).
- ASCII helpers: `glyph(set, x, y, t)`, `ell(x, y, cx, cy, rx, ry)` (≤ 1
  inside an ellipse), `drift(cols, f, t, v, w)`, `near`,
  `twinkle(x, y, t, fg, odds)`, `rising(x, y, t, v, odds)`,
  `sketch(w, h, [[row, col, 'text'], …])`, `shape(w, h, (x, y) => ch)`,
  `flip(art)`, `frame(frames, t, rate, phase?)`, `tint(bg, fg, alphas)`,
  `GLYPHS`, `LOOSE`.

`koi-pond` shows a `field` sprite whose body follows a moving spine (the
tail beats, the fins paddle); `lantern-night` shows `art` sprites with
animation frames, glow, reflections, and near and far versions for depth.

## Realistic themes start from a picture

Shapes drawn in code look like illustrations, however careful. When the
user wants something realistic (a photo, a painting, a film still), the
picture has to come from them, and the theme makes its own pixels move, the
way Wallpaper Engine does. Skip the examples folder for this: those are
drawn scenes.

1. Ask the user for an image (png, jpg or webp; wide, at least 1920 px).
   Copy it beside the theme and write a first theme with just `image`,
   `"veil": 0.1` and `"dim": 0`: the picture is the hero, don't bury it.
   Add `"effects": "auto"`, `"layers": "auto"` and a `camera`. It works on
   any picture, a landscape or a person in a room: the effects find its
   falling water, leaves and blossom, sky, lamps and flames and move only
   those pixels; the layers add the air it calls for (shafts from its own
   light, more of the snow already falling, leaves off its trees, mist over
   its falls, or dust in the light). What is doubtful stays still, so faces
   and walls do. Often that is all it takes.
2. A few seconds later, open `previews/<stem>.grid.png`: what was found is
   tinted (cyan water, green leaves, violet sky) on the picture with a
   labeled 0.1 grid. Read every coordinate off it (0–1 across, 0–1 down):
   each waterfall, river, cloud bank, tree crown, window, chimney.
3. Where it missed something, or found too much, replace `"auto"` with a
   list: the keyed effects you keep (`{ "type": "flow", "key": "falls" }`),
   given a `region` if only part of what they find is right, and effects of
   your own on the picture's pixels (below): `flow` for anything
   that runs (falling water, rivers, clouds, fog banks), `sway` for anything
   the wind moves (tree crowns, grass, flags), `light` for every lamp, lit
   window, torch or fire. This is what makes it alive.
4. Look at `grid.png` again (each region outlined and numbered) and at
   `previews/<stem>.effects.png` (each region at four moments a quarter
   cycle apart: if the four look the same, the effect is too weak). Fix
   regions that spill onto rock, buildings or sky.
5. Add a subtle `camera`, take `bg`, `text` and `accent` from the picture's
   own colors, and only then a scene for what the picture lacks (below).
6. Finish it with `post` (a little `bloom`, `vignette`) and one or two
   layers that belong there: `fog` over the falls' feet, falling leaves in
   three sizes, `rays`. Tie them to a spot with `pinned`. Check
   `previews/<stem>.txt`.

### Effects on the picture

```json
"effects": [
  { "type": "flow", "region": [[0.51, 0.68], [0.57, 0.68], [0.57, 0.88], [0.51, 0.88]],
    "direction": [0, 1], "speed": 0.8, "strength": 0.025 },
  { "type": "sway", "region": [[0.0, 0.0], [0.22, 0.0], [0.2, 0.12], [0.0, 0.2]],
    "strength": 0.002, "speed": 0.25, "scale": 10 }
]
```

- `key`: moves only what is found of a kind, within `region` (all of the
  picture without one): `falls` or `sky` for a `flow`, `leaves` for a
  `sway`, `lamps` for a `light`. A flow on `falls` follows each fall's own
  way, so it needs no `direction`; far, small falls run slower. An `"auto"`
  in the list stands for all four.
- A person or an animal is yours to bring to life, as only you can tell hair
  from cloth: add to the `"auto"` a `sway` on loose hair, ribbons, a skirt's
  hem or a tail (`strength` 0.0015–0.0025, `speed` 0.2–0.3, `scale` 3), each
  a tight polygon that stays off faces, hands and hard things.
- `region`: a polygon in picture coordinates, 3 to 64 points. Keep it tight
  around what moves: everything inside moves with it, so a flow region that
  takes in rock or a building smears them. Several thin regions (one per
  stream of water) beat one big box. Up to 16 effects.
- `feather`: how soft the region's edge is, as a share of the picture width
  (0–0.06, default 0.008). Wider for clouds and fog, narrow for water.
- `flow`: the region's content slides along `direction` (`[0, 1]` is down,
  `[-1, 0]` left; a slanted fall is `[0.4, 1]`) and loops without a seam.
  `speed` is cycles per second (falling water 0.6–1.2, a river 0.3–0.6,
  clouds 0.02–0.06); `strength` is how far one cycle travels, as a share of
  the picture height (water 0.015–0.04, clouds 0.03–0.08).
- `sway`: the region ripples in place like leaves in wind. `strength` is
  the reach, as a share of the picture width (0.001–0.004; more looks like
  jelly), `speed` sways per second (0.15–0.5), `scale` how many waves cross
  the region (5–30: more for finer foliage), `ratio` how much of it is
  vertical (default 0.3).
- `light`: the lights inside the region glow onto their surroundings and
  flicker, like Wallpaper Engine's Shine. Draw one small region around each
  lamp or group of lit windows (about 0.02–0.04 across, the lamp in the
  middle with room for its halo): the region's most light-like pixels
  (bright, brighter than around them and, by default, warm) are taken as
  the light, so a region with no lamp lights up whatever is brightest.
  `strength` 0.5–1.5 (default 0.8), `glow` how far the halo reaches as a
  share of the picture width (default 0.01), `flicker` how far it dips
  (0 steady, 0.3 a lamp, 0.6 a fire), `speed` how fast (0.3 a lamp, 1.5 a
  torch), `color` a hex for the halo (default the lights' own color), and
  `"key": "bright"` for cold lights (moon, neon) that aren't warm.
- Cost: next to nothing. The GPU draws them, all of a picture's effects in
  about a millisecond.

### A scene on a picture

Draw only what the picture lacks, pinned to it with
`const [x, y] = g.fromImage(u, v)` so it stays put while the camera moves,
sized by `g.image.w` so it scales with the picture:

- a lamp or window that the picture doesn't light: a `glow` in the
  picture's light color, alpha breathing with `noise(t * 2)` between about
  0.3 and 0.6 (one the picture already has: a `light` effect);
- spray where water lands, smoke from a chimney: soft, growing, fading
  `glow`s or ellipses drifting with `fbm` (alpha 0.15–0.35);
- fireflies, snow, rain, falling petals or leaves: particles whose size,
  speed and alpha shrink with distance, colored from the picture.

Match the picture: same light direction and color, nothing brighter than
its brightest part, nothing sharper than its own detail. But make it seen:
an effect at alpha 0.05 is invisible on a busy painting.

In a scene, `g.image` is `{ x, y, w, h }` (where the picture is this frame,
camera included) or `null` without an image, and `g.fromImage(u, v)`
returns the window point of the picture point (u, v). A theme with a
picture and a camera or effects, but no scene of its own, still moves.

## Design

### Composition

- One hero: the thing the theme is named after, clearly the largest and
  most detailed. Everything else supports it.
- Put the hero and the big shapes at the sides and corners, on the thirds
  of the window (x near 0.15 or 0.85 of `g.width`). The middle holds the
  conversation and the veil calms it: keep it to small, sparse, slow things.
- Leave negative space. Empty sky or water is part of the picture.
- Size and place everything relative to `g.width` and `g.height` (or `cols`
  and `rows`) so a small window still works.

### Depth

Use three layers, far, mid and near:

| Layer | Size  | Speed  | Alpha    | Color                         |
|-------|-------|--------|----------|-------------------------------|
| Far   | small | slow   | 0.2–0.4  | mixed 50–70% toward the sky   |
| Mid   | mid   | mid    | 0.5–0.7  | mixed 20–30% toward the sky   |
| Near  | large | fast   | 0.8–1    | full color, the highlights    |

Draw far first. Few near elements, more far ones. `lantern-night` drifts far
lanterns small, dim and slow and near ones large, bright and faster.

### Palette

- 3–5 colors, derived from the theme's `bg` and `accent` so the scene and
  the UI belong together:

  ```js
  const T = g.theme;
  const deep = shade(T.bg, -.35), haze = hex(mix(rgb(T.accent), rgb(T.bg), .6));
  const body = shade(T.accent, -.15), light = shade(T.accent, .45);
  ```

- One accent highlight used sparingly (a single glowing lantern, a gold
  koi), not on everything.
- The `sky` gradient sets the mood: 3–5 close shades of `bg`, lighter where
  the light comes from.
- The UI's text sits on top: keep the scene's midtones away from the
  `text` color and avoid bright, busy detail behind the middle.

### Motion

- Organic, not mechanical: drive positions and angles with `noise(i, t * k)`
  or several sines of different speeds, not one straight line.
- Give each element its own phase and speed from `hash(i, …)` so nothing
  moves in lockstep.
- Bodies move, not only slide: tails beat, petals tumble (scale one axis by
  `|sin|`), flames flicker, branches sway, lights breathe.
- Ambient cycles of 10–60 s for the big things (a drifting glow, a swell);
  only small things move fast. Ease starts and stops with `smoothstep`.
- Nothing strobes or blinks hard: twinkles fade in and out.
- The scene must look alive at t = 2 s: place elements spread over their
  path at t = 0 (`(hash(i) * span + t * v) % span`), never all entering from
  one edge.

### Detail

- Shade shapes: `fillGradient` from a light top to a darker bottom, or a
  darker copy offset a few pixels behind as a shadow.
- Add a small highlight on the near layer (a light ellipse on a fish's back,
  a rim on a lantern).
- Glow sparingly: a few large, faint glows set the light; small glows mark
  a few light sources. Dozens of glows look foggy and cost time.
- Prefer one curved path over a stack of rects and lines.

### Common failures (check the preview for these)

- Everything the same size, speed or alpha: no depth.
- A uniform grid or tiling, or elements spaced evenly.
- Too dense: the picture reads as noise; halve the count.
- Muddy contrast: the scene's colors too close to each other or to `bg`, or
  bright detail fighting the text.
- Flat shapes built from lines and rects where a path would do.
- Something big in the middle of the window.
- The first frames empty or all four moments looking the same.
- A shape cut off at the window edge in an obviously wrong way.

## Performance

- Build static paths, palettes and positions once at the top of the file
  and reuse them; draw them with transforms.
- A few hundred to about 2000 shapes per frame; no per-pixel loops. A frame
  keeps at most 12,000 shapes and 131,072 path points; what it draws past
  them isn't shown (the preview says so).
- Draw the same shapes in the same order every frame: move them, and fade
  one out (alpha 0) rather than skip it, so the count never changes. Then
  Smooth and Fluid move the shapes between frames themselves and the scene
  computes at most 8 frames a second (15 at Fluid): smooth motion at a fraction of the
  work (Aurora, Panda and Fireflies do this). A frame with other shapes than
  the last one shows as it is.
- In ASCII scenes, `cell` runs for every cell: skip shapes by their box
  first and compute per-frame values once, not per cell (`koi-pond` does
  both). What only the window size decides (a column's ground, a cell's
  star seed, a fixed hash) goes in a table rebuilt when `cols` or `rows`
  change; what each frame decides (a bubble's or ripple's cells) in one
  built when `t` changes (`snow-cabin`, `honu-lagoon`, `star-voyage`).
- QuickJS has no JIT, so in code that runs per cell or per shape: index
  arrays (`p[0]`) instead of destructuring (`const [x, y] = p`, several
  times slower), reuse constant result objects instead of building them,
  and keep closures and spreads out of the loop.
- Read the frame cost and frame rate in `previews/<stem>.txt`. Under 2 ms
  runs at the full 20 fps (under 8 ms, at Fluid's 60); above that, cut
  counts, glows or path points. Check the 3840 × 2160 line too: work that
  grows with the window (shapes per pixel of width, loops over the area)
  costs several times more there.
- An ASCII grid never has more than about 4500 cells (a 1920 × 1080 window
  at 22 px): on a larger window the cells grow instead, so `cell` costs the
  same on any screen. `size` caps that growth; a scene that sets it pays for
  every cell of a large window.

## Sharing

The share button on a theme's card saves it as one `<name>.gentletheme` file
with its scene, shaders, images and video inside. Anyone imports it in Configuration › Theme
(Import…, a link, or dropping the file).
