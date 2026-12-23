// Phone client tests: `node --test crates/server/web/tests/app.test.mjs crates/server/web/tests/rich.test.mjs`.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import * as app from '../app.js';
import { markdown } from '../rich.js';
import {
  ago,
  diffRows,
  groupOf,
  joinPath,
  parentPath,
  profilesOf,
  renderItem,
  routeParts,
  testSummary,
  toolLine,
  toolResult,
  transcriptModel,
} from '../app.js';

test('testSummary sums cargo crates and reads node and plain summaries', () => {
  const cargo = 'test result: ok. 3 passed; 0 failed; 0 ignored\n…\ntest result: FAILED. 4 passed; 2 failed; 0 ignored';
  assert.deepEqual(testSummary(cargo), { passed: 7, failed: 2 });
  assert.deepEqual(testSummary('# tests 5\n# pass 4\n# fail 1\n'), { passed: 4, failed: 1 });
  assert.deepEqual(testSummary('Tests: 1 failed, 40 passed, 41 total'), { passed: 40, failed: 1 });
  assert.deepEqual(testSummary('=== 20 passed in 1.2s ==='), { passed: 20, failed: 0 });
  assert.equal(testSummary('compiled'), null);
});

test('diffRows reads added, removed, context and gap lines', () => {
  assert.deepEqual(diffRows('+12 added\n-3 removed\n 4 kept\n   ...\n'), [
    { kind: 'add', sign: '+', num: '12', text: 'added' },
    { kind: 'del', sign: '−', num: '3', text: 'removed' },
    { kind: 'ctx', sign: ' ', num: '4', text: 'kept' },
    { kind: 'gap', sign: ' ', num: '', text: '...' },
  ]);
});

test('toolResult summarizes bash, edit, read and running tools', () => {
  assert.deepEqual(toolResult({ name: 'bash', status: 'running' }), { text: 'Running…' });
  assert.deepEqual(
    toolResult({ name: 'bash', status: 'done', output: 'test result: ok. 9 passed; 1 failed; 0 ignored' }),
    { text: '9 passed · 1 failed', tone: 'bad' },
  );
  assert.deepEqual(
    toolResult({ name: 'bash', status: 'failed', output: 'boom\nexited with code 2' }),
    { text: 'Exit code 2', tone: 'bad' },
  );
  assert.deepEqual(
    toolResult({ name: 'edit', status: 'done', details: { diff: '+1 a\n+2 b\n-3 c' } }),
    { text: 'Added 2 lines, removed 1' },
  );
  assert.deepEqual(toolResult({ name: 'read', status: 'done', output: 'a\nb\nc' }), { text: 'Read 3 lines' });
});

test('applyRecord builds a turn from live records', () => {
  const latest = [];
  const { c, loadSnapshot, applyRecord } = transcriptModel({ onLatest: (l) => latest.push(l) });
  loadSnapshot({ messages: [], state: { isStreaming: false }, questions: [] });
  for (const r of [
    { type: 'agent_start' },
    { type: 'message_start', message: { role: 'user', content: 'run the tests' } },
    { type: 'message_start', message: { role: 'assistant', content: [] } },
    { type: 'message_update', assistantMessageEvent: { type: 'text_delta', contentIndex: 0, delta: 'On it' } },
    { type: 'message_end', message: { role: 'assistant', content: [{ type: 'text', text: 'On it.' }] } },
    { type: 'tool_execution_start', toolCallId: 't1', toolName: 'bash', args: { command: 'cargo test' } },
    { type: 'tool_execution_update', toolCallId: 't1', partialResult: { content: [{ type: 'text', text: 'Compiling' }] } },
    { type: 'tool_execution_end', toolCallId: 't1', isError: false, result: { content: [{ type: 'text', text: 'ok' }] } },
    { type: 'agent_settled' },
  ]) applyRecord(r);
  assert.deepEqual(c.items.map((i) => i.kind), ['user', 'assistant', 'tool', 'worked']);
  assert.equal(c.items[1].blocks[0].text, 'On it.');
  assert.equal(c.items[1].streaming, false);
  assert.equal(c.items[2].status, 'done');
  assert.equal(c.items[2].output, 'ok');
  assert.equal(c.working, false);
  assert.deepEqual(latest, [{ lead: 'On it.' }, { lead: 'Running', code: 'cargo test' }]);
});

test('a message update before its start leaves a pending block for the gap', () => {
  const { c, loadSnapshot, applyRecord } = transcriptModel();
  loadSnapshot({ messages: [] });
  applyRecord({ type: 'message_update', assistantMessageEvent: { type: 'text_delta', contentIndex: 1, delta: 'hi' } });
  assert.deepEqual(c.items[0].blocks, [{ type: 'pending', text: '' }, { type: 'text', text: 'hi' }]);
});

const turn = [
  { role: 'user', content: 'go' },
  {
    role: 'assistant',
    content: [
      { type: 'toolCall', id: 'ok', name: 'read', arguments: { path: 'a' } },
      { type: 'toolCall', id: 'bad', name: 'read', arguments: { path: 'b' } },
      { type: 'toolCall', id: 'open', name: 'bash', arguments: { command: 'sleep 9' } },
    ],
  },
  { role: 'toolResult', toolCallId: 'ok', content: 'x' },
  { role: 'toolResult', toolCallId: 'bad', content: 'nope', isError: true },
];
const statuses = (c) => c.items.filter((i) => i.kind === 'tool').map((i) => [i.id, i.status]);

test('loadSnapshot keeps unanswered calls running while the agent streams', () => {
  const { c, loadSnapshot, applyRecord } = transcriptModel();
  loadSnapshot({ messages: turn, state: { isStreaming: true } });
  assert.deepEqual(statuses(c), [['ok', 'done'], ['bad', 'failed'], ['open', 'running']]);
  // Its start record reuses the snapshot's item instead of adding a second.
  applyRecord({ type: 'tool_execution_start', toolCallId: 'open', toolName: 'bash', args: { command: 'sleep 9' } });
  assert.deepEqual(statuses(c), [['ok', 'done'], ['bad', 'failed'], ['open', 'running']]);
});

test('loadSnapshot marks unanswered calls failed once the agent stopped', () => {
  const { c, loadSnapshot } = transcriptModel();
  loadSnapshot({ messages: turn, state: { isStreaming: false } });
  assert.deepEqual(statuses(c), [['ok', 'done'], ['bad', 'failed'], ['open', 'failed']]);
});

test('a new snapshot keeps each still-asked question\u2019s answer state and draft', () => {
  const { c, loadSnapshot } = transcriptModel();
  const ask = (id) => ({ id, method: 'input', title: `Q ${id}` });
  loadSnapshot({ messages: [], questions: [ask('a'), ask('b'), ask('c')] });
  Object.assign(c.questions.get('a'), { done: true });
  Object.assign(c.questions.get('b'), { busy: true, draft: 'half typed' });
  loadSnapshot({ messages: [], questions: [ask('a'), ask('b')] });
  assert.deepEqual([...c.questions.keys()], ['a', 'b']);
  assert.equal(c.questions.get('a').done, true);
  assert.equal(c.questions.get('b').busy, true);
  assert.equal(c.questions.get('b').draft, 'half typed');
});

test('parentPath and joinPath handle POSIX and Windows paths', () => {
  assert.equal(parentPath('/'), null);
  assert.equal(parentPath(''), null);
  assert.equal(parentPath('/home'), '/');
  assert.equal(parentPath('/home/me/'), '/home');
  assert.equal(parentPath('C:\\'), null);
  assert.equal(parentPath('C:/'), null);
  assert.equal(parentPath('C:\\Users'), 'C:\\');
  assert.equal(parentPath('C:\\Users\\me'), 'C:\\Users');
  assert.equal(parentPath('C:/Users/me'), 'C:/Users');
  assert.equal(joinPath('/', 'home'), '/home');
  assert.equal(joinPath('/home', 'me'), '/home/me');
  assert.equal(joinPath('C:\\', 'Users'), 'C:\\Users');
  assert.equal(joinPath('C:\\Users', 'me'), 'C:\\Users\\me');
});

test('a malformed hash routes to the inbox and an invalid time reads as unknown', () => {
  assert.deepEqual(routeParts('#/s/%E0%A4%A/x'), []);
  assert.deepEqual(routeParts('#/s/m%201/s1'), ['s', 'm 1', 's1']);
  assert.equal(ago(Number.NaN), 'unknown time');
  assert.equal(ago(1e20), 'unknown time');
  assert.equal(ago('soon'), 'unknown time');
});

test('groupOf maps states to inbox groups, unknown ones to done', () => {
  assert.deepEqual(['waiting', 'error', 'working', 'idle', 'odd'].map(groupOf), ['need', 'error', 'working', 'open', 'open']);
});

// The declarations of the stylesheet's rule for exactly `selector`.
const css = readFileSync(new URL('../app.css', import.meta.url), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const rule = (selector) => {
  const found = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].find(([, sel]) => sel.split(',').map((s) => s.trim()).includes(selector));
  return found ? found[2].replace(/\s+/g, ' ') : '';
};

test('only the lists scroll: the page stays put and the keyboard resizes the layout', () => {
  const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
  assert.match(html, /name="viewport" content="[^"]*interactive-widget=resizes-content/);
  for (const page of ['html', 'body']) {
    assert.match(rule(page), /overflow: hidden/, page);
    assert.match(rule(page), /overscroll-behavior: none/, page);
  }
  for (const list of ['.scroll', '.tx', '.asks']) {
    assert.match(rule(list), /overflow-y: auto/, list);
    assert.match(rule(list), /overscroll-behavior: contain/, list);
  }
});

// #1338: on the iOS home screen 100% stops short of the screen's bottom, so the
// page is 100dvh tall and the shell and the full sheet take the page's height.
test('the shell is exactly as tall as the page that clips it', () => {
  assert.match(rule('html'), /height: 100%; height: 100dvh/);
  assert.match(rule('.app'), /height: 100%/);
  assert.doesNotMatch(rule('.app'), /[dsl]?vh/);
  assert.match(rule('.sheet-back.full .sheet'), /height: 100%/);
  assert.doesNotMatch(rule('.sheet-back.full .sheet'), /[dsl]?vh/);
});

// #1338: iOS ignores resizes-content, so with the keyboard open the page takes
// the visible viewport's height instead of shifting the header off the top.
test('with the keyboard open the page fits above it and stays at the top', () => {
  assert.match(rule('html.keyboard'), /height: var\(--vvh\)/);
  assert.match(rule('html.keyboard body'), /height: var\(--vvh\)/);
  assert.match(rule('html.keyboard .app'), /padding-bottom: 0/);

  const listeners = {};
  const props = new Map();
  const classes = new Set();
  const scrolls = [];
  const vv = { height: 852, offsetTop: 0, addEventListener: (name, fn) => { listeners[name] = fn; } };
  const win = {
    innerWidth: 393,
    innerHeight: 852,
    scrollY: 0,
    visualViewport: vv,
    scrollTo: (x, y) => { scrolls.push([x, y]); win.scrollY = y; },
    document: { documentElement: {
      style: { setProperty: (k, v) => props.set(k, v), removeProperty: (k) => props.delete(k) },
      classList: { toggle: (k, on) => (on ? classes.add(k) : classes.delete(k)) },
    } },
  };
  app.fitKeyboard(win);
  assert.equal(classes.has('keyboard'), false);
  assert.equal(props.has('--vvh'), false);
  // The status bar's height is not a keyboard: the page keeps its 100dvh.
  vv.height = 793;
  listeners.resize();
  assert.equal(classes.has('keyboard'), false);
  // The keyboard opens and iOS scrolls the page to reveal the composer.
  vv.height = 500;
  win.scrollY = 300;
  listeners.resize();
  assert.equal(classes.has('keyboard'), true);
  assert.equal(props.get('--vvh'), '500px');
  assert.deepEqual(scrolls.at(-1), [0, 0]);
  vv.offsetTop = 40;
  listeners.scroll();
  assert.deepEqual(scrolls.at(-1), [0, 0]);
  vv.offsetTop = 0;
  // It closes.
  vv.height = 852;
  listeners.resize();
  assert.equal(classes.has('keyboard'), false);
  assert.equal(props.has('--vvh'), false);
  // Turning the phone is not a keyboard either.
  win.innerWidth = 852;
  vv.height = 393;
  listeners.resize();
  assert.equal(classes.has('keyboard'), false);
  // Pinch zoom shrinks the visual viewport without a keyboard: the page keeps
  // its height and safe area, is not scrolled, and the zoom sets no baseline.
  win.innerWidth = 393;
  vv.height = 852;
  listeners.resize();
  const before = scrolls.length;
  vv.scale = 2;
  vv.height = 426;
  win.scrollY = 200;
  listeners.resize();
  listeners.scroll();
  assert.equal(classes.has('keyboard'), false);
  assert.equal(props.has('--vvh'), false);
  assert.equal(scrolls.length, before, 'a zoomed page is not scrolled back');
  vv.scale = 0.5;
  vv.height = 1704;
  listeners.resize();
  // Back at scale 1 the keyboard is still told from the real height.
  vv.scale = 1;
  vv.height = 852;
  win.scrollY = 0;
  listeners.resize();
  vv.height = 793;
  listeners.resize();
  assert.equal(classes.has('keyboard'), false, 'a zoomed-out height is no baseline');
  vv.height = 500;
  listeners.resize();
  assert.equal(classes.has('keyboard'), true);
  assert.equal(props.get('--vvh'), '500px');
  // Zooming back out, iOS can report scale 1 with a zoomed-out height for a
  // moment: no baseline above the page's own height, so 852 is no keyboard.
  vv.height = 1704;
  listeners.resize();
  vv.height = 852;
  listeners.resize();
  assert.equal(classes.has('keyboard'), false, 'a stale zoomed-out height is no baseline');
  assert.equal(props.has('--vvh'), false);
  // No visualViewport: nothing to do.
  assert.doesNotThrow(() => app.fitKeyboard({}));
});

test('the iOS Home Screen shell uses the normal safe-area padding without extra top space', () => {
  assert.match(rule('.app'), /padding: env\(safe-area-inset-top\) env\(safe-area-inset-right\) env\(safe-area-inset-bottom\) env\(safe-area-inset-left\);/);
  assert.doesNotMatch(rule('.app'), /padding-top:/);
  assert.doesNotMatch(rule('html.ios-home .app'), /\bpadding(?:-top)?:/);
});

test('fixed sheet backdrops and dialogs fit the same visible area as the composer', () => {
  assert.match(rule('html.keyboard .sheet-back'), /bottom: auto; height: var\(--vvh\)/);
  assert.match(rule('html.keyboard .sheet'), /max-height: 100%; padding-bottom: 0/);
  assert.match(rule('.sheet-body'), /overflow-y: auto/);
  assert.match(rule('.sheet'), /padding-bottom: env\(safe-area-inset-bottom\)/);
});

function phoneViewport(standalone, localStorage, userAgent = 'iPhone') {
  // One listener table per target: a window scroll is not a viewport scroll.
  const handlers = { vv: {}, doc: {}, win: {} };
  const on = (target) => (name, fn) => { handlers[target][name] = fn; };
  const classes = new Set(), styles = new Map();
  const root = {
    classList: { toggle: (key, on) => on ? classes.add(key) : classes.delete(key) },
    style: { setProperty: (k, v) => styles.set(k, v), removeProperty: (k) => styles.delete(k) },
  };
  const vv = { height: 852, scale: 1, addEventListener: on('vv') };
  const doc = { documentElement: root, addEventListener: on('doc') };
  const scrolls = [];
  // Timers run only when the test lets time pass (settle).
  const timers = new Map();
  const delays = [];
  let nextTimer = 1;
  const win = { document: doc, navigator: { standalone, userAgent }, innerWidth: 393, innerHeight: 852,
    visualViewport: vv, addEventListener: on('win'), localStorage, scrollY: 0,
    scrollTo: (x, y) => { scrolls.push([x, y]); win.scrollY = y; },
    setTimeout: (fn, delay) => { delays.push(delay); timers.set(nextTimer, fn); return nextTimer++; },
    clearTimeout: (id) => { timers.delete(id); } };
  app.fitKeyboard(win);
  const fire = (name) => { for (const target of Object.values(handlers)) target[name]?.({ type: name }); };
  const fireOn = (target, name) => handlers[target][name]?.({ type: name });
  const settle = () => {
    for (const [id, fn] of [...timers]) {
      timers.delete(id);
      fn();
    }
  };
  return { win, doc, vv, classes, scrolls, fire, fireOn, settle, delays, height: () => styles.get('--vvh') };
}

// What an iPhone 15 Pro on iOS 27 reports in a Home Screen app: the layout
// itself shrinks with the keyboard (innerHeight and vv both 852 -> 456), and
// after a rotation both report 784 while the keyboard still covers ~396 px.
const memory = () => {
  const items = new Map();
  return { getItem: (k) => items.get(k) ?? null, setItem: (k, v) => items.set(k, String(v)) };
};
const keyboard = (env, height) => {
  env.doc.activeElement = { tagName: 'TEXTAREA' };
  env.fire('focusin');
  env.win.innerHeight = env.vv.height = height;
  env.fire('resize');
};
const dismiss = (env) => {
  env.doc.activeElement = null;
  env.fire('focusout');
  env.win.innerHeight = env.vv.height = 852;
  env.fire('resize');
  env.settle();
};
const rotate = (env) => {
  Object.assign(env.win, { innerWidth: 852, innerHeight: 393 });
  env.vv.height = 393;
  env.fire('orientationchange');
  Object.assign(env.win, { innerWidth: 393, innerHeight: 852 });
  env.vv.height = 852;
  env.fire('resize');
};

test('a Home Screen iPhone learns the keyboard when the whole layout shrinks with it', () => {
  const env = phoneViewport(true, memory());
  keyboard(env, 456);
  assert.equal(env.height(), '456px', 'a 396 px drop is a keyboard, even with innerHeight down too');
  dismiss(env);
  rotate(env);
  keyboard(env, 784);
  assert.equal(env.height(), '456px', 'the 784 WebKit reports after a rotation is not the visible area');
  dismiss(env);
  assert.equal(env.height(), undefined);
});

// Seen on the iPhone: after a rotation WebKit also reported a live keyboard
// 26 px too short (481.65625 instead of 456), covering the composer's edge.
test('after a rotation the keyboard WebKit reports is not learned, nor beats a real one', () => {
  const storage = memory();
  const env = phoneViewport(true, storage);
  keyboard(env, 456);
  dismiss(env);
  rotate(env);
  keyboard(env, 481.65625);
  assert.equal(env.height(), '456px', 'the smaller, measured height wins');
  assert.deepEqual(JSON.parse(storage.getItem('gentle-shell.keyboard'))[393], { full: 852, height: 456 });
  dismiss(env);
  keyboard(env, 420);
  assert.equal(env.height(), '420px', 'a taller keyboard still fits above it');
});

// Seen on an iPad (it reports a Mac user agent): its page keeps 768 px with
// the keyboard and vv reports the keyboard truthfully (360), but rotated
// with the keyboard open the page was never seen unfocused in landscape, and
// its keyboard key hides the keyboard without blurring the field.
test('an iPad keeps the composer above a keyboard it rotated with', () => {
  const env = phoneViewport(true, memory(), 'Macintosh');
  Object.assign(env.win, { innerWidth: 768, innerHeight: 1024 });
  env.vv.height = 1024;
  env.fire('resize');
  env.doc.activeElement = { tagName: 'TEXTAREA' };
  env.fire('focusin');
  env.vv.height = 704;
  env.fire('resize');
  assert.equal(env.height(), '704px');
  Object.assign(env.win, { innerWidth: 1024, innerHeight: 768 });
  env.vv.height = 360;
  env.fire('orientationchange');
  env.fire('resize');
  assert.equal(env.height(), '360px', 'landscape, never seen unfocused');
  env.vv.height = 768;
  env.fire('resize');
  assert.equal(env.height(), undefined, 'keyboard hidden, field still focused');
  env.vv.height = 360;
  env.fire('resize');
  assert.equal(env.height(), '360px');
});

// Focus moving between two fields passes through the body with the keyboard
// still up, when a Home Screen app's innerHeight already reads the shrunken
// page: that is not the page without the keyboard.
// Seen on an iPhone 15 Pro: turned on its side with nothing focused, iOS
// reported a half-turned page (393 wide, 393 tall), which became the upright
// page's height; back upright with the keyboard, its 68 px sliver then matched
// nothing and the composer stayed under the keyboard.
test('a half-turned reading does not become the upright page height', () => {
  const env = phoneViewport(true, memory());
  keyboard(env, 456);
  dismiss(env);
  Object.assign(env.win, { innerWidth: 393, innerHeight: 393 });
  env.vv.height = 393;
  env.fire('orientationchange');
  Object.assign(env.win, { innerWidth: 852, innerHeight: 393 });
  env.fire('resize');
  env.doc.activeElement = { tagName: 'TEXTAREA' };
  env.fire('focusin');
  env.win.innerHeight = env.vv.height = 325;
  env.fire('resize');
  Object.assign(env.win, { innerWidth: 393, innerHeight: 784 });
  env.vv.height = 784;
  env.fire('orientationchange');
  env.fire('resize');
  assert.equal(env.height(), '456px', 'upright again, above the keyboard it measured');
});

// Reported by fisidj on an iPhone 17 Pro Max: with the keyboard open, every
// button took two taps. Tapping one takes the focus from the field; dropping
// the layout at once moved the button from under the finger before iOS
// delivered the click.
test('a tap that takes the focus from the field keeps the layout until the click lands', () => {
  const env = phoneViewport(true, memory());
  keyboard(env, 456);
  env.doc.activeElement = null;
  env.fire('focusout');
  assert.deepEqual(env.delays, [250], 'focusout schedules one 250 ms hold');
  assert.equal(env.height(), '456px', 'the button stays under the finger');
  env.win.innerHeight = env.vv.height = 852;
  env.fire('resize');
  assert.equal(env.height(), '456px', 'the keyboard sliding away does not drop it early');
  env.settle();
  assert.equal(env.height(), undefined, 'then the composer goes back down');
  keyboard(env, 456);
  assert.equal(env.height(), '456px', 'the page height was learned again once it closed');
});

test('moving focus between fields keeps the keyboard fitted', () => {
  const env = phoneViewport(true, memory());
  keyboard(env, 456);
  env.doc.activeElement = null;
  env.fire('focusout');
  env.doc.activeElement = { tagName: 'INPUT', type: 'search' };
  env.fire('focusin');
  assert.equal(env.height(), '456px', 'still above the keyboard in the second field');
  dismiss(env);
  assert.equal(env.height(), undefined);
  keyboard(env, 456);
  assert.equal(env.height(), '456px', 'the page height was learned again once it closed');
});

test('a Home Screen iPhone remembers the keyboard across launches', () => {
  const storage = memory();
  keyboard(phoneViewport(true, storage), 456);
  // A later launch: landscape first, then portrait, never opened upright.
  const env = phoneViewport(true, storage);
  rotate(env);
  keyboard(env, 784);
  assert.equal(env.height(), '456px');
  // Without anything remembered, there is nothing safe to guess.
  const fresh = phoneViewport(true, memory());
  rotate(fresh);
  keyboard(fresh, 784);
  assert.equal(fresh.height(), undefined);
  // A storage the browser refuses is no memory, not an error.
  const refused = { getItem() { throw new Error('denied'); }, setItem() { throw new Error('denied'); } };
  assert.doesNotThrow(() => keyboard(phoneViewport(true, refused), 456));
});

test('the page iOS scrolls up when the keyboard comes back is put back, unless zoomed', () => {
  const env = phoneViewport(true, memory());
  keyboard(env, 456);
  env.win.scrollY = 511;
  env.fireOn('win', 'scroll');
  assert.deepEqual(env.scrolls.at(-1), [0, 0]);
  assert.equal(env.win.scrollY, 0);
  env.vv.scale = 1.5;
  env.win.scrollY = 120;
  const before = env.scrolls.length;
  env.fireOn('win', 'scroll');
  assert.equal(env.scrolls.length, before, 'a pinch-zoomed page pans freely');
});

test('an installed iPhone can recover a measured keyboard after rotating back', () => {
  const { win, doc, vv, fire, height, classes } = phoneViewport(true);
  doc.activeElement = { tagName: 'TEXTAREA' };
  vv.height = 466;
  fire('resize');
  assert.equal(height(), '466px');
  doc.activeElement = null;
  fire('focusout');
  win.innerWidth = 852;
  win.innerHeight = vv.height = 393;
  fire('orientationchange');
  win.innerWidth = 393;
  win.innerHeight = vv.height = 852;
  fire('resize');
  doc.activeElement = { tagName: 'TEXTAREA' };
  fire('focusin');
  win.innerHeight = vv.height = 784;
  fire('resize');
  assert.equal(height(), '466px');
  assert.equal(classes.has('ios-home'), true);
  win.innerHeight = vv.height = 852;
  fire('resize');
  assert.equal(height(), undefined, 'dismissal with focus retained');
  fire('pageshow');
  assert.equal(height(), undefined, 'a hardware keyboard needs no inset');
});

test('Safari releases a stale keyboard inset on blur or return without an editor', () => {
  const { doc, vv, fire, settle, height, classes } = phoneViewport(false);
  doc.activeElement = { tagName: 'INPUT' };
  vv.height = 390;
  fire('resize');
  assert.equal(height(), '390px');
  doc.activeElement = null;
  fire('focusout');
  settle();
  assert.equal(height(), undefined);
  fire('resize');
  assert.equal(height(), undefined, 'permission prompt, no editor');
  doc.activeElement = { tagName: 'TEXTAREA' };
  fire('focusin');
  assert.equal(height(), '390px');
  doc.activeElement = null;
  fire('visibilitychange');
  assert.equal(height(), undefined);
  assert.equal(classes.has('ios-home'), false);
});

test('toolLine gives each tool call one short line: name, subject and result', () => {
  const lines = (n) => Array.from({ length: n }, (_, i) => `line ${i}`).join('\n');
  assert.deepEqual(
    toolLine({ kind: 'tool', name: 'write', status: 'done', output: 'ok', args: { path: '/Users/me/work/odd/tasks/path-consent-reads-and-children.md', content: lines(24) } }),
    { name: 'Write', subject: 'path-consent-reads-and-children.md', result: { text: 'Wrote 24 lines' } },
  );
  assert.deepEqual(
    toolLine({ kind: 'tool', name: 'read', status: 'done', output: 'a\nb', args: { path: 'C:\\src\\main.rs' } }),
    { name: 'Read', subject: 'main.rs', result: { text: 'Read 2 lines' } },
  );
  assert.deepEqual(
    toolLine({ kind: 'tool', name: 'bash', status: 'failed', output: 'boom\nexited with code 1', args: { command: '  cargo test -p gentle-shell-server\n&& echo done' } }),
    { name: 'Bash', subject: 'cargo test -p gentle-shell-server', result: { text: 'Exit code 1', tone: 'bad' } },
  );
  const prompt = 'Spec: odd/tasks/remote-server-stack-help.md, T39\nRead the document until `## Log`';
  const started = 'Started gentle-ai-worker in the background as task t_1.\nUse subagent_wait.';
  assert.deepEqual(
    toolLine({ kind: 'tool', name: 'subagent_run', status: 'done', output: started, args: { agent: 'gentle-ai-worker', label: 'Phone tool rows', prompt } }),
    { name: 'Subagent run', subject: 'Phone tool rows', result: { text: 'Started gentle-ai-worker in the background as task t_1.' } },
  );
  assert.deepEqual(
    toolLine({ kind: 'tool', name: 'subagent_run', status: 'running', output: '', args: { agent: 'gentle-ai-worker', prompt } }).subject,
    'Spec: odd/tasks/remote-server-stack-help.md, T39',
  );
  assert.deepEqual(toolLine({ kind: 'tool', name: 'todo', status: 'running', args: { action: 'write' } }).result, { text: 'Running…' });
});

// Just enough of a DOM for renderItem: elements, text, attributes and clicks.
class FakeNode {
  get textContent() { return this.data ?? this.childNodes.map((n) => n.textContent).join(''); }
}
class FakeText extends FakeNode {
  constructor(data) { super(); this.data = data; }
}
class FakeElement extends FakeNode {
  constructor(tag) { super(); Object.assign(this, { tagName: tag.toUpperCase(), attrs: new Map(), childNodes: [], listeners: {}, className: '', style: {} }); }
  setAttribute(name, value) { this.attrs.set(name, String(value)); }
  getAttribute(name) { return this.attrs.has(name) ? this.attrs.get(name) : null; }
  removeAttribute(name) { this.attrs.delete(name); }
  hasAttribute(name) { return this.attrs.has(name); }
  get hidden() { return this.attrs.has('hidden'); }
  set hidden(on) { if (on) this.attrs.set('hidden', ''); else this.attrs.delete('hidden'); }
  addEventListener(type, fn) { (this.listeners[type] ||= []).push(fn); }
  fire(type, extra = {}) { return Promise.all((this.listeners[type] || []).map((fn) => fn({ type, currentTarget: this, preventDefault() {}, ...extra }))); }
  click() { return this.fire('click'); }
  focus() { document.activeElement = this; }
  set textContent(value) { this.replaceChildren(value); }
  get textContent() { return super.textContent; }
  append(...nodes) { this.childNodes.push(...nodes.map((n) => (n instanceof FakeNode ? n : new FakeText(String(n))))); }
  replaceChildren(...nodes) { this.childNodes = []; this.append(...nodes); }
}
const all = (el) => [el, ...(el.childNodes || []).flatMap(all)];
const byTag = (el, tag) => all(el).filter((n) => n.tagName === tag);
const fakeDom = () => {
  globalThis.Node = FakeNode;
  globalThis.document = { createElement: (t) => new FakeElement(t), createElementNS: (_, t) => new FakeElement(t) };
};

test('a tool call renders collapsed as one button, and a tap expands it until tapped again', (t) => {
  fakeDom();
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
  const expanded = new Set();
  const item = { kind: 'tool', id: 'w1', name: 'write', status: 'running', output: '', args: { path: '/a/b/notes.md', content: 'one\ntwo' } };
  const row = renderItem(item, expanded);
  const [button] = byTag(row, 'BUTTON');
  assert.ok(button, 'the line is a button');
  assert.equal(button.getAttribute('type'), 'button');
  assert.equal(button.getAttribute('aria-expanded'), 'false');
  assert.match(button.textContent, /Write.*notes\.md.*Running…/);
  const region = all(row).find((n) => n.getAttribute?.('id') === button.getAttribute('aria-controls'));
  assert.ok(region, 'aria-controls names the detail region');
  assert.equal(byTag(row, 'PRE').length, 0, 'collapsed: no arguments or output shown');

  button.click();
  assert.equal(button.getAttribute('aria-expanded'), 'true');
  assert.ok(expanded.has('w1'));
  assert.match(byTag(row, 'PRE').map((p) => p.textContent).join('\n'), /\/a\/b\/notes\.md/);

  // A stream update re-renders the call: it stays open and shows the new output.
  Object.assign(item, { status: 'done', output: 'wrote it\nall' });
  const again = renderItem(item, expanded);
  const [button2] = byTag(again, 'BUTTON');
  assert.equal(button2.getAttribute('aria-expanded'), 'true');
  assert.match(button2.textContent, /Wrote 2 lines/);
  assert.match(byTag(again, 'PRE').map((p) => p.textContent).join('\n'), /wrote it\nall/);

  button2.click();
  assert.equal(button2.getAttribute('aria-expanded'), 'false');
  assert.equal(expanded.has('w1'), false);
  assert.equal(byTag(again, 'PRE').length, 0);
});

test('an expanded tool shows its output in its own contained scroll', () => {
  assert.match(rule('.tool-detail'), /max-height:/);
  assert.match(rule('.tool-detail'), /overflow-y: auto/);
  assert.match(rule('.tool-detail'), /overscroll-behavior: contain/);
  assert.match(rule('.tool-line'), /font: [^;]*var\(--ui\)/);
  assert.match(rule('.tool-line'), /text-overflow: ellipsis|overflow: hidden/);
});

test('the Profiles sheet names the machine whose profiles it shows when it is not the host', () => {
  const there = profilesOf({ id: 'ssh://me@bee', name: 'bee', host: false });
  assert.equal(there.title, 'Profiles on bee');
  assert.equal(there.using('openai'), 'Using \u201copenai\u201d in this session on bee.');
  assert.equal(there.failed('the session did not answer the request'), 'bee can\u2019t show its profiles here: the session did not answer the request');
  assert.match(there.empty, /No profiles on bee yet/);
  const here = profilesOf({ id: 'this', name: 'mac', host: true });
  assert.equal(here.title, 'Profiles');
  assert.equal(here.using('openai'), 'Using \u201copenai\u201d in this session.');
  assert.equal(here.failed('nope'), 'nope');
  assert.equal(profilesOf(null).title, 'Profiles');
});

const botCatalog = JSON.parse(readFileSync(new URL('../../../core/locales/en.json', import.meta.url), 'utf8'));
const thisBot = '0000000000000001';
const thatBot = '0000000000000002';
const machinesForBots = [
  { id: 'one', name: 'One', status: 'connected' },
  { id: 'ssh://two', name: 'Two', status: 'connected' },
  { id: 'off', name: 'Off', status: 'unreachable' },
  { id: 'legacy', name: 'Legacy', status: 'connected' },
];
const answer = (data, status = 200) => ({ ok: status === 200, status, json: async () => data });

// The bot screen: one bot of one machine, its assignments as Inbox cards.
const settle = () => new Promise((resolve) => setImmediate(resolve));
const session = (n) => `00000000000000${n}0`;
const two = 'ssh://two';
const ofClass = (root, cls) => all(root).filter((n) => String(n.className || n.getAttribute?.('class') || '').split(' ').includes(cls));
const buttonNamed = (root, name) => byTag(root, 'BUTTON').find((b) => b.textContent === name || b.getAttribute('aria-label') === name);
const cardsOf = (root) => ofClass(root, 'card');
const titleOf = (card) => ofClass(card, 'ct')[0].textContent;
const heads = (root) => byTag(root, 'H2').filter((h2) => hasClass(h2, 'shead') || ofClass(h2, 'shead').length)
  .map((h2) => [ofClass(h2, 'eyebrow')[0].textContent, ofClass(h2, 'count')[0].textContent]);
const work = (n, text = `Work ${n}`) => ({ id: `00000000000000a${n}`, botId: thisBot, submissionId: `w${n}`, text, state: 'queued' });
const runRoute = 'api/bot-assignment-run';

// A bot Notes on Two whose list the test controls; anything else goes to `other`.
function openBot(t, { list, other = () => assert.fail('unexpected request'), machines = machinesForBots, target = { machine: two, bot: thisBot },
  bots = (machine) => answer({ machine, bots: [{ id: thisBot, name: 'Notes' }] }) }) {
  fakeDom();
  const calls = [];
  t.mock.method(globalThis, 'fetch', (path, request) => {
    calls.push([path, request?.method ?? 'GET', request?.body ? JSON.parse(request.body) : undefined]);
    const url = new URL(path, 'https://phone.invalid/');
    const { machine, botId } = Object.fromEntries(url.searchParams);
    if (url.pathname === '/api/bots') return bots(machine);
    if (url.pathname === '/api/bot-assignments' && !request?.method) return list({ machine, botId });
    return other(path, request);
  });
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
  function mount() {
    const root = new FakeElement('div');
    const view = app.botsScreen(root, botCatalog, target);
    view.machines(machines);
    return { root, view, calls, reopen() { view.leave(); return mount(); } };
  }
  return mount();
}
const reads = (calls) => calls.filter(([path, method]) => path.startsWith('api/bot-assignments?') && method === 'GET').length;
const posts = (calls) => calls.filter(([, method]) => method === 'POST').map(([path, , body]) => [path, body]);

test('the bot screen groups its assignments as Inbox cards by state, newest first, and a card with a session opens it', async (t) => {
  const runs = {
    [work(1).id]: { state: 'delivered', sessionId: session(1), sessionAvailable: true, activity: 'idle' },
    [work(2).id]: { state: 'notDelivered', sessionId: null, sessionAvailable: false, reason: 'the bot workspace is unavailable' },
    [work(3).id]: { state: 'queued', sessionId: null, sessionAvailable: false },
    [work(4).id]: { state: 'delivered', sessionId: session(4), sessionAvailable: true, activity: 'working' },
    // The machine's live sessions say this one now waits for the owner.
    [work(5).id]: { state: 'delivered', sessionId: session(5), sessionAvailable: true, activity: 'working' },
    [work(6).id]: { state: 'unconfirmed', sessionId: session(6), sessionAvailable: false },
    [work(7).id]: { state: 'delivered', sessionId: session(7), sessionAvailable: false, unavailableReason: 'Saved conversation could not be resumed' },
    [work(8).id]: { state: 'notDelivered', sessionId: session(8), sessionAvailable: false, reason: 'the session ended' },
  };
  const machines = machinesForBots.map((m) => m.id === two
    ? { ...m, os: 'linux', sessions: [{ id: session(5), state: 'waiting', since: Date.now() - 120000, cwd: '/work/notes' }] }
    : m);
  const { root, calls } = openBot(t, {
    machines,
    list: ({ machine, botId }) => answer({ machine, botId, runs, assignments: [0, 1, 2, 3, 4, 5, 6, 7, 8].map((n) => work(n)) }),
  });
  await settle();
  assert.equal(byTag(root, 'H1')[0].textContent, 'Notes');
  assert.deepEqual(ofClass(byTag(root, 'HEADER')[0], 'chip').map((chip) => chip.textContent), ['Two']);
  assert.deepEqual(heads(root), [['Needs you', '1'], ['Working', '1'], ['Queued', '3'], ['Done', '4']]);
  const cards = cardsOf(root);
  assert.deepEqual(cards.map(titleOf), ['Work 5', 'Work 4', 'Work 8', 'Work 3', 'Work 2', 'Work 7', 'Work 6', 'Work 1', 'Work 0']);
  assert.deepEqual(cards.map((card) => card.tagName === 'A' ? card.getAttribute('href') : null), [
    `#/s/ssh%3A%2F%2Ftwo/${session(5)}`, `#/s/ssh%3A%2F%2Ftwo/${session(4)}`, null, null, null, null, null, `#/s/ssh%3A%2F%2Ftwo/${session(1)}`, null,
  ]);
  assert.deepEqual(routeParts(cards[0].getAttribute('href')), ['s', two, session(5)]);
  assert.deepEqual(cards.map((card) => ofClass(card, 'ca')[0]?.textContent ?? ''), [
    'Needs you', 'Working', 'Not delivered · the session ended', '', 'Not delivered · the bot workspace is unavailable',
    'Session unavailable · Saved conversation could not be resumed', 'Unconfirmed', 'Idle', 'Recorded',
  ]);
  // Queued work is one info tag, clock and word, instead of a line saying it.
  const queuedTag = ofClass(cards[3], 'st')[0];
  assert.equal(queuedTag.className, 'st info');
  assert.equal(queuedTag.textContent, 'Queued');
  assert.equal(ofClass(queuedTag, 'i').length, 1, 'with its clock');
  // Every section carries its mark, as the Inbox's do.
  const markOf = (h2) => ofClass(ofClass(h2, 'shead')[0], 'i')[0].childNodes[0].getAttribute('href');
  assert.deepEqual(byTag(root, 'H2').filter((h2) => ofClass(h2, 'shead').length).map(markOf),
    ['#i-error', '#i-mark', '#i-clock', '#i-check']);
  // A needs-you card keeps its state at the left and marks where the press goes.
  const reply = ofClass(cards[0], 'reply')[0];
  assert.ok(reply, 'the card that needs you shows Reply');
  assert.equal(reply.tagName, 'SPAN', 'a mark inside the link, not a second control');
  assert.equal(reply.textContent, 'Reply');
  assert.equal(ofClass(cards[0], 'st')[0].className.includes('need'), true);
  // Done work is one folded row, as the Inbox folds Open, and its cards show when asked.
  const doneCards = () => ofClass(root, 'cards').at(-1);
  const doneRow = () => ofClass(root, 'shead').find((el) => hasClass(el, 'rest'));
  assert.equal(doneRow().getAttribute('aria-expanded'), 'false');
  assert.equal(doneCards().hidden, true);
  await doneRow().click();
  assert.equal(doneCards().hidden, false);
  assert.equal(doneRow().getAttribute('aria-expanded'), 'true');
  assert.ok(cards[0].className.includes('need'), 'a card that needs the owner is amber');
  assert.equal(all(cards[0]).filter((n) => n.className === 'dot need').length, 1, 'with the amber dot');
  assert.equal(ofClass(cards[1], 'spin').length, 1, 'working spins');
  assert.equal(byTag(cards[0], 'TIME')[0]?.textContent, '2m', 'the live session gives the time');
  // Only queued work, or work that failed before a session was reserved, offers Start.
  assert.deepEqual(cards.map((card) => byTag(card, 'BUTTON').filter((b) => b.textContent === 'Start').length), [0, 0, 0, 1, 1, 0, 0, 0, 0]);
  // The title is clamped to two lines; a card without a session expands it in place.
  assert.ok(cards.every((card) => ofClass(card, 'clamp').length === 1));
  const toggle = ofClass(cards[3], 'ct')[0];
  assert.equal(toggle.tagName, 'BUTTON');
  await toggle.click();
  assert.equal(toggle.getAttribute('aria-expanded'), 'true');
  assert.equal(ofClass(cards[3], 'clamp').length, 0);
  assert.match(rule('.card .ct.clamp'), /-webkit-line-clamp: 2/);
  // No selectors, status checks or extra controls: the card is the reply.
  assert.equal(byTag(root, 'SELECT').length, 0);
  assert.equal(byTag(root, 'BUTTON').filter((b) => /Run status|Reply|Refresh|Open session|Queue assignment/
    .test(`${b.textContent}|${b.getAttribute('aria-label') ?? ''}`)).length, 0);
  assert.deepEqual(calls.map(([path, method]) => [path, method]), [
    ['api/bots?machine=ssh%3A%2F%2Ftwo', 'GET'], [`api/bot-daily?machine=${encodeURIComponent(two)}&botId=${thisBot}`, 'GET'],
    [`api/bot-assignments?machine=ssh%3A%2F%2Ftwo&botId=${thisBot}`, 'GET'],
  ], 'showing the bot only reads, and reads its schedule once for the row');
});

test('Start on a not-delivered card posts once, then the list reloads', async (t) => {
  const failed = { state: 'notDelivered', sessionId: null, sessionAvailable: false, reason: 'busy' };
  let run = failed;
  let finish;
  const { root, calls, reopen } = openBot(t, {
    list: ({ machine, botId }) => answer({ machine, botId, assignments: [work(2)], runs: { [work(2).id]: run } }),
    other: (path, request) => {
      assert.equal(path, runRoute);
      assert.deepEqual(JSON.parse(request.body), { machine: two, botId: thisBot, assignmentId: work(2).id });
      return new Promise((resolve) => { finish = resolve; });
    },
  });
  await settle();
  const start = buttonNamed(root, 'Start');
  const first = start.click();
  await start.click();
  assert.equal(posts(calls).length, 1, 'a second tap does not start again');
  assert.equal(buttonNamed(root, 'Starting…').disabled, true);
  const again = reopen();
  await settle();
  assert.equal(buttonNamed(again.root, 'Starting…').disabled, true, 'reopening keeps the start in flight');
  await buttonNamed(again.root, 'Starting…').click();
  assert.equal(posts(calls).length, 1);
  const before = reads(calls);
  run = { state: 'delivered', sessionId: session(1), sessionAvailable: true, activity: 'working' };
  finish(answer({ machine: two, botId: thisBot, assignmentId: work(2).id, ...run }));
  await first;
  await settle();
  assert.equal(reads(calls), before + 1, 'one list read after the start');
  const [card] = cardsOf(again.root);
  assert.equal(card.getAttribute('href'), `#/s/ssh%3A%2F%2Ftwo/${session(1)}`);
  assert.equal(buttonNamed(again.root, 'Start'), undefined);
  assert.equal(posts(calls).length, 1);
});

test('a start the server does not confirm says so on its card and never retries by itself', async (t) => {
  const { root, calls } = openBot(t, {
    list: ({ machine, botId }) => answer({ machine, botId, assignments: [work(3)], runs: { [work(3).id]: { state: 'queued', sessionId: null, sessionAvailable: false } } }),
    other: () => Promise.reject(new Error('lost')),
  });
  await settle();
  await buttonNamed(root, 'Start').click();
  await settle();
  assert.match(cardsOf(root)[0].textContent, /Couldn’t confirm the start\./);
  assert.equal(posts(calls).length, 1);
  assert.equal(reads(calls), 2, 'the list was read again');
});

test('the composer queues the work and starts it, keeping the text and the submission when it is not confirmed', async (t) => {
  // A non-loopback HTTP origin has getRandomValues, but not randomUUID.
  const httpCrypto = { getRandomValues: crypto.getRandomValues.bind(crypto) };
  t.mock.getter(globalThis, 'crypto', () => httpCrypto);
  const saved = [];
  const runs = {};
  let submits = 0;
  const { root, calls } = openBot(t, {
    list: ({ machine, botId }) => answer({ machine, botId, assignments: saved, runs }),
    other: async (path, request) => {
      const body = JSON.parse(request.body);
      if (path === runRoute) {
        runs[body.assignmentId] = { state: 'delivered', sessionId: session(1), sessionAvailable: true, activity: 'working' };
        return answer({ ...body, ...runs[body.assignmentId] });
      }
      assert.equal(path, 'api/bot-assignments');
      submits++;
      if (submits === 1) return answer({ error: 'could not save private bot assignment' });
      if (submits === 2) throw new Error('dropped connection');
      const assignment = { id: work(1).id, botId: thisBot, submissionId: body.submissionId, text: body.text, state: 'queued' };
      saved.push(assignment);
      return answer({ machine: two, assignment });
    },
  });
  await settle();
  assert.match(root.textContent, /Nothing yet\./, 'an empty bot says so quietly');
  const [form] = byTag(root, 'FORM');
  const [input] = byTag(root, 'TEXTAREA');
  const send = buttonNamed(root, 'Send');
  assert.equal(input.getAttribute('placeholder'), 'Give Notes work…');
  assert.equal(send.getAttribute('type'), 'submit');
  assert.equal(send.disabled, true, 'nothing to send yet');
  input.value = 'Review notes.';
  await input.fire('input');
  assert.equal(send.disabled, false);
  await form.fire('submit');
  assert.match(root.textContent, /The server refused the assignment\./);
  assert.equal(input.value, 'Review notes.');
  await form.fire('submit');
  assert.match(root.textContent, /The server didn’t confirm the assignment/);
  assert.equal(input.value, 'Review notes.');
  await form.fire('submit');
  await settle();
  const sent = posts(calls);
  assert.deepEqual(sent.map(([path]) => path), ['api/bot-assignments', 'api/bot-assignments', 'api/bot-assignments', runRoute]);
  assert.notEqual(sent[0][1].submissionId, sent[1][1].submissionId, 'a refused submission is not reused');
  assert.equal(sent[1][1].submissionId, sent[2][1].submissionId, 'the unconfirmed one is retried with the same id');
  assert.deepEqual(sent[2][1], { machine: two, botId: thisBot, submissionId: sent[2][1].submissionId, text: 'Review notes.' });
  assert.deepEqual(sent[3][1], { machine: two, botId: thisBot, assignmentId: work(1).id });
  assert.equal(input.value, '');
  assert.doesNotMatch(root.textContent, /refused|didn’t confirm/);
  const [card] = cardsOf(root);
  assert.equal(titleOf(card), 'Review notes.');
  assert.equal(card.getAttribute('href'), `#/s/ssh%3A%2F%2Ftwo/${session(1)}`);
  assert.deepEqual(heads(root), [['Working', '1']]);
});

test('the bot list reloads once per change of its machine’s sessions or a return to the app, never twice at once', async (t) => {
  let pending = [];
  const { view, calls } = openBot(t, {
    list: ({ machine, botId }) => new Promise((resolve) => pending.push(() => resolve(answer({ machine, botId, assignments: [] })))),
  });
  await settle();
  const flush = async () => {
    const now = pending;
    pending = [];
    for (const resolve of now) resolve();
    await settle();
  };
  await flush();
  assert.equal(reads(calls), 1);
  const withSessions = (on, sessions) => machinesForBots.map((m) => m.id === on ? { ...m, sessions } : m);
  view.machines(machinesForBots);
  view.machines(withSessions('one', [{ id: session(1), state: 'working' }]));
  await settle();
  assert.equal(reads(calls), 1, 'the same machines, or another machine’s sessions, read nothing');
  view.machines(withSessions(two, [{ id: session(1), state: 'working' }]));
  view.machines(withSessions(two, [{ id: session(1), state: 'waiting' }]));
  view.machines(withSessions(two, [{ id: session(1), state: 'idle' }]));
  await settle();
  assert.equal(reads(calls), 2, 'changes while a read is in flight wait for it');
  await flush();
  assert.equal(reads(calls), 3, 'then one more read covers all of them');
  await flush();
  assert.equal(reads(calls), 3);
  view.revive();
  view.revive();
  await flush();
  await flush();
  assert.equal(reads(calls), 5, 'coming back reads once, and once more for a return during that read');
  await flush();
  assert.equal(reads(calls), 5);
});

test('the bot screen says clearly when its machine is out of reach, without private bots, or without the bot', async (t) => {
  const { root, view, calls } = openBot(t, {
    list: ({ machine, botId }) => answer({ machine, botId, assignments: [work(1)] }),
    machines: machinesForBots.map((m) => m.id === two ? { ...m, status: 'unreachable' } : m),
  });
  await settle();
  assert.match(root.textContent, /This machine is not reachable\./);
  assert.equal(byTag(root, 'TEXTAREA')[0].disabled, true);
  assert.equal(calls.length, 0);
  view.machines(machinesForBots);
  await settle();
  assert.doesNotMatch(root.textContent, /not reachable/);
  assert.equal(titleOf(cardsOf(root)[0]), 'Work 1');
  assert.equal(byTag(root, 'TEXTAREA')[0].disabled, false);

  const unsupported = openBot(t, {
    target: { machine: 'legacy', bot: thisBot },
    bots: () => answer({ error: 'private bots are not available on this connection' }, 501),
    list: () => assert.fail('no list without bots'),
  });
  await settle();
  assert.match(unsupported.root.textContent, /Private bots are not available on this connection\./);
  assert.equal(byTag(unsupported.root, 'TEXTAREA')[0].disabled, true);

  const gone = openBot(t, { target: { machine: two, bot: thatBot }, list: () => assert.fail('no list for a missing bot') });
  await settle();
  assert.match(gone.root.textContent, /This bot isn’t on this machine anymore\./);
  assert.equal(byTag(gone.root, 'TEXTAREA')[0].disabled, true);
});

test('leaving the bot screen ignores late answers and reads nothing more', async (t) => {
  let lateList, lateSubmit;
  const { root, view, calls } = openBot(t, {
    list: ({ machine, botId }) => new Promise((resolve) => { lateList = () => resolve(answer({ machine, botId, assignments: [work(1, 'Late list')] })); }),
    other: (path, request) => {
      if (path === runRoute) return answer({ ...JSON.parse(request.body), state: 'delivered', sessionId: session(1), sessionAvailable: true });
      return new Promise((resolve) => { lateSubmit = () => resolve(answer({ machine: two, assignment: {
        id: work(2).id, botId: thisBot, submissionId: JSON.parse(request.body).submissionId, text: 'Do it.', state: 'queued',
      } })); });
    },
  });
  await settle();
  const [form] = byTag(root, 'FORM');
  const [input] = byTag(root, 'TEXTAREA');
  input.value = 'Do it.';
  await input.fire('input');
  const sending = form.fire('submit');
  const shown = root.textContent;
  view.leave();
  lateList();
  lateSubmit();
  await sending;
  await settle();
  assert.equal(root.textContent, shown, 'nothing late reaches the left screen');
  assert.equal(input.value, 'Do it.');
  assert.equal(reads(calls), 1, 'no list is read after leaving');
  assert.deepEqual(posts(calls).map(([path]) => path), ['api/bot-assignments', runRoute], 'work already sent still starts once');
});

// The Bots tab: every connected machine's bots with their latest assignment.
const assignment = (botId, n) => ({ id: `00000000000000c${n}`, botId, submissionId: `w${n}`, text: `Work ${n}`, state: 'queued' });
function openOverview(t, fetch) {
  fakeDom();
  const calls = [];
  t.mock.method(globalThis, 'fetch', (path, request) => {
    calls.push([path, request?.method]);
    return fetch(path, request);
  });
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
  const root = new FakeElement('div');
  return { root, calls, view: app.botsOverview(root, botCatalog) };
}
const overviewRows = (root) => byTag(root, 'A').filter((a) => a.className.split(' ').includes('card')).map((a) => [a.getAttribute('href'), [
  ofClass(a, 'ct')[0].textContent, ofClass(a, 'ca')[0].textContent, ofClass(a, 'chip')[0].textContent,
]]);

test('a Bots tab right after Inbox lists every connected machine’s bots as Inbox cards with their latest state, only reading', async (t) => {
  fakeDom();
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
  const tabs = app.sectionLinks(botCatalog);
  assert.deepEqual(tabs.map((a) => a.getAttribute('href')), ['#/all-bots', '#/machines', '#/stats', '#/settings']);
  assert.equal(tabs[0].textContent, 'Bots', 'the icon keeps its visible text label');
  assert.equal(tabs[0].className, 'tab');

  const { root, view, calls } = openOverview(t, async (path) => {
    const url = new URL(path, 'https://phone.invalid/');
    const { machine, botId } = Object.fromEntries(url.searchParams);
    if (url.pathname === '/api/bots') {
      if (machine === 'legacy') return answer({ error: 'private bots are not available on this connection' }, 501);
      return answer({ machine, bots: machine === 'one' ? [{ id: thisBot, name: 'Notes' }] : [{ id: thatBot, name: 'Daily' }] });
    }
    assert.equal(url.pathname, '/api/bot-assignments');
    if (botId === thisBot) return answer({ machine, botId, assignments: [assignment(botId, 1), assignment(botId, 2)], runs: {
      '00000000000000c1': { state: 'queued', sessionId: null, sessionAvailable: false },
      '00000000000000c2': { state: 'delivered', sessionId: '0000000000000010', sessionAvailable: true, activity: 'working' },
    } });
    return answer({ machine, botId, assignments: [] });
  });
  view.machines(null);
  assert.match(root.textContent, /Loading bots…/);
  view.machines(machinesForBots);
  await settle();
  assert.deepEqual(overviewRows(root), [
    [`#/bots/one/${thisBot}`, ['Notes', 'Working', 'One']],
    [`#/bots/ssh%3A%2F%2Ftwo/${thatBot}`, ['Daily', 'No assignments yet.', 'Two']],
  ]);
  const [working] = cardsOf(root);
  assert.equal(ofClass(working, 'spin').length, 1, 'the row shows its state like a session card');
  assert.deepEqual(heads(root), [['One', '1'], ['Two', '1']]);
  assert.ok(calls.every(([path, method]) => method === undefined && !/run|daily/.test(path)), 'the tab only reads lists');
  const before = calls.length;
  view.machines(machinesForBots);
  await settle();
  assert.equal(calls.length, before, 'the same machines are not read again on every machines event');
});

test('a Bots tab row opens that bot’s screen', async (t) => {
  const href = `#/bots/ssh%3A%2F%2Ftwo/${thatBot}`;
  assert.deepEqual(routeParts(href), ['bots', two, thatBot]);
  const { root } = openBot(t, {
    target: { machine: two, bot: thisBot },
    list: ({ machine, botId }) => answer({ machine, botId, assignments: [{ ...work(3), text: `History of ${machine}` }] }),
  });
  await settle();
  assert.match(root.textContent, /History of ssh:\/\/two/);
  assert.equal(byTag(root, 'FORM')[0].hidden, false, 'the composer is shown');
  assert.equal(byTag(root, 'A')[0].getAttribute('href'), '#/all-bots', 'back goes to the Bots tab');
});

test('the Bots tab skips machines without private bots or out of reach, and says so when none has bots', async (t) => {
  const { root, view, calls } = openOverview(t, async (path) => {
    const url = new URL(path, 'https://phone.invalid/');
    const machine = url.searchParams.get('machine');
    if (machine === 'legacy') return answer({ error: 'private bots are not available on this connection' }, 501);
    return answer({ machine, bots: [] });
  });
  view.machines(machinesForBots);
  await settle();
  assert.deepEqual(calls.map(([path]) => new URL(path, 'https://phone.invalid/').searchParams.get('machine')), ['one', 'ssh://two', 'legacy']);
  assert.deepEqual(overviewRows(root), []);
  assert.doesNotMatch(root.textContent, /Legacy|Off|not available|Couldn’t/);
  assert.match(root.textContent, /No private bots yet/);
  assert.match(root.textContent, /New bot/);
});

test('leaving the Bots tab ignores late replies and asks nothing more', async (t) => {
  let late;
  const { root, view, calls } = openOverview(t, (path) => {
    assert.match(path, /^api\/bots\?/);
    return new Promise((resolve) => { late = resolve; });
  });
  view.machines([machinesForBots[0]]);
  assert.match(root.textContent, /Loading bots…/);
  view.leave();
  late(answer({ machine: 'one', bots: [{ id: thisBot, name: 'Notes' }] }));
  await settle();
  assert.equal(calls.length, 1, 'no history is read after leaving');
  assert.doesNotMatch(root.textContent, /Notes/);
  assert.match(root.textContent, /Loading bots…/);
});

// Making a private bot from the Bots tab: its one action, and the sheet's form.
function openCreate(t, route, machines = machinesForBots) {
  const env = page(t, machines, route);
  const view = app.botsOverview(env.root, botCatalog);
  env.leaves.push(() => view.leave());
  view.machines(machines);
  return { ...env, view };
}
const sheetOf = (env) => ofClass(env.appEl, 'sheet-back')[0];
// `route` answers the tab's lists, the folder browser and api/bot-create.
const createRoute = (create = () => assert.fail('no create expected')) => async (path, request) => {
  const url = new URL(path, 'https://phone.invalid/');
  if (url.pathname === '/api/bots') return answer({ machine: url.searchParams.get('machine'), bots: [] });
  if (url.pathname === '/api/browse') {
    assert.equal(url.searchParams.get('machine'), 'one');
    const at = url.searchParams.get('path');
    if (at === '/Users/me/work') return answer({ path: at, entries: [] });
    return answer({ path: '/Users/me', entries: [{ name: 'work', dir: true }, { name: 'notes.txt', dir: false }] });
  }
  assert.equal(url.pathname, '/api/bot-create');
  assert.equal(request.method, 'POST');
  return create(JSON.parse(request.body));
};

// The folder is the machine's own list: Change, the row to descend, and the way back.
async function chooseWork(env) {
  await buttonNamed(sheetOf(env), 'Change').click();
  await settle();
  await buttonNamed(sheetOf(env), 'work').click();
  await settle();
  await buttonNamed(sheetOf(env), 'Use this folder').click();
}

// The sheet's name field and instructions, filled as a reader would.
async function fillText(env, name = 'Notes', instructions = 'Keep the notes tidy.') {
  const [field] = byTag(sheetOf(env), 'INPUT').filter((el) => el.getAttribute('type') === 'text');
  const [instructionsField] = byTag(sheetOf(env), 'TEXTAREA');
  field.value = name;
  await field.fire('input');
  instructionsField.value = instructions;
  await instructionsField.fire('input');
  return { field, instructionsField };
}

test('New bot is the Bots tab’s one action, and its empty tab no longer sends the reader to a computer', async (t) => {
  const env = openCreate(t, createRoute());
  await settle();
  assert.doesNotMatch(textOf(env.root), /computer/i, 'the empty tab points at the action, not at a desktop');
  const action = buttonNamed(env.root, 'New bot');
  assert.equal(action.className, 'btn primary');
  assert.equal(byTag(env.root, 'BUTTON').filter((b) => hasClass(b, 'primary')).length, 1, 'one primary on the screen');
  assert.ok(ofClass(env.root, 'foot').some((foot) => all(foot).includes(action)), 'in the footer, in thumb reach');
  await action.click();
  const sheet = sheetOf(env);
  assert.ok(sheet, 'the create sheet opens');
  assert.equal(sheet.className, 'sheet-back full');
  assert.equal(textOf(byTag(sheet, 'H2')[0]), 'New bot');
  // Only a connected machine can hold the bot; an offline one stays, disabled, with why.
  const rows = () => ofClass(sheetOf(env), 'opt');
  assert.deepEqual(rows().map((row) => ofClass(row, 'ol')[0].childNodes[0].textContent), ['One', 'Two', 'Off', 'Legacy']);
  assert.deepEqual(rows().map((row) => row.getAttribute('aria-checked')), ['true', 'false', 'false', 'false']);
  assert.deepEqual(rows().map((row) => row.getAttribute('disabled') === ''), [false, false, true, false]);
  assert.match(textOf(rows()[2]), /Not reachable/, 'the offline one says why it cannot be picked');
  // The host machine wins when it is here; another list starts on the first that answers.
  const hosted = machinesForBots.map((machine) => machine.id === two ? { ...machine, host: true } : machine);
  env.view.machines(hosted);
  await settle();
  await buttonNamed(env.root, 'New bot').click();
  assert.deepEqual(rows().map((row) => row.getAttribute('aria-checked')), ['false', 'true', 'false', 'false']);
  // Picking another machine moves the radio state with it, not only the folder row.
  await rows()[0].click();
  await settle();
  assert.deepEqual(rows().map((row) => row.getAttribute('aria-checked')), ['true', 'false', 'false', 'false']);
});

test('the create sheet asks for a folder it cannot type, and Create waits for all four fields', async (t) => {
  const env = openCreate(t, createRoute());
  await settle();
  await buttonNamed(env.root, 'New bot').click();
  const create = () => buttonNamed(sheetOf(env), 'Create bot');
  assert.equal(create().disabled, true, 'nothing chosen yet');
  assert.match(textOf(sheetOf(env)), /No folder chosen/);
  assert.match(textOf(sheetOf(env)), /Instructions \(required\)/, 'the machine refuses blank instructions');
  assert.equal(byTag(sheetOf(env), 'INPUT').filter((el) => el.getAttribute('type') === 'text').length, 1, 'only the name is typed');
  // The folder comes from the machine's own list: folders only, and the parent row above.
  await buttonNamed(sheetOf(env), 'Change').click();
  await settle();
  assert.match(textOf(sheetOf(env)), /Folders on One/);
  assert.deepEqual(ofClass(sheetOf(env), 'opt').map(textOf), ['work'], 'folders, never a file');
  assert.equal(buttonNamed(sheetOf(env), 'Up').getAttribute('disabled') === '', false, 'the parent is there');
  await buttonNamed(sheetOf(env), 'work').click();
  await settle();
  assert.match(textOf(sheetOf(env)), /~\/work/, 'the path reads from the reader’s home');
  await buttonNamed(sheetOf(env), 'Use this folder').click();
  assert.match(textOf(sheetOf(env)), /~\/work/, 'the chosen folder stays on the form');
  assert.equal(create().disabled, true, 'a folder alone is not enough');
  const { field, instructionsField } = await fillText(env);
  assert.equal(field.value, 'Notes');
  assert.equal(instructionsField.value, 'Keep the notes tidy.');
  assert.equal(create().disabled, false, 'machine, folder, name and instructions are there');
});

test('a valid create posts exactly machine, name, cwd and instructions, then opens the new bot', async (t) => {
  let sent = null;
  let finish;
  const env = openCreate(t, createRoute((body) => { sent = body; return new Promise((resolve) => { finish = resolve; }); }));
  await settle();
  await buttonNamed(env.root, 'New bot').click();
  await chooseWork(env);
  await fillText(env);
  const create = buttonNamed(sheetOf(env), 'Create bot');
  const making = create.click();
  assert.equal(create.disabled, true, 'one create at a time');
  assert.equal(textOf(create), 'Creating…');
  finish(answer({ machine: 'one', bot: { id: '0123456789abcdef', name: 'Notes', cwd: '/Users/me/work', instructions: 'Keep the notes tidy.' } }));
  await making;
  await settle();
  assert.deepEqual(sent, { machine: 'one', name: 'Notes', cwd: '/Users/me/work', instructions: 'Keep the notes tidy.' });
  assert.equal(globalThis.location.hash, '#/bots/one/0123456789abcdef', 'the new bot’s own screen is next');
  assert.equal(sheetOf(env), undefined, 'the sheet closes on the bot it made');
});

test('a refusal keeps what the reader typed, says why, and stays on the sheet', async (t) => {
  const refusal = 'name must be nonblank text of up to 128 bytes without control characters';
  const env = openCreate(t, createRoute(() => answer({ error: refusal }, 400)));
  await settle();
  await buttonNamed(env.root, 'New bot').click();
  await chooseWork(env);
  const { field, instructionsField } = await fillText(env);
  const create = buttonNamed(sheetOf(env), 'Create bot');
  await create.click();
  await settle();
  assert.equal(sheetOf(env) !== undefined, true, 'the sheet stays open');
  assert.ok(textOf(sheetOf(env)).includes(refusal), 'the machine’s own reason is shown');
  assert.equal(field.value, 'Notes', 'the name stays');
  assert.equal(instructionsField.value, 'Keep the notes tidy.', 'the instructions stay');
  assert.match(textOf(sheetOf(env)), /~\/work/, 'the folder stays');
  assert.equal(buttonNamed(sheetOf(env), 'Create bot').disabled, false, 'it can be tried again');
  // The line sits above the buttons, in the sheet’s footer.
  const footer = ofClass(sheetOf(env), 'foot')[0];
  assert.ok(footer.childNodes.indexOf(ofClass(footer, 'err')[0]) < footer.childNodes.indexOf(buttonNamed(sheetOf(env), 'Create bot')));
});

const dailyPath = 'api/bot-daily';
// Whether the time and weekdays are hidden, as for a server that has none.
const hiddenSchedule = (root) => {
  const time = byTag(root, 'INPUT').find((input) => input.getAttribute('type') === 'time');
  return all(root).some((node) => node.hidden && all(node).includes(time));
};

test('the bot’s settings show, set and turn off its scheduled work, ignoring answers after they close', async (t) => {
  const sent = [];
  let rule = { workKey: 'nightly-key', text: 'Review the notes.' };
  let lateSave;
  const view = openBot(t, {
    list: ({ machine, botId }) => answer({ machine, botId, assignments: [] }),
    other: async (path, request) => {
      if (request?.method === 'POST') {
        assert.equal(path, dailyPath);
        const body = JSON.parse(request.body);
        sent.push(body);
        const reply = answer({ machine: body.machine, botId: body.botId, daily: body.daily });
        if (sent.length === 2) return new Promise((resolve) => { lateSave = () => resolve(reply); });
        rule = body.daily;
        return reply;
      }
      assert.equal(path, `${dailyPath}?${new URLSearchParams({ machine: two, botId: thisBot })}`);
      return answer({ machine: two, botId: thisBot, daily: rule });
    },
  });
  await settle();
  const gear = () => buttonNamed(view.root, 'Bot settings');
  const dailyInput = () => byTag(view.root, 'TEXTAREA')[0];
  assert.equal(gear().className, 'iconbtn');
  assert.doesNotMatch(view.root.textContent, /Review the notes\./, 'the row says when, not what');
  assert.equal(view.calls.filter(([path]) => path.startsWith(dailyPath)).length, 1, 'read once, for its summary row');
  await settle();
  const row = ofClass(view.root, 'daily')[0];
  assert.equal(row.textContent.startsWith('Scheduled work'), true, 'the row names the scheduled work');
  assert.match(row.textContent, /every day/, 'and says when it runs');
  await gear().click();
  await settle();
  assert.equal(byTag(view.root, 'H1')[0].textContent, 'Settings');
  assert.match(view.root.textContent, /once a day at 00:00 UTC and starts by itself/);
  assert.ok(hiddenSchedule(view.root), 'a server without chosen times keeps the fixed-time panel');
  assert.match(view.root.textContent, /Scheduled work is on\./);
  assert.equal(dailyInput().value, 'Review the notes.');
  assert.doesNotMatch(view.root.textContent, /nightly-key/, 'the work key is not shown');
  dailyInput().value = 'Summarize yesterday.';
  await dailyInput().fire('input');
  await buttonNamed(view.root, 'Save scheduled work').click();
  assert.deepEqual(sent, [{ machine: two, botId: thisBot, daily: { workKey: 'nightly-key', text: 'Summarize yesterday.' } }]);
  assert.match(view.root.textContent, /Scheduled work is on\./);

  const offing = buttonNamed(view.root, 'Turn off').click();
  await buttonNamed(view.root, 'Notes').click();
  assert.equal(byTag(view.root, 'H1')[0].textContent, 'Notes', 'back returns to the bot');
  assert.equal(buttonNamed(view.root, 'Turn off'), undefined);
  lateSave();
  await offing;
  assert.doesNotMatch(view.root.textContent, /Scheduled work is off/);

  await gear().click();
  await settle();
  assert.match(view.root.textContent, /Scheduled work is on\./, 'the unconfirmed turn-off was not shown as done');
  await buttonNamed(view.root, 'Turn off').click();
  assert.match(view.root.textContent, /Scheduled work is off\./);
  assert.equal(dailyInput().value, '');
});

test('the bot screen keeps its header to its name and machine, and Settings reads its folder and instructions; older servers show nothing', async (t) => {
  const full = { id: thisBot, name: 'Notes', cwd: '/Users/me/work/notes', instructions: 'Summarize notes.\nKeep the links.' };
  const make = (entry) => openBot(t, {
    list: ({ machine, botId }) => answer({ machine, botId, assignments: [] }),
    other: async () => answer({ machine: two, botId: thisBot, daily: null }),
    bots: (machine) => answer({ machine, bots: [entry] }),
  });
  let view = make(full);
  await settle();
  // One line, as every header: the name and its machine. The folder is a
  // detail, and it lives in the bot's own settings.
  assert.equal(ofClass(view.root, 'chips')[0].childNodes.length, 1);
  assert.equal(ofClass(view.root, 'chip').length, 1);
  assert.doesNotMatch(ofClass(view.root, 'chips')[0].textContent, /work\/notes/);
  await buttonNamed(view.root, 'Bot settings').click();
  await settle();
  const text = view.root.textContent;
  assert.ok(text.indexOf('Folder') < text.indexOf('Scheduled work'));
  assert.ok(text.indexOf('Instructions') < text.indexOf('Scheduled work'));
  assert.match(text, /\/Users\/me\/work\/notes/);
  assert.match(text, /Summarize notes\.\nKeep the links\./);
  assert.equal(byTag(view.root, 'TEXTAREA').length, 1, 'only the scheduled work is editable');

  delete globalThis.document; delete globalThis.Node;
  view = make({ id: thisBot, name: 'Notes' });
  await settle();
  assert.equal(ofClass(view.root, 'chips')[0].childNodes.length, 1);
  await buttonNamed(view.root, 'Bot settings').click();
  await settle();
  assert.doesNotMatch(view.root.textContent, /Folder|Instructions/);
});

test('the bot’s settings pick a time and weekdays on the machine clock, keeping older rules as they are', async (t) => {
  const posts = [];
  const clock = { time: '14:05', utcOffsetMinutes: -300 };
  const rules = new Map([
    [`${two} ${thisBot}`, { workKey: 'notes', text: 'Review the notes.', time: '09:00', days: [1, 2, 3, 4, 5] }],
    [`${two} ${thatBot}`, { workKey: 'old', text: 'Old rule.' }],
  ]);
  let view;
  const open = async (bot) => {
    view = openBot(t, {
      target: { machine: two, bot },
      list: ({ machine, botId }) => answer({ machine, botId, assignments: [] }),
      bots: (machine) => answer({ machine, bots: [{ id: thisBot, name: 'Notes' }, { id: thatBot, name: 'Old' }] }),
      other: async (path, request) => {
        if (request?.method === 'POST') {
          const body = JSON.parse(request.body);
          posts.push(body);
          rules.set(`${body.machine} ${body.botId}`, body.daily);
          return answer({ machine: body.machine, botId: body.botId, daily: body.daily });
        }
        const { machine, botId } = Object.fromEntries(new URL(path, 'https://phone.invalid/').searchParams);
        return answer({ machine, botId, daily: rules.get(`${machine} ${botId}`) ?? null, clock });
      },
    });
    await settle();
    await buttonNamed(view.root, 'Bot settings').click();
    await settle();
  };
  const save = () => buttonNamed(view.root, 'Save scheduled work');
  const time = () => byTag(view.root, 'INPUT').find((input) => input.getAttribute('type') === 'time');
  const names = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
  const day = (name) => buttonNamed(view.root, name);
  const pressed = () => names.filter((name) => day(name).getAttribute('aria-pressed') === 'true');
  const setTime = (value) => { time().value = value; return time().fire('input'); };

  await open(thisBot);
  assert.match(view.root.textContent, /Runs Mon–Fri at 09:00, machine time, and starts by itself\./);
  assert.match(view.root.textContent, /Machine time now: 14:05 \(UTC-05:00\)/);
  assert.equal(hiddenSchedule(view.root), false);
  assert.equal(time().value, '09:00');
  assert.deepEqual(pressed(), ['Mon', 'Tue', 'Wed', 'Thu', 'Fri']);
  await setTime('07:30');
  await day('Sat').click();
  await day('Wed').click();
  await save().click();
  assert.deepEqual(posts, [{ machine: two, botId: thisBot,
    daily: { workKey: 'notes', text: 'Review the notes.', time: '07:30', days: [1, 2, 4, 5, 6] } }]);
  assert.match(view.root.textContent, /Runs Mon, Tue, Thu–Sat at 07:30, machine time/);
  // No day, or no valid time, can't be saved; all seven is every day.
  for (const name of ['Mon', 'Tue', 'Thu', 'Fri', 'Sat']) await day(name).click();
  assert.equal(save().disabled, true);
  for (const name of names) await day(name).click();
  await setTime('');
  assert.equal(save().disabled, true);
  await setTime('18:00');
  await save().click();
  assert.deepEqual(posts.at(-1).daily, { workKey: 'notes', text: 'Review the notes.', time: '18:00', days: [0, 1, 2, 3, 4, 5, 6] });
  assert.match(view.root.textContent, /Runs every day at 18:00, machine time/);

  // A rule from before chosen times stays at 00:00 UTC until its time or days change.
  await open(thatBot);
  assert.match(view.root.textContent, /Runs once a day at 00:00 UTC and starts by itself\./);
  assert.equal(time().value, '00:00');
  assert.deepEqual(pressed(), names);
  byTag(view.root, 'TEXTAREA')[0].value = 'Old rule, edited.';
  await byTag(view.root, 'TEXTAREA')[0].fire('input');
  await save().click();
  assert.deepEqual(posts.at(-1).daily, { workKey: 'old', text: 'Old rule, edited.' });
  assert.match(view.root.textContent, /00:00 UTC/);
  await day('Sun').click();
  await save().click();
  assert.deepEqual(posts.at(-1).daily, { workKey: 'old', text: 'Old rule, edited.', time: '00:00', days: [1, 2, 3, 4, 5, 6] });
  assert.match(view.root.textContent, /Runs Mon–Sat at 00:00, machine time/);
});

// The browser's history of hashes: `location.hash = …` pushes an entry (what a
// link or a tap between screens does), `replace` rewrites the entry the reader is
// on, and Back moves onto the one before it.
function hashHistory(start) {
  const entries = [start];
  let at = 0;
  const location = {
    get hash() { return entries[at]; },
    set hash(value) { entries.splice(at + 1); entries.push(value); at = entries.length - 1; },
    replace(value) { entries[at] = value; },
  };
  return { entries, location, back() { if (at > 0) at -= 1; return entries[at]; } };
}

test('the bot’s settings delete the bot only after a confirmation, leave for the Bots tab, and say why a refusal happened', async (t) => {
  const history = hashHistory('#/bots/x/y');
  globalThis.location = history.location;
  t.after(() => { delete globalThis.location; });
  const posts = [];
  const make = (reply) => {
    const view = openBot(t, {
      list: ({ machine, botId }) => answer({ machine, botId, assignments: [] }),
      other: async (path, request) => {
        if (request?.method === 'POST') {
          assert.equal(path, 'api/bot-delete');
          const body = JSON.parse(request.body);
          posts.push(body);
          return reply(body);
        }
        return answer({ machine: two, botId: thisBot, daily: null });
      },
    });
    return view;
  };
  const settings = async (view) => {
    await settle();
    assert.equal(buttonNamed(view.root, 'Delete bot…'), undefined, 'not in the bot’s own view');
    await buttonNamed(view.root, 'Bot settings').click();
    await settle();
  };
  let view = make((body) => answer({ machine: body.machine, botId: body.botId, deleted: true }));
  await settings(view);
  const text = view.root.textContent;
  assert.ok(text.indexOf('Scheduled work') < text.indexOf('Delete bot…'), 'below the scheduled work');
  assert.equal(buttonNamed(view.root, 'Save scheduled work').className, 'btn primary');
  assert.equal(buttonNamed(view.root, 'Delete bot…').className, 'btn sec warn');
  await buttonNamed(view.root, 'Delete bot…').click();
  assert.match(view.root.textContent, /Its conversations are kept/);
  assert.equal(posts.length, 0, 'asking sends nothing');
  await buttonNamed(view.root, 'Cancel').click();
  assert.equal(buttonNamed(view.root, 'Delete'), undefined);
  assert.equal(posts.length, 0, 'cancelling sends nothing');
  await buttonNamed(view.root, 'Delete bot…').click();
  await buttonNamed(view.root, 'Delete').click();
  assert.deepEqual(posts, [{ machine: two, botId: thisBot }]);
  assert.equal(history.location.hash, '#/all-bots');
  assert.deepEqual(history.entries, ['#/all-bots'], 'no page of the deleted bot is left behind');
  delete globalThis.document; delete globalThis.Node;

  history.location.hash = '#/bots/x/y';
  view = make(() => answer({ error: 'a private bot assignment is being launched; try again once it has started' }));
  await settings(view);
  await buttonNamed(view.root, 'Delete bot…').click();
  await buttonNamed(view.root, 'Delete').click();
  assert.match(view.root.textContent, /being launched/, 'the server’s reason shows');
  assert.equal(history.location.hash, '#/bots/x/y', 'a refused delete stays');
  assert.deepEqual(history.entries, ['#/all-bots', '#/bots/x/y'], 'and the history as it was');
  assert.ok(buttonNamed(view.root, 'Delete bot…'));
  delete globalThis.document; delete globalThis.Node;

  view = make(() => answer({ error: 'private bot deletion is not available on this connection' }, 501));
  await settings(view);
  await buttonNamed(view.root, 'Delete bot…').click();
  await buttonNamed(view.root, 'Delete').click();
  assert.match(view.root.textContent, /Deleting is not available on this connection/);
});

test('deleting the only bot leaves no page for the browser’s Back to reopen', async (t) => {
  const history = hashHistory('#/all-bots');
  globalThis.location = history.location;
  t.after(() => { delete globalThis.location; });
  fakeDom();
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
  let deleted = false;
  t.mock.method(globalThis, 'fetch', async (path, request) => {
    const url = new URL(path, 'https://phone.invalid/');
    const { machine, botId } = Object.fromEntries(url.searchParams);
    if (url.pathname === '/api/bots') return answer({ machine, bots: deleted ? [] : [{ id: thisBot, name: 'Notes' }] });
    if (url.pathname === '/api/bot-delete') {
      const body = JSON.parse(request.body);
      deleted = true;
      return answer({ machine: body.machine, botId: body.botId, deleted: true });
    }
    if (url.pathname === '/api/bot-assignments') return answer({ machine, botId, assignments: [] });
    if (url.pathname === '/api/bot-daily') return answer({ machine, botId, daily: null });
    return answer({ error: 'not found' }, 404);
  });
  const onlyTwo = [machinesForBots[1]];

  // The Bots tab lists the only bot, and its row is where the reader goes.
  const overviewRoot = new FakeElement('div');
  const overview = app.botsOverview(overviewRoot, botCatalog);
  overview.machines(onlyTwo);
  await settle();
  const [row] = cardsOf(overviewRoot);
  history.location.hash = row.getAttribute('href');
  assert.deepEqual(app.routeParts(history.location.hash), ['bots', two, thisBot], 'the row opens the bot');
  overview.leave();

  // That screen’s settings delete it.
  const root = new FakeElement('div');
  const screen = app.botsScreen(root, botCatalog, { machine: two, bot: thisBot });
  screen.machines(onlyTwo);
  await settle();
  await buttonNamed(root, 'Bot settings').click();
  await settle();
  await buttonNamed(root, 'Delete bot…').click();
  await buttonNamed(root, 'Delete').click();
  await settle();
  assert.equal(deleted, true);
  assert.equal(history.location.hash, '#/all-bots', 'it leaves for the Bots tab');
  screen.leave();

  // The Back right after it lands on the Bots tab: the page of a bot the
  // machine no longer lists is nowhere behind the reader.
  assert.equal(history.back(), '#/all-bots');
  assert.deepEqual(app.routeParts(history.location.hash), ['all-bots']);

  // Opened by hand instead, that page still says the bot is gone.
  const goneRoot = new FakeElement('div');
  const gone = app.botsScreen(goneRoot, botCatalog, { machine: two, bot: thisBot });
  gone.machines(onlyTwo);
  await settle();
  assert.match(goneRoot.textContent, /This bot isn’t on this machine anymore/);
  assert.deepEqual(cardsOf(goneRoot), [], 'and shows no work of a bot that is gone');
  gone.leave();
});

test('a reload failing after a confirmed delete still shows the bot as deleted and offers no second delete', async (t) => {
  fakeDom();
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
  t.mock.method(globalThis, 'fetch', async () => answer({ machine: two, botId: thisBot, deleted: true }));
  let left = 0;
  const control = app.botDeleteControl((name) => botCatalog[`phone.bots.${name}`],
    () => ({ machine: two, botId: thisBot }), async () => { left += 1; throw new Error('reload failed'); });
  control.sync();
  await buttonNamed(control.el, 'Delete bot…').click();
  await buttonNamed(control.el, 'Delete').click();
  await settle();
  assert.equal(left, 1, 'it goes back to the Bots tab');
  assert.match(control.el.textContent, /Deleted\./);
  assert.doesNotMatch(control.el.textContent, /Couldn’t confirm/);
  assert.equal(buttonNamed(control.el, 'Delete bot…'), undefined, 'no Delete button comes back');
  assert.equal(buttonNamed(control.el, 'Delete'), undefined);
});

const PNG = 'iVBORw0KGgo=';
const pic = (mimeType = 'image/png', data = PNG) => ({ type: 'image', mimeType, data });

test('images in user messages and tool results are kept, live and from a snapshot', () => {
  const { c, loadSnapshot, applyRecord } = transcriptModel();
  loadSnapshot({
    messages: [
      { role: 'user', content: [{ type: 'text', text: 'look' }, pic(), pic('image/svg+xml'), pic('image/jpeg', '')] },
      { role: 'assistant', content: [{ type: 'toolCall', id: 'r1', name: 'read', arguments: { path: 'shot.png' } }] },
      { role: 'toolResult', toolCallId: 'r1', content: [{ type: 'text', text: 'Read image file [image/png]' }, pic('image/webp')] },
    ],
    state: { isStreaming: true },
  });
  assert.deepEqual(c.items[0], { kind: 'user', text: 'look', images: [{ mimeType: 'image/png', data: PNG }] });
  assert.deepEqual(c.tools.get('r1').images, [{ mimeType: 'image/webp', data: PNG }]);
  assert.equal(c.tools.get('r1').output, 'Read image file [image/png]');

  applyRecord({ type: 'message_start', message: { role: 'user', content: [pic('image/gif')] } });
  assert.deepEqual(c.items.at(-1), { kind: 'user', text: '', images: [{ mimeType: 'image/gif', data: PNG }] });
  applyRecord({ type: 'tool_execution_start', toolCallId: 'r2', toolName: 'read', args: { path: 'b.jpg' } });
  assert.deepEqual(c.tools.get('r2').images, []);
  applyRecord({ type: 'tool_execution_end', toolCallId: 'r2', isError: false, result: { content: [pic('image/jpeg')] } });
  assert.deepEqual(c.tools.get('r2').images, [{ mimeType: 'image/jpeg', data: PNG }]);
});

test('a large image the server sent by reference is kept, to fetch when shown', () => {
  const { c, loadSnapshot } = transcriptModel();
  loadSnapshot({
    messages: [{ role: 'user', content: [
      { type: 'text', text: 'look' },
      { type: 'image', mimeType: 'image/png', ref: 'ab12-300000' },
      { type: 'image', mimeType: 'image/svg+xml', ref: 'cd34-300000' },
    ] }],
    state: { isStreaming: false },
  });
  assert.deepEqual(c.items[0].images, [{ mimeType: 'image/png', ref: 'ab12-300000' }]);
});

// ---------------------------------------------------------------------------
// The polished client: bugs the audit found, and the motion that must be able to turn off.

// A DOM with what the screens use beyond FakeElement: a tree with parents, classes, data attributes, queries.
class Dom extends FakeElement {
  constructor(tag) { super(tag); this.dataset = {}; this.parent = null; this.value = ''; }
  get isConnected() { let n = this; while (n) { if (n.isRoot) return true; n = n.parent; } return false; }
  get children() { return this.childNodes.filter((n) => n instanceof FakeElement); }
  get classList() {
    const el = this;
    const names = () => String(el.className || '').split(' ').filter(Boolean);
    return {
      contains: (name) => names().includes(name),
      toggle(name, force) { const on = force ?? !names().includes(name); el.className = (on ? [...new Set([...names(), name])] : names().filter((x) => x !== name)).join(' '); return on; },
    };
  }
  append(...nodes) { super.append(...nodes); for (const n of nodes) if (n instanceof Dom) n.parent = this; }
  replaceChildren(...nodes) { for (const n of this.childNodes) if (n instanceof Dom) n.parent = null; super.replaceChildren(...nodes); for (const n of nodes) if (n instanceof Dom) n.parent = this; }
  remove() { if (this.parent) this.parent.childNodes = this.parent.childNodes.filter((n) => n !== this); this.parent = null; }
  before(...nodes) { const at = this.parent.childNodes.indexOf(this); this.parent.childNodes.splice(at, 0, ...nodes); for (const n of nodes) n.parent = this.parent; }
  insertBefore(node, reference) {
    if (node !== reference) {
      node.remove();
      if (reference) reference.before(node);
      else this.append(node);
    }
    return node;
  }
  replaceWith(node) { const at = this.parent.childNodes.indexOf(this); this.parent.childNodes[at] = node; node.parent = this.parent; this.parent = null; }
  getBoundingClientRect() { return this.bounds ?? { top: 0, bottom: 0, left: 0, right: 0, width: 0, height: 0 }; }
  closest() { return null; }
  contains(node) { return all(this).includes(node); }
  querySelector(sel) { return this.querySelectorAll(sel)[0] ?? null; }
  querySelectorAll(sel) {
    if (sel.startsWith('button')) { // the sheet's focusable elements
      return all(this).filter((n) => n !== this && (['BUTTON', 'INPUT', 'TEXTAREA', 'SELECT'].includes(n.tagName) || n.hasAttribute?.('href') || (n.hasAttribute?.('tabindex') && n.getAttribute('tabindex') !== '-1')));
    }
    if (sel.startsWith('[role=radio]')) return all(this).filter((n) => n.getAttribute?.('role') === 'radio');
    const classes = sel.replace(':scope > ', '').split('.').filter(Boolean);
    const pool = sel.startsWith(':scope > ') ? this.children : all(this).filter((n) => n !== this);
    return pool.filter((n) => classes.every((c) => String(n.className || '').split(' ').includes(c)));
  }
}
const hasClass = (n, cls) => String(n.className || n.getAttribute?.('class') || '').split(' ').includes(cls);
const textOf = (el) => el.textContent.replace(/\s+/g, ' ').trim();

// Mounts a screen in a page of its own; `t` undoes the globals.
function page(t, machines = [], route) {
  const root = new Dom('div');
  root.isRoot = true;
  const appEl = new Dom('div');
  appEl.className = 'app';
  appEl.isRoot = true;
  const sources = [];
  const leaves = []; // the screens to leave before the page goes
  globalThis.Node = FakeNode;
  const documentEvents = new Dom('document');
  globalThis.document = {
    createElement: (tag) => new Dom(tag),
    createElementNS: (_, tag) => new Dom(tag),
    querySelector: () => appEl,
    addEventListener: documentEvents.addEventListener.bind(documentEvents),
    removeEventListener(name, fn) { documentEvents.listeners[name] = documentEvents.listeners[name]?.filter((f) => f !== fn); },
    fire: documentEvents.fire.bind(documentEvents),
    activeElement: null,
    visibilityState: 'visible',
  };
  globalThis.location = { hash: '' };
  globalThis.ResizeObserver = class { observe() {} disconnect() {} };
  globalThis.requestAnimationFrame = (fn) => setImmediate(fn);
  globalThis.cancelAnimationFrame = () => {};
  globalThis.EventSource = class {
    constructor(url) { this.url = url; this.readyState = 1; this.l = {}; sources.push(this); }
    addEventListener(name, fn) { (this.l[name] ||= []).push(fn); }
    close() { this.readyState = 2; }
    fire(name, data) { for (const fn of this.l[name] || []) fn({ data: JSON.stringify(data) }); }
  };
  Object.assign(globalThis.EventSource, { OPEN: 1, CLOSED: 2 });
  const bar = new Dom('p');
  app.useShell(root, bar);
  app.useTexts(botCatalog);
  Object.assign(app.state, { machines, linked: true, tried: true, filter: null, latest: new Map(), openShown: false });
  t.mock.method(globalThis, 'fetch', route ?? (async (path, request) => answer({ ok: true, success: true, data: {}, session: 's9', _path: path, _body: request?.body })));
  t.after(() => {
    for (const leave of leaves) leave();
    for (const name of ['document', 'Node', 'location', 'ResizeObserver', 'requestAnimationFrame', 'cancelAnimationFrame', 'EventSource']) delete globalThis[name];
    app.useTexts(null);
    Object.assign(app.state, { machines: null, linked: false, tried: false });
  });
  return { root, appEl, bar, sources, leaves };
}
const studio = (sessions, extra = {}) => ({ id: 'm', name: 'studio', os: 'macos', host: true, status: 'connected', lastSeen: Date.now(), sessions, ...extra });

test('task-list boxes render as a tick inside their box, not as the composer’s box', () => {
  fakeDom();
  const rich = globalThis.document;
  const root = new FakeElement('div');
  root.append(...markdown('- [x] shipped\n- [ ] later'));
  delete globalThis.document; delete globalThis.Node;
  void rich;
  const boxes = all(root).filter((n) => String(n.className).split(' ').includes('cb'));
  assert.deepEqual(boxes.map((b) => b.className), ['cb on', 'cb']);
  assert.equal(byTag(boxes[0], 'SVG').length, 1, 'the done box holds its tick');
  assert.equal(boxes[1].childNodes.length, 0, 'the open box is empty');
  assert.equal(all(root).filter((n) => String(n.className).split(' ').includes('box')).length, 0, 'no class the composer’s .box rule would catch');
  assert.match(rule('.cb'), /display: grid/);
  assert.match(rule('.cb'), /place-items: center/);
});

test('a changed file’s diff never prints «null» and says when it was cut short', () => {
  fakeDom();
  const holder = new FakeElement('div');
  holder.replaceChildren(...app.diffNodes({ diff: '@@ -1 +1 @@\n-a\n+b' }));
  assert.ok(!holder.textContent.includes('null'));
  assert.equal(holder.childNodes.length, 1);
  holder.replaceChildren(...app.diffNodes({ diff: '@@ -1 +1 @@\n-a\n+b', truncated: true }));
  assert.match(holder.textContent, /cut short/);
  assert.ok(!holder.textContent.includes('null'));
  delete globalThis.document; delete globalThis.Node;
});

test('a card’s one line of text is plain words, not markdown', () => {
  assert.equal(app.plainLine('- Shipped phone access\n- more'), 'Shipped phone access');
  assert.equal(app.plainLine('## What **changed** in `app.css`'), 'What changed in app.css');
  assert.equal(app.plainLine('1. [the docs](https://x.y) are ready'), 'the docs are ready');
  assert.equal(app.plainLine('snake_case_name stays'), 'snake_case_name stays');
  assert.equal(app.plainLine(''), '');
});

test('an unreachable machine says Offline once, in its filter chip, with no notice row above the sections', (t) => {
  const { root, leaves } = page(t, [studio([]), { id: 'v', name: 'vps', status: 'unreachable', sessions: [] }, { id: 'w', name: 'wasp', status: 'unreachable', lastSeen: Date.now() - 60000, sessions: [] }]);
  leaves.push(app.inbox().leave);
  assert.equal(all(root).filter((n) => n.className === 'notice').length, 0, 'no notice row: the chip and the group say where it is');
  const chips = all(root).filter((n) => n.className === 'fb').map(textOf);
  assert.deepEqual(chips, ['All', 'studio', 'vps · Offline', 'wasp · Offline']);
  for (const line of chips.filter((chip) => /offline/i.test(chip))) assert.equal(line.match(/offline/gi).length, 1, line);
  assert.equal(all(root).filter((n) => /not reachable/i.test(textOf(n))).length, 0, 'the Inbox never says it twice');
});

test('the Inbox puts an unreachable machine’s sessions in Offline, dimmed and without a spinner', (t) => {
  const { root, leaves } = page(t, [studio([{ id: 'a', state: 'working', title: 'Alive', since: Date.now() }]),
    { id: 'v', name: 'vps', status: 'unreachable', lastSeen: Date.now(), sessions: [
      { id: 'b', state: 'working', title: 'Gone', since: Date.now() },
      { id: 'c', state: 'error', title: 'Failed', error: 'Build failed\nStack trace' },
      { id: 'd', state: 'error', title: 'Ended' },
    ] }]);
  leaves.push(app.inbox().leave);
  const cards = all(root).filter((n) => String(n.className).split(' ').includes('card'));
  const gone = cards.find((c) => textOf(c).includes('Gone'));
  assert.ok(gone.className.includes('offline') && gone.className.includes('off'));
  assert.equal(all(gone).filter((n) => hasClass(n, 'spin')).length, 0, 'no spinner on stale work');
  assert.equal(byTag(gone, 'USE')[0].getAttribute('href'), '#i-off');
  assert.doesNotMatch(textOf(ofClass(gone, 'session-activity')[0]), /Offline/, 'the group heading already names this state');
  const failed = cards.find((c) => textOf(c).includes('Failed'));
  assert.deepEqual(ofClass(failed, 'ca').map(textOf), ['Build failed']);
  assert.match(byTag(ofClass(failed, 'session-activity')[0], 'SMALL').map(textOf).join(' '), /^Last seen /);
  const ended = cards.find((c) => textOf(c).includes('Ended'));
  assert.deepEqual(ofClass(ended, 'ca').map(textOf), ['This session stopped with an error']);
  const alive = cards.find((c) => textOf(c).includes('Alive'));
  assert.equal(all(alive).filter((n) => hasClass(n, 'spin')).length, 1, 'live work keeps its spinner');
});

test('the Inbox labels hibernated sessions in the selected language without changing their link', (t) => {
  const { root, leaves } = page(t, [studio([
    { id: session(1), state: 'idle', title: 'Sleeping session', hibernated: true },
    { id: session(2), state: 'idle', title: 'Awake session' },
  ])]);
  const view = app.inbox();
  leaves.push(view.leave);
  const badgeOf = (id) => {
    const card = cardsOf(root).find((card) => card.getAttribute('href') === `#/s/m/${id}`);
    assert.ok(card, 'the session card keeps its usual link');
    return ofClass(card, 'st')[0] || ofClass(card, 'sr')[0];
  };
  assert.equal(textOf(badgeOf(session(1))), 'Asleep');
  assert.equal(badgeOf(session(1)).className, 'st');
  assert.equal(textOf(badgeOf(session(2))), 'Open');

  app.useTexts(JSON.parse(readFileSync(new URL('../../../core/locales/es.json', import.meta.url), 'utf8')));
  view.machines();
  assert.equal(textOf(badgeOf(session(1))), 'En reposo');
  assert.equal(textOf(badgeOf(session(2))), 'Abierta');
});

for (const [source, status, linked] of [
  ['machine', 'unreachable', true],
  ['host', 'connected', false],
]) {
  test(`the Inbox shows Offline instead of Asleep when the ${source} is unreachable`, (t) => {
    const { root, leaves } = page(t, [studio([
      { id: session(1), state: 'idle', title: 'Sleeping session', hibernated: true },
    ], { status })]);
    app.state.linked = linked;
    leaves.push(app.inbox().leave);
    const [card] = cardsOf(root);
    assert.match(textOf(card), /Offline/);
    assert.doesNotMatch(textOf(card), /Asleep/);
  });
}

test('when the host itself is gone working cards stop spinning and say Offline', (t) => {
  const { root, leaves } = page(t, [studio([{ id: 'a', state: 'working', title: 'Alive', since: Date.now() }, { id: 'c', state: 'waiting', title: 'Asks', since: Date.now() }])]);
  const view = app.inbox();
  leaves.push(view.leave);
  assert.equal(all(root).filter((n) => hasClass(n, 'spin')).length, 1);
  app.state.linked = false;
  view.machines();
  assert.equal(all(root).filter((n) => hasClass(n, 'spin')).length, 0, 'the spinner is gone');
  const alive = all(root).find((n) => String(n.className).includes('card') && textOf(n).includes('Alive'));
  assert.match(textOf(alive), /Offline/);
  const asks = all(root).find((n) => String(n.className).includes('card') && textOf(n).includes('Asks'));
  assert.equal(byTag(asks, 'USE')[0].getAttribute('href'), '#i-bell', 'the card still belongs to Needs you');
});

test('Inbox leads with the agent, stacks folder and machine, and only shows useful state details', (t) => {
  const now = Date.now();
  const cwd = '/fixture/project';
  const { root, leaves } = page(t, [studio([
    { id: 'waiting', cwd, title: 'Review changes', state: 'waiting', since: now },
    { id: 'failed', cwd, title: 'Build assets', state: 'error', error: 'Build failed\nPrivate trace', since: now },
    { id: 'working', cwd, title: 'Run tests', state: 'working', since: now },
    { id: 'idle', cwd, title: 'Plan release', state: 'idle', restored: true, since: now },
  ])]);
  leaves.push(app.inbox().leave);
  const rows = ofClass(root, 'session-row');
  assert.deepEqual(rows.map((row) => ofClass(row, 'ct')[0].textContent), ['Review changes', 'Build assets', 'Run tests', 'Plan release']);
  for (const row of rows) {
    const metadata = ofClass(row, 'session-context');
    assert.deepEqual(metadata.map(textOf), ['project', 'studio']);
    assert.equal(metadata[0].getAttribute('title'), cwd);
    assert.equal(byTag(row, 'TIME')[0].getAttribute('datetime'), new Date(now).toISOString());
    assert.deepEqual(ofClass(row, 'st'), [], 'a card does not repeat its section state');
  }
  assert.deepEqual(rows.map((row) => byTag(row, 'USE')[0].getAttribute('href')), ['#i-bell', '#i-error', '#i-spin', '#i-check']);
  assert.deepEqual(rows.map((row) => ofClass(row, 'ca').map(textOf)), [[], ['Build failed'], [], ['Restored after a restart']]);
});

// Boot the real hash router against the same DOM and stream fakes as the other screens.
async function phoneViews(t, language, request = (path) => {
  if (path === 'api/workspaces') return answer({ workspaces: [] });
  return assert.fail(`unexpected request: ${path}`);
}) {
  const env = page(t, [], request);
  // Nothing closes a booted page's streams: open, they wait for nothing.
  t.after(() => env.sources.forEach((s) => { if (s.readyState === 1) s.fire('open', {}); }));
  const listeners = {};
  const navigator = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { language } });
  globalThis.window = {
    innerWidth: 390, innerHeight: 760,
    addEventListener(name, fn) { listeners[name] = fn; },
    removeEventListener(name, fn) { if (listeners[name] === fn) delete listeners[name]; },
  };
  const stored = new Map();
  const storage = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: {
    getItem: (key) => stored.get(key) ?? null, setItem: (key, value) => stored.set(key, value), removeItem: (key) => stored.delete(key),
  } });
  t.after(() => {
    if (storage) Object.defineProperty(globalThis, 'localStorage', storage);
    else delete globalThis.localStorage;
  });
  globalThis.history = {
    state: null,
    pushState(state, _unused, href) { this.state = state; location.hash = href; },
    replaceState(state, _unused, href) { this.state = state; location.hash = href; },
  };
  const spanish = JSON.parse(readFileSync(new URL('../../../core/locales/es.json', import.meta.url), 'utf8'));
  document.getElementById = (id) => ({ screen: env.root, banner: env.bar,
    'bot-text': { textContent: JSON.stringify({ en: botCatalog, es: spanish }) } })[id];
  t.mock.method(globalThis, 'setInterval', () => 0);
  t.after(() => {
    delete globalThis.window;
    delete globalThis.history;
    if (navigator) Object.defineProperty(globalThis, 'navigator', navigator);
    else delete globalThis.navigator;
  });
  await import(`../app.js?phone-views=${language}`);
  function go(href) {
    assert.ok(href?.startsWith('#/'));
    history.state = null;
    location.hash = href;
    listeners.hashchange();
  }
  return { ...env, go, async follow(link) {
    assert.ok(link, 'a visible link leads to the destination');
    let prevented = false;
    await link.fire('click', { button: 0, preventDefault() { prevented = true; } });
    if (!prevented) go(link.getAttribute('href'));
  } };
}

test('Inbox activity supersedes the restored hint and remains visible alongside last seen when offline', async (t) => {
  const { root, sources, follow } = await phoneViews(t, 'en-x-inbox-activity');
  const machine = studio([{ id: 'restored', state: 'idle', restored: true, title: 'Review' }]);
  const row = () => linkByHref(root, '#/s/m/restored');
  sources[0].fire('machines', [machine]);
  await follow(row());
  sources[1].fire('snapshot', { messages: [{ role: 'assistant', content: [{ type: 'text', text: 'Finished review' }] }] });
  await settle();
  await follow(ofClass(root, 'back')[0]);
  assert.deepEqual(ofClass(row(), 'ca').map(textOf), ['Finished review']);
  sources[0].fire('machines', [{ ...machine, status: 'unreachable' }]);
  assert.deepEqual(ofClass(row(), 'ca').map(textOf), ['Finished review']);
  assert.match(byTag(ofClass(row(), 'session-activity')[0], 'SMALL').map(textOf).join(' '), /^Last seen /);
});

test('Inbox links expose localized status to assistive tech even without visible activity', async (t) => {
  const { root, sources } = await phoneViews(t, 'es-x-inbox-status');
  sources[0].fire('machines', [studio([{ id: 'waiting', state: 'waiting', title: 'Revisar' }])]);
  const row = linkByHref(root, '#/s/m/waiting');
  assert.deepEqual(ofClass(row, 'session-activity'), []);
  assert.deepEqual(ofClass(row, 'st'), []);
  const [status] = ofClass(row, 'sr');
  assert.equal(status?.textContent, 'Te necesita');
  assert.equal(status.getAttribute('aria-hidden'), null);
});

const sessionMachines = () => {
  const now = Date.now();
  return [studio([
    { id: 'a', cwd: '/work/shop', title: 'Approve design', state: 'waiting', since: now },
    { id: 'b', cwd: '/work/shop', title: 'Track orders', state: 'idle', since: now - 1000 },
    { id: 'c', cwd: '/other/shop', title: 'Fix receipt', state: 'error', error: 'Build failed', since: now - 2000 },
  ]), studio([
    { id: 'gone /?', cwd: '/work/shop', title: 'Remote inventory', state: 'working', since: now },
  ], { id: 'ssh://vps', name: 'vps', host: false, status: 'unreachable' })];
};
const sessionLinks = (root) => byTag(root, 'A').map((a) => a.getAttribute('href')).filter((href) => href?.startsWith('#/s/'));
const linkByHref = (root, href) => byTag(root, 'A').find((a) => a.getAttribute('href') === href);
const workspaceLinks = (root) => byTag(root, 'A').filter((a) => hasClass(a, 'space-row'));
const workspaceLink = (root, name) => workspaceLinks(root).find((a) => byTag(a, 'STRONG')[0]?.textContent === name);
const agentLinks = (root) => byTag(root, 'A').filter((a) => hasClass(a, 'workspace-agent'));
const agentName = (link) => ofClass(link, 'agent-name')[0]?.textContent;
const agentNames = (root) => agentLinks(root).map(agentName);
const agentRow = (root, name) => ofClass(root, 'workspace-agent-row').find((row) => agentName(agentLinks(row)[0]) === name);
const agentActions = (root, name) => buttonNamed(agentRow(root, name), `Actions for ${name}`);
const currentAgent = (root) => agentLinks(root).find((link) => link.getAttribute('aria-current') === 'true');

async function searchSessions(root, text) {
  const field = byTag(root, 'INPUT').find((el) => el.getAttribute('type') === 'search');
  assert.ok(field, 'a search field is available');
  field.value = text;
  await field.fire('input');
}

test('phone views: one Sections landmark in Spanish routes to every original page and Spaces', async (t) => {
  const { root, sources, follow } = await phoneViews(t, 'es');
  sources[0].fire('machines', []);
  const sections = () => byTag(root, 'NAV').find((nav) => nav.getAttribute('aria-label') === 'Secciones');
  const heading = () => textOf(byTag(root, 'H1')[0]);
  const expected = [['#/', 'Bandeja'], ['#/spaces', 'Espacios'], ['#/all-bots', 'Bots'],
    ['#/machines', 'Máquinas'], ['#/stats', 'Uso'], ['#/settings', 'Ajustes']];
  const checkMenu = (active, title) => {
    assert.ok(sections(), 'the original Sections landmark exists');
    const links = byTag(sections(), 'A');
    const label = (a) => ofClass(a, 'tab-label').find((node) => !node.hidden)?.textContent;
    assert.deepEqual(links.map((a) => [a.getAttribute('href'), label(a)]), expected);
    const icons = ['inbox', 'folder', 'agents', 'server', 'chart', 'gear'];
    assert.deepEqual(links.map((a) => byTag(a, 'USE')[0]?.getAttribute('href')), icons.map((name) => `#i-${name}`));
    assert.equal(byTag(root, 'MAIN')[0].children.at(-1), sections(), 'the menu follows the scroll area');
    assert.equal(byTag(root, 'NAV').length, 1);
    assert.equal(byTag(root, 'A').filter((a) => a.getAttribute('href') === '#/').length, 1);
    assert.deepEqual(links.filter((a) => a.getAttribute('aria-current') === 'page').map((a) => a.getAttribute('href')), [active]);
    assert.equal(byTag(root, 'HEADER').flatMap((bar) => byTag(bar, 'A')).find((a) => textOf(a) === 'Nueva sesión')?.getAttribute('href'), '#/machines');
    assert.equal(root.getAttribute('lang'), 'es');
    assert.equal(heading(), title);
  };
  checkMenu('#/', 'Bandeja');
  assert.equal(buttonNamed(root, 'Nuevo espacio'), undefined);
  await follow(linkByHref(sections(), '#/spaces'));
  checkMenu('#/spaces', 'Espacios');
  const [headingRow] = ofClass(root, 'spaces-heading');
  const create = buttonNamed(root, 'Nuevo espacio');
  assert.ok(headingRow, 'Spaces puts creation on the heading row');
  assert.deepEqual(headingRow.children, [byTag(root, 'H1')[0], create]);
  assert.equal(create.textContent, '');
  assert.equal(create.getAttribute('aria-label'), 'Nuevo espacio');
  assert.equal(create.getAttribute('title'), 'Nuevo espacio');
  assert.equal(create.getAttribute('aria-haspopup'), 'dialog');
  assert.equal(byTag(create, 'USE')[0].getAttribute('href'), '#i-plus');
  assert.ok(hasClass(create, 'iconbtn'), 'the plus keeps the full icon-button target');
  assert.equal(all(root).find((node) => node.getAttribute?.('id') === create.getAttribute('aria-describedby')).getAttribute('role'), 'status');
  await follow(linkByHref(sections(), '#/'));
  checkMenu('#/', 'Bandeja');
  for (const [href, title] of [['#/all-bots', 'Bots'], ['#/machines', 'Machines'], ['#/stats', 'Stats'], ['#/settings', 'Settings']]) {
    await follow(linkByHref(sections(), href));
    assert.equal(heading(), title);
    await follow(ofClass(root, 'back')[0]);
    checkMenu('#/', 'Bandeja');
  }
});

test('phone views: the compact menu has six columns below the scroll area, inside the shell safe area', () => {
  assert.match(rule('.session-menu'), /grid-template-columns: repeat\(6, minmax\(0, 1fr\)\)/);
  assert.match(css, /@media \(min-width: 42rem\)\s*\{[^]*?\.session-menu\s*\{\s*order: -1/);
  assert.match(rule('.session-menu a'), /flex-direction: column/);
  assert.match(rule('.session-menu a'), /white-space: normal/);
  assert.match(rule('.session-menu a'), /overflow: visible/);
  assert.match(rule('.seg'), /flex: none/);
  assert.match(rule('.seg a'), /min-height: 44px/);
  assert.match(rule('.app'), /env\(safe-area-inset-bottom\)/);
  assert.match(rule('.scroll'), /overflow-y: auto/);
  assert.match(rule('.session-menu .tab-icon > svg'), /width: 1.25rem/);
  assert.match(rule('.spaces-heading'), /grid-template-columns: minmax\(0, 1fr\) 44px/);
  assert.match(rule('.workspace-agent-row'), /grid-template-columns: minmax\(0, 1fr\) 44px/);
  assert.match(rule('.workspace-agent'), /grid-template-columns: auto minmax\(0, 1fr\) auto/);
  assert.match(rule('.workspace-detail > .navbar'), /grid-template-columns: 44px minmax\(0, 1fr\) 44px/);
});

test('phone views: empty and live workspace detail each keep the same six Sections destinations', async (t) => {
  const saved = { name: 'JefCom', root: '/fixture/jefcom', color: 'teal' };
  const { root, sources, go, follow } = await phoneViews(t, 'es-MX', (path) => {
    if (path === 'api/workspaces') return answer({ workspaces: [saved] });
    return assert.fail(`unexpected request: ${path}`);
  });
  const heading = () => textOf(byTag(root, 'H1')[0]);
  const destinations = [
    ['#/', 'Bandeja', 'Bandeja'], ['#/spaces', 'Espacios', 'Espacios'], ['#/all-bots', 'Bots', 'Bots'],
    ['#/machines', 'Máquinas', 'Machines'], ['#/stats', 'Uso', 'Stats'], ['#/settings', 'Ajustes', 'Settings'],
  ];
  const checkSections = () => {
    const navs = byTag(root, 'NAV').filter((nav) => !nav.hidden);
    assert.deepEqual(navs.map((nav) => nav.getAttribute('aria-label')), ['Secciones']);
    const menu = navs.at(-1);
    const content = byTag(root, 'MAIN')[0];
    assert.equal(content.children.at(-1), menu, 'the menu follows either body, not inside its scroll area');
    const links = byTag(menu, 'A');
    assert.deepEqual(links.map((link) => [link.getAttribute('href'), ofClass(link, 'tab-label')[0]?.textContent]),
      destinations.map(([href, label]) => [href, label]));
    assert.deepEqual(links.filter((link) => link.getAttribute('aria-current') === 'page').map((link) => link.getAttribute('href')),
      ['#/spaces']);
    return menu;
  };

  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, saved.name));
  await nextTurn();
  assert.equal(heading(), saved.name);
  assert.match(root.textContent, /Aún no hay agentes/);
  const detail = location.hash;
  await follow(linkByHref(checkSections(), '#/spaces'));
  assert.equal(heading(), 'Espacios');
  go(detail);
  await nextTurn();
  sources[0].fire('machines', [studio([{ id: 'a', cwd: saved.root, title: 'Agent', state: 'waiting' }])]);
  for (const [href, , title] of destinations) {
    const menu = checkSections();
    assert.equal(sources.length, 1, 'detail only subscribes to the machine list');
    assert.equal(ofClass(linkByHref(menu, '#/'), 'ct')[0].textContent, '1');
    assert.ok(!byTag(root, 'FORM').some((form) => hasClass(form, 'composer')));
    await follow(linkByHref(menu, href));
    assert.equal(heading(), title);
    assert.equal(sources[0].readyState, 1, 'navigation leaves the machine feed running');
    go(detail);
    await nextTurn();
  }
});

test('phone views: the workspace list keeps known rows on partial feeds, not after confirmed removal', async (t) => {
  const { root, sources, go, follow } = await phoneViews(t, 'en-US-x-live');
  const cwd = '/fixture/workspace';
  const first = { id: 'a', cwd, title: 'First', state: 'idle' };
  const second = { id: 'b', cwd, title: 'Second', state: 'idle' };
  const feed = (sessions, sessionsKnown = true) => sources[0].fire('machines', [studio(sessions, { sessionsKnown })]);
  feed([first, second]);
  go('#/spaces');
  await follow(workspaceLink(root, 'workspace'));
  await nextTurn();
  const detail = location.hash;
  const order = () => agentNames(root).sort();
  assert.deepEqual(order(), ['First', 'Second']);
  feed([first], false);
  assert.deepEqual(order(), ['First', 'Second']);
  assert.match(root.textContent, /The agent list may be incomplete/);
  await agentActions(root, 'Second').click();
  assert.equal(workspaceItem(root, 'Stop agent…').getAttribute('aria-disabled'), 'true');
  await workspaceItem(root, 'Stop agent…').click();
  feed([first]);
  assert.equal(workspaceMenu(root), undefined);
  assert.deepEqual(order(), ['First']);
  assert.doesNotMatch(root.textContent, /The agent list may be incomplete/);

  feed([]);
  assert.equal(location.hash, detail);
  assert.deepEqual(agentLinks(root), []);
  assert.match(root.textContent, /No agents yet/);
  assert.ok(buttonNamed(root, 'Add agent'));
  feed([], false);
  assert.doesNotMatch(root.textContent, /No agents yet/);
  assert.match(root.textContent, /Agent list unavailable/);
  assert.equal(sources.length, 1);
});

test('phone views: every workspace row opens its canonical conversation and Back restores the exact workspace and row', async (t) => {
  const writes = [];
  const { root, sources, go, follow } = await phoneViews(t, 'en-CA', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [] });
    writes.push([path, JSON.parse(options.body)]);
    return answer({ ok: true });
  });
  const machines = sessionMachines();
  sources[0].fire('machines', machines);
  await follow(linkByHref(root, '#/spaces'));
  assert.deepEqual(sessionLinks(root), []);
  await follow(workspaceLinks(root)[0]);
  const workspace = location.hash;
  const back = () => ofClass(root, 'back')[0];
  const status = (name) => ofClass(agentRow(root, name), 'st').map(textOf);
  assert.equal(textOf(byTag(root, 'H1')[0]), 'shop');
  assert.deepEqual(agentNames(root), ['Approve design', 'Track orders']);
  assert.deepEqual(sessionLinks(root), ['#/s/m/a', '#/s/m/b']);
  assert.deepEqual(status('Approve design'), ['Needs you']);
  assert.deepEqual(status('Track orders'), ['Open']);
  assert.deepEqual(ofClass(root, 'workspace-card'), []);
  assert.deepEqual(ofClass(root, 'workspace-tabs'), []);
  assert.equal(byTag(root, 'TEXTAREA').length, 0);
  assert.equal(back().getAttribute('href'), '#/spaces');
  assert.equal(back().getAttribute('aria-label'), 'Back to Spaces');

  const [a, b] = machines[0].sessions;
  sources[0].fire('machines', [{ ...machines[0], sessions: [a, { ...b, state: 'working' }] }, machines[1]]);
  assert.deepEqual(status('Track orders'), ['Working']);
  assert.equal(sources.length, 1, 'detail stays lightweight even as the feed updates');
  const open = linkByHref(root, '#/s/m/b');
  assert.equal(open.getAttribute('aria-label'), 'Open Track orders');
  assert.equal(open.textContent.endsWith('Open'), false, 'the chevron has no visible Open label');
  const [tile] = ofClass(open, 'agent-tile');
  assert.ok(tile, 'each conversation has a decorative bot tile');
  assert.equal(byTag(tile, 'USE')[0].getAttribute('href'), '#i-bot');
  assert.equal(tile.getAttribute('aria-hidden'), 'true');
  assert.equal(byTag(open, 'USE').at(-1).getAttribute('href'), '#i-chev');
  assert.deepEqual(agentRow(root, 'Track orders').children, [open, agentActions(root, 'Track orders')]);
  await open.fire('click', { button: 0, ctrlKey: true, preventDefault: () => assert.fail('opening a new tab stays native') });
  assert.equal(location.hash, workspace);
  await follow(open);
  assert.equal(location.hash, '#/s/m/b');
  const stream = sources.at(-1);
  assert.equal(stream.url, 'api/session?machine=m&session=b');
  assert.ok(byTag(root, 'TEXTAREA')[0], 'only the conversation has a composer');
  sources[0].fire('machines', [{ ...machines[0], sessions: [a, { ...b, state: 'waiting' }] }, machines[1]]);
  const feedWithoutB = (sessionsKnown) => sources[0].fire('machines', [{ ...machines[0], sessions: [a], sessionsKnown }, machines[1]]);
  feedWithoutB(false);
  const rowHref = `${workspace}/b`;
  assert.equal(back().getAttribute('href'), rowHref);
  await follow(back());
  await nextTurn();
  assert.equal(stream.readyState, EventSource.CLOSED);
  assert.equal(location.hash, rowHref);
  assert.deepEqual(agentNames(root).sort(), ['Approve design', 'Track orders']);
  assert.equal(currentAgent(root), linkByHref(root, '#/s/m/b'));
  assert.equal(document.activeElement, currentAgent(root));
  assert.deepEqual(status('Track orders'), ['Needs you'], 'the returned row remembers the most recent status');
  assert.equal(sources.length, 2, 'Back does not reopen the viewer');

  await follow(linkByHref(root, '#/s/m/b'));
  feedWithoutB(true);
  feedWithoutB(false);
  await follow(back());
  await nextTurn();
  assert.deepEqual(agentNames(root), ['Approve design'], 'a later partial feed cannot revive a confirmed removal');
  assert.equal(currentAgent(root), undefined);
  assert.equal(sources.length, 3, 'only explicit Open starts a viewer');
  await follow(back());
  assert.equal(textOf(byTag(root, 'H1')[0]), 'Spaces');
  go('#/s/m/b');
  assert.equal(back().getAttribute('href'), '#/');
  assert.equal(back().getAttribute('aria-label'), 'Back to Inbox');
  await follow(back());
  assert.equal(textOf(byTag(root, 'H1')[0]), 'Inbox');
  assert.equal(sources[0].readyState, 1);
  assert.deepEqual(writes, []);
});

test('phone views: closing from a conversation returns to the workspace root even if the feed removed the tab first', async (t) => {
  const writes = [];
  let finish;
  const closing = new Promise((resolve) => { finish = resolve; });
  const { root, appEl, sources, go, follow } = await phoneViews(t, 'en-CA-x-close-workspace', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [] });
    writes.push([path, options.method, JSON.parse(options.body)]);
    return closing;
  });
  const machines = sessionMachines();
  sources[0].fire('machines', machines);
  go('#/spaces');
  await follow(workspaceLinks(root)[0]);
  const workspace = location.hash;
  await follow(linkByHref(root, '#/s/m/b'));
  await buttonNamed(root, 'Details: machine, folder, model').click();
  await buttonNamed(appEl, 'Close this session…').click();
  assert.deepEqual(writes, []);
  const confirmed = buttonNamed(appEl, 'Close session').click();
  assert.deepEqual(writes, [['api/close', 'POST', { machine: 'm', session: 'b' }]]);
  sources[0].fire('machines', [{ ...machines[0], sessions: [machines[0].sessions[0]], sessionsKnown: true }, machines[1]]);
  assert.equal(location.hash, '#/s/m/b', 'stay in the conversation until the close is acknowledged');
  finish(answer({ ok: true }));
  await confirmed;
  assert.equal(location.hash, workspace);
  go(location.hash);
  assert.deepEqual(agentNames(root), ['Approve design']);
  assert.equal(currentAgent(root), undefined);
  assert.equal(sources.length, 2);
  assert.equal(sources[1].readyState, EventSource.CLOSED);
});

test('phone views: workspace and session names are rendered as text, not markup', async (t) => {
  const { root, sources, follow } = await phoneViews(t, 'en-GB');
  const folder = '<mark data-space="demo">';
  const title = '<em data-session="demo">Draft</em>';
  sources[0].fire('machines', [studio([{ id: 'demo', cwd: `/work/${folder}`, title, state: 'idle' }])]);
  const href = '#/s/m/demo';
  const row = linkByHref(root, href);
  assert.equal(ofClass(row, 'ct')[0].textContent, title);
  assert.match(row.textContent, /<em data-session="demo">Draft<\/em>/);
  assert.equal(byTag(row, 'MARK').length + byTag(row, 'EM').length, 0);
  await follow(linkByHref(root, '#/spaces'));
  const [space] = workspaceLinks(root);
  assert.equal(byTag(space, 'STRONG')[0].textContent, folder);
  assert.equal(byTag(space, 'MARK').length, 0);
  assert.deepEqual(sessionLinks(root), []);
  await follow(space);
  assert.equal(byTag(root, 'H1')[0].textContent, folder);
  assert.deepEqual(agentNames(root), [title]);
  assert.equal(byTag(root, 'EM').length, 0);
});

test('phone views: Inbox searches folders and titles, keeps state groups, and opens the encoded session', async (t) => {
  const { root, sources, go } = await phoneViews(t, 'en');
  const machines = sessionMachines();
  sources[0].fire('machines', machines);
  assert.deepEqual(heads(root), [['Needs you', '1'], ['Error', '1'], ['Offline', '1'], ['Open', '1']]);
  const openButton = () => byTag(root, 'BUTTON').find((el) => el.getAttribute('aria-controls') === 'group-open');
  const openList = () => byTag(root, 'UL').find((el) => el.getAttribute('id') === 'group-open');
  assert.equal(openList().hidden, false);
  await openButton().click();
  assert.equal(openButton().getAttribute('aria-expanded'), 'false');
  assert.equal(openList().hidden, true);
  await searchSessions(root, '  /work/SHOP  ');
  assert.equal(openList().hidden, false);
  assert.deepEqual(heads(root), [['Needs you', '1'], ['Offline', '1'], ['Open', '1']]);
  const remote = '#/s/ssh%3A%2F%2Fvps/gone%20%2F%3F';
  assert.deepEqual(sessionLinks(root), ['#/s/m/a', remote, '#/s/m/b']);
  await searchSessions(root, 'TRACK orders');
  assert.deepEqual(heads(root), [['Open', '1']]);
  assert.deepEqual(sessionLinks(root), ['#/s/m/b']);
  await searchSessions(root, 'no match');
  assert.deepEqual(sessionLinks(root), []);
  assert.equal(byTag(root, 'P').map(textOf).find((text) => text.startsWith('No matches')), 'No matches. Clear the search to see all sessions.');
  await searchSessions(root, '');
  assert.deepEqual(heads(root), [['Needs you', '1'], ['Error', '1'], ['Offline', '1'], ['Open', '1']]);
  assert.deepEqual(sessionLinks(root), ['#/s/m/a', '#/s/m/c', remote, '#/s/m/b']);
  assert.equal(openList().hidden, true, 'clearing search restores the folded Open group');
  go(linkByHref(root, '#/s/m/a').getAttribute('href'));
  assert.equal(sources.at(-1).url, 'api/session?machine=m&session=a');
});

test('phone views: Spaces groups by exact folder and machine, and searches within its machine filter', async (t) => {
  const { root, sources, go, follow } = await phoneViews(t, 'en-US');
  sources[0].fire('machines', sessionMachines());
  go('#/spaces');
  const folders = () => workspaceLinks(root).map((row) => [
    byTag(row, 'STRONG')[0].textContent, ofClass(row, 'space-path')[0]?.textContent,
    ofClass(row, 'space-count')[0]?.getAttribute('aria-label'),
  ]);
  const remote = '#/s/ssh%3A%2F%2Fvps/gone%20%2F%3F';
  const allFolders = [
    ['shop', '/work/shop', '2 sessions'],
    ['shop', '/other/shop', '1 session'],
    ['shop', undefined, '1 session'],
  ];
  assert.deepEqual(folders(), allFolders);
  assert.deepEqual(sessionLinks(root), []);
  await searchSessions(root, 'FIX receipt');
  assert.deepEqual(folders(), [['shop', undefined, '1 session']]);
  await searchSessions(root, 'shop');
  assert.deepEqual(folders(), allFolders);
  await searchSessions(root, 'absent');
  assert.deepEqual(folders(), []);
  assert.equal(byTag(root, 'P').map(textOf).find((text) => text.startsWith('No matches')), 'No matches. Clear the search to see all spaces.');
  await searchSessions(root, '');
  await buttonNamed(root, 'vps · Offline').click();
  assert.deepEqual(folders(), [allFolders[2]]);
  const checkGlobalBadge = () => {
    const tab = linkByHref(root, '#/');
    const [badge] = ofClass(tab, 'ct');
    assert.equal(badge.hidden, false, 'machine selection does not hide the global Inbox badge');
    assert.equal(badge.textContent, '1');
    assert.equal(tab.getAttribute('aria-label'), 'Inbox, 1 needs you');
  };
  checkGlobalBadge();
  go(linkByHref(root, '#/').getAttribute('href'));
  assert.equal(buttonNamed(root, 'vps · Offline').getAttribute('aria-pressed'), 'true');
  assert.deepEqual(sessionLinks(root), [remote]);
  checkGlobalBadge();
  go(linkByHref(root, '#/spaces').getAttribute('href'));
  assert.deepEqual(folders(), [allFolders[2]]);
  await buttonNamed(root, 'All').click();
  assert.deepEqual(folders(), allFolders);
  await follow(workspaceLinks(root).at(-1));
  assert.deepEqual(agentNames(root), ['Remote inventory']);
  const row = agentRow(root, 'Remote inventory');
  assert.deepEqual(ofClass(row, 'st').map(textOf), ['Offline']);
  assert.equal(ofClass(row, 'spin').length, 0);
  assert.equal(buttonNamed(root, 'Add agent').disabled, true);
  assert.ok(linkByHref(root, '#/s/ssh%3A%2F%2Fvps/gone%20%2F%3F'));
  assert.equal(sources.length, 1);
});

const spaceRows = (root) => ofClass(root, 'space-row').map((row) => ({
  name: byTag(row, 'STRONG')[0]?.textContent,
  path: ofClass(row, 'space-path')[0]?.textContent,
  initial: ofClass(row, 'project-icon')[0]?.textContent,
  color: ofClass(row, 'project-icon')[0]?.getAttribute('data-color'),
  count: ofClass(row, 'space-count')[0]?.textContent,
}));
const summaryOf = (root) => textOf(ofClass(root, 'session-summary')[0]);
const nextTurn = () => new Promise(setImmediate);

test('Spaces reads the saved host catalog, keeps its order and aliases, and filters exact working directories', async (t) => {
  const colors = ['accent', 'info', 'teal', 'success', 'champagne', 'warning', 'danger', 'purple'];
  const saved = colors.map((color, i) => ({ root: `/fixture/${i}`, name: `Demo ${i}`, color }));
  saved[1].name = '<em>Sample</em>';
  const requests = [];
  const { root, sources, go } = await phoneViews(t, 'en-AU', async (path, request) => {
    requests.push([path, request?.method ?? 'GET']);
    return answer({ workspaces: saved });
  });
  assert.deepEqual(requests, [], 'Inbox does not read the catalog');
  go('#/spaces');
  await nextTurn();
  assert.deepEqual(requests, [['api/workspaces', 'GET']]);
  assert.deepEqual(spaceRows(root).map(({ name, color, count }) => [name, color, count]),
    saved.map(({ name, color }) => [name, color, '—']), 'rows are visible before sessions are known, without claiming zero');
  assert.equal(byTag(root, 'EM').length, 0, 'an alias is text');

  const local = studio([{ id: 'exact', cwd: '/fixture/1', title: 'Run report', state: 'waiting' },
    { id: 'nested', cwd: '/fixture/1/tool', title: 'Update fixture', state: 'idle' }], { sessionsKnown: true });
  const remote = { ...studio([{ id: 'remote', cwd: '/fixture/1', title: 'Read report', state: 'idle' }]),
    id: 'remote', host: 'true', name: 'Remote' };
  for (const readiness of [undefined, false, true]) {
    sources[0].fire('machines', [{ ...local, sessionsKnown: readiness, sessions: [] }]);
    assert.ok(spaceRows(root).every(({ count }) => count === (readiness ? '0' : '—')));
    assert.equal(summaryOf(root), readiness ? '8 spaces · 0 sessions' : '8 spaces');
  }
  sources[0].fire('machines', [{ ...local, sessionsKnown: undefined }, remote]);
  assert.equal(spaceRows(root)[0].count, '0', 'a nonempty live list establishes the count on older feeds');
  sources[0].fire('machines', [local, remote]);
  assert.deepEqual(requests, [['api/workspaces', 'GET']], 'stream updates do not read the catalog again');
  const rows = spaceRows(root);
  assert.deepEqual(rows.map(({ name }) => name), [...saved.map(({ name }) => name), 'tool', '1']);
  assert.deepEqual(rows.map(({ count }) => count), ['0', '1', '0', '0', '0', '0', '0', '0', '1', '1']);
  assert.deepEqual(rows.slice(0, 8).map(({ color }) => color), colors);
  assert.equal(rows[0].initial, 'D');
  assert.ok(rows.every(({ path }) => path === undefined), 'unique labels do not need full paths');
  assert.deepEqual(sessionLinks(root), [], 'Spaces contains no inline agents');
  assert.equal(summaryOf(root), '10 spaces · 3 sessions');
  await searchSessions(root, 'demo 0');
  assert.deepEqual(spaceRows(root).map(({ name, count }) => [name, count]), [['Demo 0', '0']]);
  assert.equal(summaryOf(root), '1 space · 0 sessions');
  await searchSessions(root, 'UPDATE fixture');
  assert.deepEqual(spaceRows(root).map(({ name }) => name), ['tool']);
  assert.equal(summaryOf(root), '1 space · 1 session');
  await searchSessions(root, 'sample');
  assert.deepEqual(spaceRows(root).map(({ name }) => name), ['<em>Sample</em>']);
  await buttonNamed(root, 'Remote').click();
  assert.deepEqual(spaceRows(root), []);
  assert.equal(summaryOf(root), '0 spaces · 0 sessions');
  assert.equal(linkByHref(root, '#/').getAttribute('aria-label'), 'Inbox, 1 needs you');
  await searchSessions(root, '');
  assert.deepEqual(spaceRows(root).map(({ name }) => name), ['1']);
  await buttonNamed(root, 'studio').click();
  assert.deepEqual(spaceRows(root).map(({ name }) => name), [...saved.map(({ name }) => name), 'tool']);
  assert.equal(summaryOf(root), '9 spaces · 2 sessions');
  sources[0].fire('machines', [{ ...local, status: 'unreachable', sessions: [] }, remote]);
  assert.ok(spaceRows(root).every(({ count }) => count === '—'), 'the last snapshot cannot establish a live zero');
});

test('same-root aliases open their exact host agents inline, and the index totals them once', async (t) => {
  const sharedRoot = '/fixture/shared';
  const saved = [
    { root: sharedRoot, name: 'Red team', color: 'danger' },
    { root: '/fixture/other', name: 'Other', color: 'info' },
    { root: sharedRoot, name: 'Blue team', color: 'teal' },
  ];
  const writes = [];
  const { root, sources, go, follow } = await phoneViews(t, 'en-NZ', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: saved });
    assert.equal(path, 'api/open');
    writes.push([options.method, JSON.parse(options.body)]);
    return answer({ session: 'added' });
  });
  const host = (sessions) => studio(sessions, { sessionsKnown: true });
  const local = { id: 'live', cwd: sharedRoot, title: 'Draft memo', state: 'idle' };
  const nested = { ...local, id: 'nested', cwd: sharedRoot + '/nested', title: 'Nested agent' };
  const remote = studio([{ ...local, title: 'Remote agent' }], { id: 'ssh://vps', host: false, name: 'Remote' });
  sources[0].fire('machines', [host([local, nested]), remote]);
  go('#/spaces');
  await nextTurn();

  const rows = () => spaceRows(root).map(({ name, color, count }) => [name, color, count]);
  const red = ['Red team', 'danger', '1'];
  const blue = ['Blue team', 'teal', '1'];
  const other = ['Other', 'info', '0'];
  assert.deepEqual(rows(), [red, other, blue, ['nested', null, '1'], ['shared', null, '1']]);
  assert.deepEqual(spaceRows(root).slice(0, 3).map(({ path }) => path), [sharedRoot, undefined, sharedRoot]);
  assert.equal(summaryOf(root), '5 spaces · 3 sessions');
  assert.deepEqual(sessionLinks(root), []);
  assert.equal(ofClass(workspaceLink(root, 'Blue team'), 'space-count')[0].getAttribute('aria-label'), '1 session in this folder');

  for (const [search, visible, summary] of [
    ['Red team', [red], '1 space · 1 session'],
    ['Blue team', [blue], '1 space · 1 session'],
    ['Draft memo', [red, blue], '2 spaces · 1 session'],
  ]) {
    await searchSessions(root, search);
    assert.deepEqual(rows(), visible);
    assert.equal(summaryOf(root), summary);
  }
  for (const name of ['Red team', 'Blue team']) {
    await follow(workspaceLink(root, name));
    await nextTurn();
    assert.equal(textOf(byTag(root, 'H1')[0]), name);
    assert.deepEqual(agentNames(root), ['Draft memo']);
    assert.deepEqual(sessionLinks(root), ['#/s/m/live']);
    assert.ok(!buttonNamed(root, 'Add agent').disabled);
    await follow(linkByHref(root, '#/s/m/live'));
    await follow(ofClass(root, 'back')[0]);
    await nextTurn();
    assert.equal(textOf(byTag(root, 'H1')[0]), name);
    await follow(ofClass(root, 'back')[0]);
    await nextTurn();
  }
  await follow(workspaceLink(root, 'Blue team'));
  await nextTurn();
  await chooseWorkspaceAgent(root);
  assert.deepEqual(writes, [['POST', { machine: 'm', cwd: sharedRoot }]]);
  assert.deepEqual(sessionLinks(root).sort(), ['#/s/m/added', '#/s/m/live']);
  sources[0].fire('machines', [host([local, { ...local, id: 'added', title: 'Added agent' }])]);
  go('#/spaces');
  await nextTurn();
  sources[0].fire('machines', [host([])]);
  assert.deepEqual(rows(), [[red[0], red[1], '0'], other, [blue[0], blue[1], '0']]);
  assert.equal(summaryOf(root), '3 spaces · 0 sessions');
  await follow(workspaceLink(root, 'Red team'));
  await nextTurn();
  assert.match(root.textContent, /No agents yet/);
  assert.ok(!buttonNamed(root, 'Add agent').disabled);
});

test('a workspace saved through a symlink counts, lists and keeps the sessions of its real folder', async (t) => {
  const saved = [
    { root: '/link/shop', cwd: '/real/shop', name: 'Shop', color: 'teal' },
    { root: '/real/shop', name: 'Same folder', color: 'info' },
  ];
  const writes = [];
  const { root, sources, go, follow } = await phoneViews(t, 'en-x-symlink', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: saved });
    assert.equal(path, 'api/open');
    writes.push(JSON.parse(options.body));
    return answer({ session: 'added' });
  });
  const live = { id: 'live', cwd: '/real/shop', title: 'Draft memo', state: 'idle' };
  const host = (sessions) => studio(sessions, { sessionsKnown: true });
  sources[0].fire('machines', [host([live])]);
  go('#/spaces');
  await nextTurn();
  assert.deepEqual(spaceRows(root).map(({ name, path, count }) => [name, path, count]),
    [['Shop', '/link/shop', '1'], ['Same folder', '/real/shop', '1']]);
  assert.equal(summaryOf(root), '2 spaces · 1 session');
  await follow(workspaceLink(root, 'Shop'));
  await nextTurn();
  assert.deepEqual(agentNames(root), ['Draft memo']);
  await agentActions(root, 'Draft memo').click();
  assert.equal(workspaceItem(root, 'Stop agent…').getAttribute('aria-disabled'), null);
  await workspaceMenu(root).fire('keydown', { key: 'Escape' });
  await chooseWorkspaceAgent(root);
  assert.deepEqual(writes, [{ machine: 'm', cwd: '/link/shop' }]);
  await nextTurn();
  assert.equal(agentLinks(root).length, 2);
  sources[0].fire('machines', [host([live, { ...live, id: 'added', title: 'Added agent' }])]);
  assert.deepEqual(agentNames(root).sort(), ['Added agent', 'Draft memo']);
});

test('Spaces keeps sessions while the saved catalog is pending or incomplete and never displays server error details', async (t) => {
  let finish;
  const pending = new Promise((resolve) => { finish = resolve; });
  const responses = [pending, answer({ error: 'private detail' }, 503), answer({ workspaces: 'private detail' })];
  const { root, sources, go } = await phoneViews(t, 'es-ES', () => responses.shift());
  sources[0].fire('machines', sessionMachines());
  go('#/spaces');
  assert.ok(byTag(root, 'P').some((p) => textOf(p) === 'Cargando los espacios guardados…'));
  assert.deepEqual(spaceRows(root).map(({ count }) => count).filter((count) => count !== '—'), ['2', '1', '1']);
  assert.deepEqual(sessionLinks(root), []);
  finish(answer({ workspaces: [{ root: '/fixture/empty', name: 'Example', color: 'teal' },
    null, { root: '/fixture/invalid', name: 'private detail', color: 'transparent' }] }));
  await nextTurn();
  assert.ok(byTag(root, 'P').some((p) => textOf(p) === 'No se pudieron cargar todos los espacios guardados. Se muestran los espacios y las sesiones disponibles.'));
  assert.equal(spaceRows(root)[0].name, 'Example');
  assert.doesNotMatch(root.textContent, /private detail/);
  assert.deepEqual(spaceRows(root).map(({ count }) => count), ['0', '2', '1', '1']);
  assert.deepEqual(sessionLinks(root), []);
  await buttonNamed(root, 'vps · Sin conexión').click();
  assert.doesNotMatch(root.textContent, /espacios guardados/);
  for (let i = 0; i < 2; i++) {
    go('#/');
    await buttonNamed(root, 'Todas').click();
    go('#/spaces');
    await nextTurn();
    assert.ok(byTag(root, 'P').some((p) => textOf(p) === 'No se pudieron cargar los espacios guardados. Se muestran los espacios de las sesiones disponibles.'));
    assert.doesNotMatch(root.textContent, /private detail|Example/);
    assert.deepEqual(spaceRows(root).map(({ count }) => count).filter((count) => count !== '—'), ['2', '1', '1']);
    assert.deepEqual(sessionLinks(root), []);
  }
});

const workspaceMenu = (root) => all(root).find((el) => el.getAttribute?.('role') === 'menu');
const workspaceItem = (root, name) => buttonNamed(workspaceMenu(root) || root, name);

async function chooseWorkspaceAgent(root) {
  await buttonNamed(root, 'Add agent').click();
  await workspaceItem(root, 'Agent').click();
}

const workspaceCreationDialog = (appEl) => all(appEl).find((node) => node.getAttribute?.('role') === 'dialog');
const workspaceCreationError = (dialog) => byTag(dialog, 'P').find((p) => p.getAttribute('role') === 'alert')?.textContent;

test('Spaces creates by name once and opens the confirmed workspace before the catalog catches up', async (t) => {
  const writes = [];
  const existing = { name: 'Existing Space', root: '/fixture/existing', color: 'teal' };
  const selected = { name: 'Actual / workspace', root: '/fixture/focused cwd' };
  let finish, finishCatalog;
  let catalogReads = 0;
  const pending = new Promise((resolve) => { finish = resolve; });
  const pendingCatalog = new Promise((resolve) => { finishCatalog = resolve; });
  const { root, appEl, sources, go } = await phoneViews(t, 'en-x-create-name', (path, options) => {
    if (path === 'api/workspaces') return catalogReads++ ? pendingCatalog : answer({ workspaces: [existing] });
    assert.equal(path, 'api/workspaces/create');
    writes.push([path, options.method, JSON.parse(options.body)]);
    return pending;
  });
  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  assert.equal(buttonNamed(root, 'New workspace'), undefined);
  go('#/spaces');
  await nextTurn();
  const space = buttonNamed(root, 'New workspace');
  assert.ok(space, 'Spaces offers New workspace');
  assert.equal(space.disabled, false);
  assert.equal(space.getAttribute('aria-haspopup'), 'dialog');
  space.focus();
  await space.click();
  const dialog = workspaceCreationDialog(appEl);
  assert.equal(dialog.getAttribute('aria-label'), 'New workspace');
  const [field] = byTag(dialog, 'INPUT');
  assert.equal(field.getAttribute('aria-label'), 'Workspace name');
  assert.equal(document.activeElement, field);
  const [form] = byTag(dialog, 'FORM');
  const create = buttonNamed(dialog, 'Create workspace');
  for (const value of ['  ', '  eXISTING SPACE  ']) {
    field.value = value;
    await field.fire('input');
    assert.equal(create.disabled, true);
    await form.fire('submit');
    assert.deepEqual(writes, []);
    assert.equal(location.hash, '#/spaces');
  }
  assert.equal(workspaceCreationError(dialog), 'That workspace name is already in use.');
  field.value = '  Requested name  ';
  await field.fire('input');
  assert.equal(create.disabled, false);
  const submitting = form.fire('submit');
  assert.deepEqual(writes, [['api/workspaces/create', 'POST', { name: 'Requested name' }]]);
  await form.fire('submit');
  assert.equal(writes.length, 1);
  assert.equal(location.hash, '#/spaces');
  finish(answer(selected));
  await submitting;
  await nextTurn();
  assert.equal(workspaceCreationDialog(appEl), undefined);
  assert.deepEqual(routeParts(location.hash), ['spaces', 'saved', selected.name, `@${selected.root}`]);
  assert.equal(textOf(byTag(root, 'H1')[0]), selected.name);
  assert.match(root.textContent, /No agents yet/);
  assert.equal(buttonNamed(root, 'Add agent').disabled, false);
  await buttonNamed(root, 'Add agent').click();
  assert.equal(buttonNamed(workspaceMenu(root), 'New workspace'), undefined);
  assert.equal(sources.length, 1, 'creation does not subscribe to or start a session');
  finishCatalog(answer({ workspaces: [existing] }));
  await nextTurn();
  assert.equal(buttonNamed(root, 'Add agent').hidden, true, 'a complete catalog can confirm removal');
  assert.match(root.textContent, /This workspace is unavailable/);
  assert.equal(writes.length, 1);
});

test('an abandoned workspace creation acknowledgement cannot open an agent on return to the old URL', async (t) => {
  const selected = { name: 'Created', root: '/fixture/created' };
  const writes = [];
  let catalogReads = 0;
  let finishInitial;
  const initialCatalog = new Promise((resolve) => { finishInitial = resolve; });
  const { root, appEl, sources, go } = await phoneViews(t, 'en-x-create-return-removed', (path, options) => {
    if (path === 'api/workspaces') {
      switch (++catalogReads) {
        case 1: return answer({ workspaces: [] });
        case 2: return initialCatalog;
        default: return answer({ workspaces: [{ ...selected, name: 'Renamed', color: 'teal' }] });
      }
    }
    writes.push([path, options.method, JSON.parse(options.body)]);
    return answer(path === 'api/workspaces/create' ? selected : { session: 'unexpected' });
  });
  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  go('#/spaces');
  await nextTurn();
  await buttonNamed(root, 'New workspace').click();
  byTag(appEl, 'INPUT')[0].value = selected.name;
  await byTag(appEl, 'FORM')[0].fire('submit');
  const oldUrl = location.hash;
  assert.deepEqual(routeParts(oldUrl), ['spaces', 'saved', selected.name, `@${selected.root}`]);
  assert.equal(buttonNamed(root, 'Add agent').disabled, false);
  go('#/');
  go(oldUrl);
  const addHiddenBeforeCatalog = buttonNamed(root, 'Add agent').hidden;
  await nextTurn();
  finishInitial(answer({ workspaces: [{ ...selected, color: 'teal' }] }));
  await nextTurn();
  const add = buttonNamed(root, 'Add agent');
  if (!add.hidden && !add.disabled) await chooseWorkspaceAgent(root);
  assert.deepEqual(writes, [['api/workspaces/create', 'POST', { name: selected.name }]]);
  assert.equal(addHiddenBeforeCatalog, true, 'returning cannot reuse the acknowledgement while the catalog loads');
  assert.equal(add.hidden, true);
  assert.match(root.textContent, /This workspace is unavailable/);
  assert.equal(location.hash, oldUrl);
  assert.equal(sources.length, 1);
});

test('Espacios browses only host folders and opens the actual existing alias without starting an agent', async (t) => {
  const writes = [];
  const browses = [];
  const selected = { name: 'Primer alias', root: '/canonical/project' };
  let unavailable = true;
  const { root, appEl, sources, go } = await phoneViews(t, 'es-ES-x-create-folder', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [{ ...selected, color: 'info' }] });
    if (path.startsWith('api/browse?')) {
      const query = new URLSearchParams(path.split('?')[1]);
      browses.push([...query]);
      if (['', '/host'].includes(query.get('path'))) return answer({ path: '/host', entries: [{ name: 'project', dir: true }, { name: 'file.md', dir: false }] });
      if (unavailable) return answer({ error: 'private detail' }, 404);
      return answer({ path: '/host/project', entries: [] });
    }
    assert.equal(path, 'api/workspaces/create');
    writes.push([path, options.method, JSON.parse(options.body)]);
    return answer(selected);
  });
  const machines = [studio([], { sessionsKnown: true }), studio([], { id: 'remote', name: 'Remote', host: false })];
  sources[0].fire('machines', machines);
  go('#/spaces');
  await nextTurn();
  await buttonNamed(root, 'Remote').click();
  const opener = buttonNamed(root, 'Nuevo espacio');
  assert.ok(opener, 'Espacios ofrece Nuevo espacio');
  opener.focus();
  await opener.click();
  const dialog = workspaceCreationDialog(appEl);
  const browse = buttonNamed(dialog, 'Explorar carpetas del equipo anfitrión');
  await browse.click();
  assert.match(dialog.textContent, /\/host/);
  assert.equal(buttonNamed(dialog, 'file.md'), undefined);
  assert.equal(browses.length, 1);
  assert.deepEqual(writes, []);
  await buttonNamed(dialog, 'project').click();
  assert.match(dialog.textContent, /No se pudo leer la carpeta\./);
  assert.doesNotMatch(dialog.textContent, /private detail/);
  const choose = () => buttonNamed(dialog, 'Usar esta carpeta');
  assert.equal(choose().disabled, true);
  await choose().click();
  assert.deepEqual(writes, []);
  unavailable = false;
  await buttonNamed(dialog, 'Reintentar').click();
  assert.equal(choose().disabled, false);
  await buttonNamed(dialog, 'Subir').click();
  await buttonNamed(dialog, 'project').click();
  sources[0].fire('error');
  assert.equal(choose().disabled, true);
  sources[0].fire('machines', machines);
  assert.equal(choose().disabled, true, 'reconnection alone does not revalidate a folder');
  await choose().click();
  assert.deepEqual(writes, []);
  await buttonNamed(dialog, 'Reintentar').click();
  await choose().click();
  assert.deepEqual(browses, ['', '/host/project', '/host/project', '/host', '/host/project', '/host/project']
    .map((path) => [['machine', 'm'], ['path', path]]));
  assert.deepEqual(writes, [['api/workspaces/create', 'POST', { root: '/host/project' }]]);
  assert.deepEqual(routeParts(location.hash), ['spaces', 'saved', selected.name, `@${selected.root}`]);
  assert.equal(textOf(byTag(root, 'H1')[0]), selected.name);
  assert.equal(sources.length, 1);
});

test('without the desktop app New workspace goes straight to the host folders and says what the server refused', async (t) => {
  const writes = [];
  const outcomes = [answer({ error: 'private detail' }, 400), answer({ error: OWN_CATALOG_FAILED }, 503),
    answer({ name: 'project', root: '/host/project' })];
  let finishCatalog;
  const pendingCatalog = new Promise((resolve) => { finishCatalog = resolve; });
  let reads = 0;
  const { root, appEl, sources, go } = await phoneViews(t, 'en-x-create-headless', (path, options) => {
    if (path === 'api/workspaces') return reads++ ? pendingCatalog : answer({ owner: 'server', workspaces: [] });
    if (path.startsWith('api/browse?')) return answer({ path: '/host/project', entries: [] });
    writes.push([path, JSON.parse(options.body)]);
    return outcomes.shift();
  });
  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  go('#/spaces');
  await nextTurn();
  await buttonNamed(root, 'New workspace').click();
  await nextTurn();
  const dialog = workspaceCreationDialog(appEl);
  assert.deepEqual(byTag(dialog, 'INPUT'), [], 'a name alone cannot be saved there');
  assert.ok(!buttonNamed(dialog, 'Back to workspace name') || buttonNamed(dialog, 'Back to workspace name').hidden);
  assert.match(dialog.textContent, /\/host\/project/);
  assert.equal(document.activeElement.textContent, 'Folders on studio');
  const choose = buttonNamed(dialog, 'Use this folder');
  for (const message of ['The host couldn’t use that folder.', 'The host couldn’t save its workspaces.']) {
    await choose.click();
    assert.equal(workspaceCreationError(dialog), message);
  }
  await choose.click();
  assert.deepEqual(writes, Array.from({ length: 3 }, () => ['api/workspaces/create', { root: '/host/project' }]));
  assert.deepEqual(routeParts(location.hash), ['spaces', 'saved', 'project', '@/host/project']);
  finishCatalog(answer({ owner: 'server', workspaces: [] }));
  await nextTurn();
});

// What the server answers when its own workspaces can't be read or saved.
const OWN_CATALOG_FAILED = 'the server keeps the workspaces here and could not read or save them';

test('a host without the desktop app whose workspaces cannot be read is not told to check Desktop', async (t) => {
  const failed = () => answer({ error: OWN_CATALOG_FAILED }, 503);
  let finish;
  const pending = new Promise((resolve) => { finish = resolve; });
  let reads = 0;
  const { root, appEl, sources, go } = await phoneViews(t, 'en-x-own-unreadable', (path) => {
    if (path === 'api/workspaces') return reads++ ? pending : failed();
    if (path.startsWith('api/browse?')) return answer({ path: '/host/project', entries: [] });
    return failed();
  });
  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  for (const catalogRead of [true, false]) {
    go('#/spaces');
    await nextTurn();
    await buttonNamed(root, 'New workspace').click();
    await nextTurn();
    const dialog = workspaceCreationDialog(appEl);
    assert.equal(byTag(dialog, 'INPUT').length, catalogRead ? 0 : 1, 'a failed read still says who keeps the workspaces');
    if (!catalogRead) await buttonNamed(dialog, 'Browse host folders').click();
    await nextTurn();
    await buttonNamed(dialog, 'Use this folder').click();
    assert.equal(workspaceCreationError(dialog), 'The host couldn’t save its workspaces.');
    go('#/');
  }
  finish(failed());
  await nextTurn();
});

test('a catalog that arrives with the sheet open moves it to the host folders', async (t) => {
  let finish;
  const pending = new Promise((resolve) => { finish = resolve; });
  const { root, appEl, sources, go } = await phoneViews(t, 'en-x-create-late-owner', (path) =>
    path === 'api/workspaces' ? pending : answer({ path: '/host', entries: [] }));
  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  go('#/spaces');
  await buttonNamed(root, 'New workspace').click();
  const dialog = workspaceCreationDialog(appEl);
  assert.equal(byTag(dialog, 'INPUT').length, 1);
  finish(answer({ owner: 'server', workspaces: [] }));
  await nextTurn();
  await nextTurn();
  assert.deepEqual(byTag(dialog, 'INPUT'), []);
  assert.equal(buttonNamed(dialog, 'Use this folder').disabled, false);
});

test('Spaces refuses offline and stale actions and distinguishes rejected from uncertain creation', async (t) => {
  const calls = [];
  const outcomes = [
    answer({ error: 'private detail' }, 400), answer({ error: 'private detail' }, 409),
    answer({ error: 'private detail' }, 503), answer({ error: 'private detail' }, 504),
  ];
  const { root, appEl, sources, go } = await phoneViews(t, 'en-x-create-failures', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [] });
    calls.push([path, options.method, JSON.parse(options.body)]);
    return outcomes.shift() ?? assert.fail('the uncertain create is not retried');
  });
  const [feed] = sources;
  const online = studio([], { sessionsKnown: true });
  const opener = () => buttonNamed(root, 'New workspace');
  go('#/spaces');
  await nextTurn();
  assert.ok(opener(), 'Spaces offers its action even while disconnected');
  assert.equal(opener().disabled, true);
  feed.fire('machines', [studio([], { id: 'other', host: false })]);
  assert.equal(opener().disabled, true, 'no fallback to a connected remote machine');
  feed.fire('machines', [online]);
  opener().focus();
  await opener().click();
  const first = workspaceCreationDialog(appEl);
  assert.equal(first.getAttribute('aria-modal'), 'true');
  await document.fire('keydown', { key: 'Escape' });
  assert.equal(workspaceCreationDialog(appEl), undefined);
  assert.equal(document.activeElement, opener());
  await opener().click();
  const dialog = workspaceCreationDialog(appEl);
  const [field] = byTag(dialog, 'INPUT');
  const [form] = byTag(dialog, 'FORM');
  field.value = 'Keep my draft';
  await field.fire('input');
  feed.fire('error');
  assert.equal(opener().disabled, true);
  assert.equal(buttonNamed(dialog, 'Create workspace').disabled, true);
  await form.fire('submit');
  assert.deepEqual(calls, []);
  assert.equal(location.hash, '#/spaces');
  feed.fire('open');
  assert.equal(buttonNamed(dialog, 'Create workspace').disabled, true, 'reconnecting isn’t a fresh host listing');
  feed.fire('machines', [online]);
  for (const message of [
    'Desktop couldn’t use that workspace name or folder.',
    'That name is already in use, or the focused folder isn’t available on the host. Try a different name or browse host folders.',
    'Workspace creation is unavailable. Check that a compatible Desktop app is running on the host.',
    'Workspace creation couldn’t be confirmed. Check Spaces or Desktop before trying again.',
  ]) {
    await form.fire('submit');
    assert.equal(workspaceCreationError(dialog), message);
    assert.equal(field.value, 'Keep my draft');
    assert.equal(location.hash, '#/spaces');
    assert.deepEqual(workspaceLinks(root), []);
    assert.doesNotMatch(appEl.textContent, /private detail/);
  }
  await form.fire('submit');
  assert.deepEqual(calls, Array.from({ length: 4 }, () =>
    ['api/workspaces/create', 'POST', { name: 'Keep my draft' }]));
  assert.equal(buttonNamed(dialog, 'Create workspace').disabled, true);
  await document.fire('keydown', { key: 'Escape' });
  assert.equal(opener().disabled, true);
  assert.match(root.textContent, /Workspace creation couldn’t be confirmed/);
  go('#/');
  go('#/spaces');
  await nextTurn();
  assert.equal(opener().disabled, true);
  assert.match(root.textContent, /Workspace creation couldn’t be confirmed/);
  assert.equal(sources.length, 1);
});

test('Spaces does not navigate or retry on a malformed acknowledgement or lost create reply', async (t) => {
  for (const [kind, reply] of [
    ['malformed', () => answer({ ok: true, name: 'No root' })],
    ['lost', () => { throw new Error('private detail'); }],
  ]) {
    await t.test(kind, async (t) => {
      const writes = [];
      const { root, appEl, sources, go } = await phoneViews(t, `en-x-create-${kind}`, (path, options) => {
        if (path === 'api/workspaces') return answer({ workspaces: [] });
        writes.push([path, options.method, JSON.parse(options.body)]);
        return reply();
      });
      sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
      go('#/spaces');
      await nextTurn();
      await buttonNamed(root, 'New workspace').click();
      const dialog = workspaceCreationDialog(appEl);
      const [field] = byTag(dialog, 'INPUT');
      field.value = 'Draft';
      await field.fire('input');
      const [form] = byTag(dialog, 'FORM');
      await form.fire('submit');
      assert.equal(workspaceCreationError(dialog), 'Workspace creation couldn’t be confirmed. Check Spaces or Desktop before trying again.');
      assert.equal(location.hash, '#/spaces');
      assert.deepEqual(workspaceLinks(root), []);
      assert.equal(buttonNamed(dialog, 'Create workspace').disabled, true);
      await form.fire('submit');
      assert.deepEqual(writes, [['api/workspaces/create', 'POST', { name: 'Draft' }]]);
      assert.doesNotMatch(appEl.textContent, /private detail/);
      assert.equal(sources.length, 1);
    });
  }
});

test('an empty saved workspace adds a provisional agent in its exact root and focuses its row', async (t) => {
  const writes = [];
  const saved = [{ name: 'JefCom', root: '/JefCom / ci', color: 'teal' }];
  const { root, sources, go, follow } = await phoneViews(t, 'en-IE', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: saved });
    writes.push([path, options.method, JSON.parse(options.body)]);
    assert.equal(path, 'api/open');
    return answer({ session: 'new / agent' });
  });
  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  go('#/spaces');
  await nextTurn();
  assert.equal(spaceRows(root)[0].count, '0');
  await follow(workspaceLink(root, 'JefCom'));
  await nextTurn();
  assert.equal(textOf(byTag(root, 'H1')[0]), 'JefCom');
  assert.equal(sources.length, 1);
  assert.match(root.textContent, /No agents yet/);
  assert.doesNotMatch(root.textContent, /terminal/i);
  await chooseWorkspaceAgent(root);
  assert.deepEqual(writes, [['api/open', 'POST', { machine: 'm', cwd: saved[0].root }]]);
  assert.ok(linkByHref(root, '#/s/m/new%20%2F%20agent'));
  assert.equal(sources.length, 1);
  assert.equal(currentAgent(root), linkByHref(root, '#/s/m/new%20%2F%20agent'));
  assert.equal(document.activeElement, currentAgent(root));
  assert.match(textOf(currentAgent(root)), /Waiting for the machine/);
  sources[0].fire('machines', [studio([
    { id: 'new / agent', cwd: saved[0].root, title: 'New agent', state: 'idle' },
    { id: 'other', cwd: saved[0].root, title: 'Other agent', state: 'idle' },
  ], { sessionsKnown: true })]);
  assert.equal(sources.length, 1, 'the catalog update does not open a subscription');
  assert.equal(currentAgent(root), linkByHref(root, '#/s/m/new%20%2F%20agent'));
  assert.doesNotMatch(root.textContent, /Waiting for the machine/);
  assert.ok(buttonNamed(root, 'Add agent'));
});

test('two agents opened before the next machine list both remain openable until acknowledged', async (t) => {
  const saved = { name: 'JefCom', root: '/fixture/jefcom', color: 'teal' };
  const writes = [];
  const { root, sources, go, follow } = await phoneViews(t, 'en-IE-x-two-open', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [saved] });
    writes.push([path, options.method, JSON.parse(options.body)]);
    return answer({ session: writes.length === 1 ? 'first / agent' : 'second / agent' });
  });
  const feed = (sessions) => sources[0].fire('machines', [studio(sessions, { sessionsKnown: true })]);
  const hrefs = () => agentLinks(root).map((link) => link.getAttribute('href')).sort();
  feed([]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, saved.name));
  await nextTurn();

  await chooseWorkspaceAgent(root);
  const firstHref = '#/s/m/first%20%2F%20agent';
  await chooseWorkspaceAgent(root);
  const secondHref = '#/s/m/second%20%2F%20agent';
  const expected = [firstHref, secondHref].sort();
  assert.deepEqual(writes, Array.from({ length: 2 }, () => ['api/open', 'POST', { machine: 'm', cwd: saved.root }]));
  assert.equal(sources.length, 1);
  assert.deepEqual(hrefs(), expected, 'both successful opens are visible before either is listed');
  assert.equal(currentAgent(root)?.getAttribute('href'), secondHref);
  await follow(linkByHref(root, firstHref));
  assert.equal(sources.at(-1).url, 'api/session?machine=m&session=first%20%2F%20agent');
  await follow(ofClass(root, 'back')[0]);
  await nextTurn();
  assert.deepEqual(hrefs(), expected, 'both provisional rows survive an Open and Back');
  const first = { id: 'first / agent', cwd: saved.root, title: 'First agent', state: 'idle' };
  const second = { id: 'second / agent', cwd: saved.root, title: 'Second agent', state: 'idle' };
  sources[0].fire('machines', [studio([second], { sessionsKnown: false })]);
  assert.deepEqual(hrefs(), expected, 'acknowledging one open does not discard the other');
  assert.equal(currentAgent(root)?.getAttribute('href'), firstHref);
  feed([first, second]);
  assert.deepEqual(hrefs(), expected, 'listing both does not duplicate the provisional rows');
  assert.match(agentName(currentAgent(root)), /First agent/);
  assert.equal(sources.length, 2, 'listing the selected session does not open another conversation');
  feed([second]);
  assert.deepEqual(hrefs(), [secondHref], 'a session no longer remains provisional after it has been listed');
  assert.equal(currentAgent(root), undefined);
  assert.equal(writes.length, 2);
});

test('an open answered after the machine listed and dropped its session leaves no provisional row', async (t) => {
  const saved = { name: 'JefCom', root: '/fixture/jefcom', color: 'teal' };
  let finish;
  const pending = new Promise((resolve) => { finish = resolve; });
  const { root, sources, go, follow } = await phoneViews(t, 'en-IE-x-late-open', (path) =>
    path === 'api/workspaces' ? answer({ workspaces: [saved] }) : pending);
  const feed = (sessions) => sources[0].fire('machines', [studio(sessions, { sessionsKnown: true })]);
  feed([]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, saved.name));
  await nextTurn();
  const workspace = location.hash;
  const opening = chooseWorkspaceAgent(root);
  await nextTurn();
  feed([{ id: 'brief', cwd: saved.root, title: 'Brief agent', state: 'idle' }]);
  assert.deepEqual(agentNames(root), ['Brief agent']);
  feed([]);
  finish(answer({ session: 'brief' }));
  await opening;
  await nextTurn();
  assert.deepEqual(agentLinks(root), []);
  assert.match(root.textContent, /No agents yet/);
  assert.equal(location.hash, workspace);
});

test('a provisional agent no feed ever lists goes with the first complete feed after its open', async (t) => {
  const saved = { name: 'JefCom', root: '/fixture/jefcom', color: 'teal' };
  const { root, sources, go, follow } = await phoneViews(t, 'en-IE-x-never-listed', (path) =>
    answer(path === 'api/workspaces' ? { workspaces: [saved] } : { session: 'brief' }));
  const feed = (sessionsKnown) => sources[0].fire('machines', [studio([], { sessionsKnown })]);
  feed(true);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, saved.name));
  await nextTurn();
  const workspace = location.hash;
  await chooseWorkspaceAgent(root);
  await nextTurn();
  assert.equal(agentLinks(root).length, 1, 'the feed read before the answer does not drop it');
  feed(false);
  assert.equal(agentLinks(root).length, 1, 'nor one that does not know the sessions yet');
  feed(true);
  assert.deepEqual(agentLinks(root), []);
  assert.match(root.textContent, /No agents yet/);
  assert.equal(location.hash, workspace);
});

test('adding from a remote folder sends its own machine and root and never offers shared workspace rename', async (t) => {
  const writes = [];
  const cwd = String.raw`C:\work\demo`;
  const { root, sources, go, follow } = await phoneViews(t, 'en-ZA', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [{ name: 'Host', root: cwd, color: 'info' }] });
    writes.push([path, JSON.parse(options.body)]);
    return answer({ session: 'remote-next' });
  });
  sources[0].fire('machines', [studio([], { sessionsKnown: true }),
    studio([{ id: 'r1', cwd, title: 'Remote agent', state: 'idle' }], { id: 'ssh://test', host: false, name: 'Remote' })]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, 'demo'));
  await nextTurn();
  assert.ok(buttonNamed(root, 'Workspace options')?.hidden);
  await chooseWorkspaceAgent(root);
  assert.deepEqual(writes, [['api/open', { machine: 'ssh://test', cwd }]]);
  assert.ok(linkByHref(root, '#/s/ssh%3A%2F%2Ftest/remote-next'));
  assert.equal(sources.length, 1);
});

test('one Add agent row below the list opens the same anchored picker in empty and populated spaces', async (t) => {
  const saved = { name: 'Picker test', root: '/fixture/picker', color: 'teal' };
  const writes = [];
  const { root, sources, go, follow } = await phoneViews(t, 'es-MX-x-picker', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [saved] });
    writes.push([path, options.method, JSON.parse(options.body)]);
    return answer({ session: 'created' });
  });
  const feed = (sessions) => sources[0].fire('machines', [studio(sessions, { sessionsKnown: true })]);
  const opener = () => buttonNamed(root, 'Añadir agente');
  feed([]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, saved.name));
  await nextTurn();

  const title = 'Revisar la integración de todos los cambios pendientes y preparar el resumen de seguimiento';
  for (const sessions of [[], [{ id: 'a', cwd: saved.root, title }]]) {
    feed(sessions);
    const add = opener();
    assert.ok(add);
    assert.equal(byTag(root, 'BUTTON').filter((b) => b.getAttribute('aria-label') === 'Añadir agente').length, 1);
    const [group] = ofClass(ofClass(root, 'workspace-body')[0], 'workspace-agent-group');
    assert.ok(group && !group.hidden, 'Add remains inside the shared surface, including in an empty space');
    assert.deepEqual(group.children, [ofClass(root, 'workspace-agents')[0], add]);
    assert.deepEqual(agentNames(group), sessions.length ? [title] : []);
    byTag(root, 'MAIN')[0].bounds = { left: 0, right: 390, top: 20, bottom: 730 };
    add.bounds = { left: 30, right: 74, top: 60, bottom: 104 };
    assert.equal(add.getAttribute('aria-haspopup'), 'menu');
    await add.click();
    const menu = workspaceMenu(root);
    assert.equal(add.getAttribute('aria-expanded'), 'true');
    assert.equal(add.getAttribute('aria-controls'), menu.getAttribute('id'));
    assert.equal(menu.style.left, '30px');
    assert.equal(menu.style.top, '110px');
    const [agent, terminal] = byTag(menu, 'BUTTON');
    assert.equal(textOf(agent), 'Agente');
    assert.equal(byTag(agent, 'USE')[0]?.getAttribute('href'), '#i-bot');
    assert.match(textOf(terminal), /^Terminal/);
    assert.equal(byTag(terminal, 'USE')[0]?.getAttribute('href'), '#i-square-terminal');
    const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
    assert.match(html, /<symbol id="i-bot"[^>]*><path d="M12 8V4H8"\/>/);
    assert.match(html, /<symbol id="i-square-terminal"[^>]*><path d="m7 11 2-2-2-2"\/>/);
    assert.equal(byTag(terminal, 'SMALL')[0].textContent, 'El terminal remoto no está disponible.');
    assert.equal(terminal.getAttribute('aria-disabled'), 'true');
    assert.equal(document.activeElement, agent);
    await terminal.click();
    assert.deepEqual(writes, []);
    await menu.fire('keydown', { key: 'ArrowDown' });
    assert.equal(document.activeElement, terminal);
    if (!sessions.length) {
      await menu.fire('keydown', { key: 'Escape' });
      assert.equal(document.activeElement, add);
    } else {
      await document.fire('pointerdown', { target: byTag(root, 'H1')[0] });
    }
    assert.equal(workspaceMenu(root), undefined);
    assert.equal(add.getAttribute('aria-expanded'), 'false');
    assert.deepEqual(writes, []);
  }
  await opener().click();
  await workspaceItem(root, 'Agente').click();
  assert.deepEqual(writes, [['api/open', 'POST', { machine: 'm', cwd: saved.root }]]);
  assert.equal(workspaceMenu(root), undefined);
  assert.equal(sources.length, 1);
});

test('an open row menu keeps its opener and focus through another agent’s update and reorder', async (t) => {
  const writes = [];
  const { root, appEl, sources, go } = await phoneViews(t, 'en-x-live-menu', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [] });
    writes.push([path, options.method, JSON.parse(options.body)]);
    return answer({ ok: true });
  });
  const cwd = '/fixture/actions';
  const a = { id: 'a', cwd, title: 'Review launch', state: 'idle', since: 1000 };
  const b = { id: 'b', cwd, title: 'Run checks', state: 'idle', since: 500 };
  const feed = (sessions) => sources[0].fire('machines', [studio(sessions, { sessionsKnown: true })]);
  feed([a, b]);
  go('#/spaces/folder/m/@%2Ffixture%2Factions');
  await nextTurn();
  const opener = agentActions(root, a.title);
  await opener.click();
  const popup = workspaceMenu(root);
  await popup.fire('keydown', { key: 'ArrowDown' });
  const stop = workspaceItem(root, 'Stop agent…');
  assert.equal(document.activeElement, stop);

  const working = { ...b, state: 'working' };
  feed([a, working]);
  assert.deepEqual(ofClass(agentRow(root, b.title), 'st').map(textOf), ['Working']);
  assert.ok(opener.isConnected && popup.isConnected && stop.isConnected);
  assert.equal(workspaceMenu(root), popup);
  assert.equal(agentActions(root, a.title), opener);
  assert.equal(opener.getAttribute('aria-expanded'), 'true');
  assert.equal(document.activeElement, stop);

  const newer = { ...working, since: 2000 };
  feed([a, newer]);
  assert.deepEqual(agentNames(root), [b.title, a.title]);
  assert.equal(workspaceMenu(root), popup);
  assert.equal(document.activeElement, stop);

  feed([{ ...a, cwd: '/fixture/elsewhere' }, newer]);
  assert.deepEqual(agentNames(root), [b.title]);
  assert.equal(workspaceMenu(root), undefined);
  assert.equal(opener.isConnected, false);
  await stop.click();
  assert.equal(buttonNamed(appEl, 'Close session'), undefined);
  assert.deepEqual(writes, []);
});

test('each workspace row has actions; renaming an agent is local to its machine and session', async (t) => {
  const writes = [];
  const { root, appEl, sources, go, follow } = await phoneViews(t, 'en-NZ-x-tab-label', (path, options) => {
    if (path === 'api/workspaces' && !options.method) return answer({ workspaces: [] });
    writes.push([path, options.method]);
    return answer({ ok: true });
  });
  const cwd = '/fixture/phone';
  const a = { id: 'a', cwd, title: 'Original A' };
  const b = { id: 'b', cwd, title: 'Original B' };
  sources[0].fire('machines', [studio([a, b]), studio([b], { host: false, id: 'other', name: 'Second machine' })]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLinks(root)[0]);
  await nextTurn();
  const firstMenu = agentActions(root, 'Original A');
  const secondMenu = agentActions(root, 'Original B');
  assert.notEqual(firstMenu, secondMenu);
  assert.equal(byTag(firstMenu, 'USE')[0].getAttribute('href'), '#i-more');
  await firstMenu.click();
  const actions = () => byTag(workspaceMenu(root), 'BUTTON').map(textOf);
  assert.deepEqual(actions(), ['Rename agent', 'Stop agent…']);
  await workspaceMenu(root).fire('keydown', { key: 'Escape' });
  assert.equal(document.activeElement, firstMenu);
  await secondMenu.click();
  assert.deepEqual(actions(), ['Rename agent', 'Stop agent…']);
  await workspaceItem(root, 'Rename agent').click();
  const dialog = workspaceCreationDialog(appEl);
  assert.equal(dialog.getAttribute('aria-label'), 'Rename agent');
  assert.match(dialog.textContent, /This name changes only on this phone\./);
  const field = byTag(appEl, 'INPUT')[0];
  assert.equal(field.value, 'Original B');
  field.value = '  My phone label  ';
  await byTag(appEl, 'FORM')[0].fire('submit', { preventDefault() {} });
  assert.deepEqual(agentNames(root), ['Original A', 'My phone label']);
  assert.equal(textOf(byTag(root, 'H1')[0]), 'phone');
  assert.deepEqual(writes, []);
  assert.equal(sources.length, 1);
  await follow(linkByHref(root, '#/s/m/b'));
  assert.equal(textOf(byTag(root, 'H1')[0]), 'Original B', 'the canonical session title is not renamed');
  await follow(ofClass(root, 'back')[0]);
  await nextTurn();
  assert.equal(agentNames(root)[1], 'My phone label');
  const hostDetail = location.hash;
  go('#/spaces/folder/other/@%2Ffixture%2Fphone');
  assert.equal(agentNames(root)[0], 'Original B', 'the same session ID on another machine has its own label');
  go(hostDetail);
  await nextTurn();
  await agentActions(root, 'My phone label').click();
  await workspaceItem(root, 'Rename agent').click();
  byTag(appEl, 'INPUT')[0].value = ' ';
  await byTag(appEl, 'FORM')[0].fire('submit', { preventDefault() {} });
  assert.deepEqual(agentNames(root), ['Original A', 'Original B']);
  assert.deepEqual(writes, []);
});

test('stopping a workspace agent writes once, only for the still-current target after confirmation', async (t) => {
  const writes = [];
  const { root, appEl, sources, go, follow } = await phoneViews(t, 'en-NZ-x-stop-tab', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [] });
    writes.push([path, options.method, JSON.parse(options.body)]);
    return answer({ ok: true });
  });
  const cwd = '/fixture/stop';
  const a = { id: 'a', cwd, title: 'Leave running', state: 'working' };
  const b = { id: 'b', cwd, title: 'New agent', state: 'idle' };
  const feed = (sessions, sessionsKnown = true) => sources[0].fire('machines', [studio(sessions, { sessionsKnown })]);
  feed([a, b]);
  go('#/spaces');
  await follow(workspaceLink(root, 'stop'));
  await nextTurn();
  async function ask(name) {
    await agentActions(root, name).click();
    await workspaceItem(root, 'Stop agent…').click();
    assert.equal(textOf(ofClass(appEl, 'msg')[0]),
      `Close “${name}”? Its agent stops on studio, also in any tab that follows it there. The conversation stays in the history.`);
    return buttonNamed(appEl, 'Close session');
  }
  const opener = agentActions(root, b.title);
  for (const [dismiss, state] of [['Cancel', 'waiting'], ['Close', 'idle']]) {
    const canceled = await ask(b.title);
    feed([{ ...a, state }, b]);
    assert.equal(buttonNamed(appEl, 'Close session'), canceled, 'an unrelated update leaves the confirmation open');
    await buttonNamed(appEl, dismiss).click();
    assert.equal(buttonNamed(appEl, 'Close session'), undefined);
    assert.ok(opener.isConnected, 'the original opener is still in the list');
    assert.equal(document.activeElement, opener);
    await canceled.click();
    assert.deepEqual(writes, []);
  }

  const alias = 'My billing agent';
  await agentActions(root, 'New agent').click();
  await workspaceItem(root, 'Rename agent').click();
  byTag(appEl, 'INPUT')[0].value = alias;
  await byTag(appEl, 'FORM')[0].fire('submit', { preventDefault() {} });
  assert.equal(agentNames(root)[1], alias);
  assert.deepEqual(writes, []);

  const stale = await ask(alias);
  feed([a], false);
  assert.equal(buttonNamed(appEl, 'Close session'), undefined, 'a target omitted by a partial feed is not safe to stop');
  await stale.click();
  assert.deepEqual(writes, []);
  feed([a, b]);
  const replaced = await ask(alias);
  feed([a, { ...b, cwd: '/fixture/elsewhere' }], false);
  assert.equal(buttonNamed(appEl, 'Close session'), undefined, 'a row whose agent moved to another cwd cannot be targeted');
  await replaced.click();
  assert.deepEqual(writes, []);
  feed([a, b]);

  const abandoned = await ask(alias);
  const detail = location.hash;
  await follow(ofClass(root, 'back')[0]);
  assert.equal(buttonNamed(appEl, 'Close session'), undefined);
  await abandoned.click();
  assert.deepEqual(writes, []);
  go(detail);
  await nextTurn();
  const confirm = await ask(alias);
  assert.deepEqual(writes, []);
  await confirm.click();
  await confirm.click();
  assert.deepEqual(writes, [['api/close', 'POST', { machine: 'm', session: 'b' }]]);
  assert.match(textOf(agentRow(root, alias)), /Stop requested/);
  feed([a]);
  assert.deepEqual(agentNames(root), ['Leave running']);
  assert.equal(sources.length, 1);
});

async function fillWorkspaceRename(env, name) {
  await buttonNamed(env.root, 'Workspace options').click();
  await workspaceItem(env.root, 'Rename workspace').click();
  const field = byTag(env.appEl, 'INPUT').find((input) => input.getAttribute('aria-label') === 'New workspace name');
  assert.ok(field);
  field.value = name;
  await field.fire('input');
  return byTag(env.appEl, 'FORM')[0];
}

test('rename refreshes the host catalog and replaces the detail route only after confirmation', async (t) => {
  let finish;
  const pending = new Promise((resolve) => { finish = resolve; });
  const requests = [];
  const old = { name: 'JefCom', root: '/shared/project', color: 'teal' };
  let saved = [old];
  const env = await phoneViews(t, 'en-NZ-x-rename', (path, options) => {
    requests.push([path, options.method || 'GET', options.body && JSON.parse(options.body)]);
    return path === 'api/workspaces' ? answer({ workspaces: saved }) : pending;
  });
  const { root, sources, go, follow } = env;
  sources[0].fire('machines', [studio([{ id: 'running', cwd: old.root, title: 'Working agent', state: 'working' }])]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, old.name));
  await nextTurn();
  const original = location.hash;
  const form = await fillWorkspaceRename(env, '  JefCom / new  ');
  const submit = form.fire('submit', { preventDefault() {} });
  assert.equal(location.hash, original);
  assert.equal(textOf(byTag(root, 'H1')[0]), 'JefCom');
  assert.deepEqual(requests.at(-1), ['api/workspaces/rename', 'POST',
    { name: old.name, root: old.root, newName: 'JefCom / new' }]);
  const before = requests.length;
  saved = [{ ...old, name: 'JefCom / new' }];
  finish(answer({ ok: true }));
  await submit;
  await nextTurn();
  assert.deepEqual(requests.slice(before), [['api/workspaces', 'GET', undefined]]);
  assert.notEqual(location.hash, original);
  assert.match(decodeURIComponent(location.hash), /JefCom \/ new/);
  assert.equal(textOf(byTag(root, 'H1')[0]), 'JefCom / new');
  assert.deepEqual(agentNames(root), ['Working agent']);
  assert.equal(sources.length, 1);
  await follow(ofClass(root, 'back')[0]);
  await nextTurn();
  assert.deepEqual(spaceRows(root).map(({ name }) => name), ['JefCom / new']);
});

test('a confirmed rename keeps its workspace and selection when the catalog refresh fails', async (t) => {
  const row = { name: 'JefCom', root: '/fixture/jefcom', color: 'teal' };
  const newName = 'Renamed / space';
  const calls = [];
  let confirmed = false;
  const env = await phoneViews(t, 'en-GB-x-ack', (path, options) => {
    calls.push([path, options.method || 'GET', options.body && JSON.parse(options.body)]);
    if (path === 'api/workspaces') {
      return confirmed ? answer({ error: 'private detail' }, 503) : answer({ workspaces: [row] });
    }
    assert.equal(path, 'api/workspaces/rename');
    confirmed = true;
    return answer({ ok: true });
  });
  const { root, sources, go, follow } = env;
  const machine = studio([{ id: 'running', cwd: row.root, title: 'Live agent', state: 'idle' }]);
  sources[0].fire('machines', [machine]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, row.name));
  await nextTurn();
  go(`${location.hash}/running`);
  const oldHref = location.hash;
  const agent = agentRow(root, 'Live agent');
  const before = calls.length;
  const form = await fillWorkspaceRename(env, newName);
  await form.fire('submit', { preventDefault() {} });
  await nextTurn();

  assert.equal(location.hash, oldHref.replace(encodeURIComponent(row.name), encodeURIComponent(newName)));
  assert.equal(textOf(byTag(root, 'H1')[0]), newName);
  assert.equal(agentRow(root, 'Live agent'), agent, 'a failed GET leaves the agent row in place');
  assert.equal(agentName(currentAgent(root)), 'Live agent');
  sources[0].fire('machines', [machine]);
  await nextTurn();
  const warning = ofClass(root, 'workspace-notice').find((p) => p.getAttribute('role') === 'status');
  assert.equal(warning.hidden, false);
  assert.equal(textOf(warning), 'Couldn’t load saved workspaces. Showing spaces from available sessions.');
  assert.doesNotMatch(root.textContent, /private detail|This workspace is unavailable/);
  assert.equal(sources.length, 1);
  assert.deepEqual(calls.slice(before), [
    ['api/workspaces/rename', 'POST', { name: row.name, root: row.root, newName }],
    ['api/workspaces', 'GET', undefined],
  ], 'neither the confirmed rename nor the failed catalog read is retried');
});

test('without the desktop app a rename that was not saved does not blame Desktop', async (t) => {
  const env = await phoneViews(t, 'en-x-rename-headless', (path) => path === 'api/workspaces'
    ? answer({ owner: 'server', workspaces: [{ name: 'Shop', root: '/host/shop', color: 'teal' }] })
    : answer({ error: OWN_CATALOG_FAILED }, 503));
  env.sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  env.go('#/spaces');
  await nextTurn();
  await env.follow(workspaceLink(env.root, 'Shop'));
  await nextTurn();
  const form = await fillWorkspaceRename(env, 'Store');
  await form.fire('submit');
  const alert = byTag(env.appEl, 'P').find((p) => p.getAttribute('role') === 'alert' && p.textContent);
  assert.equal(alert?.textContent, 'The host couldn’t save its workspaces.');
});

test('rename distinguishes invalid names, conflicts, unavailable Desktop and unknown outcomes', async (t) => {
  const saved = [{ name: 'JefCom', root: '/fixture/jefcom', color: 'teal' }];
  const writes = [];
  const outcomes = [
    answer({ error: 'private detail' }, 400), answer({ error: 'private detail' }, 409),
    answer({ error: 'private detail' }, 503), null,
  ];
  const env = await phoneViews(t, 'en-AU-x-rename', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: saved });
    writes.push([path, JSON.parse(options.body)]);
    const outcome = outcomes.shift();
    if (!outcome) throw new Error('private detail');
    return outcome;
  });
  const { root, appEl, sources, go, follow } = env;
  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, 'JefCom'));
  await nextTurn();
  const original = location.hash;
  const form = await fillWorkspaceRename(env, ' ');
  await form.fire('submit', { preventDefault() {} });
  assert.equal(writes.length, 0, 'blank input never sends a POST');
  const field = byTag(appEl, 'INPUT')[0];
  field.value = 'Other';
  await field.fire('input');
  const reply = () => byTag(appEl, 'P').find((p) => p.getAttribute('role') === 'alert')?.textContent;
  for (const [i, message] of [
    'Enter a valid workspace name.',
    'That name is already in use or the workspace has changed.',
    'Couldn’t rename it. Check that the host is connected and, if it has the desktop app, that the app is open.',
    'Rename could not be confirmed. Go back to Spaces to check the name before trying again.',
  ].entries()) {
    await form.fire('submit', { preventDefault() {} });
    assert.equal(reply(), message);
    assert.equal(writes.length, i + 1);
    assert.equal(location.hash, original);
    assert.equal(textOf(byTag(root, 'H1')[0]), 'JefCom');
    assert.equal(field.value, 'Other');
  }
  await form.fire('submit', { preventDefault() {} });
  await nextTurn();
  assert.equal(writes.length, 4, 'an unknown result is not retried in this view');
  assert.ok(writes.every(([path, body]) => path === 'api/workspaces/rename' && body.root === saved[0].root));
  assert.doesNotMatch(appEl.textContent, /private detail/);
});

// The conversation of session `id` on machine `m`: its stream (fire its events) and its page.
function conversationOf(t, session, machine = studio([session])) {
  const env = page(t, [machine]);
  const view = app.conversation('m', session.id);
  env.leaves.push(() => view.leave());
  return { ...env, view, stream: env.sources.find((s) => s.url.startsWith('api/session')) };
}
const classed = (root, cls) => all(root).filter((n) => hasClass(n, cls));

test('standalone conversation Details still confirms a close and returns to Inbox', async (t) => {
  const writes = [];
  const { root, appEl, sources, go } = await phoneViews(t, 'en-AU-x-close-conversation', (path, options) => {
    writes.push([path, options.method, JSON.parse(options.body)]);
    return answer({ ok: true });
  });
  sources[0].fire('machines', [studio([{ id: 'a', title: 'Called from Inbox', cwd: '/fixture/inbox' }])]);
  go('#/s/m/a');
  await buttonNamed(root, 'Details: machine, folder, model').click();
  await buttonNamed(appEl, 'Close this session…').click();
  assert.match(textOf(appEl), /Close “Called from Inbox”\?/);
  assert.deepEqual(writes, []);
  await buttonNamed(appEl, 'Close session').click();
  assert.deepEqual(writes, [['api/close', 'POST', { machine: 'm', session: 'a' }]]);
  assert.equal(location.hash, '#/');
});

test('an ended or failed session that sent no conversation stops loading and offers a new session in its folder', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's4', state: 'error', title: 'Fix relay', cwd: '/work/api-server' });
  assert.match(root.textContent, /Loading the conversation…/);
  stream.fire('ended', { reason: 'that session’s agent stopped: the agent exited with code 3' });
  await settle();
  assert.doesNotMatch(root.textContent, /Loading the conversation…/);
  const card = classed(root, 'ended')[0];
  assert.equal(card.hidden, false);
  assert.ok(card.className.includes('error'), 'a failed session is marked as an error');
  assert.equal(textOf(card.childNodes[0]), 'This session stopped with an error');
  assert.match(textOf(card), /That session’s agent stopped: the agent exited with code 3/);
  assert.ok(buttonNamed(card, 'New session in api-server'), 'the way on');
  assert.equal(classed(root, 'composer')[0].hidden, true, 'no composer for a session that is over');
  assert.doesNotMatch(root.textContent, /No messages yet/);
});

test('an ended session that did send its conversation keeps it above the card', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's5', state: 'idle', title: 'Done', cwd: '/work/dotfiles' });
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'ship it' }], state: { isStreaming: false }, questions: [] });
  await settle();
  stream.fire('ended', { reason: 'the machine stopped' });
  await settle();
  assert.match(textOf(classed(root, 'tx')[0]), /ship it/);
  assert.equal(classed(root, 'ended')[0].hidden, false);
  assert.ok(!classed(root, 'ended')[0].className.includes('error'));
});

test('the working strip’s live region holds only its words; the ticking clock sits outside it', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's1', state: 'working', title: 'Busy', since: Date.now() - 5000, cwd: '/work/x' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  await settle();
  const strip = classed(root, 'strip')[0];
  assert.equal(strip.hidden, false);
  const live = all(strip).filter((n) => n.getAttribute?.('role') === 'status');
  assert.equal(live.length, 1);
  assert.equal(textOf(live[0]), 'Working');
  assert.equal(classed(live[0], 'el').length, 0, 'no clock inside the live region');
  assert.equal(classed(strip, 'el').length, 1);
  assert.match(classed(strip, 'el')[0].textContent, /^\d+s$/);
});

test('a question waiting says so under the header, and the strip stays away once the session is over', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's6', state: 'waiting', title: 'Asks', since: Date.now() - 5000, cwd: '/work/x' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: false }, questions: [{ id: 'q1', method: 'confirm', title: 'Publish?' }] });
  await settle();
  const strip = classed(root, 'strip')[0];
  assert.equal(strip.hidden, false, 'a question is shown like work in progress');
  assert.ok(strip.className.includes('waits'), 'in the tone that asks');
  const live = all(strip).filter((n) => n.getAttribute?.('role') === 'status').map(textOf);
  assert.deepEqual(live, ['Needs you']);
  assert.equal(textOf(strip).includes('waiting for an answer'), true);
  // It sits under the header: the screen's own children, before the transcript.
  const screenOf = (el) => all(root).find((n) => n.childNodes?.includes(el));
  const header = classed(root, 'convhead')[0];
  const siblings = screenOf(header).childNodes;
  assert.equal(siblings.indexOf(strip), siblings.indexOf(header) + 1);
  stream.fire('ended', { reason: 'the machine stopped' });
  await settle();
  assert.equal(strip.hidden, true, 'over: the card above the composer explains');
});

test('a run of tool calls is one card: the count heads it and folds the rows, which keep their 44 px', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'working', title: 'Busy', cwd: '/work/x' });
  stream.fire('snapshot', {
    messages: [{ role: 'assistant', content: [
      { type: 'toolCall', id: 't1', name: 'read', arguments: { path: 'a.css' } },
      { type: 'toolCall', id: 't2', name: 'bash', arguments: { command: 'cargo test' } },
    ] }, { role: 'toolResult', toolCallId: 't1', content: 'x' }],
    state: { isStreaming: true }, questions: [],
  });
  await settle();
  const header = () => ofClass(root, 'steps')[0];
  const rows = () => ofClass(root, 'tool');
  assert.equal(header().tagName, 'BUTTON', 'the count is the card header, and it folds');
  assert.equal(textOf(header()), '2 steps · 1 done · 1 running');
  assert.equal(header().getAttribute('aria-expanded'), 'true');
  assert.deepEqual(rows().map((row) => hasClass(row, 'collapsed')), [false, false]);
  await header().click();
  assert.equal(header().getAttribute('aria-expanded'), 'false');
  assert.deepEqual(rows().map((row) => hasClass(row, 'collapsed')), [true, true], 'one card, folded');
  assert.equal(textOf(header()), '2 steps · 1 done · 1 running', 'the count stays while folded');
  await header().click();
  assert.deepEqual(rows().map((row) => hasClass(row, 'collapsed')), [false, false]);
  // The card's own chevron turns with the fold, and the rows stay thumb-sized.
  assert.equal(ofClass(header(), 'tw').length, 1);
  assert.equal(rule('.tool-line').includes('min-height: 44px'), true);
  assert.match(rule('.steps'), /border-radius: var\(--row-radius\) var\(--row-radius\) 0 0/);
  assert.match(rule('.steps + .tool[data-pos=first]'), /border-radius: 0/);
});

test('opening transcript disclosures reveals only their content; closing does not scroll', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'working', title: 'Busy', cwd: '/work/x' });
  stream.fire('snapshot', { messages: turn, state: { isStreaming: true }, questions: [] });
  await settle();
  const tx = ofClass(root, 'tx')[0];
  const header = () => ofClass(root, 'steps')[0];
  const rows = ofClass(root, 'tool');
  tx.bounds = { top: 100, bottom: 600 };
  tx.scrollTop = 500;
  await header().click();
  assert.equal(tx.scrollTop, 500);
  rows[0].bounds = { top: 450, bottom: 494 };
  rows.at(-1).bounds = { top: 538, bottom: 682 };
  await header().click();
  assert.equal(tx.scrollTop, 582, 'reveal the last row, not the end of the transcript');
  const tool = ofClass(rows[0], 'tool-line')[0];
  const detail = ofClass(rows[0], 'tool-detail')[0];
  detail.bounds = { top: 380, bottom: 1300 };
  await tool.click();
  assert.equal(tx.scrollTop, 862, 'for tall output reveal its beginning');
  await tool.click();
  assert.equal(tx.scrollTop, 862, 'closing does not force a scroll');
  detail.bounds = { top: 300, bottom: 500 };
  await tool.click();
  assert.equal(tx.scrollTop, 862, 'already visible output does not move the transcript');
});

// #1338: the keyboard resizes the transcript and iOS resets its scroll on the
// way; that is not the reader scrolling up, so it stays at the end (or as far
// above it as the reader left it).
test('the keyboard opening or closing keeps the transcript where the reader left it', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 10_000 });
  const env = page(t, [studio([{ id: 's8', state: 'working', title: 'Busy', cwd: '/work/x' }])]);
  let resize = () => {};
  globalThis.ResizeObserver = class { constructor(fn) { resize = fn; } observe() {} disconnect() {} };
  const view = app.conversation('m', 's8');
  env.leaves.push(() => view.leave());
  env.sources.find((s) => s.url.startsWith('api/session')).fire('snapshot', { messages: turn, state: { isStreaming: true }, questions: [] });
  await settle();
  const tx = ofClass(env.root, 'tx')[0];
  let top = 0;
  Object.assign(tx, { scrollHeight: 3000, clientHeight: 700 });
  Object.defineProperty(tx, 'scrollTop', {
    get: () => top,
    set: (v) => { top = Math.max(0, Math.min(v, tx.scrollHeight - tx.clientHeight)); },
  });
  resize();
  assert.equal(tx.scrollTop, 2300, 'it starts at the end');
  t.mock.timers.tick(1000);
  // The keyboard opens: the transcript shrinks and iOS resets its scroll
  // before the resize is observed, and again once it is.
  tx.clientHeight = 400;
  top = 0;
  await tx.fire('scroll');
  resize();
  assert.equal(tx.scrollTop, 2600, 'back at the end above the keyboard');
  top = 0;
  await tx.fire('scroll');
  assert.equal(tx.scrollTop, 2600, 'a reset while the keyboard settles is not the reader');
  // The reader scrolls up 600 px from the end, then the keyboard closes.
  t.mock.timers.tick(1000);
  await tx.fire('touchstart');
  tx.scrollTop = 2000;
  await tx.fire('scroll');
  tx.clientHeight = 700;
  resize();
  assert.equal(tx.scrollTop, 1700, 'still 600 px above the end');
  // A scroll the reader makes right after a resize is theirs.
  await tx.fire('touchstart');
  tx.scrollTop = 2300;
  await tx.fire('scroll');
  tx.clientHeight = 400;
  resize();
  assert.equal(tx.scrollTop, 2600, 'they went back to the end, so it follows it');
});

test('new lines arriving while the transcript resizes keep the reader where they were', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 10_000 });
  const env = page(t, [studio([{ id: 's8', state: 'working', title: 'Busy', cwd: '/work/x' }])]);
  let resize = () => {};
  globalThis.ResizeObserver = class { constructor(fn) { resize = fn; } observe() {} disconnect() {} };
  const view = app.conversation('m', 's8');
  env.leaves.push(() => view.leave());
  const events = env.sources.find((s) => s.url.startsWith('api/session'));
  events.fire('snapshot', { messages: turn, state: { isStreaming: true }, questions: [] });
  await settle();
  const tx = ofClass(env.root, 'tx')[0];
  let top = 0;
  Object.assign(tx, { scrollHeight: 3000, clientHeight: 700 });
  Object.defineProperty(tx, 'scrollTop', {
    get: () => top,
    set: (v) => { top = Math.max(0, Math.min(v, tx.scrollHeight - tx.clientHeight)); },
  });
  resize();
  t.mock.timers.tick(1000);
  // The reader scrolls up 600 px from the end.
  await tx.fire('touchstart');
  await tx.fire('touchend');
  tx.scrollTop = 1700;
  await tx.fire('scroll');
  t.mock.timers.tick(1000);
  // In one frame 500 px of new lines arrive below and the keyboard takes 300 px.
  Object.assign(tx, { scrollHeight: 3500, clientHeight: 400 });
  events.fire('record', { type: 'message_start', message: { role: 'user', content: 'and the docs' } });
  await settle();
  assert.ok(tx.textContent.includes('and the docs'), 'the new line was drawn');
  resize();
  assert.equal(tx.scrollTop, 2000, 'the same lines stay at the bottom of the shorter box');
});

// A 1000 px transcript in a 700 px box, read 200 px down (100 px above its
// end). Like a browser, scrollHeight is never less than the box.
async function shortTranscript(t) {
  t.mock.timers.enable({ apis: ['Date'], now: 10_000 });
  const env = page(t, [studio([{ id: 's8', state: 'working', title: 'Busy', cwd: '/work/x' }])]);
  let resize = () => {};
  globalThis.ResizeObserver = class { constructor(fn) { resize = fn; } observe() {} disconnect() {} };
  const view = app.conversation('m', 's8');
  env.leaves.push(() => view.leave());
  const events = env.sources.find((s) => s.url.startsWith('api/session'));
  events.fire('snapshot', { messages: turn, state: { isStreaming: true }, questions: [] });
  await settle();
  const tx = ofClass(env.root, 'tx')[0];
  const size = { content: 1000, box: 700 };
  let top = 0;
  Object.defineProperty(tx, 'scrollHeight', { get: () => Math.max(size.content, size.box) });
  Object.defineProperty(tx, 'clientHeight', { get: () => size.box });
  Object.defineProperty(tx, 'scrollTop', {
    get: () => top,
    set: (v) => { top = Math.max(0, Math.min(v, tx.scrollHeight - tx.clientHeight)); },
  });
  resize();
  t.mock.timers.tick(1000);
  await tx.fire('touchstart');
  await tx.fire('touchend');
  tx.scrollTop = 200;
  await tx.fire('scroll');
  t.mock.timers.tick(1000);
  const redraw = async () => {
    events.fire('record', { type: 'message_start', message: { role: 'user', content: 'and the docs' } });
    await settle();
  };
  const turnOf = () => { t.mock.timers.tick(1000); };
  return { tx, size, resize, redraw, turnOf };
}

test('a box that grows past a short transcript is not counted as new lines', async (t) => {
  const { tx, size, resize, redraw, turnOf } = await shortTranscript(t);
  // The keyboard closes as a line is redrawn: the box outgrows the transcript.
  size.box = 1100;
  await redraw();
  resize();
  turnOf();
  // The keyboard comes back.
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 200, 'back where the reader was');
});

test('a redraw while the whole transcript fits keeps where the reader was', async (t) => {
  const { tx, size, resize, redraw, turnOf } = await shortTranscript(t);
  size.box = 1100;
  resize();
  turnOf();
  await redraw();
  turnOf();
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 200, 'not sent to the end by a box that could not scroll');
});

// Lines that arrive while it all fits can't be measured (scrollHeight is the
// box then); they are counted once it scrolls again.
test('lines arriving while the whole transcript fits keep the same line on top', async (t) => {
  const { tx, size, resize, redraw, turnOf } = await shortTranscript(t);
  size.box = 1100;
  resize();
  turnOf();
  size.content += 80;
  await redraw();
  turnOf();
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 200, 'the 80 new pixels went below the reader');
});

test('lines that make a fitting transcript scroll again keep where the reader was', async (t) => {
  const { tx, size, resize, redraw, turnOf } = await shortTranscript(t);
  size.box = 1100;
  resize();
  turnOf();
  // More lines than the grown box holds, with the box unchanged: the place
  // is still out of reach (only 100 px to scroll), and stays kept through
  // another redraw.
  size.content = 1200;
  await redraw();
  turnOf();
  await redraw();
  turnOf();
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 200, 'the 200 new pixels went below the reader');
  // A scroll the reader makes afterwards sets a new place.
  turnOf();
  await tx.fire('touchstart');
  await tx.fire('touchend');
  tx.scrollTop = 300;
  await tx.fire('scroll');
  turnOf();
  size.box = 600;
  resize();
  assert.equal(tx.scrollTop, 400, 'still 200 px above the end');
});

test('a late scroll from a clamped restoration keeps where the reader was', async (t) => {
  const { tx, size, resize } = await shortTranscript(t);
  size.box = 950;
  resize();
  assert.equal(tx.scrollTop, 0, 'the saved position is out of reach');
  t.mock.timers.tick(500);
  await tx.fire('scroll');
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 200, 'the late event did not replace the saved position');
});

test('a reader scroll while restoration is clamped sets a new position', async (t) => {
  const { tx, size, resize } = await shortTranscript(t);
  size.box = 910;
  resize();
  assert.equal(tx.scrollTop, 0, 'the saved position is out of reach');
  t.mock.timers.tick(500);
  await tx.fire('wheel');
  tx.scrollTop = 5;
  await tx.fire('scroll');
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 215, 'the reader is now 85 px above the end');
});

test('lines arriving as the box grows are all counted', async (t) => {
  const { tx, size, resize, redraw, turnOf } = await shortTranscript(t);
  Object.assign(size, { content: 1500, box: 1100 });
  await redraw();
  resize();
  turnOf();
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 200, 'the same lines on top, the 500 new ones below');
});

test('a drag that began before a resize keeps scrolling, and its momentum too', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 10_000 });
  const env = page(t, [studio([{ id: 's9', state: 'working', title: 'Busy', cwd: '/work/x' }])]);
  let resize = () => {};
  globalThis.ResizeObserver = class { constructor(fn) { resize = fn; } observe() {} disconnect() {} };
  const view = app.conversation('m', 's9');
  env.leaves.push(() => view.leave());
  env.sources.find((s) => s.url.startsWith('api/session')).fire('snapshot', { messages: turn, state: { isStreaming: true }, questions: [] });
  await settle();
  const tx = ofClass(env.root, 'tx')[0];
  let top = 0;
  Object.assign(tx, { scrollHeight: 3000, clientHeight: 700 });
  Object.defineProperty(tx, 'scrollTop', {
    get: () => top,
    set: (v) => { top = Math.max(0, Math.min(v, tx.scrollHeight - tx.clientHeight)); },
  });
  resize();
  t.mock.timers.tick(1000);
  // The reader starts dragging up; as the native pan takes over, the browser
  // cancels the finger's pointer while it stays down. A question card then
  // shrinks the transcript.
  await tx.fire('pointerdown', { pointerType: 'touch' });
  await tx.fire('touchstart');
  await tx.fire('pointercancel', { pointerType: 'touch' });
  tx.scrollTop = 2000;
  await tx.fire('scroll');
  t.mock.timers.tick(50);
  tx.clientHeight = 500;
  resize();
  assert.equal(tx.scrollTop, 2200, 'still 300 px above the end');
  // The same finger keeps dragging.
  t.mock.timers.tick(50);
  tx.scrollTop = 1500;
  await tx.fire('scroll');
  assert.equal(tx.scrollTop, 1500, 'the drag is the reader’s, not the resize’s');
  // The finger lifts and the page coasts on.
  t.mock.timers.tick(50);
  await tx.fire('touchend');
  t.mock.timers.tick(50);
  tx.scrollTop = 1200;
  await tx.fire('scroll');
  assert.equal(tx.scrollTop, 1200, 'momentum after the drag is the reader’s');
  // With no finger on it, a reset right after a resize is put back (#1338).
  t.mock.timers.tick(1000);
  tx.clientHeight = 700;
  resize();
  assert.equal(tx.scrollTop, 1000, 'still 1300 px above the end');
  top = 0;
  await tx.fire('scroll');
  assert.equal(tx.scrollTop, 1000, 'a reset while it settles is not the reader');
});

test('releasing the mouse outside the transcript ends the drag before a resize', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 10_000 });
  const env = page(t, [studio([{ id: 'mouse', state: 'working', title: 'Busy', cwd: '/work/x' }])]);
  const outside = new EventTarget();
  document.addEventListener = outside.addEventListener.bind(outside);
  document.removeEventListener = outside.removeEventListener.bind(outside);
  let resize;
  globalThis.ResizeObserver = class { constructor(fn) { resize = fn; } observe() {} disconnect() {} };
  const view = app.conversation('m', 'mouse');
  env.leaves.push(() => view.leave());
  const tx = ofClass(env.root, 'tx')[0];
  Object.assign(tx, { scrollHeight: 3000, clientHeight: 700 });
  resize();
  t.mock.timers.tick(1000);
  const pointer = { pointerType: 'mouse', pointerId: 1 };
  await tx.fire('pointerdown', pointer);
  tx.scrollTop = 2000;
  await tx.fire('scroll');
  outside.dispatchEvent(Object.assign(new Event('pointerup'), pointer));
  t.mock.timers.tick(50);
  tx.clientHeight = 500;
  resize();
  tx.scrollTop = 0;
  await tx.fire('scroll');
  assert.equal(tx.scrollTop, 2200, 'restore the 300px gap after the resize');
});

test('a tap on transcript text dismisses the composer without disturbing selection or controls', async (t) => {
  const { root } = conversationOf(t, { id: 'tap', state: 'idle', title: 'Tap', cwd: '/work/x' });
  const tx = classed(root, 'tx')[0];
  const field = byTag(classed(root, 'composer')[0], 'TEXTAREA')[0];
  field.focus();
  field.blur = () => { document.activeElement = null; };
  const target = new Dom('p');
  const selection = { isCollapsed: false };
  document.getSelection = () => selection;
  await tx.fire('click', { target });
  assert.equal(document.activeElement, field, 'selecting text');
  selection.isCollapsed = true;
  await tx.fire('touchmove', { target });
  await tx.fire('touchend', { target });
  assert.equal(document.activeElement, field, 'scrolling');
  // A whole selector: `textarea` must not pass for `a`.
  const link = { closest: (selector) => selector.split(',').map((s) => s.trim()).includes('a') ? link : null };
  await tx.fire('click', { target: link });
  assert.equal(document.activeElement, field, 'link');
  await tx.fire('click', { target });
  assert.equal(document.activeElement, null, 'plain text');
});

test('one action in the composer: Stop while the agent works and nothing is typed, Send otherwise', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's1', state: 'working', title: 'Busy', cwd: '/work/x' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  await settle();
  const act = classed(root, 'act')[0];
  assert.equal(act.getAttribute('aria-label'), 'Stop the agent');
  const box = classed(root, 'composer')[0];
  const field = all(box).find((n) => n.tagName === 'TEXTAREA');
  field.value = 'steer left';
  await field.fire('input');
  assert.equal(act.getAttribute('aria-label'), 'Send to the running agent');
  assert.equal(all(root).filter((n) => String(n.className).split(' ').includes('stop')).length, 0, 'no separate Stop button');
});

test('a photo attached while the agent works turns Stop into Send: the tap sends it as a steer and never stops the agent', async (t) => {
  // The picked file read as a browser reads it, to the bytes of `pic()`.
  globalThis.FileReader = class { readAsDataURL(file) { this.result = `data:${file.type};base64,${PNG}`; queueMicrotask(() => this.onload()); } };
  t.after(() => { delete globalThis.FileReader; });
  const { root, stream } = conversationOf(t, { id: 's1', state: 'working', title: 'Busy', cwd: '/work/x' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  await settle();
  const act = classed(root, 'act')[0];
  const picker = byTag(root, 'INPUT').find((n) => n.getAttribute('type') === 'file');
  const attach = async () => {
    for (const fn of picker.listeners.change) fn({ target: { files: [{ name: 'shot.png', type: 'image/png', size: 8 }], value: '' } });
    await settle();
  };
  const commands = () => globalThis.fetch.mock.calls
    .filter(({ arguments: [path] }) => path === 'api/command')
    .map(({ arguments: [, request] }) => JSON.parse(request.body).command);
  assert.equal(act.getAttribute('aria-label'), 'Stop the agent');
  await attach();
  assert.equal(act.getAttribute('aria-label'), 'Send to the running agent', 'a photo is something to send');
  // The tap as a browser runs it: the button's click, then the form's submit unless stopped.
  const before = commands().length; // the screen's own get_state and stats reads
  let stopped = false;
  await Promise.all(act.listeners.click.map((fn) => fn({ type: 'click', currentTarget: act, preventDefault() { stopped = true; } })));
  if (!stopped) await classed(root, 'composer')[0].fire('submit');
  await settle();
  assert.deepEqual(commands().slice(before), [{ type: 'steer', message: '', images: [pic()] }]);
  assert.equal(commands().some((x) => x.type === 'abort'), false, 'the agent is not stopped');
  // Removing the last photo, with nothing typed, gives Stop back.
  await attach();
  assert.equal(act.getAttribute('aria-label'), 'Send to the running agent');
  await buttonNamed(root, 'Remove image 1').click();
  assert.equal(act.getAttribute('aria-label'), 'Stop the agent');
});

// The working line says what the Inbox says: a session whose agent waits on a
// subagent or a background process is working, with no turn of its own running.
test('the working line shows while the Inbox says Working with no turn running, the composer still sends a prompt, and the line goes when the Inbox stops saying it', async (t) => {
  const busy = { id: 's7', state: 'working', title: 'Waits on a worker', since: Date.now() - 60000, cwd: '/work/x' };
  const { root, stream, view } = conversationOf(t, busy);
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'port it' }], state: { isStreaming: false }, questions: [] });
  await settle();
  const strip = classed(root, 'strip')[0];
  assert.equal(strip.hidden, false, 'the Inbox says Working: so does the conversation');
  assert.equal(textOf(all(strip).find((n) => n.getAttribute?.('role') === 'status')), 'Working');
  // What is sent is a prompt, not a steer: no turn of the agent's own runs.
  const act = classed(root, 'act')[0];
  assert.equal(act.getAttribute('aria-label'), 'Send');
  const field = all(classed(root, 'composer')[0]).find((n) => n.tagName === 'TEXTAREA');
  assert.equal(field.placeholder, 'Message the agent…');
  field.value = 'and then the docs';
  await field.fire('input');
  assert.equal(act.getAttribute('aria-label'), 'Send');
  const commands = () => globalThis.fetch.mock.calls
    .filter(({ arguments: [path] }) => path === 'api/command')
    .map(({ arguments: [, request] }) => JSON.parse(request.body).command);
  const before = commands().length; // the screen's own reads
  await classed(root, 'composer')[0].fire('submit');
  await settle();
  assert.deepEqual(commands().slice(before), [{ type: 'prompt', message: 'and then the docs' }]);
  app.state.machines = [studio([{ ...busy, state: 'idle' }])];
  view.machines();
  assert.equal(strip.hidden, true, 'the Inbox says it is done: the line goes');
});

// Once the host goes quiet the Inbox no longer says Working: neither does the
// conversation, unless a turn of the agent's own runs.
test('the working line the Inbox gave goes when the host goes quiet, and a running turn keeps it', async (t) => {
  const busy = { id: 's8', state: 'working', title: 'Waits on a worker', since: Date.now() - 60000, cwd: '/work/x' };
  const { root, stream, view } = conversationOf(t, busy);
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'port it' }], state: { isStreaming: false }, questions: [] });
  await settle();
  const strip = classed(root, 'strip')[0];
  assert.equal(strip.hidden, false, 'connected, the Inbox says Working');
  Object.assign(app.state, { linked: false, tried: true });
  view.machines();
  assert.equal(strip.hidden, true, 'the Inbox no longer says Working: the line goes');
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'port it' }], state: { isStreaming: true }, questions: [] });
  await settle();
  assert.equal(strip.hidden, false, 'a turn of its own runs: the line stays');
});

// The Inbox puts an unreachable machine's sessions in Offline, whatever state
// they were last in: the conversation doesn't say Working for them either.
test('the working line the Inbox gave goes when the session\'s machine is out of reach, and a running turn keeps it', async (t) => {
  const busy = { id: 's9', state: 'working', title: 'Waits on a worker', since: Date.now() - 60000, cwd: '/work/x' };
  const { root, stream, view } = conversationOf(t, busy);
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'port it' }], state: { isStreaming: false }, questions: [] });
  await settle();
  const strip = classed(root, 'strip')[0];
  assert.equal(strip.hidden, false, 'reachable, the Inbox says Working');
  app.state.machines = [studio([busy], { status: 'unreachable' })];
  view.machines();
  assert.equal(strip.hidden, true, 'the Inbox says Offline: the line goes');
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'port it' }], state: { isStreaming: true }, questions: [] });
  await settle();
  assert.equal(strip.hidden, false, 'a turn of its own runs: the line stays');
});

test('answering an approval leaves «Approved · time» where it was asked; denying leaves «Denied»', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's3', state: 'waiting', title: 'Prune', cwd: '/work/engram' });
  const ask = { id: 'q1', method: 'confirm', title: 'Run this command?', message: 'engram prune --older-than 90d' };
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'prune' }], state: { isStreaming: true }, questions: [ask] });
  await settle();
  assert.equal(classed(root, 'trail').length, 0);
  await buttonNamed(root, 'Approve').click();
  await settle();
  const [trail] = classed(root, 'trail');
  assert.ok(trail, 'the decision stays in the transcript');
  assert.match(textOf(trail), /^Approved · .+ engram prune --older-than 90d$/);
  assert.equal(byTag(trail, 'TIME').length, 1, 'with its time');
  assert.equal(trail.getAttribute('role'), 'status');
  assert.ok(classed(classed(root, 'tx')[0], 'trail').length === 1, 'inside the conversation');
  stream.fire('resolved', { id: 'q1' });
  await settle();
  assert.equal(classed(root, 'ask').length, 0, 'the question card is gone');
  assert.equal(classed(root, 'trail').length, 1, 'the trail is not');
});

test('denying an approval leaves «Denied · time», marked as a refusal', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's2', state: 'waiting', title: 'Other', cwd: '/work/b' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [{ id: 'q2', method: 'confirm', title: 'Run?', message: 'rm -rf build' }] });
  await settle();
  await buttonNamed(root, 'Deny').click();
  await settle();
  const [denied] = classed(root, 'trail');
  assert.match(textOf(denied), /^Denied · /);
  assert.ok(denied.className.includes('bad'));
});

test('the approval trail renders for every way of answering', () => {
  fakeDom();
  const { answered } = transcriptModel();
  app.useTexts(botCatalog);
  const at = new Date(2026, 11, 10, 11, 6).getTime();
  const q = (method, message) => ({ req: { id: 'x', method, message } });
  const said = (item) => textOf(renderItem(item));
  assert.match(said(answered(q('confirm', 'npm publish'), { confirmed: true }, at)), /^Approved · .*11.*06.* npm publish$/);
  assert.match(said(answered(q('confirm', 'npm publish'), { confirmed: false }, at)), /^Denied · /);
  assert.match(said(answered(q('select', 'pick'), { value: 'All projects' }, at)), /^Answered · .* All projects$/);
  assert.match(said(answered(q('select', 'pick'), { cancelled: true }, at)), /^Dismissed · /);
  app.useTexts(null);
  delete globalThis.document; delete globalThis.Node;
});

test('a sheet has a grabber, makes the page inert, keeps Tab inside and gives focus back on Escape', (t) => {
  const { appEl } = page(t);
  const behind = new Dom('div');
  behind.className = 'screen';
  appEl.append(behind);
  const opener = new Dom('button');
  document.activeElement = opener;
  const events = [];
  document.addEventListener = (name, fn) => events.push([name, fn]);
  document.removeEventListener = (name, fn) => events.splice(events.findIndex(([n, f]) => n === name && f === fn), 1);
  const sheet = app.openSheet('Model', [new Dom('button'), new Dom('button')]);
  const back = appEl.children.find((n) => n.className.includes('sheet-back'));
  assert.equal(classed(back, 'grab').length, 1, 'a grabber');
  assert.equal(behind.inert, true, 'the page behind is inert');
  const key = (name, extra = {}) => { const e = { key: name, preventDefault() { this.prevented = true; }, ...extra }; events.forEach(([, fn]) => fn(e)); return e; };
  const stops = back.querySelectorAll('button, [href]');
  stops.at(-1).focus();
  assert.equal(key('Tab').prevented, true, 'Tab past the last control wraps');
  assert.equal(document.activeElement, stops[0]);
  assert.equal(key('Tab', { shiftKey: true }).prevented, true, 'Shift+Tab before the first wraps back');
  assert.equal(document.activeElement, stops.at(-1));
  key('Escape');
  assert.equal(behind.inert, false, 'the page is live again');
  assert.equal(document.activeElement, opener, 'focus goes back to what opened it');
  assert.equal(appEl.children.includes(back), false);
  void sheet;
});

// The search row the model and the profile sheets open with. The models and
// profiles are the ones those sheets already list, and `route` answers them.
const modelList = [
  { id: 'opus-5.5', name: 'Opus 5.5', provider: 'anthropic', contextWindow: 200000, reasoning: true },
  { id: 'sonnet-5.5', name: 'Sonnet 5.5', provider: 'anthropic', contextWindow: 200000, reasoning: true, input: ['text', 'image'] },
  { id: 'gemini-3-flash', name: 'Gemini 3 Flash', provider: 'google', contextWindow: 1000000, input: ['text', 'image'] },
  { id: 'gemini-3-pro', name: 'Gemini 3 Pro', provider: 'google', contextWindow: 1000000, reasoning: true },
  { id: 'gpt-5.2', name: 'GPT-5.2', provider: 'openai', contextWindow: 400000, reasoning: true },
];
const profileSet = {
  balanced: { orchestrator: { model: 'Opus 5.5', thinking: 'medium' } },
  'deep-review': { orchestrator: { model: 'Opus 5.5', thinking: 'high' } },
  'fast-triage': { orchestrator: { model: 'Haiku 4.5', thinking: 'low' } },
  reviewer: { orchestrator: { model: 'Sonnet 5.5', thinking: 'medium' } },
};
function listSheet(t, route) {
  const env = page(t, [studio([{ id: 's1', state: 'idle', title: 'Work', cwd: '/work/x' }])], route);
  const view = app.conversation('m', 's1');
  env.leaves.push(() => view.leave());
  const stream = env.sources.find((s) => s.url.startsWith('api/session'));
  return { ...env, view, stream };
}
const sheetBodyOf = (env) => ofClass(env.appEl, 'sheet-body')[0];
const listRows = (body) => byTag(body, 'LI').filter((li) => all(li).some((n) => n.tagName === 'BUTTON'));
const rowName = (li) => byTag(li, 'B')[0].textContent;
const shownRows = (body) => listRows(body).filter((li) => !li.hidden).map(rowName);
const shownHeads = (body) => ofClass(body, 'grp').filter((grp) => !grp.hidden).map((grp) => textOf(ofClass(grp, 'eyebrow')[0]));
const countLine = (body) => textOf(ofClass(body, 'count')[0]);
const searchField = (body) => byTag(body, 'INPUT')[0];
const clearField = (body) => byTag(ofClass(body, 'find')[0], 'BUTTON')[0];
const noMatch = (body) => ofClass(body, 'no-match')[0];
const typed = async (body, text) => {
  const input = searchField(body());
  input.value = text;
  await input.fire('input');
  return input;
};

test('the model sheet filters as the reader types, keeps only the provider headers with rows, and counts what is left', async (t) => {
  const sent = [];
  const env = listSheet(t, async (path, request) => {
    if (path === 'api/command' && request?.method === 'POST') {
      const { command } = JSON.parse(request.body);
      sent.push(command);
      if (command.type === 'get_available_models') return answer({ data: { models: modelList } });
    }
    return answer({ ok: true, success: true, data: {} });
  });
  env.stream.fire('snapshot', { messages: [], state: { model: { id: 'opus-5.5', name: 'Opus 5.5', provider: 'anthropic' }, isStreaming: false }, questions: [] });
  await settle();
  await buttonNamed(env.root, 'Model: Opus 5.5. Change it').click();
  await settle();
  const body = () => sheetBodyOf(env);
  assert.equal(textOf(byTag(ofClass(env.appEl, 'sheet-back')[0], 'H2')[0]), 'Model');
  // The row is a search: a field of its own, the count in words, and the clear control.
  assert.equal(ofClass(body(), 'find')[0].getAttribute('role'), 'search');
  assert.equal(searchField(body()).getAttribute('type'), 'search');
  assert.equal(searchField(body()).getAttribute('aria-label'), 'Search models');
  assert.equal(ofClass(body(), 'count')[0].getAttribute('role'), 'status');
  assert.equal(ofClass(body(), 'count')[0].getAttribute('aria-live'), 'polite');
  assert.equal(countLine(body()), '5 models');
  assert.deepEqual(shownHeads(body()), ['Claude', 'Gemini', 'OpenAI']);
  assert.equal(clearField(body()).hidden, true, 'nothing to clear yet');
  // The row stays under the sheet header, its field is 44 px and its text 16 px.
  assert.match(rule('.find'), /position: sticky/);
  assert.match(rule('.find label'), /height: 44px/);
  assert.match(rule('.find input'), /font-size: var\(--title-size\)/);
  // A name narrows the rows and takes the empty provider headers with it.
  await typed(body, 'gem');
  assert.deepEqual(shownRows(body()), ['Gemini 3 Flash', 'Gemini 3 Pro']);
  assert.deepEqual(shownHeads(body()), ['Gemini'], 'only the provider with rows is left');
  assert.equal(countLine(body()), '2 of 5 models · matching “gem”');
  assert.equal(clearField(body()).hidden, false);
  // A provider and an id are searched as well as the name.
  await typed(body, 'openai');
  assert.deepEqual(shownRows(body()), ['GPT-5.2']);
  assert.equal(countLine(body()), '1 of 5 models · matching “openai”');
  await typed(body, 'Gemini-3-Flash'.toLowerCase());
  assert.deepEqual(shownRows(body()), ['Gemini 3 Flash'], 'the id matches, in any case');
  // Clear puts every row back and gives the caret to the field.
  await clearField(body()).click();
  assert.deepEqual(shownRows(body()).length, 5);
  assert.deepEqual(shownHeads(body()), ['Claude', 'Gemini', 'OpenAI']);
  assert.equal(countLine(body()), '5 models');
  assert.equal(searchField(body()).value, '');
  assert.equal(document.activeElement, searchField(body()));
  // Nothing matches: the sheet says so and offers the way back.
  await typed(body, 'gpt-6');
  assert.deepEqual(shownRows(body()), []);
  assert.deepEqual(shownHeads(body()), []);
  assert.equal(countLine(body()), '0 of 5 models · matching “gpt-6”');
  assert.equal(noMatch(body()).hidden, false);
  assert.equal(textOf(byTag(noMatch(body()), 'H3')[0]), 'No model matches');
  assert.match(textOf(byTag(noMatch(body()), 'P')[0]), /“gpt-6”/);
  await buttonNamed(noMatch(body()), 'Show every model').click();
  assert.equal(noMatch(body()).hidden, true);
  assert.deepEqual(shownRows(body()).length, 5);
  // Applying one still works exactly as before, from the filtered list.
  await typed(body, 'gpt-5');
  await byTag(listRows(body()).find((li) => rowName(li) === 'GPT-5.2'), 'BUTTON')[0].click();
  await settle();
  assert.deepEqual(sent.filter((command) => command.type === 'set_model'), [{ type: 'set_model', provider: 'openai', modelId: 'gpt-5.2' }]);
  assert.equal(ofClass(env.appEl, 'sheet-back').length, 0, 'the sheet closes on the model it applied');
});

test('the profile sheet searches the names and the summary each profile already shows', async (t) => {
  const asked = [];
  const env = listSheet(t, async (path, request) => {
    if (path === 'api/desktop' && request?.method === 'POST') {
      const { method, params } = JSON.parse(request.body);
      asked.push([method, params]);
      if (method === 'get_config') return answer({ data: { value: { profiles: profileSet, active: 'balanced' } } });
      if (method === 'apply_profile') return answer({ data: { status: 'applied' } });
    }
    return answer({ ok: true, success: true, data: {} });
  });
  await settle();
  await buttonNamed(env.root, 'Profiles').click();
  await settle();
  const body = () => sheetBodyOf(env);
  assert.equal(textOf(byTag(ofClass(env.appEl, 'sheet-back')[0], 'H2')[0]), 'Profiles');
  assert.equal(searchField(body()).getAttribute('aria-label'), 'Search profiles');
  assert.equal(countLine(body()), '4 profiles');
  assert.deepEqual(shownRows(body()), ['balanced', 'deep-review', 'fast-triage', 'reviewer']);
  await typed(body, 'rev');
  assert.deepEqual(shownRows(body()), ['deep-review', 'reviewer']);
  assert.equal(countLine(body()), '2 of 4 profiles · matching “rev”');
  // What the profile sets is searched too, not only its name.
  await typed(body, 'sonnet');
  assert.deepEqual(shownRows(body()), ['reviewer']);
  assert.equal(countLine(body()), '1 of 4 profiles · matching “sonnet”');
  await typed(body, 'zzz');
  assert.equal(noMatch(body()).hidden, false);
  assert.equal(textOf(byTag(noMatch(body()), 'H3')[0]), 'No profile matches');
  assert.match(textOf(byTag(noMatch(body()), 'P')[0]), /“zzz”/);
  await buttonNamed(noMatch(body()), 'Show every profile').click();
  assert.deepEqual(shownRows(body()).length, 4);
  assert.equal(countLine(body()), '4 profiles');
  // Applying one still works exactly as before, from the list the search drew.
  await byTag(listRows(body()).find((li) => rowName(li) === 'reviewer'), 'BUTTON')[0].click();
  await settle();
  assert.deepEqual(asked.filter(([method]) => method === 'apply_profile'), [['apply_profile', { profile: 'reviewer', mode: 'session' }]]);
  assert.match(textOf(body()), /Using “reviewer” in this session\./);
});

// The stylesheet.
// `/resume` and `/reload` from the composer: `desktop` answers the session's
// Desktop requests, `restart` the restart; every POST is kept in `sent`.
const past = (id, extra = {}) => ({ id, firstMessage: `Talk ${id}`, modified: Date.now(), messageCount: 3, project: 'x', current: false, ...extra });
async function slashOf(t, { desktop = () => ({ ok: true, data: {} }), restart = () => answer({ ok: true }), entry = {} } = {}) {
  const sent = [];
  const env = page(t, [studio([{ id: 's1', state: 'idle', title: 'Work', cwd: '/work/x', ...entry }])], async (path, req) => {
    const body = JSON.parse(req.body);
    if (path === 'api/desktop' && !['list_sessions', 'switch_session'].includes(body.method)) return answer({ ok: true, data: {} });
    if (path === 'api/command' && /^get_/.test(body.command.type)) return answer({ success: true, data: {} });
    sent.push([path, body]);
    if (path === 'api/restart') return restart();
    if (path === 'api/desktop') return answer(await desktop(body.method, body.params));
    return answer({ success: true, data: {} });
  });
  const view = app.conversation('m', 's1');
  env.leaves.push(() => view.leave());
  const streams = () => env.sources.filter((s) => s.url.startsWith('api/session'));
  const says = async (text, working = false) => {
    streams().at(-1).fire('snapshot', { messages: [{ role: 'user', content: text }], state: { isStreaming: working }, questions: [] });
    await settle();
  };
  await says('the first talk', entry.state === 'working');
  const field = byTag(env.root, 'TEXTAREA').find((n) => n.getAttribute('id') === 'composer');
  const submit = async (text) => {
    field.value = text;
    await classed(env.root, 'composer')[0].fire('submit');
    await settle();
  };
  const error = () => textOf(classed(classed(env.root, 'composer')[0], 'err')[0]);
  return { ...env, sent, streams, says, field, submit, error, transcript: () => textOf(classed(env.root, 'tx')[0]) };
}
const listing = (...sessions) => ({ ok: true, data: { sessions } });
const paths = (sent) => sent.map(([path]) => path);

test('only /resume and /reload alone are commands: anything more is a prompt', async (t) => {
  const env = await slashOf(t, { desktop: () => listing(past('a')) });
  await env.submit('/resume extra');
  await env.submit('/reload now');
  assert.deepEqual(env.sent.map(([, body]) => body.command), [{ type: 'prompt', message: '/resume extra' }, { type: 'prompt', message: '/reload now' }]);
  env.sent.length = 0;
  await env.submit('  /resume ');
  await env.submit(' /reload\n');
  assert.deepEqual(paths(env.sent), ['api/desktop', 'api/restart']);
});

test('a command with an image attached stays a message', async (t) => {
  globalThis.FileReader = class { readAsDataURL(file) { this.result = `data:${file.type};base64,${PNG}`; queueMicrotask(() => this.onload()); } };
  t.after(() => { delete globalThis.FileReader; });
  const env = await slashOf(t);
  const picker = byTag(env.root, 'INPUT').find((n) => n.getAttribute('type') === 'file');
  for (const fn of picker.listeners.change) fn({ target: { files: [{ name: 'shot.png', type: 'image/png', size: 8 }], value: '' } });
  await settle();
  await env.submit('/reload');
  assert.deepEqual(env.sent.map(([, body]) => body.command), [{ type: 'prompt', message: '/reload', images: [pic()] }]);
});

test('/resume lists the folder’s conversations page by page, marks the current one, and shows the one chosen', async (t) => {
  const env = await slashOf(t, { desktop: (method, params) => {
    if (method === 'switch_session') return { ok: true, data: { id: params.id, changed: true } };
    return params.cursor
      ? listing(past('c'))
      : { ok: true, data: { sessions: [past('a', { current: true }), past('b', { name: 'Release prep' })], nextCursor: 'p2' } };
  } });
  await env.submit('/resume');
  const body = sheetBodyOf(env);
  assert.deepEqual(shownRows(body), ['Talk a', 'Release prep']);
  const buttons = () => byTag(body, 'BUTTON').filter((b) => hasClass(b, 'opt'));
  assert.deepEqual(buttons().map((b) => b.getAttribute('aria-current')), ['true', null]);
  await buttonNamed(body, 'Load older conversations').click();
  await settle();
  assert.deepEqual(shownRows(body), ['Talk a', 'Release prep', 'Talk c']);
  assert.equal(buttonNamed(body, 'Load older conversations').hidden, true, 'no more pages');
  await buttons()[2].click();
  await settle();
  assert.deepEqual(env.sent.map(([, { machine, session, method, params }]) => [machine, session, method, params]), [
    ['m', 's1', 'list_sessions', { scope: 'project' }],
    ['m', 's1', 'list_sessions', { scope: 'project', cursor: 'p2' }],
    ['m', 's1', 'switch_session', { scope: 'project', id: 'c' }],
  ]);
  assert.equal(sheetBodyOf(env), undefined, 'the sheet closed');
  assert.equal(env.field.value, '');
  assert.equal(env.streams().length, 2, 'a fresh stream');
  assert.equal(env.streams()[0].readyState, 2, 'the old one is closed');
  await env.says('the older talk');
  assert.match(env.transcript(), /the older talk/);
  assert.doesNotMatch(env.transcript(), /the first talk/);
});

test('/resume on the current conversation only closes the sheet', async (t) => {
  const env = await slashOf(t, { desktop: () => listing(past('a', { current: true })) });
  await env.submit('/resume');
  await byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
  await settle();
  assert.equal(sheetBodyOf(env), undefined);
  assert.equal(env.sent.length, 1, 'no switch');
  assert.equal(env.streams().length, 1);
});

test('a switch whose answer is lost shows what the session has now', async (t) => {
  const env = await slashOf(t, { desktop: (method) => {
    if (method === 'switch_session') throw new TypeError('network');
    return listing(past('b'));
  } });
  await env.submit('/resume');
  await byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
  await settle();
  assert.match(textOf(sheetBodyOf(env)), /Couldn’t resume it/);
  assert.equal(env.streams().length, 2, 'a fresh stream');
});

test('after a switch whose answer is lost, the conversation marked before can be picked again', async (t) => {
  let lost = true;
  const env = await slashOf(t, { desktop: (method, params) => {
    if (method === 'list_sessions') return listing(past('a', { current: true }), past('b'));
    if (lost) throw new TypeError('network');
    return { ok: true, data: { id: params.id, changed: true } };
  } });
  await env.submit('/resume');
  const rows = () => byTag(sheetBodyOf(env), 'BUTTON').filter((b) => hasClass(b, 'opt'));
  await rows()[1].click();
  await settle();
  assert.deepEqual(rows().map((b) => b.getAttribute('aria-current')), [null, null], 'nobody knows which one is open');
  await env.says('talk b');
  lost = false;
  await rows()[0].click();
  await settle();
  assert.deepEqual(env.sent.filter(([, b]) => b.method === 'switch_session').map(([, b]) => b.params.id), ['b', 'a']);
  assert.equal(sheetBodyOf(env), undefined, 'the sheet closed');
  assert.equal(env.streams().length, 3, 'a fresh stream');
});

test('from a switch until its conversation shows nothing typed is sent, however often its stream is refused; a refused switch, or a stream that is over, ends the wait', async (t) => {
  let finish;
  const env = await slashOf(t, { desktop: (method) => (method === 'list_sessions'
    ? listing(past('b'))
    : new Promise((resolve, reject) => { finish = { resolve, reject }; })) });
  const pick = async () => {
    await env.submit('/resume');
    byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
    await settle();
  };
  const sends = async (text) => {
    env.sent.length = 0;
    await env.submit(text);
    return env.sent.some(([, body]) => body.command?.message === text);
  };
  const changed = { ok: true, data: { id: 'b', changed: true } };

  await pick();
  assert.equal(await sends('while it switches'), false);
  assert.equal(env.field.value, 'while it switches', 'the typed text stays');
  finish.resolve(changed);
  await settle();
  assert.equal(await sends('before it shows'), false);
  await env.says('talk b');
  assert.equal(await sends('once it shows'), true);

  await pick();
  finish.resolve({ ok: false, error: { code: 'not_found', message: 'No such session' } });
  await settle();
  assert.equal(await sends('refused'), true);

  await pick();
  finish.reject(new TypeError('network'));
  await settle();
  assert.equal(await sends('its answer was lost'), false);
  // The browser is reconnecting: the conversation is still on its way.
  env.streams().at(-1).readyState = 0;
  env.streams().at(-1).fire('error', {});
  assert.equal(await sends('reconnecting'), false);
  env.streams().at(-1).readyState = 2;
  env.streams().at(-1).fire('error', {});
  await settle();
  assert.equal(await sends('its stream was refused'), false, 'the stream tries again by itself');
  await env.says('talk b, back');
  assert.equal(await sends('it shows after the refusal'), true);

  await pick();
  finish.resolve(changed);
  await settle();
  env.streams().at(-1).fire('ended', { reason: 'the machine stopped' });
  await settle();
  assert.equal(classed(env.root, 'ended')[0].hidden, false, 'over, not waiting');
});

// Pick the one conversation `/resume` lists, and let the switch end.
async function switched(env) {
  await env.submit('/resume');
  await byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
  await settle();
}
const switching = (method, params) => (method === 'list_sessions' ? listing(past('b')) : { ok: true, data: { id: params.id, changed: true } });

test('the wait for a switched conversation ends when it is drawn, not when it arrives nor by an earlier frame', async (t) => {
  const env = await slashOf(t, { desktop: switching });
  await switched(env);
  const frames = [];
  globalThis.requestAnimationFrame = (fn) => frames.push(fn);
  const draw = () => frames.splice(0).forEach((fn) => fn());
  const sends = async (text) => {
    env.sent.length = 0;
    await env.submit(text);
    return env.sent.length > 0;
  };
  env.streams().at(-1).fire('record', { type: 'agent_start' });
  env.streams().at(-1).fire('record', { type: 'agent_settled' });
  assert.equal(frames.length, 1);
  draw();
  assert.equal(await sends('after an unrelated frame'), false);
  await env.says('talk b');
  assert.doesNotMatch(env.transcript(), /talk b/);
  assert.equal(await sends('before it is drawn'), false);
  draw();
  assert.match(env.transcript(), /talk b/);
  assert.equal(await sends('once it is drawn'), true);
});

// The page's streams, with time in the test's hands.
function streamsOf(t) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const env = page(t, [studio([{ id: 's1', state: 'idle', title: 'Work', cwd: '/work/x' }])]);
  const view = app.conversation('m', 's1');
  env.leaves.push(() => view.leave());
  return { view, streams: () => env.sources.filter((s) => s.url.startsWith('api/session')) };
}
const drop = (source, readyState) => {
  source.readyState = readyState;
  source.fire('error', {});
};

test('back in the foreground, a stream still reconnecting starts over and an open one stays', (t) => {
  const { view, streams } = streamsOf(t);
  view.revive();
  assert.equal(streams().length, 1);
  drop(streams()[0], 0);
  view.revive();
  assert.equal(streams().length, 2);
  assert.equal(streams()[0].readyState, 2, 'the hung one is closed');
});

test('a stream that hangs while connecting gives way to a new one, until one opens', (t) => {
  const { streams } = streamsOf(t);
  drop(streams()[0], 0);
  t.mock.timers.tick(9999);
  assert.equal(streams().length, 1, 'the browser gets its time to reconnect');
  t.mock.timers.tick(1);
  assert.equal(streams().length, 2);
  // This one never answers either, not even with an error.
  streams()[1].readyState = 0;
  t.mock.timers.tick(10000);
  assert.equal(streams().length, 3);
  t.mock.timers.tick(60000);
  assert.equal(streams().length, 3, 'an open one is left alone');
});

test('unlocking the phone reopens the host’s stream when it was left reconnecting', async (t) => {
  const { sources } = await phoneViews(t, 'en-x-unlock');
  const hosts = () => sources.filter((s) => s.url === 'api/events');
  drop(hosts()[0], 0);
  document.visibilityState = 'hidden';
  document.fire('visibilitychange');
  assert.equal(hosts().length, 1, 'locking opens nothing');
  document.visibilityState = 'visible';
  document.fire('visibilitychange');
  assert.equal(hosts().length, 2);
  assert.equal(hosts()[0].readyState, 2);
});

test('a session left while its stream reconnects opens no other', (t) => {
  const { view, streams } = streamsOf(t);
  drop(streams()[0], 0);
  view.leave();
  view.revive();
  t.mock.timers.tick(60000);
  assert.equal(streams().length, 1);
});

test('a switched session whose stream is refused until its machine no longer lists it is over, not waiting', async (t) => {
  const env = await slashOf(t, { desktop: switching });
  await switched(env);
  const refuse = () => {
    env.streams().at(-1).readyState = 2;
    env.streams().at(-1).fire('error', {});
  };
  for (let i = 0; i < 3; i++) refuse();
  const composer = classed(env.root, 'composer')[0];
  assert.equal(Boolean(composer.hidden), false, 'still listed: it goes on trying');
  app.state.machines = [studio([], { sessionsKnown: true })];
  refuse();
  assert.equal(composer.hidden, true);
  assert.equal(classed(env.root, 'ended')[0].hidden, false);
});

test('a form is not sent while the conversation changes, says why, and can be sent once it shows', async (t) => {
  let finish;
  const env = await slashOf(t, { desktop: (method) => (method === 'list_sessions'
    ? listing(past('b')) : new Promise((resolve) => { finish = resolve; })) });
  const show = async () => {
    env.streams().at(-1).fire('snapshot', { messages: [
      { role: 'assistant', content: [{ type: 'toolCall', id: 'g1', name: 'gentle_ui', arguments: {} }] },
      { role: 'toolResult', toolCallId: 'g1', content: 'drawn', details: { id: 'f', version: 1, kind: 'form', spec: { fields: [{ id: 'name', label: 'Name', default: 'Ana' }] } } },
    ], state: {}, questions: [] });
    await settle();
  };
  await show();
  const submit = async () => {
    env.sent.length = 0;
    const form = classed(env.root, 'gform')[0];
    await form.fire('submit');
    await settle();
    return [env.sent.length, textOf(classed(form, 'err')[0]), textOf(byTag(form, 'BUTTON').at(-1))];
  };
  const refused = [0, 'This session is changing its conversation. Try again once it shows.', 'Submit'];
  await env.submit('/resume');
  byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
  await settle();
  assert.deepEqual(await submit(), refused, 'while it switches');
  finish({ ok: true, data: { id: 'b', changed: true } });
  await settle();
  assert.deepEqual(await submit(), refused, 'before it shows');
  await show();
  assert.deepEqual(await submit(), [1, '', 'Submitted']);
});

test('/resume says in the sheet why there is nothing to resume or why a switch did not happen', async (t) => {
  let list = () => listing();
  let change = () => ({ ok: true, data: { id: 'b', changed: false, cancelled: true } });
  const env = await slashOf(t, { desktop: (method) => (method === 'list_sessions' ? list() : change()) });
  await env.submit('/resume');
  assert.match(textOf(sheetBodyOf(env)), /No past conversations in this folder/);
  list = () => ({ ok: false, error: { code: 'unsupported_method', message: 'Unsupported method' } });
  await env.submit('/resume');
  assert.match(textOf(sheetBodyOf(env)), /Couldn’t list the conversations: Unsupported method/);
  assert.equal(env.field.value, '/resume', 'the typed text stays');
  list = () => listing(past('b'));
  await env.submit('/resume');
  const pick = async () => {
    await byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
    await settle();
  };
  await pick();
  assert.match(textOf(sheetBodyOf(env)), /The switch was cancelled/);
  change = () => ({ ok: false, error: { code: 'not_found', message: 'No such session' } });
  await pick();
  assert.match(textOf(sheetBodyOf(env)), /Couldn’t resume it: No such session/);
  assert.equal(env.streams().length, 1, 'the conversation on screen stays');
  assert.match(env.transcript(), /the first talk/);
});

test('while the session works, /resume switches nothing and /reload restarts nothing, and both say so', async (t) => {
  const env = await slashOf(t, { entry: { state: 'working' }, desktop: () => listing(past('b')) });
  await env.submit('/reload');
  assert.match(env.error(), /still working/);
  assert.equal(env.field.value, '/reload');
  await env.submit('/resume');
  await byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
  await settle();
  assert.match(textOf(sheetBodyOf(env)), /still working/);
  assert.deepEqual(env.sent.map(([path, body]) => [path, body.method]), [['api/desktop', 'list_sessions']]);
});

test('/reload restarts the agent and follows it on the same page, though its old stream ends first', async (t) => {
  let done;
  const env = await slashOf(t, { restart: () => new Promise((resolve) => { done = () => resolve(answer({ ok: true })); }) });
  await env.submit('/reload');
  assert.deepEqual(env.sent, [['api/restart', { machine: 'm', session: 's1' }]]);
  env.streams()[0].fire('ended', { reason: "the session's agent restarted" });
  await settle();
  assert.equal(classed(env.root, 'ended')[0].hidden, true, 'not over: it is starting again');
  done();
  await settle();
  assert.equal(env.streams().length, 2);
  assert.equal(env.field.value, '');
  await env.says('the first talk, resumed');
  assert.match(env.transcript(), /the first talk, resumed/);
  // Over for good later: said as always.
  env.streams()[1].fire('ended', { reason: 'the machine stopped' });
  await settle();
  assert.equal(classed(env.root, 'ended')[0].hidden, false);
});

test('a /reload the host refuses says why and keeps the typed text and the conversation', async (t) => {
  const env = await slashOf(t, { restart: () => answer({ error: 'studio said no' }) });
  await env.submit('/reload');
  assert.match(env.error(), /Couldn’t reload it: studio said no/);
  assert.equal(env.field.value, '/reload');
  assert.equal(env.streams().length, 1);
});

const sheetCss = readFileSync(new URL('../app.css', import.meta.url), 'utf8');
test('icons are boxes, not text: a wrapper can never lift one off its centre', () => {
  // The pill and the strip wrap their icon in a span; an inline SVG there sits
  // on the text baseline and rides high in the row. A block box centres in
  // both, so no wrapper has to know.
  assert.match(rule('svg.i'), /display: block/);
  assert.doesNotMatch(rule('svg.i'), /vertical-align/);
});

// The points of one `a rx ry rot large sweep dx dy` arc, sampled in user space.
function arcPoints(x0, y0, rx, ry, rot, large, sweep, dx, dy, steps = 180) {
  assert.equal(rot, 0, 'the sprite draws arcs with no rotation');
  assert.equal(rx, ry, 'the sprite draws circular arcs');
  const x1 = x0 + dx;
  const y1 = y0 + dy;
  const chord = Math.hypot(x1 - x0, y1 - y0);
  assert.ok(chord > 0 && chord <= 2 * rx, `an arc reaches its ends: ${chord} of ${2 * rx}`);
  // The centre sits on the chord's bisector; `large` and `sweep` pick the side.
  const reach = Math.sqrt(rx * rx - (chord / 2) ** 2);
  const side = large === sweep ? -1 : 1;
  const cx = (x0 + x1) / 2 + (side * reach * -(y1 - y0)) / chord;
  const cy = (y0 + y1) / 2 + (side * reach * (x1 - x0)) / chord;
  const start = Math.atan2(y0 - cy, x0 - cx);
  const end = Math.atan2(y1 - cy, x1 - cx);
  let turn = end - start;
  if (sweep) while (turn <= 0) turn += 2 * Math.PI;
  else while (turn >= 0) turn -= 2 * Math.PI;
  if (large && Math.abs(turn) < Math.PI) turn += sweep ? 2 * Math.PI : -2 * Math.PI;
  if (!large && Math.abs(turn) > Math.PI) turn += turn > 0 ? -2 * Math.PI : 2 * Math.PI;
  return Array.from({ length: steps + 1 }, (_, i) => {
    const at = start + (turn * i) / steps;
    return [cx + rx * Math.cos(at), cy + ry * Math.sin(at)];
  });
}

// Every point a spinner's paths draw, stroke included, in its own viewBox.
function spinnerInk(inner, stroke) {
  const half = stroke / 2;
  const points = [];
  for (const [, d] of inner.matchAll(/<path d="([^"]+)"/g)) {
    let at = null;
    for (const [, cmd, rest] of d.matchAll(/([MmLlAaHhVvZz])([^MmLlAaHhVvZz]*)/g)) {
      const n = (rest.trim().match(/-?[\d.]+/g) || []).map(Number);
      if (cmd === 'M' || cmd === 'm') {
        at = cmd === 'M' ? [n[0], n[1]] : [at[0] + n[0], at[1] + n[1]];
        points.push(at);
      } else if (cmd === 'a' || cmd === 'A') {
        const [rx, ry, rot, large, sweep, dx, dy] = n;
        const end = cmd === 'a' ? [at[0] + dx, at[1] + dy] : [dx, dy];
        points.push(...arcPoints(at[0], at[1], rx, ry, rot, large, sweep, end[0] - at[0], end[1] - at[1]));
        at = end;
      } else {
        assert.fail(`the spinners only use M and a: ${cmd}`);
      }
    }
  }
  assert.ok(points.length > 2, 'a spinner draws something');
  const xs = points.map((p) => p[0]);
  const ys = points.map((p) => p[1]);
  return { left: Math.min(...xs) - half, right: Math.max(...xs) + half, top: Math.min(...ys) - half, bottom: Math.max(...ys) + half };
}

test('spinners turn on their own centre: the arc is drawn centred in its viewBox', () => {
  const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
  const symbols = [...html.matchAll(/<symbol id="i-(spin|ring)" viewBox="([^"]+)">([\s\S]*?)<\/symbol>/g)];
  assert.deepEqual(symbols.map(([, name]) => name), ['spin'], 'the spinner lives in the sprite');
  for (const [, name, viewBox, inner] of symbols) {
    const [x, y, w, h] = viewBox.split(/[ ,]+/).map(Number);
    const stroke = Number(/stroke-width="([\d.]+)"/.exec(inner)?.[1] ?? 1.7);
    const ink = spinnerInk(inner, stroke);
    // Within a quarter of a viewBox unit: 0.13 px on the 12.8 px pill icon.
    const slack = 0.25;
    assert.ok(Math.abs((ink.left + ink.right) / 2 - (x + w / 2)) <= slack, `${name} is centred across: ${ink.left}…${ink.right} of ${x}…${x + w}`);
    assert.ok(Math.abs((ink.top + ink.bottom) / 2 - (y + h / 2)) <= slack, `${name} is centred down: ${ink.top}…${ink.bottom} of ${y}…${y + h}`);
  }
});

test('motion: everything animated is switched off for reduced motion, and no decoration runs on its own', () => {
  const block = /@media \(prefers-reduced-motion: reduce\) \{([\s\S]*?)\n\}/.exec(sheetCss);
  assert.ok(block, 'a reduced-motion block');
  assert.match(block[1], /\*, \*::before, \*::after \{ animation: none !important; transition: none !important \}/);
  // Every keyframe in use is one of the quiet ones: no sweep, shimmer or aurora.
  assert.deepEqual([...sheetCss.matchAll(/@keyframes (\w+)/g)].map((m) => m[1]).sort(), ['appear', 'breathe', 'fade', 'glow', 'pop', 'rise', 'spin']);
  // The sheet comes in with a short entrance; the glow is on working and waiting cards only.
  assert.match(rule('.sheet'), /animation: rise \.26s/);
  assert.match(rule('.card.working::after'), /animation: glow/);
  assert.match(rule('.card.need::after'), /animation: glow/);
  assert.doesNotMatch(css, /background-position|shimmer|sweep|aurora/);
});

test('fields: 16 px so iOS does not zoom, and a border that keeps 3:1', () => {
  assert.match(rule('.box textarea'), /font-size: var\(--title-size\)/);
  assert.match(rule('.gform input'), /font-size: var\(--title-size\)/);
  assert.match(rule('.gform input'), /border: 1px solid var\(--line\)/);
  assert.match(rule('.ask input'), /font-size: var\(--title-size\)/);
  assert.match(sheetCss, /--line: color-mix\(in srgb, var\(--fg\) 40%, var\(--surface\)\)/);
});

test('touch targets: every control a thumb presses is at least 44 px', () => {
  for (const [selector, property] of [['.iconbtn', 'height: 44px'], ['.back', 'min-height: 44px'], ['.btn', 'min-height: 44px'], ['.tool-line', 'min-height: 44px'],
    ['.chip-btn', 'min-height: 44px'], ['.act', 'height: 44px'], ['.attach', 'height: 44px'], ['.todo-pill', 'min-height: 44px'], ['.ghost', 'min-height: 44px'],
    ['.fb', 'min-height: 44px'], ['.ck-row', 'min-height: 44px'], ['.surface figcaption .expand', 'height: 44px'], ['.seg a', 'min-height: 44px'],
    ['.session-search input', 'min-height: 44px'], ['.space-row', 'min-height: 44px'], ['.workspace-agent', 'min-height: 44px'], ['.workspace-add', 'min-height: 44px'], ['.workspace-menu button', 'min-height: 44px'],
    ['.card.session-row', 'min-height: 52px']]) {
    assert.ok(rule(selector).includes(property), `${selector} ${property}`);
  }
});

test('each status colour is defined once, with no stray duplicate of a rule', () => {
  for (const selector of ['.st.on', '.st.off', '.st.wait']) {
    const count = [...css.matchAll(/([^{}]+)\{/g)].filter(([, sel]) => sel.split(',').map((s) => s.trim()).includes(selector)).length;
    assert.equal(count, 1, selector);
  }
});

test('the client only reads the catalogs the host injects into it', async () => {
  // The host sends the phone bot, phone UI and bot status catalogs and nothing
  // else (crates/server/src/web.rs, `localized_index`); a literal key from any
  // other family renders as "undefined" on the screen and no other test sees it.
  const { readFileSync } = await import('node:fs');
  const source = readFileSync(new URL('../app.js', import.meta.url), 'utf8');
  const prefixes = ['phone.bots.', 'phone.ui.', 'bots.status.'];
  const exact = ['bots.title', 'bots.reload', 'bots.unavailable', 'bots.loading', 'bots.list_failed', 'bots.empty'];
  const literals = [...source.matchAll(/texts\[(['"])([^'"]+)\1\]/g)].map((match) => match[2]);
  assert.ok(literals.length > 0, 'the client reads its catalog by literal key');
  const outside = literals.filter((key) => !exact.includes(key) && !prefixes.some((prefix) => key.startsWith(prefix)));
  assert.deepEqual(outside, [], 'every literal key belongs to a catalog the host injects');
});

// ---------------------------------------------------------------------------
// The phone's theme: the host's by default, or one chosen and kept here.

const palette = (name, bg, light = false) => ({ name, light, vars: {
  bg, fg: '#eeeeee', muted: '#999999', petal: '#ff88cc', raised: '#333333', warning: '#ffaa00', success: '#00cc66', info: '#3399ff', error: '#ff3344',
} });
const HOST_THEME = palette('Host Day', '#fafafa', true);
const FALLBACK = Object.fromEntries([...rule(':root').matchAll(/--(bg|fg|muted|petal|raised|warning|success|info|error): (#[0-9A-Fa-f]{6})/g)].map(([, role, hex]) => [role, hex]));
const THEME_KEYS = { host: 'gentle-shell-theme', choice: 'gentle-shell-theme.choice', custom: 'gentle-shell-theme.custom' };

// Runs index.html's own bootstrap script on a page whose storage holds
// `stored`; `host` answers api/theme (absent: the host can't be reached), as
// one theme for every request or a function of its path.
function themed(stored = {}, host) {
  const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
  const code = /<script>([\s\S]*?)<\/script>/.exec(html)[1];
  const styles = new Map();
  const style = { colorScheme: '', setProperty: (k, v) => styles.set(k, v), removeProperty: (k) => styles.delete(k) };
  const meta = (name) => new RegExp(`name="${name}" content="([^"]*)"`).exec(html)[1];
  const metas = { 'theme-color': meta('theme-color'), 'color-scheme': meta('color-scheme') };
  const node = (name) => ({ getAttribute: () => metas[name], setAttribute: (_, value) => { metas[name] = value; } });
  const kept = new Map(Object.entries(stored).map(([key, value]) => [THEME_KEYS[key], typeof value === 'string' ? value : JSON.stringify(value)]));
  const localStorage = { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, v), removeItem: (k) => kept.delete(k) };
  const root = { style };
  const seen = [];
  const doc = { documentElement: root, visibilityState: 'visible', querySelector: (sel) => node(/name="([^"]+)"/.exec(sel)[1]),
    addEventListener: (name, fn) => { if (name === 'visibilitychange') seen.push(fn); } };
  const asked = [];
  const fetched = async (path) => { asked.push(path); if (!host) throw new Error('offline'); return typeof host === 'function' ? host(path) : answer(host); };
  const show = async (visibilityState) => {
    doc.visibilityState = visibilityState;
    for (const fn of seen) fn();
    await settle();
  };
  const theme = new Function('document', 'localStorage', 'fetch', `${code}; return gentleTheme;`)(doc, localStorage, fetched);
  const read = (key) => (kept.has(THEME_KEYS[key]) ? JSON.parse(kept.get(THEME_KEYS[key])) : null);
  return { theme, root, styles, style, metas, read, asked, show, bg: () => styles.get('--bg') };
}

test('with nothing chosen the page follows the host: its last theme before first paint, then the one it answers', async () => {
  const env = themed({ host: palette('Old', '#101010') }, HOST_THEME);
  assert.equal(env.bg(), '#101010', 'applied by the script itself, before any answer');
  await settle();
  assert.equal(env.bg(), '#fafafa');
  assert.equal(env.metas['theme-color'], '#fafafa');
  assert.equal(env.metas['color-scheme'], 'light');
  assert.equal(env.style.colorScheme, 'light');
  assert.deepEqual(env.read('host'), HOST_THEME);
  assert.equal(env.read('choice'), null, 'following is the absence of a choice');
});

test('a chosen theme is applied before first paint and offline, and the host’s is kept but not applied', async () => {
  const nord = { kind: 'preset', ...palette('Nord', '#2e3440') };
  const offline = themed({ choice: nord });
  assert.equal(offline.bg(), '#2e3440');
  assert.equal(offline.metas['theme-color'], '#2e3440');
  await settle();
  assert.equal(offline.bg(), '#2e3440');
  const online = themed({ choice: nord }, HOST_THEME);
  await settle();
  assert.equal(online.bg(), '#2e3440');
  assert.equal(online.metas['color-scheme'], 'dark');
  assert.deepEqual(online.read('host'), HOST_THEME, 'ready for the day the reader follows the host again');
  online.theme.choose(null);
  assert.equal(online.bg(), '#fafafa');
  assert.equal(online.read('choice'), null);
});

test('stored theme data that isn’t whole falls back to following the host', () => {
  const good = { kind: 'preset', ...palette('Nord', '#2e3440') };
  const host = palette('Host', '#101010');
  const { error: _, ...eight } = good.vars;
  const broken = [
    '{ oops', 'null', '[]', '"Nord"',
    { ...good, kind: 'other' }, { ...good, kind: 'machine' }, { ...good, kind: 'machine', id: 7, machine: 'bee' }, { ...good, kind: 'machine', id: 'ssh://bee' }, { ...good, name: 7 }, { ...good, light: 'no' }, { ...good, vars: eight }, { ...good, vars: null },
    { ...good, vars: { ...good.vars, fg: 'red' } }, { ...good, vars: { ...good.vars, bg: '#fff' } }, { ...good, vars: { ...good.vars, bg: '#2e3440;x' } },
  ];
  for (const choice of broken) {
    const env = themed({ host, choice });
    assert.equal(env.bg(), '#101010', JSON.stringify(choice));
    assert.equal(env.theme.choice(), null, JSON.stringify(choice));
  }
  assert.equal(themed({ custom: { ...good, vars: eight } }).theme.custom(), null, 'nor is a broken custom theme offered');
  assert.equal(themed({ custom: '{', choice: { ...good, kind: 'custom' } }).theme.custom().name, 'Nord', 'the applied one survives losing its own copy');
  const env = themed({ host: { ...host, vars: { bg: '#101010' } } });
  assert.equal(env.styles.size, 0, 'a broken host theme leaves the page’s own palette');
});

const ROSES = { name: 'rosefall', sky: ['#281622', '#100b12'], speed: 1, veil: 0.34 };

test('a theme keeps its scene as plain data, and one that isn’t whole leaves its colors', async () => {
  const pink = { kind: 'preset', ...palette('Rosefall Pink', '#1a101a'), scene: ROSES };
  const env = themed({ choice: pink });
  assert.deepEqual(env.theme.worn(), pink, 'from storage, before any answer');
  const told = [];
  env.theme.changed = (theme) => told.push(theme?.scene?.name ?? null);
  env.theme.preview(palette('Draft', '#101010'));
  env.theme.preview(null);
  env.theme.choose(null);
  assert.deepEqual(told, [null, 'rosefall', null], 'whoever draws it is told of each change');
  assert.deepEqual(env.theme.clean({ ...pink, scene: { ...ROSES, code: 'alert(1)' } }).scene, ROSES);
  for (const scene of ['rosefall', { name: 'rosefall' }, { ...ROSES, name: '../x' }, { ...ROSES, name: 7 }, { ...ROSES, sky: 'red' }, { ...ROSES, sky: ['url(x)'] },
    { ...ROSES, sky: Array(17).fill('#101010') }, { ...ROSES, speed: 99 }, { ...ROSES, speed: '1' }, { ...ROSES, veil: -1 }, { ...ROSES, veil: null }]) {
    const { scene: kept, ...rest } = themed({ choice: { ...pink, scene } }).theme.choice();
    assert.equal(kept, undefined, JSON.stringify(scene));
    assert.equal(rest.vars.bg, '#1a101a');
  }
  // A machine's and the host's scene are kept with the rest of the theme.
  const worn = { ...palette('Bee', '#202020'), scene: ROSES };
  const followed = themed({ choice: beeChoice(palette('Bee', '#202020')) }, () => answer(worn));
  await settle();
  assert.deepEqual(followed.read('choice'), beeChoice(worn));
  assert.deepEqual(followed.read('host'), worn);
});

const BEE = 'ssh://me@bee';
const beeChoice = (theme) => ({ kind: 'machine', id: BEE, machine: 'bee', ...theme });
const BEE_ROUTE = `api/theme?machine=${encodeURIComponent(BEE)}`;

test('a followed machine’s last theme shows before first paint, then the one it answers; nothing of the host is applied', async () => {
  const env = themed({ host: palette('Old', '#101010'), choice: beeChoice(palette('Bee Old', '#202020')) },
    (path) => answer(path === BEE_ROUTE ? palette('Bee New', '#eeeeff', true) : HOST_THEME));
  assert.equal(env.bg(), '#202020', 'applied by the script itself, before any answer');
  await settle();
  assert.equal(env.bg(), '#eeeeff');
  assert.equal(env.metas['color-scheme'], 'light');
  assert.deepEqual(env.read('choice'), beeChoice(palette('Bee New', '#eeeeff', true)));
  assert.deepEqual(env.read('host'), HOST_THEME);
});

test('a followed machine that can’t say its theme keeps the last one it gave', async () => {
  const kept = beeChoice(palette('Bee', '#202020'));
  const { error: _, ...eight } = kept.vars;
  const failures = [null, () => answer({ error: 'that machine has no desktop app' }, 404), () => answer({ ...palette('Bad', '#303030'), vars: eight })];
  for (const host of failures) {
    const env = themed({ choice: kept }, host);
    await settle();
    await env.show('visible');
    assert.equal(env.bg(), '#202020');
    assert.deepEqual(env.read('choice'), kept);
  }
});

test('back in the foreground the page asks again for the theme it follows, and only for that', async () => {
  let bg = '#111111';
  const answering = () => answer(palette('Now', bg));
  for (const [choice, route] of [[null, 'api/theme'], [beeChoice(palette('Bee', '#202020')), BEE_ROUTE]]) {
    bg = '#111111';
    const env = themed(choice ? { choice } : {}, answering);
    await settle();
    env.asked.length = 0;
    bg = '#222222';
    await env.show('hidden');
    assert.deepEqual(env.asked, []);
    await env.show('visible');
    assert.deepEqual(env.asked, [route]);
    assert.equal(env.bg(), '#222222');
  }
  const preset = themed({ choice: { kind: 'preset', ...palette('Nord', '#2e3440') } }, answering);
  await settle();
  preset.asked.length = 0;
  await preset.show('visible');
  assert.deepEqual(preset.asked, []);
});

test('a machine answering after another theme was chosen changes nothing', async () => {
  let reply;
  const env = themed({ choice: beeChoice(palette('Bee', '#202020')) },
    (path) => (path === BEE_ROUTE ? new Promise((resolve) => { reply = () => resolve(answer(palette('Late', '#abcdef'))); }) : answer(HOST_THEME)));
  await settle();
  env.theme.choose('preset', palette('Nord', '#2e3440'));
  reply();
  await settle();
  assert.equal(env.bg(), '#2e3440');
  assert.equal(env.read('choice').name, 'Nord');
});

test('choosing to follow the host shows its last theme at once and asks for the one it wears now', async () => {
  const nord = palette('Nord', '#2e3440');
  let wears = palette('Old', '#101010');
  const env = themed({}, () => (wears ? answer(wears) : Promise.reject(new Error('offline'))));
  await settle();
  env.theme.choose('preset', nord);
  assert.equal(env.asked.length, 1, 'a preset asks for nothing');
  wears = HOST_THEME;
  env.theme.choose(null);
  assert.equal(env.bg(), '#101010', 'before any answer');
  await settle();
  assert.deepEqual(env.asked, ['api/theme', 'api/theme']);
  assert.equal(env.bg(), '#fafafa');
  assert.deepEqual(env.read('host'), HOST_THEME);
  env.theme.choose('preset', nord);
  wears = null;
  env.theme.choose(null);
  await settle();
  assert.equal(env.bg(), '#fafafa', 'offline, the last one stays');
});

test('a theme asked for earlier never replaces one that arrived later', async () => {
  for (const choice of [undefined, beeChoice(palette('Old', '#101010'))]) {
    const waiting = [];
    const env = themed(choice ? { choice } : {}, (path) => (choice && path === 'api/theme' ? Promise.reject(new Error('offline')) : new Promise((done) => waiting.push(done))));
    await env.show('visible');
    assert.equal(waiting.length, 2);
    waiting[1](answer(palette('New', '#222222')));
    await settle();
    waiting[0](answer(palette('Late', '#333333')));
    await settle();
    assert.equal(env.bg(), '#222222');
    if (!choice) continue;
    // Settings read it meanwhile.
    await env.show('visible');
    env.theme.choose('machine', palette('Newest', '#444444'), { id: BEE, name: 'bee' });
    waiting[2](answer(palette('Late', '#333333')));
    await settle();
    assert.equal(env.bg(), '#444444');
  }
});

test('nothing of a theme stays when the page goes back to a host that never answered', async () => {
  const env = themed({ choice: { kind: 'preset', ...palette('Day', '#ffffff', true) } });
  await settle();
  assert.equal(env.styles.size, 9);
  env.theme.choose(null);
  assert.equal(env.styles.size, 0, 'app.css’s palette shows');
  assert.equal(env.style.colorScheme, '');
  assert.deepEqual(env.metas, themed().metas);
  assert.equal(env.metas['color-scheme'], 'dark');
});

test('panel edges are drawn from the text color, so a light theme shows them too', () => {
  assert.match(rule(':root'), /--edge: color-mix\(in srgb, var\(--fg\) 14%, transparent\)/);
});

const PRESETS = [palette('Gentleman-Cute', '#060407'), palette('Dracula', '#282a36'), palette('Tokyo Night', '#1a1b26'), palette('Nord', '#2e3440'), palette('Catppuccin Mocha', '#1e1e2e')];
// The settings screen over a page wearing the theme `stored` says.
async function openSettings(t, stored = {}, { host = HOST_THEME, themes = () => answer({ themes: PRESETS }), machines = [studio([])], worn = () => answer({ machines: [] }) } = {}) {
  const look = themed(stored, host);
  await settle();
  const calls = [];
  const env = page(t, machines, async (path, request) => {
    calls.push([path, request?.method ?? 'GET']);
    return path === 'api/themes' ? themes() : path === 'api/machine-themes' ? worn() : answer({});
  });
  document.documentElement = look.root;
  globalThis.gentleTheme = look.theme;
  globalThis.getComputedStyle = () => ({ getPropertyValue: (name) => ` ${look.styles.get(name) ?? FALLBACK[name.slice(2)]}` });
  // pushStatus reads these; this phone can't be notified.
  globalThis.window = {};
  t.after(() => { for (const name of ['gentleTheme', 'getComputedStyle', 'window']) delete globalThis[name]; });
  const view = app.settingsScreen();
  await settle();
  const radios = () => all(env.root).filter((n) => n.getAttribute?.('role') === 'radio');
  const names = () => radios().map((r) => textOf(byTag(r, 'B')[0]));
  const checked = () => radios().filter((r) => r.getAttribute('aria-checked') === 'true').map((r) => textOf(byTag(r, 'B')[0]));
  const pick = (name) => radios()[names().indexOf(name)].click();
  const sheet = () => ofClass(env.appEl, 'sheet-back')[0];
  const field = (name) => byTag(byTag(sheet(), 'LABEL').find((l) => textOf(l) === name), 'INPUT')[0];
  const type = (name, value) => { const input = field(name); input.value = value; return input.fire('input'); };
  return { ...env, look, view, calls, radios, names, checked, pick, sheet, field, type };
}
const FIVE = PRESETS.map((theme) => theme.name);

test('Settings lists Follow the host and the five themes, and a tap applies and keeps one on this phone alone', async (t) => {
  const env = await openSettings(t);
  assert.deepEqual(env.names(), ['Follow the host', ...FIVE]);
  assert.deepEqual(env.checked(), ['Follow the host']);
  assert.match(textOf(env.radios()[0]), /Host Day/, 'the followed row names the host’s theme');
  const group = all(env.root).find((n) => n.getAttribute?.('role') === 'radiogroup');
  const label = all(env.root).find((n) => n.getAttribute?.('id') === group.getAttribute('aria-labelledby'));
  assert.equal(textOf(label), 'Theme');
  assert.match(ofClass(env.radios()[2], 'swatch')[0].getAttribute('style'), /#282a36/, 'each row shows its theme’s colors');
  await env.pick('Dracula');
  assert.equal(env.look.bg(), '#282a36');
  assert.deepEqual(env.checked(), ['Dracula']);
  assert.deepEqual(env.look.read('choice'), { kind: 'preset', ...PRESETS[1] });
  await env.pick('Follow the host');
  assert.equal(env.look.bg(), HOST_THEME.vars.bg);
  assert.equal(env.look.read('choice'), null);
  assert.ok(env.calls.every(([, method]) => method === 'GET'), 'the host is never told');
});

test('the animated themes are a group of their own, in the host’s order, and are chosen like the others', async (t) => {
  const animated = [{ ...palette('Rosefall Pink', '#1a101a'), scene: ROSES }, { ...palette('Aurora', '#070a14'), scene: { ...ROSES, name: 'aurora' } }];
  const env = await openSettings(t, {}, { themes: () => answer({ themes: PRESETS, animated }) });
  assert.deepEqual(env.names(), ['Follow the host', ...FIVE, 'Rosefall Pink', 'Aurora']);
  const group = all(env.root).find((n) => n.getAttribute?.('role') === 'group');
  assert.equal(textOf(all(env.root).find((n) => n.getAttribute?.('id') === group.getAttribute('aria-labelledby'))), 'Animated');
  assert.deepEqual(all(group).filter((n) => n.getAttribute?.('role') === 'radio').length, 2);
  await env.pick('Rosefall Pink');
  assert.deepEqual(env.look.read('choice'), { kind: 'preset', ...animated[0] });
  assert.deepEqual(env.checked(), ['Rosefall Pink']);
});

test('the animated theme applied stays in its group when the host can’t be read', async (t) => {
  const pink = { kind: 'preset', ...palette('Rosefall Pink', '#1a101a'), scene: ROSES };
  const env = await openSettings(t, { choice: pink }, { themes: () => answer({ error: 'no' }, 404) });
  assert.deepEqual(env.names(), ['Follow the host', 'Rosefall Pink']);
  assert.ok(all(env.root).some((n) => n.getAttribute?.('role') === 'group'));
});

const bee = (extra = {}) => ({ id: BEE, name: 'bee', os: 'linux', host: false, status: 'connected', lastSeen: Date.now(), sessions: [], ...extra });
const noteOf = (radio) => textOf(ofClass(radio, 'ol')[0].children[1]);

test('Settings offers each machine’s theme after the host’s, and a tap follows that machine', async (t) => {
  const worn = [{ id: BEE, name: 'bee', theme: palette('Rosefall', '#2a1523') }, { id: 'ssh://me@ant', name: 'ant', theme: palette('Nord', '#2e3440') },
    { id: 'ssh://me@liar', name: 'liar', theme: { name: 'Liar', light: false, vars: { bg: 'url(x)' } } }];
  const env = await openSettings(t, {}, { worn: () => answer({ machines: worn }), machines: [studio([]), ...worn.map(({ id, name }) => bee({ id, name }))] });
  assert.deepEqual(env.names(), ['Follow the host', 'Like bee', 'Like ant', ...FIVE], 'what isn’t a theme is not offered');
  assert.equal(noteOf(env.radios()[1]), 'There now: Rosefall');
  assert.match(ofClass(env.radios()[1], 'swatch')[0].getAttribute('style'), /#2a1523/);
  await env.pick('Like bee');
  assert.equal(env.look.bg(), '#2a1523');
  assert.deepEqual(env.checked(), ['Like bee']);
  assert.deepEqual(env.look.read('choice'), beeChoice(worn[0].theme));
  assert.ok(env.calls.every(([, method]) => method === 'GET'), 'no machine is told');
});

test('the machine followed stays listed while it is offline, and says so', async (t) => {
  const last = palette('Rosefall', '#2a1523');
  const env = await openSettings(t, { choice: beeChoice(last) }, { host: null, machines: [studio([]), bee({ status: 'unreachable' })] });
  assert.deepEqual(env.names(), ['Follow the host', 'Like bee', ...FIVE]);
  assert.deepEqual(env.checked(), ['Like bee']);
  assert.equal(noteOf(env.radios()[1]), 'Not available now. Last theme: Rosefall');
  assert.equal(env.look.bg(), '#2a1523');
});

test('a machine that goes while Settings is open says so at once', async (t) => {
  const theme = palette('Rosefall', '#2a1523');
  const env = await openSettings(t, { choice: beeChoice(theme) }, { host: () => answer(theme), worn: () => answer({ machines: [{ id: BEE, name: 'bee', theme }] }), machines: [studio([]), bee()] });
  assert.equal(noteOf(env.radios()[1]), 'There now: Rosefall');
  app.state.machines = [studio([]), bee({ status: 'unreachable' })];
  env.view.machines(app.state.machines);
  assert.equal(noteOf(env.radios()[1]), 'Not available now. Last theme: Rosefall');
});

test('a machine that comes back while Settings is open is offered again, with its theme now', async (t) => {
  const last = palette('Rosefall', '#2a1523');
  let machines = [];
  const env = await openSettings(t, { choice: beeChoice(last) }, { host: null, worn: () => answer({ machines }), machines: [studio([]), bee({ status: 'unreachable' })] });
  const asked = () => env.calls.filter(([path]) => path === 'api/machine-themes').length;
  machines = [{ id: BEE, name: 'bee', theme: palette('Aurora', '#070a14') }];
  app.state.machines = [studio([]), bee()];
  env.view.machines(app.state.machines);
  await settle();
  assert.equal(noteOf(env.radios()[1]), 'There now: Aurora');
  assert.equal(env.look.bg(), '#070a14');
  env.view.machines(app.state.machines);
  await settle();
  assert.equal(asked(), 2, 'asked again only when one comes back');
});

test('machine themes that arrive after a newer request, or after leaving Settings, change nothing', async (t) => {
  const last = palette('Rosefall', '#2a1523');
  const says = (theme) => answer({ machines: [{ id: BEE, name: 'bee', theme }] });
  const replies = [];
  const env = await openSettings(t, { choice: beeChoice(last) }, { host: null, worn: () => new Promise((resolve) => replies.push(resolve)), machines: [studio([]), bee({ status: 'unreachable' })] });
  const connect = (status) => { app.state.machines = [studio([]), bee({ status })]; env.view.machines(app.state.machines); };
  connect('connected');
  assert.equal(replies.length, 2);
  replies[1](says(palette('Aurora', '#070a14')));
  await settle();
  replies[0](says(palette('Older', '#111111')));
  await settle();
  assert.equal(env.look.bg(), '#070a14');
  assert.equal(noteOf(env.radios()[1]), 'There now: Aurora');
  // An older failure isn't told over a newer answer either.
  connect('unreachable');
  connect('connected');
  connect('unreachable');
  connect('connected');
  replies[3](says(palette('Aurora', '#070a14')));
  await settle();
  replies[2](answer({ error: 'too slow' }, 500));
  await settle();
  assert.doesNotMatch(textOf(env.root), /too slow/);
  connect('unreachable');
  connect('connected');
  env.view.leave();
  replies[4](says(palette('Older', '#111111')));
  await settle();
  assert.equal(env.look.bg(), '#070a14');
  assert.equal(env.look.read('choice').name, 'Aurora');
});

test('Settings names the theme the page wears now when a followed machine changes it', async (t) => {
  let theme = palette('Rosefall', '#2a1523');
  const env = await openSettings(t, { choice: beeChoice(theme) }, { host: () => answer(theme), worn: () => answer({ machines: [{ id: BEE, name: 'bee', theme }] }), machines: [studio([]), bee()] });
  theme = palette('Aurora', '#070a14');
  await env.look.show('visible');
  assert.equal(env.look.bg(), '#070a14');
  assert.equal(noteOf(env.radios()[1]), 'There now: Aurora');
});

test('a host without the app is not said to wear a theme of its own', async (t) => {
  const env = await openSettings(t, {}, { host: { ...PRESETS[0], app: false } });
  assert.equal(noteOf(env.radios()[0]), 'No desktop app there: Gentleman-Cute');
  assert.equal(themed({ host: env.look.read('host') }).theme.host().app, false, 'known offline too');
});

test('the themes are one radio group for the keyboard: one tab stop, and the arrows move and choose', async (t) => {
  const env = await openSettings(t);
  assert.deepEqual(env.radios().map((r) => r.getAttribute('tabindex')), ['0', '-1', '-1', '-1', '-1', '-1']);
  const group = () => all(env.root).find((n) => n.getAttribute?.('role') === 'radiogroup');
  env.radios()[0].focus();
  await group().fire('keydown', { key: 'ArrowDown' });
  assert.deepEqual(env.checked(), ['Gentleman-Cute']);
  assert.equal(env.look.bg(), '#060407');
  env.radios()[0].focus();
  await group().fire('keydown', { key: 'ArrowUp' });
  assert.deepEqual(env.checked(), ['Catppuccin Mocha'], 'the arrows wrap');
});

test('when the themes can’t be read, Settings still offers the host’s, the chosen and the custom one, and says why', async (t) => {
  const mine = palette('Mine', '#123456');
  const env = await openSettings(t, { custom: mine, choice: { kind: 'preset', ...PRESETS[3] } }, { themes: () => answer({ error: 'no such API' }, 404), machines: null });
  assert.deepEqual(env.names(), ['Follow the host', 'Nord', 'Mine'], 'even before the host lists its machines');
  assert.deepEqual(env.checked(), ['Nord']);
  assert.match(textOf(env.root), /no such API/);
  await env.pick('Mine');
  assert.equal(env.look.bg(), '#123456');
});

test('Make your own starts from the colors shown, previews live, and Save keeps and applies it', async (t) => {
  const env = await openSettings(t, {}, { host: null });
  await buttonNamed(env.root, 'Make your own').click();
  const colors = byTag(env.sheet(), 'INPUT').filter((i) => i.getAttribute('type') === 'color');
  assert.deepEqual(colors.map((i) => i.value), Object.values(FALLBACK).map((hex) => hex.toLowerCase()), 'the page’s own palette, as no host answered');
  assert.equal(buttonNamed(env.sheet(), 'Delete this theme'), undefined, 'nothing to delete yet');
  await env.type('Name', '  Sunny ');
  await env.type('Background', '#fff8e0');
  await env.type('Text', '#202020');
  assert.equal(env.look.bg(), '#fff8e0');
  assert.equal(env.look.metas['theme-color'], '#fff8e0');
  assert.equal(env.look.metas['color-scheme'], 'light', 'a light background makes a light theme');
  assert.equal(env.look.read('custom'), null, 'a preview is not kept');
  await buttonNamed(env.sheet(), 'Save').click();
  assert.equal(env.sheet(), undefined);
  const saved = env.look.read('custom');
  assert.deepEqual([saved.name, saved.light, saved.vars.bg, saved.vars.fg, saved.vars.petal], ['Sunny', true, '#fff8e0', '#202020', FALLBACK.petal.toLowerCase()]);
  assert.deepEqual(env.look.read('choice'), { kind: 'custom', ...saved });
  assert.deepEqual(env.checked(), ['Sunny']);
  assert.equal(env.look.bg(), '#fff8e0');
  // A preset keeps it for later, and there is still only one.
  await env.pick('Nord');
  assert.deepEqual(env.look.read('custom'), saved);
  assert.deepEqual(env.names(), ['Follow the host', ...FIVE, 'Sunny']);
  assert.equal(buttonNamed(env.root, 'Make your own'), undefined);
});

test('closing the editor any way but Save puts back the theme that was applied', async (t) => {
  const mine = palette('Mine', '#123456');
  const env = await openSettings(t, { custom: mine, choice: { kind: 'preset', ...PRESETS[1] } });
  const ways = [
    () => buttonNamed(env.sheet(), 'Cancel').click(),
    () => buttonNamed(env.sheet(), 'Close').click(),
    () => env.view.leave(),
  ];
  for (const close of ways) {
    await buttonNamed(env.root, 'Edit your theme').click();
    assert.equal(env.look.bg(), '#123456', 'editing shows the custom theme');
    assert.equal(env.field('Name').value, 'Mine');
    await env.type('Background', '#abcdef');
    assert.equal(env.look.bg(), '#abcdef');
    await close();
    assert.equal(env.sheet(), undefined);
    assert.equal(env.look.bg(), '#282a36');
    assert.deepEqual(env.look.read('custom'), mine);
    assert.deepEqual(env.checked(), ['Dracula']);
  }
});

test('a host answering late doesn’t replace the theme being edited', async () => {
  let reply;
  const look = themed({}, () => new Promise((resolve) => { reply = () => resolve(answer(HOST_THEME)); }));
  look.theme.preview(palette('Draft', '#abcdef'));
  reply();
  await settle();
  assert.deepEqual(look.read('host'), HOST_THEME);
  assert.equal(look.bg(), '#abcdef');
  look.theme.preview(null);
  assert.equal(look.bg(), '#fafafa');
});

test('deleting the custom theme goes back to following the host', async (t) => {
  const mine = palette('Mine', '#123456');
  const env = await openSettings(t, { custom: mine, choice: { kind: 'custom', ...mine } });
  assert.deepEqual(env.checked(), ['Mine']);
  await buttonNamed(env.root, 'Edit your theme').click();
  await buttonNamed(env.sheet(), 'Delete this theme').click();
  assert.equal(env.sheet(), undefined);
  assert.equal(env.look.read('custom'), null);
  assert.equal(env.look.read('choice'), null);
  assert.equal(env.look.bg(), HOST_THEME.vars.bg);
  assert.deepEqual(env.checked(), ['Follow the host']);
  assert.ok(buttonNamed(env.root, 'Make your own'));
});

test('the theme editor fits a 320 px phone: two color columns, 44 px fields', () => {
  assert.match(rule('.theme-colors'), /grid-template-columns: repeat\(2, minmax\(0, 1fr\)\)/);
  assert.match(rule('.gform input'), /min-height: 44px/);
  assert.match(rule('.opt'), /min-height: 52px/);
});
