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
  assert.equal(tabs[0].textContent, 'Bots', 'a text tab, not an icon');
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
  replaceWith(node) { const at = this.parent.childNodes.indexOf(this); this.parent.childNodes[at] = node; node.parent = this.parent; this.parent = null; }
  getBoundingClientRect() { return this.bounds ?? { top: 0, bottom: 0 }; }
  closest() { return null; }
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
  globalThis.document = {
    createElement: (tag) => new Dom(tag),
    createElementNS: (_, tag) => new Dom(tag),
    querySelector: () => appEl,
    addEventListener() {},
    removeEventListener() {},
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
  globalThis.EventSource.CLOSED = 2;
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
    { id: 'v', name: 'vps', status: 'unreachable', sessions: [{ id: 'b', state: 'working', title: 'Gone', since: Date.now() }] }]);
  leaves.push(app.inbox().leave);
  const cards = all(root).filter((n) => String(n.className).split(' ').includes('card'));
  const gone = cards.find((c) => textOf(c).includes('Gone'));
  assert.ok(gone.className.includes('offline') && gone.className.includes('off'));
  assert.equal(all(gone).filter((n) => hasClass(n, 'spin')).length, 0, 'no spinner on stale work');
  assert.match(textOf(gone), /Offline/);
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
  ofClass(root, 'shead').find((head) => hasClass(head, 'open')).click();
  const badgeOf = (id) => {
    const card = cardsOf(root).find((card) => card.getAttribute('href') === `#/s/m/${id}`);
    assert.ok(card, 'the session card keeps its usual link');
    return ofClass(card, 'st')[0];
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
    if (!linked) ofClass(root, 'shead').find((head) => hasClass(head, 'open')).click();
    const [badge] = ofClass(cardsOf(root)[0], 'st');
    assert.equal(textOf(badge), 'Offline');
  });
}

test('when the host itself is gone every card stops spinning and says Offline', (t) => {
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
  assert.match(textOf(asks), /Needs you/, 'what waits for you still says so');
});

// The conversation of session `id` on machine `m`: its stream (fire its events) and its page.
function conversationOf(t, session, machine = studio([session])) {
  const env = page(t, [machine]);
  const view = app.conversation('m', session.id);
  env.leaves.push(() => view.leave());
  return { ...env, view, stream: env.sources.find((s) => s.url.startsWith('api/session')) };
}
const classed = (root, cls) => all(root).filter((n) => hasClass(n, cls));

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
    ['.fb', 'min-height: 44px'], ['.ck-row', 'min-height: 44px'], ['.surface figcaption .expand', 'height: 44px'], ['.seg a', 'min-height: 44px']]) {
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
