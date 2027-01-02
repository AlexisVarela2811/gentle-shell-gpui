# Agent cursors

Save a UTF-8 manifest here as `bloom.json` (up to 16 KiB). Its filename
without .json is the selection ID. Leave `petal` and `arrow` for the built-ins.
Put the artwork next to it, not in a subfolder. Use regular files, not links.

```json
{"title":"Bloom","file":"bloom.svg","hotspot":[0.1,0.2]}
```

The hotspot is the precise point of contact, as fractions from the left and
top (0 to 1). Omit it for the top left, or use [0.5,0.5] for a centered mark.
Leave everything outside the shape transparent. The app adds motion, a trail,
action feedback and fading. Save changes to preview them in Theme.

- PNG: at most 1024 × 1024, 2 MiB.
- SVG: plain UTF-8, up to 128 KiB. Use paths and gradients; outline text.
  No linked or embedded images, hrefs, filters, patterns or doctypes.
- WGSL: up to 64 KiB. Use the same checked paint function as a dynamic
  background. UV runs from (0,0) top left to (1,1) bottom right; return
  straight RGBA. For a centered pulse, use hotspot [0.5,0.5] and this file:

```wgsl
fn paint(uv: vec2f) -> vec4f {
  let r = 0.30 + 0.05 * sin(scene.time * 6.0);
  let d = distance(uv, vec2f(0.5));
  return vec4f(1.0, 0.2, 0.5, 1.0 - smoothstep(r, r + 0.02, d));
}
```

To import from another folder, select the JSON with its companion alongside,
or just a PNG or SVG to create a top-left manifest. Use unique filenames:
import does not overwrite existing files.
