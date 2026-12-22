// The desktop app's animated scenes for the page (sky.js). The server fills
// this file in (crates/server/src/scene.rs) with the app's own files,
// unmodified, comments included: its scene kit
// (crates/app/src/shared/backdrop/kit.js) and every scene it ships
// (crates/app/themes/scenes). Nothing else is ever run: a name that isn't one
// of these gets null.
//
// License of the scenes and of the parts of the kit adapted from
// claude-desktop-themes:
/*{LICENSE}*/

/** The kit with the scene called `__name` in it, each time a new one. */
export default function scene(__name) {
  // As the app sets them (crates/app/src/shared/backdrop/scene.rs).
  const __MAX_SHAPES = 12000, __MAX_POINTS = 1 << 17;
/*{KIT}*/
/*{SCENES}*/
  const api = globalThis.__api;
  delete globalThis.__api;
  return api.pick() ? api : null;
}
