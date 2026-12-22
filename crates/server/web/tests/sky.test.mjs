// The scene behind the page: `node --test crates/server/web/tests/sky.test.mjs`.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { drawSky } from '../sky.js';

const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const SCENES = '../../../app/themes/scenes/';
const NAMES = readdirSync(new URL(SCENES, import.meta.url)).filter((f) => f.endsWith('.js')).map((f) => f.slice(0, -3));
// scenes.js as the server fills it in (crates/server/src/scene.rs, `script`).
const filled = read('../scenes.js')
  .replace('/*{LICENSE}*/', () => `/*\n${read(`${SCENES}LICENSE`)}*/`)
  .replace('/*{KIT}*/', () => read('../../../app/src/shared/backdrop/kit.js'))
  .replace('/*{SCENES}*/', () => NAMES.map((name) => `if (__name === "${name}") {${read(`${SCENES}${name}.js`)}\n}\n`).join(''));
const scenes = await import(`data:text/javascript;base64,${Buffer.from(filled).toString('base64')}`);

const settle = () => new Promise((resolve) => setImmediate(resolve));
const VARS = { bg: '#1a101a', fg: '#f7eaf0', muted: '#b9a3b0', petal: '#f4a1b5', raised: '#43293a', warning: '#e5c05b', success: '#8ccf7e', info: '#3399ff', error: '#e06c75' };
const themed = (name, more = {}) => ({ name, light: false, vars: VARS, scene: { name, sky: ['#281622', '#100b12'], speed: 1, veil: 0.34, ...more } });
const COLORS = { name: 'Nord', light: false, vars: VARS };

// A page whose canvas counts what is painted and whose frames run by hand.
function page(t, theme, { reduced = false, visibilityState = 'visible', load = async () => scenes } = {}) {
  const env = { painted: 0, lit: 0, frames: new Map(), loads: 0 };
  let id = 0;
  let now = 0;
  const on = {};
  const listen = (name, fn) => { (on[name] ||= []).push(fn); };
  // Once drawn over the sky, every pixel of the probe is `env.lit`.
  const probe = { getContext: () => new Proxy({}, { set: () => true, get: (_, key) => () => (key === 'getImageData' ? { data: new Uint8ClampedArray(32 * 64 * 4).fill(env.lit) } : { addColorStop() {} }) }) };
  const ctx = new Proxy({}, {
    get: (_, key) => (...args) => {
      if (key === 'clearRect') env.painted += 1;
      return String(key).startsWith('create') ? { addColorStop() {} } : args;
    },
    set: () => true,
  });
  const canvas = { hidden: true, style: {}, clientWidth: 412, clientHeight: 900, getContext: () => ctx };
  const classes = new Set();
  const meta = { content: VARS.bg, setAttribute(_, value) { this.content = value; } };
  const still = { matches: reduced, addEventListener: listen };
  const doc = {
    visibilityState,
    getElementById: () => canvas,
    createElement: () => probe,
    querySelector: () => meta,
    documentElement: { classList: { toggle: (name, yes) => (yes ? classes.add(name) : classes.delete(name)) } },
    addEventListener: listen,
  };
  Object.assign(globalThis, {
    document: doc, devicePixelRatio: 3, matchMedia: () => still, addEventListener: listen,
    requestAnimationFrame: (fn) => { env.frames.set(++id, fn); return id; },
    cancelAnimationFrame: (at) => env.frames.delete(at),
  });
  t.after(() => { for (const name of ['document', 'devicePixelRatio', 'matchMedia', 'addEventListener', 'requestAnimationFrame', 'cancelAnimationFrame']) delete globalThis[name]; });
  const look = { worn: () => theme, changed: null };
  drawSky(look, () => { env.loads += 1; return load(); });
  return Object.assign(env, {
    canvas, classes, look, still, meta,
    fire(name) { for (const fn of on[name] || []) fn(); },
    show(state) { doc.visibilityState = state; env.fire('visibilitychange'); },
    // `ms` of a 60 Hz display.
    run(ms) {
      for (const end = now + ms; now < end;) {
        now += 1000 / 60;
        const due = [...env.frames.values()];
        env.frames.clear();
        for (const fn of due) fn(now);
      }
    },
  });
}

test('every shipped scene runs in the page, unmodified, and paints', async (t) => {
  assert.equal(NAMES.length, 20);
  for (const name of NAMES) {
    const env = page(t, themed(name));
    await settle();
    env.run(200);
    assert.equal(env.canvas.hidden, false, name);
    assert.ok(env.painted > 2, name);
  }
});

test('a scene moves at about 30 frames a second, on at most twice the page’s pixels', async (t) => {
  const env = page(t, themed('rosefall'));
  await settle();
  env.painted = 0;
  env.run(1000);
  assert.ok(env.painted >= 28 && env.painted <= 31, `${env.painted}`);
  assert.deepEqual([env.canvas.width, env.canvas.height], [824, 1800]);
  // Rosefall is the middle of a desktop's window, so its petals don't crowd.
  for (const [name, width] of [['rosefall', 1100], ['petals', 412]]) {
    let asked;
    const seen = page(t, themed(name), { load: async () => ({ default: (id) => {
      const api = scenes.default(id);
      return { ...api, frame: (w, ...rest) => { asked = w; return api.frame(w, ...rest); } };
    } }) });
    await settle();
    seen.run(100);
    assert.equal(asked, width, name);
  }
});

test('the scene shows as much as the theme’s veil leaves, and less where text couldn’t be read over it', async (t) => {
  const env = page(t, themed('rosefall'));
  await settle();
  env.run(100);
  assert.equal(env.canvas.style.opacity.toFixed(2), '0.66');
  assert.equal(env.canvas.style.background, 'linear-gradient(#281622,#100b12)');
  // The system's bar joins the sky, also after the colors are applied again.
  assert.equal(env.meta.content, '#23141f');
  env.meta.content = VARS.bg;
  env.look.changed(themed('rosefall'));
  assert.equal(env.meta.content, '#23141f');
  env.lit = 230;
  env.look.changed(themed('petals'));
  await settle();
  env.run(100);
  const { opacity } = env.canvas.style;
  assert.ok(opacity >= 0.15 && opacity < 0.4, `${opacity}`);
});

test('a scene this server doesn’t ship is never run: the colors alone show', async (t) => {
  for (const name of ['mine', '../rosefall', 'toString', '__proto__', '']) {
    const env = page(t, themed(name));
    await settle();
    env.run(200);
    assert.deepEqual([env.painted, env.frames.size, env.canvas.hidden, env.classes.size], [0, 0, true, 0], name);
    assert.equal(env.meta.content, VARS.bg);
  }
  const plain = page(t, COLORS);
  await settle();
  assert.equal(plain.loads, 0, 'a theme without a scene doesn’t even ask for them');
});

test('nothing is drawn while the page is hidden, and it goes on when it is back', async (t) => {
  const env = page(t, themed('rosefall'), { visibilityState: 'hidden' });
  await settle();
  env.run(200);
  assert.deepEqual([env.painted, env.frames.size], [0, 0], 'opened hidden');
  env.show('visible');
  env.run(200);
  assert.ok(env.painted > 2);
  env.show('hidden');
  const before = env.painted;
  env.run(500);
  assert.deepEqual([env.painted, env.frames.size], [before, 0]);
  env.show('visible');
  env.run(200);
  assert.ok(env.painted > before);
});

test('with reduced motion a scene is one still frame, drawn again only for a new size', async (t) => {
  const env = page(t, themed('rosefall'), { reduced: true });
  await settle();
  env.run(1000);
  assert.deepEqual([env.painted, env.frames.size], [1, 0]);
  env.fire('resize');
  assert.deepEqual([env.painted, env.frames.size], [2, 0]);
  // Asked for while it moves, too.
  env.still.matches = false;
  env.fire('change');
  env.run(200);
  assert.ok(env.painted > 4);
  env.still.matches = true;
  env.fire('change');
  assert.equal(env.frames.size, 0);
  const held = page(t, themed('rosefall', { speed: 0 }));
  await settle();
  held.run(500);
  assert.equal(held.painted, 1, 'a theme’s speed of 0 holds it still too');
});

test('changing theme leaves no loop of the last one, also when its scene was still loading', async (t) => {
  const env = page(t, themed('rosefall'));
  await settle();
  env.run(100);
  env.look.changed(COLORS);
  const before = env.painted;
  env.run(500);
  assert.deepEqual([env.painted, env.frames.size, env.canvas.hidden, env.classes.size], [before, 0, true, 0]);
  env.look.changed(themed('petals'));
  await settle();
  env.run(100);
  env.look.changed(themed('aurora'));
  await settle();
  env.run(100);
  assert.equal(env.frames.size, 1, 'one loop, whatever came before');
  // The same theme, said again when the page asks for it: it isn't started over.
  const loads = env.loads;
  env.look.changed(themed('aurora'));
  await settle();
  assert.deepEqual([env.loads, env.frames.size], [loads, 1]);

  let arrive;
  const late = page(t, themed('rosefall'), { load: () => new Promise((resolve) => { arrive = () => resolve(scenes); }) });
  late.look.changed(COLORS);
  arrive();
  await settle();
  late.run(200);
  assert.deepEqual([late.painted, late.frames.size, late.canvas.hidden], [0, 0, true]);
});

test('a scene that throws, at once or later, is stopped and the page keeps its colors', async (t) => {
  for (const good of [0, 3]) {
    let left = good;
    const env = page(t, themed('rosefall'), { load: async () => ({ default: () => ({
      setTheme() {}, out: () => new Float64Array(0), points: () => new Float64Array(0),
      frame() { if (left-- <= 0) throw new Error('boom'); return 0; },
    }) }) });
    await settle();
    env.run(500);
    assert.deepEqual([env.painted, env.frames.size, env.canvas.hidden, env.classes.size, env.meta.content], [good, 0, true, 0, VARS.bg]);
  }
  const offline = page(t, themed('rosefall'), { load: async () => { throw new Error('offline'); } });
  await settle();
  assert.deepEqual([offline.canvas.hidden, offline.frames.size], [true, 0]);
});

test('the scene is behind the page, out of the way of touch and of assistive technology', () => {
  assert.match(read('../index.html'), /<canvas id="sky" aria-hidden="true" hidden><\/canvas>/);
  const css = /#sky \{([^}]*)\}/.exec(read('../app.css'))?.[1] ?? '';
  for (const rule of ['position: fixed', 'z-index: -1', 'pointer-events: none']) assert.ok(css.includes(rule), rule);
  // Offline like the rest of the shell.
  const shell = /const SHELL = \[(.*)\]/.exec(read('../sw.js'))[1];
  for (const file of ['sky.js', 'scenes.js']) assert.ok(shell.includes(`'${file}'`), file);
});
