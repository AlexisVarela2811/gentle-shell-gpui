// Draws the scene of the theme the page wears behind it, on #sky. The scenes
// and what they draw with are the desktop app's own (scenes.js): each frame
// they leave drawing commands, painted here as the app paints them
// (crates/app/src/shared/backdrop/mod.rs, `paint_run`).

const FRAME = 1000 / 30;
// A frame this early still counts as due: displays refresh a bit unevenly.
const SLACK = 4;
// The longest step a scene takes, after a stall.
const STEP = 250;
// A moment into a scene (seconds), not its empty start.
const START = 20;
const MAX_RATIO = 2;
const CELL = 22;
// Rosefall has as many petals on any width: a phone shows the middle of a
// window this wide (pixels), or they would crowd.
const WIDEST = { rosefall: 1100 };
// What the page's quiet text keeps over 98% of a scene (WCAG contrast).
const CONTRAST = 3;

const rgba = (color, alpha) => `rgba(${color >> 16},${(color >> 8) & 255},${color & 255},${alpha})`;

// CSS's linear gradient at `angle` over a box; `from` and `to` as rgba().
function gradient(ctx, x, y, w, h, angle, from, to) {
  const a = (angle * Math.PI) / 180;
  const dx = Math.sin(a), dy = -Math.cos(a);
  const half = (Math.abs(w * dx) + Math.abs(h * dy)) / 2;
  const cx = x + w / 2, cy = y + h / 2;
  const paint = ctx.createLinearGradient(cx - dx * half, cy - dy * half, cx + dx * half, cy + dy * half);
  paint.addColorStop(0, from);
  paint.addColorStop(1, to);
  return paint;
}

// The path of `count` points from `start`: each subpath ends in a NaN pair, 1
// when it closes. Returns its bounds.
function trace(ctx, points, start, count) {
  let left = Infinity, top = Infinity, right = -Infinity, bottom = -Infinity, open = false;
  ctx.beginPath();
  for (let i = start * 2; i < (start + count) * 2; i += 2) {
    const x = points[i], y = points[i + 1];
    if (Number.isNaN(x)) {
      if (y) ctx.closePath();
      open = false;
      continue;
    }
    if (open) ctx.lineTo(x, y);
    else ctx.moveTo(x, y);
    open = true;
    left = Math.min(left, x);
    right = Math.max(right, x);
    top = Math.min(top, y);
    bottom = Math.max(bottom, y);
  }
  return [left, top, right - left, bottom - top];
}

function paint(ctx, commands, count, points) {
  let font = '';
  for (let i = 0; i < count * 10; i += 10) {
    const [op, a, b, c, d, e, f, g, h, k] = commands.subarray(i, i + 10);
    ctx.globalAlpha = 1;
    if (op === 1) { // rect: x, y, w, h, radius, color, alpha
      ctx.fillStyle = rgba(f, g);
      if (e > 0) {
        ctx.beginPath();
        ctx.roundRect(a, b, c, d, e);
        ctx.fill();
      } else ctx.fillRect(a, b, c, d);
    } else if (op === 2) { // ellipse: x, y, rx, ry, color, alpha
      ctx.fillStyle = rgba(e, f);
      ctx.beginPath();
      ctx.ellipse(a, b, c, d, 0, 0, Math.PI * 2);
      ctx.fill();
    } else if (op === 3) { // glyph: x (center), y (middle), size, code point, color, alpha, bold
      const next = `${g ? 'bold ' : ''}${c}px ui-monospace, monospace`;
      if (font !== next) ctx.font = font = next;
      ctx.fillStyle = rgba(e, f);
      ctx.fillText(String.fromCodePoint(d), a, b);
    } else if (op === 4) { // glow: x, y, r, color, alpha
      // 28 stacked discs, each a 28th smaller, as the app's `glow_picture`.
      const glow = ctx.createRadialGradient(a, b, 0, a, b, c);
      for (let at = 0; at <= 8; at++) glow.addColorStop(at / 8, rgba(d, at === 8 ? 0 : 1 - (1 - e * 0.085) ** (28 * (1 - at / 8))));
      ctx.fillStyle = glow;
      ctx.fillRect(a - c, b - c, c * 2, c * 2);
    } else if (op === 5) { // gradient: x, y, w, h, angle, from, to, from alpha, to alpha
      ctx.fillStyle = gradient(ctx, a, b, c, d, e, rgba(f, h), rgba(g, k));
      ctx.fillRect(a, b, c, d);
    } else if (op === 6) { // line: x1, y1, x2, y2, width, color, alpha
      ctx.strokeStyle = rgba(f, g);
      ctx.lineWidth = Math.max(0.5, e);
      ctx.beginPath();
      ctx.moveTo(a, b);
      ctx.lineTo(c, d);
      ctx.stroke();
    } else if (op === 7) { // path: start, count, stroke width (0 fills), color, alpha
      trace(ctx, points, a, b);
      if (c > 0) {
        ctx.strokeStyle = rgba(d, e);
        ctx.lineWidth = c;
        ctx.stroke();
      } else {
        ctx.fillStyle = rgba(d, e);
        ctx.fill();
      }
    } else if (op === 8) { // path gradient: start, count, angle, from, to, from alpha, to alpha
      const box = trace(ctx, points, a, b);
      ctx.fillStyle = gradient(ctx, ...box, c, rgba(d, f), rgba(e, g));
      ctx.fill();
    }
  }
}

const channel = (v) => (v <= 10 ? v / 3294.6 : ((v / 255 + 0.055) / 1.055) ** 2.4);
const luminance = ([r, g, b]) => 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b);
const channels = (hex) => [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16));

// How much of `canvas`, as drawn now over `sky`, shows over the theme's
// background: what the veil leaves (`most`), less where the page's text, which
// has no panel of its own under it on a phone, couldn't be read over it.
function opacity(canvas, sky, { bg, muted }, most) {
  const probe = Object.assign(document.createElement('canvas'), { width: 32, height: 64 });
  const ctx = probe.getContext('2d', { willReadFrequently: true });
  const under = ctx.createLinearGradient(0, 0, 0, 64);
  sky.forEach((color, i) => under.addColorStop(i / Math.max(1, sky.length - 1), color));
  ctx.fillStyle = sky.length ? under : bg;
  ctx.fillRect(0, 0, 32, 64);
  ctx.drawImage(canvas, 0, 0, 32, 64);
  const { data } = ctx.getImageData(0, 0, 32, 64);
  const ground = channels(bg), text = luminance(channels(muted));
  const read = (share) => {
    const lost = [];
    for (let i = 0; i < data.length; i += 4) {
      const under = luminance(ground.map((v, at) => v + (data[i + at] - v) * share));
      lost.push((Math.max(text, under) + 0.05) / (Math.min(text, under) + 0.05));
    }
    return lost.sort((a, b) => a - b)[Math.floor(lost.length / 50)] >= CONTRAST;
  };
  let share = most;
  while (share > 0.2 && !read(share)) share -= 0.05;
  return share;
}

// Safari keeps a module's failed answer for its URL as long as the page is
// open: each new try asks for another, which the server and sw.js read alike.
const download = (failed) => import(failed ? `./scenes.js?${failed}` : './scenes.js');

// Keeps #sky drawing what the theme `look` (index.html's `gentleTheme`) wears.
export function drawSky(look, load = download) {
  const canvas = document.getElementById('sky');
  const ctx = canvas.getContext('2d');
  const themeColor = document.querySelector('meta[name="theme-color"]');
  const calm = matchMedia('(prefers-reduced-motion: reduce)');
  let worn = ''; // the theme shown, as text; empty while its scene couldn't be downloaded
  let failed = 0; // downloads of the scenes that failed
  let run = null; // its scene, once loaded: `{api, theme, time, bar}`
  let due = 0; // the next frame asked of the browser
  let last = 0;

  function stop() {
    cancelAnimationFrame(due);
    run = null;
    canvas.hidden = true;
    document.documentElement.classList.toggle('sky', false);
  }

  function draw() {
    const w = canvas.clientWidth, h = canvas.clientHeight;
    if (!w || !h) return;
    const wide = Math.max(w, WIDEST[run.theme.scene.name] ?? 0);
    const ratio = Math.min(devicePixelRatio, MAX_RATIO);
    const width = Math.round(w * ratio), height = Math.round(h * ratio);
    try {
      const count = run.api.frame(wide, h, run.time, CELL, null);
      if (canvas.width !== width || canvas.height !== height) Object.assign(canvas, { width, height });
      ctx.setTransform(ratio, 0, 0, ratio, (ratio * (w - wide)) / 2, 0);
      ctx.clearRect(0, 0, wide, h);
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      paint(ctx, run.api.out(), count, run.api.points());
      if (!run.bar) {
        const { scene: { sky, veil }, vars } = run.theme;
        const share = canvas.style.opacity = opacity(canvas, sky, vars, 1 - veil);
        // The system's bar goes on with the top of the sky as it shows.
        const [from, to] = [vars.bg, sky[0] ?? vars.bg].map(channels);
        run.bar = `#${from.map((v, i) => Math.round(v + (to[i] - v) * share).toString(16).padStart(2, '0')).join('')}`;
        themeColor.setAttribute('content', run.bar);
      }
    } catch {
      themeColor.setAttribute('content', run.theme.vars.bg);
      stop();
    }
  }

  function tick(now) {
    due = requestAnimationFrame(tick);
    const passed = now - last;
    if (passed < FRAME - SLACK) return;
    last = now;
    run.time += (Math.min(passed, STEP) / 1000) * run.theme.scene.speed;
    draw();
  }

  // Goes on, or rests, as the page is now.
  function wake() {
    cancelAnimationFrame(due);
    if (!run || document.visibilityState !== 'visible') return;
    if (calm.matches || !run.theme.scene.speed) draw();
    else due = requestAnimationFrame(tick);
  }

  async function show(theme) {
    const next = JSON.stringify([theme?.scene, theme?.vars]);
    if (next === worn) {
      if (run?.bar) themeColor.setAttribute('content', run.bar); // set back with the colors
      return;
    }
    worn = next;
    stop();
    if (!theme?.scene) return;
    let scene;
    try {
      ({ default: scene } = await load(failed));
    } catch {
      failed += 1;
      if (worn === next) worn = ''; // not downloaded: tried again when next shown
      return;
    }
    if (worn !== next) return; // another theme meanwhile
    try {
      const api = scene(theme.scene.name);
      if (!api) return;
      const { bg, fg, muted, petal, info, success, warning, error } = theme.vars;
      api.setTheme({ bg, text: fg, muted, accent: petal, info, success, warning, danger: error, light: theme.light });
      run = { api, theme, time: START, bar: '' };
    } catch {
      return; // the colors stay
    }
    const { sky } = theme.scene;
    canvas.style.background = sky.length > 1 ? `linear-gradient(${sky.join()})` : sky[0] ?? '';
    canvas.hidden = false;
    document.documentElement.classList.toggle('sky', true);
    wake();
  }

  document.addEventListener('visibilitychange', () => {
    wake();
    if (!worn && document.visibilityState === 'visible') show(look.worn());
  });
  calm.addEventListener('change', wake);
  addEventListener('resize', wake);
  look.changed = show;
  show(look.worn());
}

if (globalThis.document) drawSky(globalThis.gentleTheme);
