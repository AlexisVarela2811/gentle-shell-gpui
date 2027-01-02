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

test('an answer whose start came before the snapshot is shown once', () => {
  const answer = (timestamp) => ({ role: 'assistant', timestamp, stopReason: 'stop', content: [{ type: 'text', text: 'Done' }] });
  const end = (timestamp) => ({ type: 'message_end', message: answer(timestamp) });
  const said = (messages, records) => {
    const { c, loadSnapshot, applyRecord } = transcriptModel();
    loadSnapshot({ messages: [{ role: 'user', content: 'go' }, ...messages], state: { isStreaming: true } });
    records.forEach(applyRecord);
    return c.items.map((i) => (i.kind === 'assistant' ? [i.blocks[0].text, i.streaming] : i.kind));
  };
  const done = ['Done', false];
  // Taken after its last update, and once Pi listed it but before its end.
  assert.deepEqual(said([], [end(7)]), ['user', done]);
  assert.deepEqual(said([answer(7)], [end(7)]), ['user', done]);
  assert.deepEqual(said([answer(7)], [end(9)]), ['user', done, done]);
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

const words = (c) => c.items.map((i) => i.text ?? i.output ?? i.blocks?.map((b) => b.text).join('') ?? i.kind);

test('what only the page shows stays after its message in another snapshot of the same conversation', () => {
  const { c, loadSnapshot, applyRecord, answered } = transcriptModel();
  const call = { type: 'toolCall', id: 't1', name: 'read', arguments: {} };
  const user = (timestamp, content) => ({ role: 'user', content, timestamp });
  const says = (timestamp, ...content) => ({ role: 'assistant', content, timestamp });
  const text = (value) => ({ type: 'text', text: value });
  const history = [user(1, 'go'), says(2, text('on it'), call), user(3, 'go'), says(4, text('done'))];
  const load = (messages, sessionFile = '/a.jsonl', historyBefore = null) => loadSnapshot({ messages, state: { sessionFile }, historyBefore });
  const notice = (id, message) => applyRecord({ type: 'extension_ui_request', id, method: 'notify', message });
  const kinds = () => c.items.map((item) => item.kind).join(' ');
  load([]);
  notice('n', 'started');
  notice('profile', 'why it began here');
  applyRecord({ type: 'agent_start' });
  applyRecord({ type: 'message_start', message: history[0] });
  applyRecord({ type: 'message_start', message: { ...history[1], content: [] } });
  applyRecord({ type: 'message_end', message: history[1] });
  applyRecord({ type: 'tool_execution_start', toolCallId: 't1', toolName: 'read' });
  answered({ req: { method: 'confirm', message: 'read' } }, { confirmed: true });
  applyRecord({ type: 'agent_settled' });
  applyRecord({ type: 'agent_start' });
  applyRecord({ type: 'message_start', message: history[2] });
  applyRecord({ type: 'message_start', message: { ...history[3], content: [] } });
  applyRecord({ type: 'message_end', message: history[3] });
  applyRecord({ type: 'agent_settled' });
  const lines = c.items.filter((item) => item.kind === 'worked');
  // The session says the profile's again while it is true.
  for (let i = 0; i < 2; i++) {
    load(history);
    assert.equal(kinds(), 'notice user assistant tool trail worked user assistant worked');
  }
  assert.deepEqual(c.items.filter((item) => item.kind === 'worked'), lines);
  // A turn that isn't in it takes its line along, wherever it begins.
  load(history.slice(2), '/a.jsonl', 'e3');
  assert.equal(kinds(), 'user assistant worked');
  load(history.slice(2, 3), '/a.jsonl', 'e3');
  assert.equal(kinds(), 'user');
  load(history);
  applyRecord({ type: 'agent_start' });
  applyRecord({ type: 'agent_settled' });
  assert.equal(kinds(), 'user assistant tool user assistant worked');
  load(history, '/b.jsonl');
  assert.equal(kinds(), 'user assistant tool user assistant', 'another conversation');
});

test('an earlier page goes before the snapshot and the message being written goes on', () => {
  const latest = [];
  const { c, loadSnapshot, applyRecord, prepend } = transcriptModel({ onLatest: (l) => latest.push(l) });
  loadSnapshot({ messages: [{ role: 'user', content: 'now' }], historyBefore: 'e9', questions: [{ id: 'q', method: 'confirm' }] });
  assert.equal(c.before, 'e9');
  applyRecord({ type: 'message_start', message: { role: 'assistant', content: [] } });
  const seen = latest.length;
  prepend({ messages: [{ role: 'user', content: 'first' }, { role: 'assistant', content: 'old answer' }], historyBefore: 'e2' });
  applyRecord({ type: 'message_update', assistantMessageEvent: { type: 'text_delta', contentIndex: 0, delta: 'new' } });
  assert.deepEqual(words(c), ['first', 'old answer', 'now', 'new']);
  assert.equal(c.before, 'e2');
  assert.equal(latest.length, seen, 'the list keeps the latest action');
  assert.equal(c.questions.size, 1);
  prepend({ messages: [], historyBefore: null });
  assert.equal(c.before, null);
  // A new snapshot starts over, and one from an older server has no cursor.
  loadSnapshot({ messages: [] });
  assert.deepEqual([c.items.length, c.before], [0, null]);
});

test('a result whose call is in an earlier page shows with it once it comes', () => {
  const { c, loadSnapshot, prepend } = transcriptModel();
  const call = (id) => ({ role: 'assistant', content: [{ type: 'toolCall', id, name: 'read', arguments: { path: 'a' } }] });
  loadSnapshot({ messages: [{ role: 'toolResult', toolCallId: 'b', content: 'kept' }, { role: 'user', content: 'now' }], historyBefore: 'e5' });
  assert.deepEqual(statuses(c), [], 'no half of a call');
  prepend({ messages: [{ role: 'toolResult', toolCallId: 'a', content: 'x', isError: true }, { role: 'user', content: 'then' }], historyBefore: 'e3' });
  assert.deepEqual(statuses(c), []);
  prepend({ messages: [call('a'), call('b'), call('lost')], historyBefore: null });
  assert.deepEqual(statuses(c), [['a', 'failed'], ['b', 'done'], ['lost', 'failed']]);
  assert.equal(c.tools.get('b').output, 'kept');
});

test('a call that ended before its page came shows how it ended', () => {
  const { c, loadSnapshot, applyRecord, prepend } = transcriptModel();
  loadSnapshot({ messages: [{ role: 'user', content: 'now' }], state: { isStreaming: true }, historyBefore: 'e5' });
  applyRecord({ type: 'tool_execution_end', toolCallId: 'a', isError: false, result: { content: 'late' } });
  assert.deepEqual(statuses(c), []);
  prepend({ messages: [{ role: 'assistant', content: [{ type: 'toolCall', id: 'a', name: 'read', arguments: {} }] }], historyBefore: null });
  assert.deepEqual(statuses(c), [['a', 'done']]);
  assert.equal(c.tools.get('a').output, 'late');
});

test('earlier shell and extension rows never share a name with the ones shown', () => {
  const { c, loadSnapshot, applyRecord, prepend } = transcriptModel();
  const shell = (output) => ({ role: 'bashExecution', command: 'ls', output });
  const note = (content) => ({ role: 'custom', customType: 'note', content });
  loadSnapshot({ messages: [shell('1'), note('2')], historyBefore: 'e5' });
  const shown = c.items.map((i) => i.id);
  assert.deepEqual(shown, ['shell-0', 'custom-1']);
  prepend({ messages: [shell('0'), note('0')], historyBefore: 'e3' });
  prepend({ messages: [shell('0'), note('0')], historyBefore: null });
  applyRecord({ type: 'message_end', message: note('3') });
  const ids = c.items.map((i) => i.id);
  assert.deepEqual(ids.slice(4), [...shown, 'custom-2'], 'the shown ones keep theirs');
  assert.equal(new Set(ids).size, ids.length);
});

test('an earlier page changes neither the plan nor the latest state of a surface', () => {
  const { c, loadSnapshot, applyRecord, prepend } = transcriptModel();
  const drawn = (id, surface, version) => ({ role: 'toolResult', toolCallId: id, content: '', details: { id: surface, version, kind: 'checklist', spec: {} } });
  const plan = (id, title) => ({ role: 'toolResult', toolCallId: id, content: '', details: { gentleTodo: { tasks: [{ title, status: 'pending' }] } } });
  const calls = (...list) => ({ role: 'assistant', content: list.map(([id, name]) => ({ type: 'toolCall', id, name, arguments: {} })) });
  loadSnapshot({ messages: [calls(['s3', 'gentle_ui'], ['t2', 'todo']), drawn('s3', 'board', 3), plan('t2', 'now')], historyBefore: 'e5' });
  const board = c.surfaces.get('board');
  assert.ok(board, 'the surface is drawn');
  prepend({ messages: [calls(['s1', 'gentle_ui'], ['s2', 'gentle_ui'], ['o1', 'gentle_ui'], ['o2', 'gentle_ui'], ['t1', 'todo']),
    drawn('s1', 'board', 1), drawn('s2', 'board', 9), drawn('o1', 'old', 1), drawn('o2', 'old', 2), plan('t1', 'then')], historyBefore: null });
  assert.equal(c.surfaces.get('board'), board);
  assert.equal(board.snap.version, 3);
  assert.equal(board.owner.id, 's3', 'drawn where the reader has it');
  assert.equal(c.tools.get('s1').surface, undefined);
  assert.equal(c.surfaces.get('old').snap.version, 2, 'one only the page has shows its last state');
  assert.equal(c.surfaces.get('old').owner.id, 'o1');
  assert.equal(c.todo[0].title, 'now');
  applyRecord({ type: 'tool_execution_start', toolCallId: 's4', toolName: 'gentle_ui', args: {} });
  applyRecord({ type: 'tool_execution_end', toolCallId: 's4', result: drawn('s4', 'board', 4) });
  assert.equal(board.snap.version, 4);
});

test('a review the agent waits for is drawn before its call ends', () => {
  const { c, applyRecord } = transcriptModel();
  const review = (version) => ({ content: [], details: { id: 'r', version, kind: 'review', spec: { files: [] } } });
  applyRecord({ type: 'tool_execution_start', toolCallId: 'g', toolName: 'gentle_ui', args: {} });
  applyRecord({ type: 'tool_execution_update', toolCallId: 'g', partialResult: { content: [] } });
  assert.equal(c.surfaces.size, 0, 'nothing to draw yet');
  applyRecord({ type: 'tool_execution_update', toolCallId: 'g', partialResult: review(1) });
  assert.equal(c.surfaces.get('r').snap.version, 1);
  assert.equal(c.tools.get('g').surface, 'r');
  assert.equal(c.tools.get('g').status, 'running');
  applyRecord({ type: 'tool_execution_end', toolCallId: 'g', isError: false, result: review(2) });
  assert.equal(c.surfaces.get('r').snap.version, 2);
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

test('a malformed hash has no parts and an invalid time reads as unknown', () => {
  assert.deepEqual(routeParts('#/s/%E0%A4%A/x'), []);
  assert.deepEqual(routeParts('#/s/m%201/s1'), ['s', 'm 1', 's1']);
  assert.equal(ago(Number.NaN), 'unknown time');
  assert.equal(ago(1e20), 'unknown time');
  assert.equal(ago('soon'), 'unknown time');
});

test('groupOf maps states to their group, unknown ones to open', () => {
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

// An iPhone 17 Pro Max (440x956 CSS px) in a Home Screen app, upright, with a
// finger unless told otherwise. iOS shrinks the layout with the keyboard, so
// innerHeight and the visible area read the same.
function sideViewport({ standalone = true, coarse = true, userAgent = 'iPhone', width = 440, height = 956 } = {}) {
  const handlers = { vv: {}, doc: {}, win: {} };
  const on = (target) => (name, fn) => { (handlers[target][name] ||= []).push(fn); };
  const classes = new Set(), styles = new Map();
  const root = {
    classList: { toggle: (k, v) => (v ? classes.add(k) : classes.delete(k)) },
    style: { setProperty: (k, v) => styles.set(k, v), removeProperty: (k) => styles.delete(k) },
  };
  const vv = { width, height, offsetTop: 0, scale: 1, addEventListener: on('vv') };
  const doc = { documentElement: root, activeElement: null, addEventListener: on('doc') };
  const win = {
    document: doc, innerWidth: width, innerHeight: height, scrollY: 0, scrollTo() {},
    navigator: { standalone, userAgent },
    matchMedia: (query) => ({ matches: query === '(pointer: coarse)' ? coarse : false }),
    visualViewport: vv, localStorage: memory(), addEventListener: on('win'),
  };
  app.fitKeyboard(win);
  const fire = (name) => { for (const target of Object.values(handlers)) for (const fn of target[name] ?? []) fn(); };
  const reads = (w, h) => {
    win.innerWidth = vv.width = w;
    win.innerHeight = vv.height = h;
  };
  const type = (w, h) => {
    doc.activeElement = { tagName: 'TEXTAREA' };
    fire('focusin');
    reads(w, h);
    fire('resize');
  };
  const leave = (w, h) => {
    doc.activeElement = null;
    fire('focusout');
    reads(w, h);
    fire('resize');
  };
  const turn = (w, h) => {
    reads(w, h);
    fire('orientationchange');
    fire('resize');
  };
  return { vv, classes, styles, type, leave, turn, blind: () => classes.has('blind') };
}

// Seen on the iPhone: on its side WebKit reports the keyboard as a 68 px
// sliver (440 -> 372) while only ~150 px stay visible above it.
const toItsSide = (env) => {
  env.type(440, 541);
  env.leave(440, 956);
  env.turn(956, 440);
  env.type(956, 372);
};

test('an installed iPhone on its side, typing with no keyboard fitted, puts the composer at the top', () => {
  const env = sideViewport();
  env.type(440, 541);
  assert.equal(env.blind(), false, 'upright and fitted');
  toItsSide(env);
  assert.equal(env.classes.has('keyboard'), false, 'the 68 px sliver is not fitted');
  assert.equal(env.blind(), true);
  // Launched on its side: nothing remembered, the sliver alone.
  const fresh = sideViewport({ width: 956, height: 440 });
  fresh.type(956, 372);
  assert.equal(fresh.blind(), true);
});

test('upright, the same unfitted sliver never puts the composer at the top', () => {
  const env = sideViewport();
  env.type(440, 888);
  assert.equal(env.classes.has('keyboard'), false);
  assert.equal(env.blind(), false);
});

test('a fine pointer, a Safari tab or an iPad never puts the composer at the top on its side', () => {
  for (const options of [{ coarse: false }, { standalone: false }, { userAgent: 'Macintosh' }, { userAgent: 'iPad' }]) {
    const env = sideViewport(options);
    toItsSide(env);
    assert.equal(env.blind(), false, JSON.stringify(options));
  }
});

test('on its side a keyboard that fits, measured or remembered, keeps the composer at the bottom', () => {
  const env = sideViewport({ width: 956, height: 440 });
  env.type(956, 200);
  assert.equal(env.styles.get('--vvh'), '200px');
  assert.equal(env.blind(), false, 'measured');
  env.leave(956, 440);
  env.turn(440, 956);
  env.turn(956, 440);
  env.type(956, 372);
  assert.equal(env.styles.get('--vvh'), '200px', 'the saved keyboard fits the sliver');
  assert.equal(env.blind(), false, 'remembered');
});

test('leaving the field, even pinch-zoomed, or turning upright brings the header back', () => {
  const zoomed = sideViewport();
  toItsSide(zoomed);
  assert.equal(zoomed.blind(), true);
  zoomed.vv.scale = 2;
  zoomed.leave(956, 440);
  assert.equal(zoomed.blind(), false, 'left while zoomed');

  const left = sideViewport();
  toItsSide(left);
  left.leave(956, 440);
  assert.equal(left.blind(), false, 'left');

  const upright = sideViewport();
  toItsSide(upright);
  upright.turn(440, 372);
  assert.equal(upright.blind(), false, 'mid-turn, still typing');
  upright.turn(440, 888);
  assert.equal(upright.blind(), false, 'upright, still typing');
  assert.equal(upright.styles.get('--vvh'), '541px', 'above the keyboard remembered upright');
});

test('with the composer at the top the header, strip and task pill yield, and a sheet opens from the top', () => {
  assert.match(rule('html.blind .composer'), /order: -2/);
  assert.match(rule('html.blind .asks:focus-within'), /order: -3/);
  // The question answered there scrolls inside what the keyboard leaves in sight.
  assert.match(rule('html.blind .asks:focus-within'), /max-height: 110px/);
  assert.equal(rule('html.blind .asks.answering'), rule('html.blind .asks:focus-within'));
  // Both do not fit: the composer steps aside while a question is being answered.
  for (const answering of ['html.blind .asks:focus-within', 'html.blind .asks.answering', 'html.tight .asks:focus-within']) {
    assert.equal(rule(`${answering} ~ .composer`), ' display: none ', answering);
  }
  for (const near of ['html.blind .asks', 'html.blind .stopwrap', 'html.blind .queued']) assert.match(rule(near), /order: -1/, near);
  for (const hidden of ['html.blind .convhead', 'html.blind .strip', 'html.blind .todo-pill']) assert.match(rule(hidden), /display: none/, hidden);
  assert.match(rule('html.blind .sheet-back'), /align-items: flex-start/);
  assert.match(rule('.sheet-back.full'), /align-items: stretch/, 'the full sheet still fills the screen');
  // Every rule that names html.blind applies only under it.
  const blind = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .map(([, sel]) => sel.split(',').map((s) => s.trim()))
    .filter((sels) => sels.some((s) => s.includes('blind')));
  assert.ok(blind.length >= 5, 'the html.blind rules exist');
  for (const sels of blind) for (const sel of sels) assert.match(sel, /^html\.blind /, sel);
  // And without it nothing moves: no order on the column, the sheet from the bottom.
  for (const plain of ['.composer', '.asks', '.queued', '.stopwrap']) assert.doesNotMatch(rule(plain), /order:/, plain);
  assert.match(rule('.sheet-back'), /align-items: flex-end/);
});

// A screenshot taken with the keyboard open on an iPhone hides the keyboard
// but leaves its accessory bar on the page, the field still focused, while
// WebKit reports the full page again. Upright in a Home Screen app the page
// keeps the bar's 68 px until it goes. A clock the test drives stands in for
// win.setTimeout. An iPhone 15 Pro (393x852) in a Home Screen app unless told
// otherwise.
function screenshotViewport({ navigator = { standalone: true, userAgent: 'iPhone' }, coarse = true, width = 393, height = 852, session = memory(), local = memory() } = {}) {
  const handlers = { vv: {}, doc: {}, win: {} };
  const on = (target) => (name, fn) => { (handlers[target][name] ||= []).push(fn); };
  const classes = new Set(), styles = new Map();
  const root = {
    classList: { toggle: (k, v) => (v ? classes.add(k) : classes.delete(k)) },
    style: { setProperty: (k, v) => styles.set(k, v), removeProperty: (k) => styles.delete(k) },
  };
  let now = 0;
  const timers = [];
  let ids = 0;
  const log = []; // what moving the focus through a helper field did, in order
  const vv = { width, height, offsetTop: 0, scale: 1, addEventListener: on('vv') };
  const doc = { documentElement: root, activeElement: null, addEventListener: on('doc') };
  const win = {
    document: doc, innerWidth: width, innerHeight: height, scrollY: 0, scrollTo() {}, navigator,
    matchMedia: (query) => ({ matches: query === '(pointer: coarse)' ? coarse : false }),
    visualViewport: vv, localStorage: local, sessionStorage: session, addEventListener: on('win'),
    setTimeout: (fn, ms) => {
      timers.push({ id: ++ids, fn, at: now + ms });
      return ids;
    },
    clearTimeout: (id) => {
      const at = timers.findIndex((timer) => timer.id === id);
      if (at >= 0) timers.splice(at, 1);
    },
  };
  app.fitKeyboard(win);
  const fire = (name, event) => { for (const target of Object.values(handlers)) for (const fn of [...(target[name] ?? [])]) fn({ type: name, ...event }); };
  const attributes = (el) => {
    const attrs = new Map();
    el.getAttribute = (key) => attrs.get(key) ?? null;
    el.setAttribute = (key, value) => { attrs.set(key, String(value)); };
    return el;
  };
  // element.focus(): the one focused before loses the focus first.
  const take = (el) => {
    if (doc.activeElement && doc.activeElement !== el) {
      doc.activeElement = null;
      fire('focusout');
    }
    doc.activeElement = el;
    fire('focusin');
  };
  const helpers = []; // the elements the code put in the page
  doc.body = { append: (el) => { el.there = true; helpers.push(el); } };
  doc.createElement = (tag) => {
    const el = attributes({ tagName: tag.toUpperCase(), style: {}, there: false });
    el.remove = () => { el.there = false; };
    el.blur = () => {
      log.push('blur helper');
      if (doc.activeElement !== el) return;
      doc.activeElement = null;
      fire('focusout');
    };
    el.focus = () => {
      assert.ok(el.there, 'a field outside the page takes no focus');
      log.push(`focus helper ${el.getAttribute('inputmode')}`);
      take(el);
    };
    return el;
  };
  const wait = (ms) => {
    const end = now + ms;
    for (;;) {
      timers.sort((a, b) => a.at - b.at);
      if (!timers.length || timers[0].at > end) break;
      const next = timers.shift();
      now = next.at;
      next.fn();
    }
    now = end;
  };
  const field = (tagName = 'TEXTAREA', type) => {
    const el = { tagName, type, blurs: 0 };
    el.blur = () => {
      el.blurs += 1;
      if (doc.activeElement === el) {
        doc.activeElement = null;
        fire('focusout');
      }
    };
    return el;
  };
  const focus = (el) => {
    doc.activeElement = el;
    fire('focusin');
  };
  // A Home Screen app's layout shrinks with the keyboard; a tab's does not.
  const reads = (w, h) => {
    win.innerWidth = vv.width = w;
    if (navigator.standalone !== false) win.innerHeight = h;
    vv.height = h;
    fire('resize');
  };
  return {
    win, doc, vv, classes, styles, fire, wait, field, focus, reads, log,
    blind: () => classes.has('blind'),
    helpers, pending: () => timers.length,
  };
}

const reserve = (env) => [env.classes.has('keyboard'), env.styles.get('--vvh') ?? null];
const finger = (env, target) => {
  env.fire('touchstart', { target });
  env.fire('touchend', { target });
};
const inField = { closest: () => ({}) };
// The focus moved to the hidden field with no keyboard, then out of it.
const TAKEN = ['focus helper none', 'blur helper'];
// A screenshot as an iPhone tells it: the window loses the focus as the preview
// opens, has it back as it closes, and then the page is read, the keyboard gone.
const screenshot = (env, w = 393, h = 852) => {
  env.fire('blur');
  env.wait(3000);
  env.fire('focus');
  env.reads(w, h);
};
// Upright, typing above a keyboard (852 -> 456) when the screenshot is taken.
const barred = (env = screenshotViewport()) => {
  const box = env.field();
  env.focus(box);
  env.reads(393, 456);
  assert.deepEqual(reserve(env), [true, '456px'], 'fitted');
  screenshot(env);
  return { env, box };
};

test('upright, a screenshot leaves the composer right above the bar, its field still focused', () => {
  const { env, box } = barred();
  assert.deepEqual(reserve(env), [true, '784px'], 'the page less the 68 px bar');
  env.fire('scroll');
  env.wait(60000);
  assert.deepEqual(reserve(env), [true, '784px'], 'kept');
  assert.equal(env.doc.activeElement, box);
  assert.deepEqual([box.blurs, env.log, env.pending()], [0, [], 0], 'nothing tried without a finger');
  // The keyboard coming back fits as measured; the bar's room is never saved.
  finger(env, inField);
  env.reads(393, 456);
  assert.deepEqual(reserve(env), [true, '456px']);
  assert.deepEqual(JSON.parse(env.win.localStorage.getItem('gentle-shell.keyboard')), { 393: { full: 852, height: 456 } });
  // An iPhone 17 Pro Max.
  const max = screenshotViewport({ width: 440, height: 956 });
  max.focus(max.field());
  max.reads(440, 541);
  screenshot(max, 440, 956);
  assert.deepEqual(reserve(max), [true, '888px'], 'iPhone 17 Pro Max');
});

test('the first finger on the page takes the bar away, the page still until its tap is over', () => {
  const { env, box } = barred();
  env.fire('touchstart', {});
  assert.deepEqual(env.log, [], 'the finger still down');
  env.fire('touchend', {});
  assert.deepEqual(env.log, ['focus helper none'], 'within the touch, with no keyboard to bring up');
  env.wait(349);
  assert.deepEqual(reserve(env), [true, '784px'], 'nothing moves under the tap');
  env.wait(1);
  assert.deepEqual(env.log, TAKEN);
  assert.ok(env.helpers.every((el) => !el.there), 'nothing left in the page');
  assert.equal(env.doc.activeElement, null, 'nothing being edited');
  assert.deepEqual(reserve(env), [false, null], 'the whole page again');
  finger(env, {});
  env.wait(60000);
  assert.deepEqual(env.log, TAKEN, 'once per bar');
  // Typing again and another screenshot: the same.
  env.focus(box);
  env.reads(393, 456);
  screenshot(env);
  assert.deepEqual(reserve(env), [true, '784px'], 'another screenshot');
  finger(env, {});
  env.wait(350);
  assert.deepEqual([env.log, reserve(env)], [[...TAKEN, ...TAKEN], [false, null]], 'another screenshot');
});

test('after a turn, with the keyboard misread, a screenshot is told all the same', () => {
  // Seen on an iPhone 17 Pro Max: 888 of 956 with the keyboard up, then 894 or
  // the full page with only its bar left.
  for (const left of [894, 956]) {
    const env = screenshotViewport({ width: 440, height: 956 });
    const box = env.field();
    env.focus(box);
    env.reads(440, 541);
    box.blur();
    env.reads(440, 956);
    env.wait(250);
    env.fire('orientationchange');
    env.focus(box);
    env.reads(440, 888);
    assert.deepEqual(reserve(env), [true, '541px'], 'the keyboard measured before the turn');
    screenshot(env, 440, left);
    assert.deepEqual(reserve(env), [true, '888px'], `${left}: above the bar, not above a keyboard`);
    // A tap on the composer: the keyboard, misread as before.
    finger(env, inField);
    env.reads(440, 888);
    env.wait(350);
    assert.deepEqual(reserve(env), [true, '541px'], `${left}: the keyboard back`);
    screenshot(env, 440, left);
    finger(env, {});
    env.wait(350);
    assert.deepEqual([env.log, reserve(env)], [TAKEN, [false, null]], `${left}: taken away`);
  }
});

test('on its side the composer stays at the top until the first finger takes the bar away', () => {
  const env = screenshotViewport({ width: 956, height: 440 });
  env.focus(env.field());
  env.reads(956, 372);
  assert.equal(env.blind(), true, 'the composer at the top');
  screenshot(env, 956, 440);
  assert.deepEqual([env.blind(), reserve(env)], [true, [false, null]], 'nothing reserved there');
  finger(env, {});
  env.wait(349);
  assert.equal(env.blind(), true, 'nothing moves under the tap');
  env.wait(1);
  assert.deepEqual([env.log, env.blind()], [TAKEN, false], 'the composer back at the bottom');
});

test('on its side the question being answered stays put while the first finger takes the bar away', () => {
  const env = screenshotViewport({ width: 956, height: 440 });
  const marks = new Set();
  const card = { classList: { add: (name) => marks.add(name), remove: (name) => marks.delete(name) } };
  const field = env.field('INPUT', 'text');
  field.closest = (selector) => (selector === '.asks' ? card : null);
  env.focus(field);
  env.reads(956, 372);
  screenshot(env, 956, 440);
  assert.deepEqual([...marks], []);
  finger(env, {});
  assert.deepEqual([...marks], ['answering'], 'the focus left it, its place did not');
  env.wait(350);
  assert.deepEqual([[...marks], env.blind()], [[], false]);
});

test('the bar outlives a turn: the composer above it upright, and a tap on it brings the keyboard', () => {
  const env = screenshotViewport({ width: 440, height: 956 });
  const box = env.field();
  env.focus(box);
  env.reads(440, 541);
  env.fire('orientationchange');
  env.reads(956, 372);
  screenshot(env, 956, 440);
  env.fire('orientationchange');
  env.reads(956, 372); // half-turned, as the keyboard read there
  env.reads(440, 888);
  assert.deepEqual(reserve(env), [true, '888px'], 'upright again');
  // The bar alone reads as the misread keyboard does: no event tells it is back.
  finger(env, inField);
  env.wait(349);
  assert.deepEqual(reserve(env), [true, '888px'], 'nothing moves under the tap');
  env.wait(1);
  assert.deepEqual(reserve(env), [true, '541px'], 'the keyboard back');
});

test('a finger on a field while the bar is being taken away ends it at once, and a tap that moves the focus keeps it', () => {
  const quick = barred();
  finger(quick.env, {});
  quick.env.wait(100);
  quick.env.fire('touchstart', { target: inField });
  assert.deepEqual(quick.env.log, TAKEN, 'ready for its tap');
  quick.env.focus(quick.box);
  quick.env.reads(393, 456);
  quick.env.wait(60000);
  assert.equal(quick.env.doc.activeElement, quick.box, 'never let go afterwards');
  assert.deepEqual(reserve(quick.env), [true, '456px']);
  const { env } = barred();
  finger(env, {});
  const search = env.field('INPUT', 'search');
  env.focus(search);
  env.wait(350);
  assert.equal(env.doc.activeElement, search);
  assert.equal(search.blurs, 0);
  assert.ok(env.helpers.every((el) => !el.there));
  assert.deepEqual(reserve(env), [false, null]);
});

test('the field gone from the page behind the preview, the first finger still takes the bar away', () => {
  const env = screenshotViewport();
  env.focus(env.field());
  env.reads(393, 456);
  env.fire('blur');
  env.doc.activeElement = null;
  env.fire('focus');
  env.reads(393, 852);
  finger(env, {});
  env.wait(350);
  assert.deepEqual(env.log, TAKEN);
});

test('the field left by the bar’s check or for another one ends the room kept for it', () => {
  const { env, box } = barred();
  box.blur();
  env.wait(249);
  assert.deepEqual(reserve(env), [true, '784px'], 'still for a tapped button’s click');
  env.wait(1);
  assert.deepEqual(reserve(env), [false, null]);
  finger(env, {});
  env.wait(60000);
  assert.deepEqual(env.log, [], 'nothing to take away');
});

test('the attach menu hides the keyboard while the window is away: no bar, and the composer goes down with it', () => {
  const env = screenshotViewport();
  const box = env.field();
  env.focus(box);
  env.reads(393, 456);
  env.fire('blur');
  assert.deepEqual(reserve(env), [true, '456px'], 'the menu open, the keyboard still up');
  env.reads(393, 852);
  assert.deepEqual(reserve(env), [false, null], 'no gap');
  env.fire('focus');
  env.reads(393, 852);
  finger(env, {});
  env.wait(60000);
  assert.deepEqual([reserve(env), env.log, box.blurs], [[false, null], [], 0], 'the menu closed');
  // A tap brings the keyboard back, and from then on a screenshot is one again.
  finger(env, inField);
  env.reads(393, 456);
  screenshot(env);
  assert.deepEqual(reserve(env), [true, '784px']);
});

test('after a turn the attach menu hiding the misread keyboard leaves no gap either', () => {
  const env = screenshotViewport({ width: 440, height: 956 });
  const box = env.field();
  env.focus(box);
  env.reads(440, 541);
  env.fire('orientationchange');
  env.reads(440, 888);
  assert.deepEqual(reserve(env), [true, '541px'], 'the keyboard, misread');
  env.fire('blur');
  env.reads(440, 894);
  assert.deepEqual(reserve(env), [false, null], 'gone with the menu open');
  env.fire('focus');
  env.reads(440, 894);
  finger(env, {});
  env.wait(60000);
  assert.deepEqual([reserve(env), env.log], [[false, null], []], 'the menu closed: no bar to take away');
  finger(env, inField);
  env.reads(440, 888);
  env.wait(350);
  assert.deepEqual(reserve(env), [true, '541px'], 'a tap brings it back');
});

test('the window back with its keyboard, another app in front, or nothing being edited leave no bar', () => {
  // Control Center, say: the keyboard is still up, fitted or misread.
  for (const [w, h, up] of [[393, 852, 456], [956, 440, 372]]) {
    const env = screenshotViewport({ width: w, height: h });
    const box = env.field();
    env.focus(box);
    env.reads(w, up);
    const as = [env.blind(), reserve(env)];
    env.fire('blur');
    env.fire('focus');
    env.reads(w, up);
    finger(env, {});
    env.wait(60000);
    assert.deepEqual([env.blind(), reserve(env)], as, `${w} wide`);
    // The keyboard closed later on: not a screenshot.
    env.reads(w, h);
    finger(env, {});
    env.wait(60000);
    assert.deepEqual([env.log, box.blurs], [[], 0], `${w} wide`);
  }
  // Another app and back: iOS brings the keyboard up again.
  const other = screenshotViewport();
  other.focus(other.field());
  other.reads(393, 456);
  other.fire('blur');
  other.doc.visibilityState = 'hidden';
  other.fire('visibilitychange');
  other.doc.visibilityState = 'visible';
  other.fire('visibilitychange');
  other.fire('focus');
  other.reads(393, 852);
  assert.deepEqual(reserve(other), [false, null], 'on its way back');
  other.reads(393, 456);
  finger(other, {});
  other.wait(60000);
  assert.deepEqual([reserve(other), other.log], [[true, '456px'], []], 'another app');
  const idle = screenshotViewport();
  screenshot(idle);
  finger(idle, {});
  idle.wait(60000);
  assert.deepEqual([reserve(idle), idle.log], [[false, null], []], 'nothing being edited');
});

test('an iPhone Safari tab, an iPad, Android and a desktop do nothing about a screenshot', () => {
  for (const [navigator, coarse, w, h, up] of [
    [{ standalone: false, userAgent: 'iPhone' }, true, 393, 659, 330],
    [{ standalone: true, userAgent: 'Macintosh' }, true, 768, 1024, 704],
    [{ standalone: true, userAgent: 'iPad' }, true, 768, 1024, 704],
    [{ userAgent: 'Mozilla/5.0 (Linux; Android 15; Pixel 9) Chrome/140 Mobile' }, true, 412, 915, 500],
    [{ userAgent: 'Mozilla/5.0 (Windows NT 10.0) Chrome/140' }, false, 1200, 900, 500],
  ]) {
    const env = screenshotViewport({ navigator, coarse, width: w, height: h });
    const box = env.field();
    env.focus(box);
    env.reads(w, up);
    screenshot(env, w, h);
    assert.deepEqual(reserve(env), [false, null], navigator.userAgent);
    finger(env, {});
    env.wait(60000);
    assert.deepEqual([env.log, box.blurs, env.helpers.length], [[], 0, 0], navigator.userAgent);
  }
});

test('a page loaded again after a turn still fits the keyboard WebKit misreads', () => {
  const [session, local] = [memory(), memory()];
  const first = screenshotViewport({ session, local });
  const box = first.field();
  first.focus(box);
  first.reads(393, 456);
  box.blur();
  first.reads(393, 852);
  first.fire('orientationchange');
  // WebKit reloads a page it dropped in the background; the readings stay off.
  const again = screenshotViewport({ session, local });
  again.focus(again.field());
  again.reads(393, 784);
  assert.deepEqual(reserve(again), [true, '456px'], 'as measured before the turn');
  // Loaded with the page itself already read a bar short.
  const short = screenshotViewport({ session, local, height: 784 });
  short.focus(short.field());
  short.reads(393, 784);
  assert.deepEqual(reserve(short), [true, '456px'], 'loaded a bar short');
  // The app opened anew reads right: the bar alone is no keyboard.
  const anew = screenshotViewport({ local });
  anew.focus(anew.field());
  anew.reads(393, 784);
  assert.deepEqual(reserve(anew), [false, null], 'opened anew');
});

// While typing with a finger above a short visible area (a phone on its side
// with its keyboard), html.short hides the header, the working strip and the
// task pill so the transcript and the composer keep the room.
const android = { userAgent: 'Mozilla/5.0 (Linux; Android 15; Pixel 9) Chrome/140 Mobile' };
const safari = { standalone: false, userAgent: 'iPhone' };
const short = (env) => env.classes.has('short');

test('an iPhone Safari tab on its side, fitted at 150 px while typing, hides the header', () => {
  // An iPhone 17 Pro Max tab on its side: its page keeps ~390 px.
  const env = screenshotViewport({ navigator: safari, width: 956, height: 390 });
  const box = env.field();
  env.focus(box);
  assert.equal(short(env), false, 'no keyboard yet');
  env.reads(956, 150);
  assert.equal(env.classes.has('keyboard'), true, 'fitted');
  assert.equal(short(env), true);
  assert.equal(env.blind(), false, 'the composer stays at the bottom');
  // Upright again with the keyboard: the header is back.
  env.win.innerHeight = 850;
  env.reads(440, 470);
  assert.equal(env.classes.has('keyboard'), true, 'fitted upright');
  assert.equal(short(env), false, 'upright');
  env.win.innerHeight = 390;
  env.reads(956, 150);
  assert.equal(short(env), true, 'on its side again');
});

test('Android Chrome on its side, its page shrunk by the keyboard, hides the header', () => {
  const env = screenshotViewport({ navigator: android, width: 915, height: 360 });
  const box = env.field();
  env.focus(box);
  env.reads(915, 180);
  assert.equal(env.classes.has('keyboard'), false, 'resizes-content: nothing to fit');
  assert.equal(short(env), true);
  env.reads(915, 360);
  assert.equal(short(env), false, 'the keyboard gone, the page tall enough');
});

test('an iPhone Home Screen app on its side whose saved keyboard fits hides the header', () => {
  const env = sideViewport({ width: 956, height: 440 });
  env.type(956, 140);
  assert.equal(env.styles.get('--vvh'), '140px', 'measured');
  assert.equal(short(env), true, 'measured');
  assert.equal(env.blind(), false);
  env.leave(956, 440);
  assert.equal(short(env), false, 'left');
  env.turn(440, 956);
  env.turn(956, 440);
  env.type(956, 372);
  assert.equal(env.styles.get('--vvh'), '140px', 'the saved keyboard fits the sliver');
  assert.equal(short(env), true, 'remembered');
  assert.equal(env.blind(), false);
});

test('upright phones and tablets with their keyboard keep the header', () => {
  const cases = [
    ['Android portrait', { navigator: android, width: 412, height: 915 }, 420],
    ['iPhone 15 Pro portrait', { width: 393, height: 852 }, 456],
    ['iPhone SE portrait', { navigator: safari, width: 375, height: 548 }, 343],
    ['iPad landscape', { navigator: { standalone: false, userAgent: 'Macintosh' }, width: 1024, height: 700 }, 360],
  ];
  for (const [name, options, visible] of cases) {
    const env = screenshotViewport(options);
    env.focus(env.field());
    env.reads(options.width, visible);
    assert.equal(short(env), false, name);
  }
  // The same Android phone on its side does hide it.
  const side = screenshotViewport({ navigator: android, width: 915, height: 360 });
  side.focus(side.field());
  side.reads(915, 200);
  assert.equal(short(side), true, 'Android on its side');
});

test('a short desktop window with a fine pointer keeps the header', () => {
  const desktop = { userAgent: 'Mozilla/5.0 (Windows NT 10.0) Chrome/140' };
  for (const coarse of [false, true]) {
    const env = screenshotViewport({ navigator: desktop, coarse, width: 1200, height: 250 });
    env.focus(env.field());
    env.reads(1200, 240);
    assert.equal(short(env), coarse, `coarse: ${coarse}`);
  }
});

test('with the composer at the top (html.blind) the short layout stays off', () => {
  // A 4-inch iPhone (568x320) Home Screen app launched on its side: its
  // keyboard reads as a 68 px sliver and the page as 252 px.
  const env = screenshotViewport({ width: 568, height: 320 });
  env.focus(env.field());
  env.reads(568, 252);
  assert.equal(env.blind(), true);
  assert.equal(short(env), false, 'blind');
  // A keyboard that is measured fits: the composer at the bottom, header hidden.
  env.reads(568, 120);
  assert.equal(env.blind(), false);
  assert.equal(short(env), true, 'fitted');
});

test('leaving the field, even pinch-zoomed or with no resize, brings the header back', () => {
  const left = screenshotViewport({ navigator: safari, width: 956, height: 390 });
  const box = left.field();
  left.focus(box);
  left.reads(956, 150);
  assert.equal(short(left), true);
  box.blur();
  assert.equal(short(left), true, 'still for a tapped button’s click');
  left.wait(250);
  assert.equal(short(left), false, 'left');

  const zoomed = screenshotViewport({ navigator: safari, width: 956, height: 390 });
  const other = zoomed.field();
  zoomed.focus(other);
  zoomed.reads(956, 150);
  assert.equal(short(zoomed), true);
  zoomed.vv.scale = 2;
  zoomed.fire('resize');
  assert.equal(short(zoomed), true, 'zoomed, still typing');
  other.blur();
  assert.equal(short(zoomed), false, 'left while zoomed');

  // A small Android phone on its side, its keyboard hidden with Back and the
  // field still focused: a tap on the transcript blurs it with no resize.
  const quiet = screenshotViewport({ navigator: android, width: 640, height: 280 });
  const field = quiet.field();
  quiet.focus(field);
  assert.equal(short(quiet), true, 'focused on a short page');
  field.blur();
  assert.equal(short(quiet), false, 'left with no resize');
  const zoomedAndroid = screenshotViewport({ navigator: android, width: 640, height: 280 });
  const again = zoomedAndroid.field();
  zoomedAndroid.focus(again);
  zoomedAndroid.vv.scale = 2;
  again.blur();
  assert.equal(short(zoomedAndroid), false, 'Android, left while zoomed');
  // Pinch-zoomed it is never set, only cleared.
  zoomedAndroid.focus(again);
  assert.equal(short(zoomedAndroid), false, 'focused while zoomed');
  zoomedAndroid.vv.scale = 1;
  zoomedAndroid.fire('resize');
  assert.equal(short(zoomedAndroid), true, 'back at scale 1');
});

test('the short layout hides the header, the strip and the task pill, and nothing else', () => {
  for (const hidden of ['html.short .convhead', 'html.short .strip', 'html.short .todo-pill']) assert.match(rule(hidden), /^ ?display: none ?$/, hidden);
  const named = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .filter(([, sel]) => /\bshort\b/.test(sel))
    .map(([, sel, body]) => [sel.split(',').map((s) => s.trim()).sort(), body.trim()]);
  assert.deepEqual(named, [
    [['html.short .convhead', 'html.short .strip', 'html.short .todo-pill'], 'display: none'],
    [['html.short .app'], 'padding-bottom: 0'],
    [['html.short .queued:empty'], 'padding-bottom: 0'],
  ]);
});

// Under a very short visible area (Android Chrome on its side leaves 66 px)
// html.tight, set with html.short, makes the composer one row: the message and
// Send, so Send stays above the keyboard.
const tight = (env) => env.classes.has('tight');

test('Android Chrome on its side with 66 px left above the keyboard makes the composer one row', () => {
  // Measured on a Pixel 8 on its side: 864 wide, the address bar and the
  // keyboard leave innerHeight 66 and a visual viewport of 66.3.
  const env = screenshotViewport({ navigator: android, width: 864, height: 340 });
  const box = env.field();
  env.focus(box);
  assert.equal(tight(env), false, 'no keyboard yet');
  env.win.innerHeight = 66;
  env.vv.height = 66.3;
  env.fire('resize');
  assert.equal(env.classes.has('keyboard'), false, 'resizes-content: nothing to fit');
  assert.equal(short(env), true);
  assert.equal(tight(env), true);
  box.blur();
  assert.equal(short(env), false, 'left');
  assert.equal(tight(env), false, 'left');
});

test('an iPhone Safari tab on its side fitted at 150 px is one row, at 200 px only short', () => {
  const env = screenshotViewport({ navigator: safari, width: 956, height: 390 });
  env.focus(env.field());
  env.reads(956, 150);
  assert.equal(env.classes.has('keyboard'), true, 'fitted');
  assert.equal(short(env), true);
  assert.equal(tight(env), true);
  env.reads(956, 200);
  assert.equal(env.classes.has('keyboard'), true, 'fitted');
  assert.equal(short(env), true, '200 px');
  assert.equal(tight(env), false, '200 px');
});

test('upright phones, a fine pointer and the composer at the top never make it one row', () => {
  const cases = [
    ['Android portrait', { navigator: android, width: 412, height: 915 }, 472],
    ['iPhone 15 Pro portrait', { width: 393, height: 852 }, 456],
    ['iPhone SE portrait', { navigator: safari, width: 375, height: 548 }, 343],
  ];
  for (const [name, options, visible] of cases) {
    const env = screenshotViewport(options);
    env.focus(env.field());
    env.reads(options.width, visible);
    assert.equal(tight(env), false, name);
  }
  const desktop = screenshotViewport({ navigator: { userAgent: 'Mozilla/5.0 (Windows NT 10.0) Chrome/140' }, coarse: false, width: 1200, height: 100 });
  desktop.focus(desktop.field());
  desktop.reads(1200, 90);
  assert.equal(tight(desktop), false, 'fine pointer');
  // html.blind on a Home Screen page only 160 px tall on its side.
  const blind = screenshotViewport({ width: 568, height: 160 });
  blind.focus(blind.field());
  blind.reads(568, 150);
  assert.equal(blind.blind(), true);
  assert.equal(short(blind), false, 'blind');
  assert.equal(tight(blind), false, 'blind');
});

test('the one-row composer goes with the short layout, even pinch-zoomed, and never comes while zoomed', () => {
  const zoomed = screenshotViewport({ navigator: safari, width: 956, height: 390 });
  const box = zoomed.field();
  zoomed.focus(box);
  zoomed.reads(956, 150);
  assert.equal(tight(zoomed), true);
  zoomed.vv.scale = 2;
  zoomed.fire('resize');
  assert.equal(tight(zoomed), true, 'zoomed, still typing');
  box.blur();
  assert.equal(short(zoomed), false, 'left while zoomed');
  assert.equal(tight(zoomed), false, 'left while zoomed');

  const android2 = screenshotViewport({ navigator: android, width: 640, height: 120 });
  const field = android2.field();
  android2.vv.scale = 2;
  android2.focus(field);
  assert.equal(short(android2), false, 'focused while zoomed');
  assert.equal(tight(android2), false, 'focused while zoomed');
  android2.vv.scale = 1;
  android2.fire('resize');
  assert.equal(short(android2), true, 'back at scale 1');
  assert.equal(tight(android2), true, 'back at scale 1');
  field.blur();
  assert.equal(short(android2), false, 'left with no resize');
  assert.equal(tight(android2), false, 'left with no resize');
});

test('the one-row composer keeps the message and Send, hides the rest, and fits in 60 px', () => {
  for (const hidden of ['html.tight .composer .attach', 'html.tight .composer .cbar', 'html.tight .composer .more', 'html.tight .composer .thumbs']) {
    assert.match(rule(hidden), /^ ?display: none ?$/, hidden);
  }
  assert.match(rule('html.tight .composer .box'), /flex-direction: row/);
  const rules = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .map(([, sel, body]) => [sel.split(',').map((s) => s.trim()), body]);
  const named = rules.filter(([sels]) => sels.some((s) => /\btight\b/.test(s)));
  assert.ok(named.length >= 4, 'the html.tight rules exist');
  // Every rule that names html.tight applies only under it, and none hides the
  // message or Send, or shrinks Send under 40 px.
  for (const [sels, body] of named) {
    for (const sel of sels) {
      assert.match(sel, /^html\.tight /, sel);
      if (/display: none/.test(body)) assert.doesNotMatch(sel, /textarea|\.act|\.box|\.ft\b/, sel);
    }
    if (sels.some((s) => /\.act\b/.test(s))) assert.doesNotMatch(body, /(width|height):/, 'Send keeps its 44 px');
  }
  assert.match(rule('.act'), /width: 44px; height: 44px/);
  // Its height, from the rules: the composer's padding, the box's border, and
  // the taller of the message (capped) and Send with the bar's padding.
  const px = (body, prop) => Number(new RegExp(`(?:^|;)\\s*${prop}: (\\d+)px`).exec(body)?.[1]);
  const composer = rule('html.tight .composer');
  const field = rule('html.tight .composer textarea');
  const ft = px(rule('html.tight .composer .ft'), 'padding');
  const row = Math.max(px(field, 'max-height'), 44 + 2 * ft);
  const total = px(composer, 'padding-top') + px(composer, 'padding-bottom') + 2 + row;
  assert.ok(total <= 60, `${total} px`);
  assert.match(field, /padding: 10px /, 'one 24 px line in 44 px');
});

// Measured on Android Chrome on its side (66 px left): the one-row composer sat
// at 24-78, pushed down by the transcript's own padding (6 + 12 px) and the
// empty queue's 6 px, so Send's bottom was under the keyboard.
test('under html.tight only the composer takes height in an empty conversation column', () => {
  // The transcript keeps no vertical padding: at that size it is all padding.
  assert.equal(rule('html.tight .tx'), ' padding-top: 0; padding-bottom: 0 ');
  // An empty queue adds nothing (it has no top padding of its own); one with
  // messages keeps its padding.
  assert.match(rule('.queued'), /padding: 0 /);
  assert.equal(rule('html.short .queued:empty'), ' padding-bottom: 0 ');
  assert.equal(rule('html.short .queued'), '', 'queued messages keep their room');
  // But not in the ~66 px where only the composer fits: they come back with the field left.
  for (const hidden of ['html.tight .queued', 'html.tight .stopwrap']) assert.equal(rule(hidden), ' display: none ', hidden);
  // The shell's bottom padding (the home indicator's gap) goes: the keyboard covers it.
  assert.equal(rule('html.short .app'), ' padding-bottom: 0 ');
  // The other siblings add nothing while empty or hidden: the end card and the
  // task pill are hidden, the questions have no vertical padding, the stop
  // error is gone while empty.
  assert.match(rule('[hidden]'), /display: none !important/);
  assert.match(rule('.asks'), /padding: 0 max\(/);
  assert.match(rule('.err:empty'), /display: none/);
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
// What Gentle Shell announces of what the phone asks it (gentle-pi,
// docs/desktop-rpc.md).
const gentleShellSays = () => answer({ ok: true, data: { methods: ['capabilities', 'get_subscription_usage', 'refresh_subscription_usage', 'get_usage_stats',
  'list_subagents', 'cancel_subagent', 'list_jobs', 'get_job_output', 'cancel_job', 'get_changes', 'get_change_diff', 'get_config', 'list_agent_definitions',
  'get_profile_binding', 'save_profile', 'apply_profile', 'get_status', 'list_sessions', 'switch_session'], events: [] } });

// The bot screen: one bot of one machine, its assignments as session cards.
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

test('the bot screen groups its assignments as session cards by state, newest first, and a card with a session opens it', async (t) => {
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
  // Every section carries its mark, as a session's do.
  const markOf = (h2) => ofClass(ofClass(h2, 'shead')[0], 'i')[0].childNodes[0].getAttribute('href');
  assert.deepEqual(byTag(root, 'H2').filter((h2) => ofClass(h2, 'shead').length).map(markOf),
    ['#i-error', '#i-mark', '#i-clock', '#i-check']);
  // A needs-you card keeps its state at the left and marks where the press goes.
  const reply = ofClass(cards[0], 'reply')[0];
  assert.ok(reply, 'the card that needs you shows Reply');
  assert.equal(reply.tagName, 'SPAN', 'a mark inside the link, not a second control');
  assert.equal(reply.textContent, 'Reply');
  assert.equal(ofClass(cards[0], 'st')[0].className.includes('need'), true);
  // Done work is one folded row, as the Command center folds the quiet ones, and its cards show when asked.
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

test('a Bots tab right after Spaces lists every connected machine’s bots as session cards with their latest state, only reading', async (t) => {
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
      { role: 'user', timestamp: 1, content: [{ type: 'text', text: 'look' }, pic(), pic('image/svg+xml'), pic('image/jpeg', '')] },
      { role: 'assistant', content: [{ type: 'toolCall', id: 'r1', name: 'read', arguments: { path: 'shot.png' } }] },
      { role: 'toolResult', toolCallId: 'r1', content: [{ type: 'text', text: 'Read image file [image/png]' }, pic('image/webp')] },
    ],
    state: { isStreaming: true },
  });
  assert.deepEqual(c.items[0], { kind: 'user', sent: 1, text: 'look', images: [{ mimeType: 'image/png', data: PNG }] });
  assert.deepEqual(c.tools.get('r1').images, [{ mimeType: 'image/webp', data: PNG }]);
  assert.equal(c.tools.get('r1').output, 'Read image file [image/png]');

  applyRecord({ type: 'message_start', message: { role: 'user', timestamp: 2, content: [pic('image/gif')] } });
  assert.deepEqual(c.items.at(-1), { kind: 'user', sent: 2, text: '', images: [{ mimeType: 'image/gif', data: PNG }] });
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
  get parentNode() { return this.parent; }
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
  Object.assign(app.state, { machines, linked: true, tried: true, filter: null, latest: new Map(), unsent: new Map(), profileEdits: new Map(), unfolded: new Set() });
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

// The history of a browser's tab, with what each entry keeps. Going through it
// is asynchronous, as there, and tells `fire` what a page hears.
function tabHistory(fire, start) {
  const entries = [{ hash: start, state: null }];
  let at = 0;
  const push = (hash, state) => {
    entries.splice(++at);
    entries.push({ hash, state });
  };
  const copy = (state) => (state == null ? null : structuredClone(state));
  const location = {
    get hash() { return entries[at].hash; },
    set hash(hash) { if (hash !== entries[at].hash) push(hash, null); },
    replace(hash) { entries[at] = { hash, state: null }; },
  };
  const history = {
    entries,
    get state() { return entries[at].state; },
    pushState(state, _title, href = entries[at].hash) { push(href, copy(state)); },
    replaceState(state, _title, href = entries[at].hash) { entries[at] = { hash: href, state: copy(state) }; },
    back() { this.go(-1); },
    go(steps) {
      setImmediate(() => {
        const to = at + steps;
        assert.ok(to >= 0, 'Back never leaves the app');
        const from = entries[at].hash;
        at = to;
        fire('popstate');
        if (entries[at].hash !== from) fire('hashchange');
      });
    },
  };
  return { location, history };
}

// Boot the real hash router against the same DOM and stream fakes as the other screens.
async function phoneViews(t, language, request = (path) => {
  if (path === 'api/workspaces') return answer({ workspaces: [] });
  return assert.fail(`unexpected request: ${path}`);
}, at = '') {
  const env = page(t, [], request);
  // Nothing closes a booted page's streams: open, they wait for nothing.
  t.after(() => env.sources.forEach((s) => { if (s.readyState === 1) s.fire('open', {}); }));
  const listeners = {};
  const navigator = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { language, clipboard: globalThis.navigator?.clipboard } });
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
  const tab = tabHistory((name) => listeners[name]?.(), at);
  Object.assign(globalThis, tab);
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
    location.hash = href;
    listeners.hashchange();
  }
  // The phone's own Back: its gesture or its button.
  async function back() {
    history.back();
    await nextTurn();
  }
  return { ...env, go, back, async follow(link) {
    assert.ok(link, 'a visible link leads to the destination');
    let prevented = false;
    await link.fire('click', { button: 0, preventDefault() { prevented = true; } });
    if (!prevented) go(link.getAttribute('href'));
    else await nextTurn();
  } };
}

test('Command center: a session’s latest action supersedes the restored hint and stays when its machine goes', async (t) => {
  const { root, sources, go, follow } = await phoneViews(t, 'en-x-center-activity');
  const machine = (state, extra) => boxed([doing('r', state, { restored: true, title: 'Review' })], extra);
  const row = () => ofClass(root, 'center-row')[0];
  sources[0].fire('machines', [machine('idle')]);
  await buttonNamed(root, '1 idle').click();
  assert.deepEqual(ofClass(row(), 'ca').map(textOf), ['Restored after a restart']);
  go('#/s/m/r');
  sources[1].fire('snapshot', { messages: [{ role: 'assistant', content: [{ type: 'text', text: 'Finished review' }] }] });
  await settle();
  await follow(ofClass(root, 'back')[0]);
  assert.deepEqual(ofClass(row(), 'ca').map(textOf), ['Finished review'], 'still unfolded, too');
  sources[0].fire('machines', [machine('unknown', { status: 'unreachable' })]);
  assert.deepEqual(ofClass(row(), 'ca').map(textOf), ['Finished review']);
  assert.match(textOf(ofClass(root, 'center-box')[0]), /studio Not reachable/i);
});

const sessionMachines = () => {
  const now = Date.now();
  return [studio([
    { id: 'a', cwd: '/work/shop', title: 'Approve design', state: 'waiting', since: now, center: { state: 'needs_you', project: 'shop', number: 1 } },
    { id: 'b', cwd: '/work/shop', title: 'Track orders', state: 'idle', since: now - 1000, center: { state: 'idle', project: 'shop' } },
    { id: 'c', cwd: '/other/shop', title: 'Fix receipt', state: 'error', error: 'Build failed', since: now - 2000, center: { state: 'failed', project: 'shop (other)' } },
  ], { center: { cards: ['a', 'c'], folded: [{ state: 'idle', sessions: ['b'] }] } }), studio([
    { id: 'gone /?', cwd: '/work/shop', title: 'Remote inventory', state: 'working', since: now, center: { state: 'unknown', project: 'shop' } },
  ], { center: { place: 1, cards: [], folded: [{ state: 'unknown', sessions: ['gone /?'] }] }, id: 'ssh://vps', name: 'vps', host: false, status: 'unreachable' })];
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

test('phone views: one Sections landmark in Spanish routes to every page', async (t) => {
  const { root, sources, follow } = await phoneViews(t, 'es');
  sources[0].fire('machines', []);
  const sections = () => byTag(root, 'NAV').find((nav) => nav.getAttribute('aria-label') === 'Secciones');
  const heading = () => textOf(byTag(root, 'H1')[0]);
  const expected = [['#/', 'Centro'], ['#/spaces', 'Espacios'], ['#/all-bots', 'Bots'],
    ['#/machines', 'Máquinas'], ['#/stats', 'Uso'], ['#/settings', 'Ajustes']];
  const checkMenu = (active, title) => {
    assert.ok(sections(), 'the original Sections landmark exists');
    const links = byTag(sections(), 'A');
    const label = (a) => ofClass(a, 'tab-label').find((node) => !node.hidden)?.textContent;
    assert.deepEqual(links.map((a) => [a.getAttribute('href'), label(a)]), expected);
    const icons = ['grid', 'folder', 'agents', 'server', 'chart', 'gear'];
    assert.deepEqual(links.map((a) => byTag(a, 'USE')[0]?.getAttribute('href')), icons.map((name) => `#i-${name}`));
    assert.equal(byTag(root, 'MAIN')[0].children.at(-1), sections(), 'the menu follows the scroll area');
    assert.equal(byTag(root, 'NAV').length, 1);
    assert.equal(byTag(root, 'A').filter((a) => a.getAttribute('href') === '#/').length, 1);
    assert.deepEqual(links.filter((a) => a.getAttribute('aria-current') === 'page').map((a) => a.getAttribute('href')), [active]);
    assert.equal(root.getAttribute('lang'), 'es');
    assert.equal(heading(), title);
  };
  checkMenu('#/', 'Centro de mando');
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
  checkMenu('#/', 'Centro de mando');
  for (const [href, title] of [['#/all-bots', 'Bots'], ['#/machines', 'Machines'], ['#/stats', 'Stats'], ['#/settings', 'Settings']]) {
    await follow(linkByHref(sections(), href));
    assert.equal(heading(), title);
    await follow(ofClass(root, 'back')[0]);
    checkMenu('#/', 'Centro de mando');
  }
});

test('phone views: the compact menu gives its six columns 44 px each, below the scroll area, inside the shell safe area', () => {
  assert.match(rule('.session-menu'), /grid-template-columns: repeat\(6, minmax\(44px, auto\)\)/);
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
    ['#/', 'Centro', 'Centro de mando'], ['#/spaces', 'Espacios', 'Espacios'], ['#/all-bots', 'Bots', 'Bots'],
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
  sources[0].fire('machines', [studio([{ id: 'a', cwd: saved.root, title: 'Agent', state: 'waiting', center: { state: 'needs_you', number: 1 } }])]);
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
  // Opened from Spaces itself, that is where it goes back to.
  go('#/s/m/b');
  assert.equal(back().getAttribute('href'), '#/spaces');
  assert.equal(back().getAttribute('aria-label'), 'Back to Spaces');
  await follow(back());
  assert.equal(textOf(byTag(root, 'H1')[0]), 'Spaces');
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
  await nextTurn();
  assert.equal(location.hash, workspace);
  assert.deepEqual(agentNames(root), ['Approve design']);
  assert.equal(currentAgent(root), undefined);
  assert.equal(sources.length, 2);
  assert.equal(sources[1].readyState, EventSource.CLOSED);
});

test('phone views: workspace and session names are rendered as text, not markup', async (t) => {
  const { root, sources, follow } = await phoneViews(t, 'en-GB');
  const folder = '<mark data-space="demo">';
  const title = '<em data-session="demo">Draft</em>';
  sources[0].fire('machines', [boxed([doing('demo', 'working', { cwd: `/work/${folder}`, title })])]);
  const row = ofClass(root, 'center-row')[0];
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

test('Command center: searches folders and titles of every session, the quiet ones too, and opens the encoded session', async (t) => {
  const { root, sources, follow } = await phoneViews(t, 'en');
  sources[0].fire('machines', sessionMachines());
  const titles = () => ofClass(root, 'center-row').map((row) => ofClass(row, 'ct')[0].textContent);
  const summary = () => textOf(byTag(ofClass(root, 'center-find')[0], 'P')[0]);
  assert.deepEqual(titles(), ['Approve design', 'Fix receipt'], 'the quiet ones are folded');
  assert.equal(summary(), '4 sessions · All machines');
  await searchSessions(root, '  /work/SHOP  ');
  assert.deepEqual(titles(), ['Approve design', 'Track orders', 'Remote inventory']);
  assert.equal(summary(), '3 sessions · All machines');
  assert.deepEqual(ofClass(root, 'center-box').map((box) => byTag(box, 'UL').length), [1, 1], 'one list per machine');
  assert.match(textOf(root), /1 for you/, 'who needs you stays, whatever is searched');
  await searchSessions(root, 'TRACK orders');
  assert.deepEqual(titles(), ['Track orders']);
  assert.equal(ofClass(root, 'center-box').length, 1, 'no empty boxes');
  await searchSessions(root, 'no match');
  assert.deepEqual(titles(), []);
  assert.match(textOf(root), /No matches\. Clear the search to see all sessions\./);
  await searchSessions(root, '');
  assert.deepEqual(titles(), ['Approve design', 'Fix receipt'], 'clearing the search folds them again');
  await searchSessions(root, 'inventory');
  await ofClass(root, 'center-row')[0].click();
  await follow(byTag(ofClass(root, 'center-panel')[0], 'A')[0]);
  assert.equal(location.hash, '#/s/ssh%3A%2F%2Fvps/gone%20%2F%3F');
  assert.equal(sources.at(-1).url, 'api/session?machine=ssh%3A%2F%2Fvps&session=gone%20%2F%3F');
});

test('phone views: old addresses of the Command center and the Command center open the Command center', async (t) => {
  const { root, sources, go } = await phoneViews(t, 'en-x-old-addresses');
  sources[0].fire('machines', sessionMachines());
  for (const href of ['#/inbox', '#/center', '#/s/%E0%A4%A/x', '#/nothing/there', '#/']) {
    go('#/spaces');
    go(href);
    assert.equal(textOf(byTag(root, 'H1')[0]), 'Command center', href);
    assert.deepEqual(byTag(byTag(root, 'NAV')[0], 'A').filter((a) => a.getAttribute('aria-current')).map((a) => a.getAttribute('href')), ['#/'], href);
  }
});

test('phone views: Spaces groups by exact folder and machine, and searches within its machine filter', async (t) => {
  const { root, sources, go, follow } = await phoneViews(t, 'en-US');
  sources[0].fire('machines', sessionMachines());
  go('#/spaces');
  const folders = () => workspaceLinks(root).map((row) => [
    byTag(row, 'STRONG')[0].textContent, ofClass(row, 'space-path')[0]?.textContent,
    ofClass(row, 'space-count')[0]?.getAttribute('aria-label'),
  ]);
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
    assert.equal(badge.hidden, false, 'machine selection does not hide who needs you');
    assert.equal(badge.textContent, '1');
    assert.equal(tab.getAttribute('aria-label'), 'Command center, 1 needs you');
  };
  checkGlobalBadge();
  go(linkByHref(root, '#/').getAttribute('href'));
  assert.equal(buttonNamed(root, 'vps · Offline').getAttribute('aria-pressed'), 'true');
  assert.deepEqual(ofClass(root, 'center-box').map((box) => textOf(byTag(box, 'H2')[0]).split(' ')[0]), ['vps'], 'one filter for both');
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
  assert.deepEqual(requests, [], 'the Command center does not read the catalog');
  go('#/spaces');
  await nextTurn();
  assert.deepEqual(requests, [['api/workspaces', 'GET']]);
  assert.deepEqual(spaceRows(root).map(({ name, color, count }) => [name, color, count]),
    saved.map(({ name, color }) => [name, color, '—']), 'rows are visible before sessions are known, without claiming zero');
  assert.equal(byTag(root, 'EM').length, 0, 'an alias is text');

  const local = studio([{ id: 'exact', cwd: '/fixture/1', title: 'Run report', state: 'waiting', center: { state: 'needs_you', number: 1 } },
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
  assert.equal(linkByHref(root, '#/').getAttribute('aria-label'), 'Command center, 1 needs you');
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
  const { root, sources, go } = await phoneViews(t, 'es-ES', (path) => (path === 'api/workspaces' ? responses.shift() : answer({ agents: [] })));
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

test('standalone conversation Details still confirms a close and returns to the Command center', async (t) => {
  const writes = [];
  const { root, appEl, sources, go } = await phoneViews(t, 'en-AU-x-close-conversation', (path, options) => {
    writes.push([path, options.method, JSON.parse(options.body)]);
    return answer({ ok: true });
  });
  sources[0].fire('machines', [studio([{ id: 'a', title: 'Called from afar', cwd: '/fixture/afar' }])]);
  go('#/s/m/a');
  await buttonNamed(root, 'Details: machine, folder, model').click();
  await buttonNamed(appEl, 'Close this session…').click();
  assert.match(textOf(appEl), /Close “Called from afar”\?/);
  assert.deepEqual(writes, []);
  await buttonNamed(appEl, 'Close session').click();
  assert.deepEqual(writes, [['api/close', 'POST', { machine: 'm', session: 'a' }]]);
  await nextTurn();
  assert.equal(location.hash, '');
  assert.equal(textOf(byTag(root, 'H1')[0]), 'Command center');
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

test('a session whose server stopped is followed again once its machine is back, and says its turn was cut', async (t) => {
  const listed = { id: 's5', state: 'working', title: 'Deploy', cwd: '/work/api' };
  const { root, view, stream, sources } = conversationOf(t, listed);
  const messages = [{ role: 'user', content: 'ship it' }];
  stream.fire('snapshot', { messages, state: { isStreaming: true }, questions: [] });
  await settle();
  stream.fire('ended', { reason: 'the server stopped', lost: true });
  await settle();
  assert.equal(classed(root, 'ended')[0].hidden, true, 'not over: its server brings it back');
  assert.match(textOf(classed(root, 'tx')[0]), /ship it/);
  assert.equal(view.streamDown(), true, 'the page says it is reconnecting');
  const following = () => sources.filter((s) => s.url.startsWith('api/session'));
  const feeds = (machine) => {
    app.state.machines = [machine];
    view.machines();
  };
  // As the host lists one that worked when it was last seen.
  feeds({ ...studio([{ ...listed, state: 'idle' }]), status: 'unreachable' });
  assert.equal(classed(root, 'strip')[0].hidden, true, 'nothing of it works now');
  assert.equal(following().length, 1, 'nothing to follow while it is away');
  feeds(studio([{ ...listed, state: 'idle', restored: true, interrupted: true }]));
  assert.equal(following().length, 2);
  following()[1].fire('snapshot', { messages, state: { isStreaming: false }, questions: [], interrupted: true });
  await settle();
  assert.match(textOf(classed(root, 'tx')[0]), /ship it/);
  assert.match(cutOf(root), /The last turn was interrupted: the server stopped/);
  assert.equal(classed(root, 'ended')[0].hidden, true);
  assert.equal(classed(root, 'composer')[0].hidden, false, 'and it can be written to');
  feeds(studio([{ ...listed, state: 'idle', restored: true, interrupted: true }]));
  assert.equal(following().length, 2, 'followed once');
});

// The line that says the last turn was cut, or nothing.
const cutOf = (root) => classed(root, 'cut').filter((el) => !el.hidden).map(textOf).join('');

test('the interruption is said until the session runs again, whoever asked, and only of its conversation', async (t) => {
  const { root, sources } = conversationOf(t, { id: 's5', state: 'idle', title: 'Deploy', cwd: '/work/api' });
  const stream = sources.find((s) => s.url.startsWith('api/session'));
  const snapshot = (interrupted) => stream.fire('snapshot', { messages: [{ role: 'user', content: 'ship it' }], state: {}, questions: [], ...(interrupted && { interrupted }) });
  const record = (type, more) => stream.fire('record', { type, ...more });
  const steps = [
    [() => snapshot(true), true],
    // Attached again, or read again: still so, and said once.
    [() => snapshot(true), true],
    // None of these is a turn.
    [() => record('compaction_start'), true],
    [() => record('queue_update', { steering: [] }), true],
    [() => record('agent_start'), false],
    [() => record('message_start', { message: { role: 'user', content: 'go on' } }), false],
    [() => record('agent_settled'), false],
    [() => snapshot(false), false],
    [() => snapshot(true), true],
    // Another conversation (`/new`, `/resume`): the host says it has none.
    [() => snapshot(false), false],
  ];
  for (const [i, [step, says]] of steps.entries()) {
    step();
    await settle();
    assert.equal(/^The last turn was interrupted[^]*to go on\.$/.test(cutOf(root)), says, `step ${i}`);
    assert.doesNotMatch(textOf(classed(root, 'tx')[0]), /interrupted/);
  }
});

// The session's stream and the machines' list are separate connections: what
// each says of a stop comes in any order, and the list may skip what passed.
{
  const listed = { id: 's5', state: 'idle', title: 'Deploy', cwd: '/work/api' };
  const LISTS = {
    before: () => studio([listed]), // the list that hasn't noticed the stop
    away: () => studio([listed], { status: 'unreachable', sessionsKnown: false }),
    unread: () => studio([], { sessionsKnown: false }),
    back: () => studio([{ ...listed, interrupted: true }], { sessionsKnown: true }),
    without: () => studio([], { sessionsKnown: true }),
  };
  const hears = [];
  for (const last of ['back', 'without']) {
    for (const passed of [[], ['away'], ['unread'], ['away', 'unread'], ['before', 'away', 'unread']]) {
      for (let at = 0; at <= passed.length + 1; at += 1) hears.push([...passed, last].toSpliced(at, 0, 'lost'));
    }
  }
  for (const heard of hears) {
    for (const loaded of [true, false]) {
      test(`a session lost with its server is followed again or said to be over: ${heard.join(', ')}${loaded ? '' : ', nothing shown yet'}`, async (t) => {
        t.mock.timers.enable({ apis: ['setTimeout'] });
        const { root, view, sources } = conversationOf(t, listed);
        const following = () => sources.filter((s) => s.url.startsWith('api/session'));
        let answered = 1;
        // What the host answers each stream opened since: the server is back
        // once the list says so, at the latest.
        const answers = async (list) => {
          for (; answered < following().length; answered += 1) {
            const stream = following()[answered];
            assert.equal(following()[answered - 1].readyState, EventSource.CLOSED, 'one stream at a time');
            stream.fire('open');
            if (list === 'back') stream.fire('snapshot', { messages: [{ role: 'user', content: 'ship it' }], state: {}, questions: [], interrupted: true });
            else stream.fire('ended', list === 'without' ? { reason: 'there is no such session' } : { reason: 'the server stopped', lost: true });
            await settle();
          }
        };
        if (loaded) following()[0].fire('snapshot', { messages: [{ role: 'user', content: 'ship it' }], state: {}, questions: [] });
        await settle();
        let list = 'before';
        for (const step of heard) {
          if (step === 'lost') following()[0].fire('ended', { reason: 'the server stopped', lost: true });
          else {
            list = step;
            app.state.machines = [LISTS[step]()];
            view.machines();
          }
          await settle();
          await answers(list);
        }
        for (let i = 0; i < 20; i += 1) {
          t.mock.timers.tick(1000);
          await settle();
          await answers(list);
        }
        const over = !classed(root, 'ended')[0].hidden || /This session isn’t there/.test(root.textContent);
        assert.equal(over, list === 'without');
        assert.equal(view.streamDown(), false, 'nothing is left reconnecting');
        if (list === 'back') {
          assert.match(textOf(classed(root, 'tx')[0]), /ship it/);
          assert.match(cutOf(root), /The last turn was interrupted/);
        }
        assert.equal(following().at(-1).readyState, list === 'back' ? 1 : EventSource.CLOSED);
      });
    }
  }

  // Its machine goes away during a try, or just before or after that try is
  // lost: the tries start over, whichever number it was.
  for (let attempt = 1; attempt <= 5; attempt += 1) {
    for (const heard of [['away', 'lost', 'back'], ['lost', 'away', 'back'], ['away', 'back', 'lost'], ['away', 'lost', 'unread', 'back']]) {
      test(`a session is followed again when its machine goes away during try ${attempt}: ${heard.join(', ')}`, async (t) => {
        t.mock.timers.enable({ apis: ['setTimeout'] });
        const { root, view, sources } = conversationOf(t, listed);
        const following = () => sources.filter((s) => s.url.startsWith('api/session'));
        const lose = () => following().at(-1).fire('ended', { reason: 'the server stopped', lost: true });
        const pass = async (seconds) => {
          for (let i = 0; i < seconds; i += 1) {
            t.mock.timers.tick(1000);
            await settle();
          }
        };
        following()[0].fire('snapshot', { messages: [{ role: 'user', content: 'ship it' }], state: {}, questions: [] });
        lose();
        for (let n = 1; following().length <= attempt; n += 1) {
          assert.ok(n < 60, 'tried again');
          await pass(1);
          if (following().length <= attempt && following().at(-1).readyState === 1) lose();
        }
        for (const step of heard) {
          if (step === 'lost') lose();
          else {
            app.state.machines = [LISTS[step]()];
            view.machines();
          }
          await settle();
        }
        await pass(20);
        const stream = following().at(-1);
        assert.equal(stream.readyState, 1, 'followed again');
        stream.fire('open');
        stream.fire('snapshot', { messages: [{ role: 'user', content: 'ship it' }], state: {}, questions: [], interrupted: true });
        await settle();
        assert.equal(classed(root, 'ended')[0].hidden, true);
        assert.equal(view.streamDown(), false);
        assert.match(cutOf(root), /The last turn was interrupted/);
      });
    }
  }

  test('a session its connected machine keeps losing is said to be over, with why', async (t) => {
    t.mock.timers.enable({ apis: ['setTimeout'] });
    const { root, sources } = conversationOf(t, listed);
    const following = () => sources.filter((s) => s.url.startsWith('api/session'));
    for (let i = 0; i < 120 && classed(root, 'ended')[0].hidden; i += 1) {
      const stream = following().at(-1);
      if (stream.readyState === 1) stream.fire('ended', { reason: 'studio did not send the session', lost: true });
      t.mock.timers.tick(1000);
      await settle();
    }
    assert.equal(following().length, 6);
    assert.match(textOf(classed(root, 'ended')[0]), /Studio did not send the session/);
  });
}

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

test('an image that loads while restoration is clamped keeps where the reader was', async (t) => {
  const { tx, size, resize } = await shortTranscript(t);
  size.box = 950;
  resize();
  assert.equal(tx.scrollTop, 0, 'the saved position is out of reach');
  await tx.fire('load');
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 200, 'the image did not replace the saved position');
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

test('a touch and then a resize in the same millisecond: the scroll that follows is not the reader', async (t) => {
  const { tx, size, resize } = await shortTranscript(t);
  await tx.fire('touchstart');
  await tx.fire('touchend');
  size.box = 950;
  resize();
  await tx.fire('scroll');
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 200, 'the restoration did not replace the saved position');
});

test('a resize and then a wheel in the same millisecond: the scroll that follows is the reader', async (t) => {
  const { tx, size, resize } = await shortTranscript(t);
  size.box = 910;
  resize();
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

// Turning the phone re-wraps the text, so a place kept as px from the
// end is another line. These children wrap to the box's width: `chars`
// characters of 8 px in rows of 20 px plus 16 px of padding, 12 px apart,
// under 16 px of padding; the box's top is 50 px down the screen. `hidden`
// puts a hidden child (a folded tool row) before each listed child.
async function wrappingTranscript(t, { width = 390, box = 700, hidden = [] } = {}) {
  t.mock.timers.enable({ apis: ['Date'], now: 10_000 });
  const env = page(t, [studio([{ id: 's8', state: 'working', title: 'Busy', cwd: '/work/x' }])]);
  let resize = () => {};
  globalThis.ResizeObserver = class { constructor(fn) { resize = fn; } observe() {} disconnect() {} };
  const view = app.conversation('m', 's8');
  env.leaves.push(() => view.leave());
  env.sources.find((s) => s.url.startsWith('api/session')).fire('snapshot', { messages: turn, state: { isStreaming: true }, questions: [] });
  await settle();
  const tx = ofClass(env.root, 'tx')[0];
  const size = { width, box };
  let scrolled = 0;
  const layout = () => {
    const perLine = Math.floor((size.width - 32) / 8);
    const at = new Map();
    let y = 16;
    for (const n of tx.children.filter((k) => !k.hidden)) {
      const height = Math.ceil(n.chars / perLine) * 20 + 16;
      at.set(n, { top: y, bottom: y + height });
      y += height + 12;
    }
    return { at, content: y - 12 + 16 };
  };
  const kids = [400, 1200, 60, 900, 2400, 300, 1500, 800, 200, 1000, 50, 700].map((chars) => {
    const kid = new Dom('div');
    kid.chars = chars;
    kid.getBoundingClientRect = () => {
      const p = layout().at.get(kid);
      return p ? { top: 50 + p.top - scrolled, bottom: 50 + p.bottom - scrolled } : { top: 0, bottom: 0 };
    };
    return kid;
  });
  const folded = () => Object.assign(new Dom('div'), { hidden: true, chars: 500 });
  tx.replaceChildren(...kids.flatMap((kid, i) => (hidden.includes(i) ? [folded(), kid] : [kid])), ...(hidden.includes(kids.length) ? [folded()] : []));
  tx.getBoundingClientRect = () => ({ top: 50, bottom: 50 + size.box });
  Object.defineProperty(tx, 'scrollHeight', { get: () => Math.max(layout().content, size.box) });
  Object.defineProperty(tx, 'clientHeight', { get: () => size.box });
  Object.defineProperty(tx, 'clientWidth', { get: () => size.width });
  Object.defineProperty(tx, 'scrollTop', {
    get: () => scrolled,
    set: (v) => { scrolled = Math.max(0, Math.min(v, tx.scrollHeight - tx.clientHeight)); },
  });
  resize();
  t.mock.timers.tick(1000);
  // The scrollTop that puts the box's bottom edge `frac` into `kid`, plus `below` px.
  const edgeAt = (kid, frac, below = 0) => {
    const p = layout().at.get(kid);
    return p.top + frac * (p.bottom - p.top) + below - size.box;
  };
  // Where the box's bottom edge cuts the content: the lowest shown child that
  // starts above it, how far into it, and how many px below it.
  const cut = () => {
    const edge = scrolled + size.box;
    const [kid, p] = [...layout().at].filter(([, q]) => q.top < edge).at(-1);
    const height = p.bottom - p.top;
    return { kid, height, frac: Math.min(1, (edge - p.top) / height), below: Math.max(0, edge - p.bottom) };
  };
  const scrollTo = async (y) => {
    await tx.fire('touchstart');
    await tx.fire('touchend');
    tx.scrollTop = y;
    await tx.fire('scroll');
    t.mock.timers.tick(1000);
  };
  const rotate = (w, b) => {
    Object.assign(size, { width: w, box: b });
    resize();
  };
  // iOS resets the scroll while the box settles; the transcript puts it back.
  const reset = async () => {
    scrolled = 0;
    await tx.fire('scroll');
  };
  return { tx, size, kids, resize, edgeAt, cut, scrollTo, rotate, reset, layout };
}

test('turning upright to on its side keeps the same line of the same message at the bottom of the box', async (t) => {
  const { tx, kids, edgeAt, cut, scrollTo, rotate, reset } = await wrappingTranscript(t);
  await scrollTo(1300);
  const before = cut();
  assert.equal(before.kid, kids[4], 'the edge cuts the long message');
  assert.ok(before.frac > 0.2 && before.frac < 0.8);
  rotate(844, 300);
  const after = cut();
  assert.equal(after.kid, kids[4], 'the same message');
  assert.ok(Math.abs(after.frac - before.frac) <= 0.5 / after.height, `as far into it: ${after.frac} vs ${before.frac}`);
  assert.equal(tx.scrollTop, Math.round(edgeAt(kids[4], before.frac)));
  const kept = tx.scrollTop;
  await reset();
  assert.equal(tx.scrollTop, kept, 'a reset while it settles goes back to the same place');
});

test('an image that loads in the message at the bottom does not move the place kept for a turn', async (t) => {
  const { tx, kids, cut, scrollTo, rotate } = await wrappingTranscript(t);
  await scrollTo(1300);
  kids[4].chars *= 2;
  await tx.fire('load');
  const before = cut();
  assert.equal(before.kid, kids[4]);
  rotate(844, 300);
  const after = cut();
  assert.equal(after.kid, kids[4]);
  assert.ok(Math.abs(after.frac - before.frac) <= 0.5 / after.height, `as far into it: ${after.frac} vs ${before.frac}`);
});

test('turning on its side to upright keeps the same line of the same message at the bottom of the box', async (t) => {
  const { tx, size, kids, edgeAt, cut, scrollTo, resize, reset } = await wrappingTranscript(t, { width: 844, box: 300 });
  await scrollTo(1100);
  const before = cut();
  assert.equal(before.kid, kids[6]);
  assert.ok(before.frac > 0 && before.frac < 1);
  // The scroll the turn causes arrives before the resize is observed.
  Object.assign(size, { width: 390, box: 700 });
  await reset();
  resize();
  const after = cut();
  assert.equal(after.kid, kids[6], 'the same message');
  assert.ok(Math.abs(after.frac - before.frac) <= 0.5 / after.height, `as far into it: ${after.frac} vs ${before.frac}`);
  assert.equal(tx.scrollTop, Math.round(edgeAt(kids[6], before.frac)));
});

test('a turn and a turn back with no scroll in between return to exactly the first place', async (t) => {
  const { tx, scrollTo, rotate, reset } = await wrappingTranscript(t);
  await scrollTo(2344);
  rotate(844, 300);
  t.mock.timers.tick(1000);
  rotate(390, 700);
  assert.equal(tx.scrollTop, 2344);
  await reset();
  assert.equal(tx.scrollTop, 2344);
  // And again the other way round.
  t.mock.timers.tick(1000);
  rotate(844, 300);
  const side = tx.scrollTop;
  t.mock.timers.tick(1000);
  rotate(390, 700);
  t.mock.timers.tick(1000);
  rotate(844, 300);
  assert.equal(tx.scrollTop, side);
});

test('a new width alone, its scroll arriving before the resize, keeps the same message at the bottom edge', async (t) => {
  // A tablet's split view: the box keeps its height, the text wraps again,
  // and the browser's clamped scroll comes before the resize is observed.
  const { tx, size, kids, edgeAt, cut, scrollTo, resize, reset } = await wrappingTranscript(t);
  await scrollTo(1300);
  const before = cut();
  size.width = 844;
  await reset();
  resize();
  assert.equal(cut().kid, kids[4]);
  assert.equal(tx.scrollTop, Math.round(edgeAt(kids[4], before.frac)));
});

test('a bottom edge in the space between two messages stays as far below the upper one', async (t) => {
  const { tx, kids, edgeAt, cut, scrollTo, rotate } = await wrappingTranscript(t);
  await scrollTo(edgeAt(kids[3], 1, 5));
  assert.deepEqual([cut().kid, cut().below], [kids[3], 5]);
  rotate(844, 300);
  assert.deepEqual([cut().kid, cut().below], [kids[3], 5], 'the same 5 px below it');
  assert.equal(tx.scrollTop, edgeAt(kids[3], 1, 5));
});

test('at the end the transcript stays at its end across a turn', async (t) => {
  const { tx, size, rotate, reset } = await wrappingTranscript(t);
  assert.equal(tx.scrollTop, tx.scrollHeight - size.box, 'it starts at the end');
  rotate(844, 300);
  assert.equal(tx.scrollTop, tx.scrollHeight - 300);
  await reset();
  assert.equal(tx.scrollTop, tx.scrollHeight - 300);
  t.mock.timers.tick(1000);
  rotate(390, 700);
  assert.equal(tx.scrollTop, tx.scrollHeight - 700);
});

test('a turn after the message at the bottom edge was removed keeps the px from the end, without failing', async (t) => {
  const { tx, kids, edgeAt, scrollTo, rotate } = await wrappingTranscript(t);
  await scrollTo(edgeAt(kids[10], 0.5));
  const seen = tx.scrollHeight;
  const gap = seen - tx.scrollTop - 700;
  kids[10].remove();
  rotate(844, 300);
  const now = tx.scrollHeight;
  assert.equal(tx.scrollTop, Math.max(0, now - 300 - (gap + Math.max(0, now - seen))), 'as far above the end as before');
});

test('the keyboard opening after the reader scrolled keeps the px from the end, not the message', async (t) => {
  const { tx, size, kids, edgeAt, scrollTo, resize } = await wrappingTranscript(t);
  const at = edgeAt(kids[6], 0.5);
  await scrollTo(at);
  // A message above grows in the same frame as the keyboard takes 300 px.
  kids[2].chars += 400;
  size.box = 400;
  resize();
  assert.equal(tx.scrollTop, at + 300, 'the growth counts as lines below, as before');
});

test('the resize and the scroll of one turn both putting the transcript back move it once', async (t) => {
  const { tx, resize, scrollTo, rotate, reset, cut } = await wrappingTranscript(t);
  await scrollTo(3100);
  const before = cut();
  rotate(844, 300);
  const kept = tx.scrollTop;
  assert.equal(cut().kid, before.kid);
  resize();
  assert.equal(tx.scrollTop, kept, 'a second hold at the same width');
  await reset();
  resize();
  assert.equal(tx.scrollTop, kept);
});

test('hidden children among the messages do not lose the message at the bottom edge', async (t) => {
  const { kids, cut, scrollTo, rotate } = await wrappingTranscript(t, { hidden: [0, 3, 4, 5, 7, 12] });
  await scrollTo(1300);
  const before = cut();
  assert.equal(before.kid, kids[4]);
  rotate(844, 300);
  const after = cut();
  assert.equal(after.kid, kids[4], 'the same message');
  assert.ok(Math.abs(after.frac - before.frac) <= 0.5 / after.height);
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

// A conversation compacted before what its snapshot holds, in a 700 px box
// where each row is 100 px tall. `pages` answers the reads, in order.
async function compacted(t, { rows = 30, pages = [] } = {}) {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: 10_000 });
  const asked = [];
  const env = page(t, [studio([{ id: 's8', state: 'working', title: 'Busy', cwd: '/work/x' }])], async (path, request) => {
    const command = request?.body ? JSON.parse(request.body).command : null;
    if (command?.type !== 'get_earlier_history') return answer({ ok: true, success: true, data: {} });
    asked.push(command.before);
    const next = pages.shift();
    return typeof next === 'function' ? next() : answer(next);
  });
  let resize = () => {};
  globalThis.ResizeObserver = class { constructor(fn) { resize = fn; } observe() {} disconnect() {} };
  const view = app.conversation('m', 's8');
  env.leaves.push(() => view.leave());
  const stream = env.sources.find((s) => s.url.startsWith('api/session'));
  const tx = ofClass(env.root, 'tx')[0];
  let top = 0;
  let moves = 0; // how often the page set its scroll, or a test did
  Object.defineProperty(tx, 'clientHeight', { get: () => 700 });
  Object.defineProperty(tx, 'scrollHeight', { get: () => Math.max(700, 100 * tx.children.filter((el) => hasClass(el, 'prompt') || hasClass(el, 'say')).length) });
  Object.defineProperty(tx, 'scrollTop', {
    get: () => top,
    set: (v) => {
      moves++;
      top = Math.max(0, Math.min(v, tx.scrollHeight - tx.clientHeight));
    },
  });
  const prompts = (n, name) => Array.from({ length: n }, (_, i) => ({ role: 'user', content: `${name}${i}` }));
  const snapshot = (historyBefore = 'e90') => stream.fire('snapshot', { messages: prompts(rows, 'kept'), state: { isStreaming: true }, questions: [], ...(historyBefore ? { historyBefore } : {}) });
  resize();
  t.mock.timers.tick(1000);
  snapshot();
  await settle();
  const scrollTo = async (y) => {
    await tx.fire('touchstart');
    tx.scrollTop = y;
    await tx.fire('scroll');
    await tx.fire('touchend');
  };
  // Long enough for a fling to have ended.
  const rest = async () => {
    t.mock.timers.tick(1000);
    await settle();
  };
  // The row at the top of the box, and how far it is scrolled past.
  const place = () => {
    const shown = tx.children.filter((el) => hasClass(el, 'prompt') || hasClass(el, 'say'));
    return `${textOf(shown[Math.floor(top / 100)])}+${top % 100}`;
  };
  return { ...env, stream, tx, asked, snapshot, moves: () => moves, scrollTo, rest, place };
}
const pageOf = (messages, historyBefore) => ({ type: 'response', success: true, data: { messages, historyBefore } });

test('earlier messages load when the reader nears the top, and the reader stays where they were', async (t) => {
  const older = (n, name) => Array.from({ length: n }, (_, i) => ({ role: 'user', content: `${name}${i}` }));
  const { stream, tx, asked, scrollTo, rest, place, moves } = await compacted(t, { pages: [pageOf(older(20, 'second'), 'e40'), pageOf(older(3, 'first'), null)] });
  assert.equal(tx.scrollTop, 2300);
  await scrollTo(1500);
  await rest();
  assert.deepEqual(asked, [], 'nothing is read before that');
  await scrollTo(350);
  const before = moves();
  await settle();
  assert.deepEqual(asked, ['e90']);
  assert.equal(moves(), before, 'saying that it loads doesn’t touch the scroll');
  assert.match(tx.textContent, /Loading earlier messages…/);
  assert.equal(place(), 'kept3+50', 'nothing moves under a fling');
  // The answer streams on meanwhile, below the reader.
  stream.fire('record', { type: 'message_start', message: { role: 'assistant', content: 'writing' } });
  await settle();
  await rest();
  assert.equal(place(), 'kept3+50');
  assert.match(tx.textContent, /second0.*second19.*kept0.*kept29.*writing/s);
  await tx.fire('scroll');
  await rest();
  assert.equal(asked.length, 1, 'the scroll it makes is not the reader nearing the top');
  stream.fire('record', { type: 'message_update', assistantMessageEvent: { type: 'text_delta', contentIndex: 0, delta: ' more' } });
  await settle();
  assert.match(tx.textContent, /second0.*kept29.*writing more/s);
  assert.equal(place(), 'kept3+50');
  await scrollTo(0);
  await rest();
  assert.deepEqual(asked, ['e90', 'e40']);
  assert.equal(place(), 'second0+0');
  await scrollTo(0);
  await rest();
  assert.equal(place(), 'first0+0', 'the first message');
  assert.equal(asked.length, 2, 'nothing before it');
  assert.doesNotMatch(tx.textContent, /Loading/);
});

test('a page never goes in under the reader’s finger', async (t) => {
  const { tx, rest, place } = await compacted(t, { pages: [pageOf([{ role: 'user', content: 'old' }], null)] });
  await tx.fire('touchstart');
  tx.scrollTop = 100;
  await tx.fire('scroll');
  await rest();
  assert.doesNotMatch(tx.textContent, /old/);
  await tx.fire('touchend');
  await rest();
  assert.match(tx.textContent, /old.*kept0/s);
  assert.equal(place(), 'kept1+0');
});

test('a conversation too short to scroll reads back until it does', async (t) => {
  const older = (n, name) => Array.from({ length: n }, (_, i) => ({ role: 'user', content: `${name}${i}` }));
  const { tx, asked, rest } = await compacted(t, { rows: 2, pages: [
    pageOf([{ role: 'custom', display: false, content: 'hidden' }], 'e50'), pageOf(older(30, 'old'), 'e20')] });
  await rest();
  await rest();
  assert.deepEqual(asked, ['e90', 'e50']);
  assert.equal(tx.scrollTop, 2500, 'still at its end');
});

test('a page that fails says so and is asked for again only by the reader', async (t) => {
  const { tx, asked, scrollTo, rest, place } = await compacted(t, { pages: [
    { type: 'response', success: false, error: 'could not read it' }, pageOf([{ role: 'user', content: 'old' }], null)] });
  await scrollTo(100);
  await rest();
  assert.match(tx.textContent, /Couldn’t load the earlier messages: could not read it/);
  await scrollTo(120);
  await rest();
  assert.equal(asked.length, 1);
  await buttonNamed(tx, 'Try again').click();
  await rest();
  assert.deepEqual(asked, ['e90', 'e90']);
  assert.match(tx.textContent, /old.*kept0/s);
  assert.doesNotMatch(tx.textContent, /Couldn’t load/);
  assert.equal(place(), 'kept1+20');
});

test('a page a new snapshot overtakes is dropped', async (t) => {
  let arrive;
  const late = new Promise((resolve) => { arrive = () => resolve(answer(pageOf([{ role: 'user', content: 'stale' }], 'e10'))); });
  const { tx, asked, scrollTo, rest, snapshot } = await compacted(t, { pages: [() => late, pageOf([{ role: 'user', content: 'fresh' }], null)] });
  await scrollTo(0);
  snapshot('e95');
  await settle();
  arrive();
  await rest();
  assert.doesNotMatch(tx.textContent, /stale|Loading/);
  await scrollTo(0);
  await rest();
  assert.deepEqual(asked, ['e90', 'e95']);
  assert.match(tx.textContent, /fresh.*kept0/s);
});

test('a snapshot of the same conversation keeps the reader’s place, and another one starts at its end', async (t) => {
  const { stream, tx, scrollTo, rest, place } = await compacted(t);
  const prompts = (n) => Array.from({ length: n }, (_, i) => ({ role: 'user', content: `kept${i}` }));
  const says = async (sessionFile, n) => {
    stream.fire('snapshot', { messages: prompts(n), state: { sessionFile }, questions: [] });
    await settle();
  };
  await says('/a.jsonl', 30);
  assert.equal(tx.scrollTop, 2300, 'the first one shows its end');
  await scrollTo(1050);
  await rest();
  await says('/a.jsonl', 30);
  assert.equal(place(), 'kept10+50');
  await says('/b.jsonl', 30);
  assert.equal(tx.scrollTop, 2300);
});

test('without a cursor the transcript ends where the snapshot does', async (t) => {
  const { tx, asked, scrollTo, rest, snapshot } = await compacted(t);
  snapshot(null);
  await settle();
  await scrollTo(0);
  await rest();
  assert.deepEqual(asked, []);
  assert.equal(ofClass(tx, 'earlier').length, 0);
});

test('a folded run of calls stays folded when its first ones come from an earlier page', async (t) => {
  const calls = (...ids) => ({ role: 'assistant', content: ids.map((id) => ({ type: 'toolCall', id, name: 'read', arguments: { path: id } })) });
  const { root, stream, tx, rest } = await compacted(t, { pages: [pageOf([calls('a', 'b')], null)] });
  stream.fire('snapshot', { messages: [calls('c', 'd')], state: {}, questions: [] });
  await settle();
  await ofClass(root, 'steps')[0].click();
  stream.fire('snapshot', { messages: [calls('c', 'd')], state: {}, questions: [], historyBefore: 'e3' });
  await settle();
  await rest();
  assert.equal(ofClass(tx, 'tool').length, 4);
  assert.deepEqual(ofClass(tx, 'tool').map((row) => hasClass(row, 'collapsed')), [true, true, true, true]);
  await ofClass(root, 'steps')[0].click();
  assert.deepEqual(ofClass(tx, 'tool').map((row) => hasClass(row, 'collapsed')), [false, false, false, false]);
});

test('the images of an earlier page take their room before they load', () => {
  assert.match(rule('.shots.held .shot img'), /width: 240px; height: 180px/);
  const { c, loadSnapshot, prepend } = transcriptModel();
  const image = { type: 'image', mimeType: 'image/png', ref: 'r' };
  loadSnapshot({ messages: [{ role: 'user', content: [image] }], historyBefore: 'e2' });
  prepend({ messages: [{ role: 'user', content: [image] }], historyBefore: null });
  assert.deepEqual(c.items.map((i) => Boolean(i.held)), [true, false]);
});

// What the agent thinks, and what it says between its tools (providers send
// that as a thought too): left out, a long turn read as a stuck one.
const thinking = (text) => ({ role: 'assistant', content: [{ type: 'thinking', thinking: text }] });
const thoughtRows = (root) => ofClass(ofClass(root, 'tx')[0], 'thought');
const thoughtsOf = (root) => thoughtRows(root).map((row) => [textOf(ofClass(row, 'thought-text')[0]), row.getAttribute('aria-expanded')]);
const thinks = (stream, type, extra) => stream.fire('record', { type: 'message_update', assistantMessageEvent: { type, contentIndex: 0, ...extra } });

test('a thought shows as it is written, apart from the answer; written, it folds, and one opened stays open while the answer goes on', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'working', title: 'Long', cwd: '/work/x' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  stream.fire('record', { type: 'message_start', message: { role: 'assistant', content: [] } });
  thinks(stream, 'thinking_start');
  await settle();
  assert.equal(thoughtRows(root).length, 0, 'nothing written yet: nothing shows');
  assert.equal(classed(root, 'say').length, 0);
  thinks(stream, 'thinking_delta', { delta: 'I am reading ' });
  await settle();
  assert.deepEqual(thoughtsOf(root), [['I am reading', 'true']], 'whole while it is written');
  thinks(stream, 'thinking_delta', { delta: 'the build log.' });
  await settle();
  assert.deepEqual(thoughtsOf(root), [['I am reading the build log.', 'true']]);
  assert.equal(textOf(ofClass(thoughtRows(root)[0], 'eyebrow')[0]), 'Thinking…');
  thinks(stream, 'thinking_end', { content: 'I am reading the build log.' });
  thinks(stream, 'text_start', { contentIndex: 1 });
  thinks(stream, 'text_delta', { contentIndex: 1, delta: 'It is' });
  await settle();
  assert.deepEqual(thoughtsOf(root), [['I am reading the build log.', 'false']], 'folded once written');
  assert.equal(textOf(ofClass(thoughtRows(root)[0], 'eyebrow')[0]), 'Thought');
  await thoughtRows(root)[0].click();
  assert.equal(thoughtsOf(root)[0][1], 'true');
  thinks(stream, 'text_delta', { contentIndex: 1, delta: ' fixed.' });
  await settle();
  assert.equal(thoughtsOf(root)[0][1], 'true', 'open while more text arrives');
  stream.fire('record', { type: 'message_end', message: { role: 'assistant', content: [...thinking('I am reading the build log.').content, { type: 'text', text: 'It is fixed.' }] } });
  await settle();
  assert.deepEqual(thoughtsOf(root), [['I am reading the build log.', 'true']]);
  const [said] = classed(root, 'say');
  assert.equal(textOf(ofClass(said, 'md')[0]), 'It is fixed.', 'the answer holds no thought');
  assert.ok(textOf(said).indexOf('reading') < textOf(said).indexOf('It is fixed.'), 'in the order written');
  await thoughtRows(root)[0].click();
  assert.equal(thoughtsOf(root)[0][1], 'false');
  assert.match(rule('.thought'), /min-height: 44px/);
  assert.match(rule('.thought[aria-expanded=false] .thought-text'), /-webkit-line-clamp: 5/);
});

// This phone's storage for one test: what it holds, or null when it refuses.
function phoneStorage(t, kept = new Map()) {
  const before = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const refuse = () => { throw new Error('refused'); };
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: kept
    ? { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, v), removeItem: (k) => kept.delete(k) }
    : { getItem: refuse, setItem: refuse, removeItem: refuse } });
  t.after(() => {
    app.showThoughts(true);
    if (before) Object.defineProperty(globalThis, 'localStorage', before);
    else delete globalThis.localStorage;
  });
  return kept;
}

test('Settings has a switch for the thoughts, on unless it was turned off on this phone', async (t) => {
  const kept = phoneStorage(t);
  const { root } = await openSettings(t);
  const [toggle] = all(root).filter((n) => n.getAttribute?.('role') === 'switch');
  assert.equal(textOf(byTag(toggle, 'B')[0]), 'Thinking in the chat');
  assert.equal(toggle.getAttribute('aria-checked'), 'true');
  await toggle.click();
  assert.equal(toggle.getAttribute('aria-checked'), 'false');
  assert.deepEqual([...kept.values()], ['hidden']);
  await toggle.click();
  assert.equal(toggle.getAttribute('aria-checked'), 'true');
  assert.equal(kept.size, 0, 'the default keeps nothing');
});

test('thoughts turned off show nowhere, written or being written, even when the phone keeps nothing', async (t) => {
  phoneStorage(t, null);
  app.showThoughts(false);
  const { root, stream } = conversationOf(t, { id: 's8', state: 'working', title: 'Long', cwd: '/work/x' });
  const answered = { role: 'assistant', content: [...thinking('why').content, { type: 'text', text: 'Because.' }] };
  stream.fire('snapshot', { messages: [answered, thinking('more')], state: { isStreaming: true }, questions: [] });
  stream.fire('record', { type: 'message_start', message: { role: 'assistant', content: [] } });
  thinks(stream, 'thinking_delta', { delta: 'and then' });
  await settle();
  assert.equal(thoughtRows(root).length, 0);
  assert.deepEqual(classed(root, 'say').map((el) => textOf(el)), ['Because.'], 'only the answer');
});

test('opening a thought reveals its beginning, and the transcript stays there', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'idle', title: 'Long', cwd: '/work/x' });
  stream.fire('snapshot', { messages: [thinking('long')], state: {}, questions: [] });
  await settle();
  const tx = ofClass(root, 'tx')[0];
  tx.bounds = { top: 100, bottom: 600 };
  tx.scrollTop = 500;
  const [row] = thoughtRows(root);
  row.bounds = { top: 380, bottom: 1300 };
  await row.click();
  assert.equal(tx.scrollTop, 780);
  await row.click();
  assert.equal(tx.scrollTop, 780, 'folding does not force a scroll');
});

test('a thought is cut at 16,000 characters, never in half of one, from a snapshot or as it is written, and an empty one shows nothing', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'working', title: 'Long', cwd: '/work/x' });
  const answered = { role: 'assistant', content: [...thinking(' ').content, { type: 'text', text: 'Done.' }] };
  stream.fire('snapshot', { messages: [thinking('a'.repeat(20000)), answered, thinking('')], state: { isStreaming: true }, questions: [] });
  stream.fire('record', { type: 'message_start', message: { role: 'assistant', content: [] } });
  for (let i = 0; i < 5; i++) thinks(stream, 'thinking_delta', { delta: 'b'.repeat(5000) });
  await settle();
  assert.deepEqual(thoughtsOf(root), [[`${'a'.repeat(16_000)}…`, 'false'], [`${'b'.repeat(16_000)}…`, 'true']]);
  assert.deepEqual(classed(root, 'say').map((el) => ofClass(el, 'thought').length), [1, 0, 1]);
});

test('a character that takes two places is not cut in half', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'idle', title: 'Long', cwd: '/work/x' });
  stream.fire('snapshot', { messages: [thinking(`a${'🙂'.repeat(9000)}`)], state: {}, questions: [] });
  await settle();
  assert.ok(thoughtsOf(root)[0][0].endsWith('🙂…'));
});

test('a thought cut while it is written takes no more text', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'working', title: 'Long', cwd: '/work/x' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  stream.fire('record', { type: 'message_start', message: { role: 'assistant', content: [] } });
  for (const delta of ['a'.repeat(15_999), '🙂', 'b']) thinks(stream, 'thinking_delta', { delta });
  await settle();
  assert.equal(thoughtsOf(root)[0][0], `${'a'.repeat(15_999)}…`);
});

test('a reconnection keeps the thought opened and focused, unless the session holds another conversation', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'idle', title: 'Long', cwd: '/work/x' });
  const says = async (text, sessionFile) => {
    stream.fire('snapshot', { messages: [thinking(text)], state: { sessionFile }, questions: [] });
    await settle();
  };
  await says('one', '/a.jsonl');
  thoughtRows(root)[0].focus();
  await thoughtRows(root)[0].click();
  await says('one', '/a.jsonl');
  assert.deepEqual(thoughtsOf(root), [['one', 'true']]);
  assert.equal(document.activeElement, thoughtRows(root)[0]);
  await says('other', '/b.jsonl');
  assert.deepEqual(thoughtsOf(root), [['other', 'false']]);
  assert.notEqual(document.activeElement, thoughtRows(root)[0]);
});

test('a thought written whole folds at once, and keeps the focus while its message goes on', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'working', title: 'Long', cwd: '/work/x' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  stream.fire('record', { type: 'message_start', message: { role: 'assistant', content: [] } });
  thinks(stream, 'thinking_delta', { delta: 'why' });
  thinks(stream, 'thinking_end', { content: 'why' });
  await settle();
  assert.deepEqual(thoughtsOf(root), [['why', 'false']]);
  assert.equal(textOf(ofClass(thoughtRows(root)[0], 'eyebrow')[0]), 'Thought');
  const before = thoughtRows(root)[0];
  before.focus();
  await before.click();
  thinks(stream, 'text_delta', { contentIndex: 1, delta: 'So' });
  await settle();
  const [after] = thoughtRows(root);
  assert.notEqual(after, before, 'its message was drawn again');
  assert.equal(document.activeElement, after);
  assert.equal(after.getAttribute('aria-expanded'), 'true');
});

test('thoughts and text show in the order they were written, and hidden thoughts leave the text as one', async (t) => {
  t.after(() => app.showThoughts(true));
  const content = [{ type: 'text', text: 'Before.' }, { type: 'thinking', thinking: 'Reason' }, { type: 'text', text: 'After.' }, { type: 'text', text: 'End.' }];
  const parts = () => app.renderItem({ kind: 'assistant', id: 'say-0', blocks: app.blocksOf(content), streaming: false, error: null }).children;
  page(t);
  assert.deepEqual(parts().map(textOf), ['Before.', 'ThoughtReason', 'After.End.']);
  app.showThoughts(false);
  assert.deepEqual(parts().map(textOf), ['Before.After.End.']);
});

test('a thought opened stays open under an earlier page and in a snapshot that starts at the same place, and opens no other', async (t) => {
  const { root, stream, tx, rest } = await compacted(t, { pages: [pageOf([thinking('older'), thinking('old')], null)] });
  const latest = { messages: [thinking('first'), { role: 'user', content: 'go on' }, thinking('second')], state: {}, questions: [], historyBefore: 'e5' };
  stream.fire('snapshot', latest);
  await settle();
  await thoughtRows(root)[0].click();
  await rest();
  assert.match(tx.textContent, /older.*old.*first.*second/s);
  assert.deepEqual(thoughtsOf(root), [['older', 'false'], ['old', 'false'], ['first', 'true'], ['second', 'false']]);
  // Written after a notice, which no snapshot holds.
  stream.fire('record', { type: 'extension_ui_request', method: 'notify', message: 'Saved' });
  stream.fire('record', { type: 'message_start', message: { role: 'assistant', content: [] } });
  stream.fire('record', { type: 'message_end', message: thinking('third') });
  await settle();
  await thoughtRows(root)[4].click();
  assert.deepEqual(thoughtsOf(root).slice(2), [['first', 'true'], ['second', 'false'], ['third', 'true']]);
  const more = [...latest.messages, thinking('third'), thinking('fourth')];
  stream.fire('snapshot', { ...latest, messages: more });
  await settle();
  assert.deepEqual(thoughtsOf(root), [['first', 'true'], ['second', 'false'], ['third', 'true'], ['fourth', 'false']]);
  stream.fire('snapshot', { ...latest, messages: more.slice(2), historyBefore: 'e9' });
  await settle();
  assert.deepEqual(thoughtsOf(root), [['second', 'false'], ['third', 'false'], ['fourth', 'false']], 'one that starts elsewhere forgets them');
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

test('the composer’s field keeps the height set as it grows; alone in its row it fills the width', () => {
  assert.match(rule('.box textarea'), /flex: none/);
  assert.match(rule('.composer.bot textarea'), /flex: 1/, 'beside Send it fills the row');
  assert.match(rule('html.tight .composer textarea'), /flex: 1/);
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

// A working session with `steering` and `followUp` queued, whose agent answers
// each command with `reply(command)` (thrown: refused); `sent` is every command.
async function queuedOf(t, { steering = [], followUp = [] }, reply = () => ({})) {
  app.useTexts(botCatalog);
  const env = conversationOf(t, { id: 's1', state: 'working', title: 'Busy', cwd: '/work/x' });
  env.stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  await settle();
  const sent = [];
  t.mock.method(globalThis, 'fetch', async (path, options) => {
    if (path !== 'api/command') return answer({});
    const { command } = JSON.parse(options.body);
    if (!['clear_queue', 'abort', 'steer', 'follow_up', 'prompt'].includes(command.type)) return answer({});
    sent.push(command);
    return reply(command);
  });
  env.stream.fire('record', { type: 'queue_update', steering, followUp });
  await settle();
  const field = byTag(classed(env.root, 'composer')[0], 'TEXTAREA')[0];
  return { ...env, sent, field, rows: () => byTag(classed(env.root, 'queued')[0], 'LI').map(textOf) };
}
// What `clear_queue` answers: Pi's whole reply, its texts in `data`.
const taken = (steering, followUp = []) => answer({ type: 'response', success: true, data: { steering, followUp } });
const refusal = (error) => answer({ error }, 409);

test('editing a queued message brings it to the composer ahead of the draft and queues the others again in order', async (t) => {
  const { root, stream, sent, field } = await queuedOf(t, { steering: ['one', 'two', 'three'], followUp: ['later'] },
    (x) => (x.type === 'clear_queue' ? taken(['one', 'two', 'three'], ['later']) : answer({})));
  field.value = 'my draft';
  await buttonNamed(root, 'Edit queued message: two').click();
  await settle();
  assert.deepEqual(sent, [{ type: 'clear_queue' }, { type: 'steer', message: 'one' }, { type: 'steer', message: 'three' }, { type: 'follow_up', message: 'later' }]);
  assert.equal(field.value, 'two\n\nmy draft');
  stream.fire('record', { type: 'queue_update', steering: ['one', 'three'], followUp: ['later'] });
  await settle();
  assert.match(textOf(classed(root, 'queued')[0]), /3 queued/);
});

test('a queued message delivered before its edit is not invented: the rest is queued again and the draft stays', async (t) => {
  const { root, sent, field } = await queuedOf(t, { steering: ['same', 'same'] },
    (x) => (x.type === 'clear_queue' ? taken(['same']) : answer({})));
  field.value = 'my draft';
  await all(root).filter((n) => n.getAttribute?.('aria-label') === 'Edit queued message: same')[0].click();
  await settle();
  assert.deepEqual(sent, [{ type: 'clear_queue' }, { type: 'steer', message: 'same' }]);
  assert.equal(field.value, 'my draft');
  assert.match(root.textContent, /That message was already sent/);
});

test('an edit that finds the turn over sends nothing: every message waits in the composer, the edited one first', async (t) => {
  let release;
  const { root, stream, sent, field } = await queuedOf(t, { steering: ['one', 'two'] }, () => new Promise((resolve) => { release = resolve; }));
  const editing = buttonNamed(root, 'Edit queued message: two').click();
  await settle();
  stream.fire('record', { type: 'agent_end', messages: [] });
  await settle();
  release(taken(['one', 'two']));
  await editing;
  await settle();
  assert.deepEqual(sent, [{ type: 'clear_queue' }]);
  assert.equal(field.value, 'two\n\none');
});

test('a message refused when queued again waits in the composer, and a failed edit leaves the queue as it was', async (t) => {
  let broken = false;
  const { root, stream, sent, field, rows } = await queuedOf(t, { steering: ['one', 'two'] },
    (x) => (broken || x.type === 'steer' ? refusal('the agent said no') : taken(['one', 'two'])));
  await buttonNamed(root, 'Edit queued message: two').click();
  await settle();
  assert.equal(field.value, 'one\n\ntwo');
  assert.match(root.textContent, /the agent said no/);
  stream.fire('record', { type: 'queue_update', steering: ['three'], followUp: [] });
  await settle();
  broken = true;
  await buttonNamed(root, 'Edit queued message: three').click();
  await settle();
  assert.deepEqual(rows(), ['threeEdit'], 'its row is back');
  assert.equal(field.value, 'one\n\ntwo');
  assert.deepEqual(sent.map((x) => x.type), ['clear_queue', 'steer', 'clear_queue']);
});

test('Send now stops the turn and sends everything queued as one new prompt', async (t) => {
  const { root, sent, field } = await queuedOf(t, { steering: ['one'], followUp: ['later'] },
    (x) => (x.type === 'clear_queue' ? taken(['one'], ['later']) : answer({})));
  field.value = 'my draft';
  await buttonNamed(root, 'Send now').click();
  await settle();
  assert.deepEqual(sent, [{ type: 'clear_queue' }, { type: 'abort' }, { type: 'prompt', message: 'one\n\nlater' }]);
  assert.equal(field.value, 'my draft');
});

test('Send now keeps the messages in the composer when the turn could not be stopped', async (t) => {
  const { root, sent, field } = await queuedOf(t, { steering: ['one'] },
    (x) => (x.type === 'abort' ? refusal('the agent said no') : taken(['one'])));
  await buttonNamed(root, 'Send now').click();
  await settle();
  assert.deepEqual(sent.map((x) => x.type), ['clear_queue', 'abort']);
  assert.equal(field.value, 'one');
  assert.match(root.textContent, /Couldn't stop it: the agent said no/);
});

test('Stop puts the queued messages in the composer, unsent, and still stops when the queue can’t be read', async (t) => {
  let broken = false;
  const { root, sent, field } = await queuedOf(t, { steering: ['one'], followUp: ['later'] },
    (x) => (x.type !== 'clear_queue' ? answer({}) : broken ? refusal('unknown command') : taken(['one'], ['later'])));
  const stop = () => buttonNamed(root, 'Stop the agent').click();
  await stop();
  await settle();
  assert.deepEqual(sent, [{ type: 'clear_queue' }, { type: 'abort' }]);
  assert.equal(field.value, 'one\n\nlater');
  field.value = '';
  await field.fire('input');
  broken = true;
  sent.length = 0;
  await stop();
  await settle();
  assert.deepEqual(sent, [{ type: 'clear_queue' }, { type: 'abort' }]);
  assert.equal(field.value, '');
});

test('a tap edits the message it was shown on, though the queue moved before the row was drawn again', async (t) => {
  const { root, stream, sent, field } = await queuedOf(t, { steering: ['one', 'two'] },
    (x) => (x.type === 'clear_queue' ? taken(['two']) : answer({})));
  const row = buttonNamed(root, 'Edit queued message: two');
  stream.fire('record', { type: 'queue_update', steering: ['two'], followUp: [] });
  await row.click();
  await settle();
  assert.equal(field.value, 'two');
  assert.deepEqual(sent, [{ type: 'clear_queue' }]);
});

test('a photo still queued after a failed edit keeps its warning', async (t) => {
  const { root, stream } = await queuedOf(t, {}, (x) => (x.type === 'clear_queue' ? refusal('no') : answer({})));
  globalThis.FileReader = class { readAsDataURL() { this.result = 'data:image/png;base64,AA=='; queueMicrotask(() => this.onload()); } };
  t.after(() => { delete globalThis.FileReader; });
  const picker = byTag(root, 'INPUT').find((n) => n.getAttribute('type') === 'file');
  for (const fn of picker.listeners.change) fn({ target: { files: [{ name: 'p.png', type: 'image/png', size: 8 }], value: '' } });
  await settle();
  await classed(root, 'composer')[0].fire('submit');
  await settle();
  // The answer to the send may arrive before its record.
  stream.fire('record', { type: 'queue_update', steering: ['one', ''], followUp: [] });
  await settle();
  const warned = () => /Queued photos are lost/.test(root.textContent);
  assert.ok(warned());
  await buttonNamed(root, 'Edit queued message: one').click();
  await settle();
  assert.ok(warned());
});

test('a send and the queue wait for each other, so no message is taken twice', async (t) => {
  let release;
  const { root, sent, field } = await queuedOf(t, { steering: ['one'] },
    (x) => new Promise((resolve) => { release = () => resolve(x.type === 'clear_queue' ? taken(['one']) : answer({})); }));
  const composer = classed(root, 'composer')[0];
  const row = buttonNamed(root, 'Edit queued message: one');
  const now = buttonNamed(root, 'Send now');
  field.value = 'two';
  const sending = composer.fire('submit');
  await settle();
  row.click();
  now.click();
  await settle();
  assert.deepEqual(sent, [{ type: 'steer', message: 'two' }]);
  release();
  await sending;
  await settle();
  buttonNamed(root, 'Send now').click();
  await settle();
  field.value = 'three';
  composer.fire('submit');
  await settle();
  assert.deepEqual(sent.slice(1), [{ type: 'clear_queue' }]);
});

test('messages taken out of the queue and refused after leaving wait in the composer of the next visit', async (t) => {
  let release;
  const { root, view, field } = await queuedOf(t, { steering: ['one', 'two'] },
    (x) => (x.type === 'clear_queue' ? new Promise((resolve) => { release = resolve; }) : x.message === 'one' ? refusal('no') : answer({})));
  field.value = '';
  const editing = buttonNamed(root, 'Edit queued message: two').click();
  await settle();
  view.leave();
  release(taken(['one', 'two']));
  await editing;
  await settle();
  const again = () => {
    const visit = app.conversation('m', 's1');
    const { value } = byTag(classed(root, 'composer')[0], 'TEXTAREA')[0];
    visit.leave();
    return value;
  };
  assert.equal(again(), 'one');
  assert.equal(again(), 'one', 'until it is sent');
});

test('a text refused after its conversation was opened again reaches that screen', async (t) => {
  let release;
  const { root, view, stream, sources, leaves } = await queuedOf(t, { steering: ['one', 'two'] },
    (x) => (x.type === 'clear_queue' ? new Promise((resolve) => { release = resolve; }) : refusal('no')));
  const editing = buttonNamed(root, 'Edit queued message: two').click();
  await settle();
  view.leave();
  t.mock.timers.enable({ apis: ['setInterval'] });
  const visit = app.conversation('m', 's1');
  leaves.push(() => visit.leave());
  const again = sources.filter((s) => s.url.startsWith('api/session')).at(-1);
  assert.notEqual(again, stream);
  again.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  const field = byTag(classed(root, 'composer')[0], 'TEXTAREA')[0];
  field.value = 'draft';
  release(taken(['one', 'two']));
  await editing;
  await settle();
  t.mock.timers.tick(1000);
  assert.equal(field.value, 'one\n\ntwo\n\ndraft');
  assert.equal(classed(root, 'act')[0].dataset.mode, 'send');
});

test('a text that comes back while another is being sent waits for it, so the one sent is not kept', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  const { root } = conversationOf(t, { id: 's1', state: 'idle', title: 'Idle', cwd: '/work/x' });
  let answered;
  t.mock.method(globalThis, 'fetch', async (path) => (path === 'api/command' ? new Promise((resolve) => { answered = () => resolve(answer({ success: true })); }) : answer({})));
  const composer = classed(root, 'composer')[0];
  const field = byTag(composer, 'TEXTAREA')[0];
  field.value = 'new';
  const sending = composer.fire('submit');
  await settle();
  app.state.unsent.set('m\ns1', ['old']);
  t.mock.timers.tick(1000);
  assert.equal(field.value, 'new');
  answered();
  await sending;
  await settle();
  t.mock.timers.tick(1000);
  assert.equal(field.value, 'old');
});

test('a draft typed while the agent restarts is kept on leaving, and the command is not', async (t) => {
  const { root, view } = conversationOf(t, { id: 's1', state: 'idle', title: 'Idle', cwd: '/work/x' });
  t.mock.method(globalThis, 'fetch', async (path) => (path === 'api/restart' ? new Promise(() => {}) : answer({})));
  const composer = () => classed(root, 'composer')[0];
  const field = () => byTag(composer(), 'TEXTAREA')[0];
  let visit = view;
  for (const [typed, kept] of [['/reload', ''], ['next task', 'next task']]) {
    field().value = '/reload';
    composer().fire('submit');
    await settle();
    field().value = typed;
    visit.leave();
    visit = app.conversation('m', 's1');
    assert.equal(field().value, kept);
  }
  visit.leave();
});

test('Send now says why when the queue can’t be taken out', async (t) => {
  const { root } = await queuedOf(t, { steering: ['one'] }, (x) => (x.type === 'clear_queue' ? refusal('not now') : answer({})));
  await buttonNamed(root, 'Send now').click();
  await settle();
  assert.match(root.textContent, /not now/);
});

test('what is typed and not sent waits for the next visit, and what was sent does not', async (t) => {
  let answered;
  const { root, view } = conversationOf(t, { id: 's1', state: 'idle', title: 'Idle', cwd: '/work/x' });
  const composer = () => classed(root, 'composer')[0];
  const field = () => byTag(composer(), 'TEXTAREA')[0];
  const send = (reply) => t.mock.method(globalThis, 'fetch', async (path) => (path === 'api/command' ? new Promise((resolve) => { answered = () => resolve(reply); }) : answer({})));
  field().value = 'half a thought';
  view.leave();
  let visit = app.conversation('m', 's1');
  assert.equal(field().value, 'half a thought');
  assert.equal(classed(root, 'act')[0].className.includes('idle'), false, 'ready to send');
  for (const [reply, kept] of [[refusal('no'), 'half a thought'], [answer({ success: true }), '']]) {
    send(reply);
    const sending = composer().fire('submit');
    await settle();
    visit.leave();
    answered();
    await sending;
    await settle();
    visit = app.conversation('m', 's1');
    assert.equal(field().value, kept);
  }
  visit.leave();
});

test('nothing is sent ahead of the queue while an edit waits, and leaving the screen queues every message again', async (t) => {
  let release;
  const { root, view, sent, field } = await queuedOf(t, { steering: ['one', 'two'] },
    (x) => (x.type === 'clear_queue' ? new Promise((resolve) => { release = resolve; }) : answer({})));
  const editing = buttonNamed(root, 'Edit queued message: one').click();
  await settle();
  field.value = 'too early';
  await classed(root, 'composer')[0].fire('submit');
  assert.deepEqual(sent, [{ type: 'clear_queue' }]);
  view.leave();
  release(taken(['one', 'two']));
  await editing;
  await settle();
  assert.deepEqual(sent.slice(1), [{ type: 'steer', message: 'one' }, { type: 'steer', message: 'two' }]);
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

// The working line says what the Command center says: a session whose agent waits on a
// subagent or a background process is working, with no turn of its own running.
test('the working line shows while the Command center says Working with no turn running, the composer still sends a prompt, and the line goes when the Command center stops saying it', async (t) => {
  const busy = { id: 's7', state: 'working', title: 'Waits on a worker', since: Date.now() - 60000, cwd: '/work/x' };
  const { root, stream, view } = conversationOf(t, busy);
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'port it' }], state: { isStreaming: false }, questions: [] });
  await settle();
  const strip = classed(root, 'strip')[0];
  assert.equal(strip.hidden, false, 'the Command center says Working: so does the conversation');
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
  assert.equal(strip.hidden, true, 'the Command center says it is done: the line goes');
});

// Once the host goes quiet the Command center no longer says Working: neither does the
// conversation, unless a turn of the agent's own runs.
test('the working line the Command center gave goes when the host goes quiet, and a running turn keeps it', async (t) => {
  const busy = { id: 's8', state: 'working', title: 'Waits on a worker', since: Date.now() - 60000, cwd: '/work/x' };
  const { root, stream, view } = conversationOf(t, busy);
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'port it' }], state: { isStreaming: false }, questions: [] });
  await settle();
  const strip = classed(root, 'strip')[0];
  assert.equal(strip.hidden, false, 'connected, the Command center says Working');
  Object.assign(app.state, { linked: false, tried: true });
  view.machines();
  assert.equal(strip.hidden, true, 'the Command center no longer says Working: the line goes');
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'port it' }], state: { isStreaming: true }, questions: [] });
  await settle();
  assert.equal(strip.hidden, false, 'a turn of its own runs: the line stays');
});

// The Command center puts an unreachable machine's sessions in Offline, whatever state
// they were last in: the conversation doesn't say Working for them either.
test('the working line the Command center gave goes when the session\'s machine is out of reach, and a running turn keeps it', async (t) => {
  const busy = { id: 's9', state: 'working', title: 'Waits on a worker', since: Date.now() - 60000, cwd: '/work/x' };
  const { root, stream, view } = conversationOf(t, busy);
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'port it' }], state: { isStreaming: false }, questions: [] });
  await settle();
  const strip = classed(root, 'strip')[0];
  assert.equal(strip.hidden, false, 'reachable, the Command center says Working');
  app.state.machines = [studio([busy], { status: 'unreachable' })];
  view.machines();
  assert.equal(strip.hidden, true, 'the Command center says Offline: the line goes');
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

// The cards of the Claude and Antigravity agents (crates/pi-rpc/src/agents),
// which ask in English, and how a phone in Spanish shows them.
const spanish = JSON.parse(readFileSync(new URL('../../../core/locales/es.json', import.meta.url), 'utf8'));
const TRUST = 'Trust this folder? It has its own Claude settings, which can run commands on this computer.';
const ONLY = "Trust this folder? It has its own Antigravity settings, which can run commands on this computer. Antigravity can't leave them out, so it only opens if you trust the folder.";
const CONFIAS = '¿Confías en esta carpeta? Tiene sus propios ajustes de Claude, que pueden ejecutar comandos en este equipo.';
const SOLO = '¿Confías en esta carpeta? Tiene sus propios ajustes de Antigravity, que pueden ejecutar comandos en este equipo. Antigravity no puede dejarlos fuera, así que solo se abre si confías en la carpeta.';
const KNOWN_CARDS = [
  ['Allow Write? /w/$&.txt', ['Allow once', 'Allow for this session', 'Deny'], '¿Permitir Write? /w/$&.txt', ['Permitir una vez', 'Permitir durante esta sesión', 'Denegar']],
  ['Allow Edit? /w/a.txt', ['Allow once', 'Allow all edits for this session', 'Deny'], '¿Permitir Edit? /w/a.txt', ['Permitir una vez', 'Permitir todas las ediciones durante esta sesión', 'Denegar']],
  ["explorer: Allow Bash? echo 'Allow once?'", ['Allow once', 'Deny'], "explorer: ¿Permitir Bash? echo 'Allow once?'", ['Permitir una vez', 'Denegar']],
  [`${TRUST}\n/repo`, ['Trust', "Don't trust"], `${CONFIAS}\n/repo`, ['Confiar', 'No confiar']],
  [`explorer: ${ONLY}\n/repo`, ['Trust and open', "Don't open"], `explorer: ${SOLO}\n/repo`, ['Confiar y abrir', 'No abrir']],
];
const UNKNOWN_CARDS = [
  ['Pick one', ['Allow once', 'Deny']],
  ['Allow Write? /w/a.txt', ['Allow once', 'Remember', 'Deny']],
  ['Allow Write? /w/a.txt', ['Allow once', 'Allow once']],
  ['Please Allow Write? /w/a.txt', ['Allow once', 'Deny']],
  ['Trust?\n/repo', ['Trust', "Don't trust"]],
  [`${TRUST} Really.\n/repo`, ['Trust', "Don't trust"]],
  [`${TRUST}\n/repo`, ['Yes', 'No']],
];
const choicesOf = (root) => byTag(classed(root, 'choices')[0], 'BUTTON');

test('a card the phone knows is in its language and answers with the agent’s own words', async (t) => {
  const posts = [];
  const session = { id: 's3', state: 'waiting', title: 'Port', cwd: '/w' };
  const { root, sources, leaves } = page(t, [studio([session])], async (path, sent) => {
    if (path === 'api/answer') posts.push(JSON.parse(sent.body));
    return answer({ ok: true });
  });
  const view = app.conversation('m', 's3');
  leaves.push(() => view.leave());
  const stream = sources.find((s) => s.url.startsWith('api/session'));
  app.useTexts(spanish, botCatalog);
  for (const [title, options, heading, labels] of KNOWN_CARDS) {
    for (const [i, option] of options.entries()) {
      const id = `${title} ${i}`;
      stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [{ id, method: 'select', title, options }] });
      await settle();
      assert.equal(classed(root, 'q')[0].textContent, heading);
      assert.deepEqual(choicesOf(root).map(textOf), labels);
      await choicesOf(root)[i].click();
      await settle();
      assert.deepEqual(posts.splice(0), [{ machine: 'm', session: 's3', id, value: option }]);
      assert.ok(textOf(classed(root, 'trail')[0]).endsWith(` ${labels[i]}`), 'what was answered, as it was read');
    }
  }
});

test('a card the phone doesn’t know keeps its own text, and in English every one does', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's3', state: 'waiting', title: 'Port', cwd: '/w' });
  const cards = [...UNKNOWN_CARDS.map((card) => [spanish, ...card]), ...KNOWN_CARDS.map((card) => [botCatalog, ...card])];
  for (const [n, [catalog, title, options]] of cards.entries()) {
    app.useTexts(catalog, botCatalog);
    stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [{ id: `q${n}`, method: 'select', title, options }] });
    await settle();
    assert.equal(classed(root, 'q')[0].textContent, title);
    assert.deepEqual(choicesOf(root).map(textOf), options);
  }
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

// The search row the model sheet opens with. The models are the ones it already
// lists, and `route` answers them.
const modelList = [
  { id: 'opus-5.5', name: 'Opus 5.5', provider: 'anthropic', contextWindow: 200000, reasoning: true },
  { id: 'sonnet-5.5', name: 'Sonnet 5.5', provider: 'anthropic', contextWindow: 200000, reasoning: true, input: ['text', 'image'] },
  { id: 'gemini-3-flash', name: 'Gemini 3 Flash', provider: 'google', contextWindow: 1000000, input: ['text', 'image'] },
  { id: 'gemini-3-pro', name: 'Gemini 3 Pro', provider: 'google', contextWindow: 1000000, reasoning: true },
  { id: 'gpt-5.2', name: 'GPT-5.2', provider: 'openai', contextWindow: 400000, reasoning: true },
];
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

// A session's page whose Desktop requests and commands `on` answers by name;
// `asked` is every one of them, `sheet` what is open over it.
async function modelPage(t, { on = {}, entry = {}, machine = {}, state = {} } = {}) {
  const asked = [];
  const s1 = { id: 's1', state: 'working', title: 'Work', cwd: '/work/x', ...entry };
  const env = page(t, [studio([s1], machine)], async (path, request) => {
    if (path !== 'api/command' && path !== 'api/desktop') return answer({ ok: true, data: {} });
    const body = JSON.parse(request.body);
    const [name, params] = path === 'api/command' ? [body.command.type, body.command] : [body.method, body.params];
    asked.push([name, params, body.session]);
    const own = await on[name]?.(params, body.session);
    if (own) return own;
    if (name === 'get_available_models') return answer({ success: true, data: { models: nativeModels } });
    return name === 'capabilities' ? answer({ ok: true, data: { methods: ['get_permission_mode', 'get_profile_binding', 'get_config', 'apply_profile'] } }) : answer({ ok: true, success: true, data: {} });
  });
  const view = app.conversation('m', 's1');
  env.leaves.push(() => view.leave());
  const stream = env.sources.at(-1);
  const says = async (more = {}) => {
    stream.fire('snapshot', { messages: [], state: { isStreaming: true, model: nativeModels[0], ...state, ...more }, questions: [] });
    await settled();
  };
  await says();
  const chip = (name) => ofClass(env.root, 'cbar')[0].childNodes.find((b) => b.getAttribute('aria-label').startsWith(name));
  const times = (name) => asked.filter(([method]) => method === name).length;
  return { ...env, view, stream, says, asked, chip, times,
    composer: byTag(env.root, 'TEXTAREA').find((n) => n.getAttribute('id') === 'composer'),
    problem: () => ofClass(env.root, 'err').map(textOf).join(''),
    body: () => sheetBodyOf(env),
    lists: (more) => { app.state.machines = [studio([{ ...s1, ...more }], machine)]; view.machines(); },
    async hears(record) { stream.fire('record', record); await settled(); },
    async choose(name) {
      await chip('Model').click();
      await settled();
      byTag(listRows(sheetBodyOf(env)).find((li) => rowName(li) === name), 'BUTTON')[0].click();
      await settled();
    } };
}
const nativeModels = [
  { provider: 'openai', id: 'gpt-9', name: 'GPT-9' },
  { provider: 'anthropic', id: 'opus', name: 'Opus' },
  { provider: 'claude-bridge', id: 'opus', name: 'Opus' },
  { provider: 'claude-code', id: 'opus', name: 'Opus of mine' },
  { provider: 'google', id: 'gemini', name: 'Gemini' },
  { provider: 'antigravity', id: 'gemini', name: 'Gemini of mine' },
];
const desktopEvent = (event, data = {}) => ({ type: 'extension_ui_request', id: 'u1', method: 'setWidget', widgetKey: 'gentle-desktop-rpc', widgetLines: [JSON.stringify({ event, data })] });

test('Anthropic and Gemini by subscription are providers of the model list, told apart from the ones by API key', async (t) => {
  const env = await modelPage(t);
  await env.chip('Model').click();
  await settled();
  assert.deepEqual(shownHeads(env.body()), ['OpenAI', 'Claude', 'claude-bridge', 'Anthropic · subscription', 'Gemini', 'Gemini · subscription']);
  await typed(env.body, 'subscription');
  assert.deepEqual(shownRows(env.body()), ['Opus of mine', 'Gemini of mine'], 'found by the name people read');
});

test('a model that waits for the work to end closes its sheet, and the session says what it goes on with', async (t) => {
  const choice = held(() => answer({ success: true, data: { waits: true } }));
  const env = await modelPage(t, { on: { set_model: choice.answer } });
  env.composer.value = 'half a thought';
  await env.choose('Opus of mine');
  assert.ok(env.body(), 'still asking');
  env.lists({ nextModel: 'claude-code/opus' });
  assert.equal(env.body(), undefined, 'it waits, and the session can be used');
  assert.equal(textOf(env.chip('Model')), 'GPT-9 → Opus of mine');
  assert.equal(env.chip('Model').getAttribute('aria-label'), 'Model: GPT-9. This session goes on with Opus of mine once its work ends. Change it');
  choice.finish();
  await settled();
  assert.equal(textOf(env.chip('Model')), 'GPT-9 → Opus of mine', 'an answer that says it waits is no change');
  await env.says({ model: nativeModels[3] });
  env.lists({});
  assert.equal(textOf(env.chip('Model')), 'Opus of mine');
  assert.equal(env.composer.value, 'half a thought');
  assert.equal(env.problem(), '');
});

test('the models have their names while another agent starts, and in what the session goes on with', async (t) => {
  const env = await modelPage(t);
  const details = async () => {
    await buttonNamed(env.root, 'Details: machine, folder, model').click();
    const said = textOf(env.body());
    await document.fire('keydown', { key: 'Escape' });
    return said;
  };
  await env.chip('Model').click();
  await settled();
  await document.fire('keydown', { key: 'Escape' });
  // It says only the id until it is ready.
  await env.says({ model: { provider: 'claude-code', id: 'opus', name: 'opus' } });
  env.lists({ nextModel: 'antigravity/gemini' });
  assert.equal(textOf(env.chip('Model')), 'Opus of mine → Gemini of mine');
  assert.match(await details(), /Opus of mine.*Gemini of mine/s);
  assert.doesNotMatch(await details(), /antigravity|\/gemini/);
  // One the list doesn't have says what it can.
  await env.says({ model: { provider: 'claude-code', id: 'new', name: 'new' } });
  env.lists({ nextModel: 'claude-code/newer' });
  assert.equal(textOf(env.chip('Model')), 'new → newer');
  assert.match(await details(), /Anthropic · subscription · newer/);
});

test('a page opened while a model waits reads its name, once', async (t) => {
  const env = await modelPage(t);
  env.lists({ nextModel: 'antigravity/gemini' });
  await settled();
  assert.equal(textOf(env.chip('Model')), 'GPT-9 → Gemini of mine');
  env.lists({ nextModel: 'claude-code/newer' });
  await settled();
  assert.equal(env.times('get_available_models'), 1);
});

test('a model that arrived isn’t one that waits', async (t) => {
  const env = await modelPage(t);
  env.lists({ nextModel: 'openai/gpt-9' });
  assert.equal(textOf(env.chip('Model')), 'GPT-9');
});

test('the profiles’ list of models names them too', async (t) => {
  const store = { status: 'ok', value: { active: 'work', profiles: { work: {} } } };
  const env = await modelPage(t, { on: { get_config: () => answer({ ok: true, data: store }) } });
  await env.chip('Profiles').click();
  await settled();
  await document.fire('keydown', { key: 'Escape' });
  await env.says({ model: { provider: 'claude-code', id: 'opus', name: 'opus' } });
  assert.equal(textOf(env.chip('Model')), 'Opus of mine');
});

test('a provider whose models are missing says why in the list, and where to sign in', async (t) => {
  const command = 'agy acp --login --gemini-dir "/my state/gemini" --app-data-dir "../a"';
  const signIn = 'Not signed in on studio. Sign in from the desktop app, then open this list again.';
  let data = { models: nativeModels.slice(0, 2), unavailable: [
    { provider: 'claude-code', why: 'Claude ended: too old a system' },
    { provider: 'antigravity', why: 'Antigravity isn’t signed in.', signIn: true, command },
  ] };
  const env = await modelPage(t, { on: { get_available_models: () => answer({ success: true, data }) } });
  await env.chip('Model').click();
  await settled();
  assert.deepEqual(shownHeads(env.body()), ['OpenAI', 'Claude', 'Anthropic · subscription', 'Gemini · subscription']);
  const hints = () => ofClass(env.body(), 'grp').filter((grp) => !grp.hidden).flatMap((grp) => ofClass(grp, 'hint')).map(textOf);
  assert.deepEqual(hints(), [
    'Its models couldn’t be listed: Claude ended: too old a system',
    signIn,
  ]);
  // Nothing to run, nor to sign in with: phone access does neither.
  assert.deepEqual(byTag(env.body(), 'CODE'), []);
  assert.doesNotMatch(textOf(env.body()), /acp --login/);
  assert.equal(countLine(env.body()), '2 models', 'they are no models');
  await typed(env.body, 'gemini');
  assert.deepEqual(shownHeads(env.body()), ['Gemini · subscription']);
  assert.equal(noMatch(env.body()).hidden, true);
  await typed(env.body, 'gpt');
  assert.deepEqual(shownHeads(env.body()), ['OpenAI']);
  // Signed in: its models take the place, in the open list.
  data = { models: nativeModels };
  await env.hears({ type: 'available_models_changed' });
  await clearField(env.body()).click();
  assert.deepEqual(hints(), []);
  assert.equal(countLine(env.body()), '6 models');
  // With no other model it is all there is to read. An older server says it
  // with the command alone.
  data = { models: [], unavailable: [{ provider: 'claude-code', why: 'x', command: 'claude auth login' }] };
  await env.hears({ type: 'available_models_changed' });
  assert.deepEqual(hints(), [signIn]);
  assert.deepEqual(byTag(env.body(), 'CODE'), []);
});

test('the list says that more models are on their way, until they come or can’t be listed', async (t) => {
  const own = nativeModels.slice(0, 2);
  let data = { models: own, loading: true };
  const env = await modelPage(t, { on: { get_available_models: () => answer({ success: true, data }) } });
  await env.chip('Model').click();
  await settled();
  assert.equal(countLine(env.body()), '2 models · loading more…');
  await typed(env.body, 'gpt');
  assert.equal(countLine(env.body()), '1 of 2 models · matching “gpt” · loading more…');
  await clearField(env.body()).click();
  data = { models: own, unavailable: [{ provider: 'claude-code', why: 'x' }] };
  await env.hears({ type: 'available_models_changed' });
  assert.equal(countLine(env.body()), '2 models');
  // With none yet, it isn't an empty sheet.
  data = { models: [], loading: true };
  await env.hears({ type: 'available_models_changed' });
  assert.equal(countLine(env.body()), '0 models · loading more…');
  data = { models: nativeModels };
  await env.hears({ type: 'available_models_changed' });
  assert.equal(countLine(env.body()), '6 models');
});

test('an empty chat says so until there is a message', async (t) => {
  const env = await modelPage(t);
  const first = () => ofClass(env.root, 'first').length;
  assert.equal(first(), 1);
  const [line] = ofClass(env.root, 'first');
  await env.hears(desktopEvent('permission_mode_changed', { mode: 'yolo' }));
  await env.hears({ type: 'extension_ui_request', id: 'n', method: 'notify', message: 'started' });
  assert.equal(ofClass(env.root, 'first')[0], line);
  await env.says({ model: nativeModels[3] });
  await env.hears(desktopEvent('permission_mode_changed', { mode: 'yolo' }));
  assert.equal(first(), 1);
  await env.hears({ type: 'message_start', message: { role: 'user', content: 'hi', timestamp: 1 } });
  assert.equal(first(), 0);
});

test('a choice of model that fails later says why, by its answer or by the session’s records', async (t) => {
  const refusedLate = { type: 'response', command: 'set_model', success: false, error: 'nobody is signed in' };
  for (const byRecord of [true, false]) {
    await t.test(byRecord ? 'record' : 'answer', async (t) => {
      const choice = held(() => answer(byRecord ? { success: true, data: { waits: true } } : refusedLate));
      const env = await modelPage(t, { on: { set_model: choice.answer } });
      env.composer.value = 'half a thought';
      await env.choose('Opus of mine');
      env.lists({ nextModel: 'claude-code/opus' });
      choice.finish();
      await settled();
      await env.says();
      env.lists({});
      if (byRecord) await env.hears(refusedLate);
      assert.equal(env.problem(), 'The model wasn’t changed: nobody is signed in');
      assert.equal(textOf(env.chip('Model')), 'GPT-9');
      assert.equal(env.composer.value, 'half a thought');
    });
  }
});

test('a model whose place another choice took isn’t told as a failure', async (t) => {
  const env = await modelPage(t);
  await env.hears({ type: 'response', command: 'set_model', success: false, error: 'Another model was chosen instead' });
  assert.equal(env.problem(), '');
});

test('a model refused at once says why in its sheet', async (t) => {
  const env = await modelPage(t, { on: { set_model: () => answer({ success: false, error: 'no such model' }) } });
  await env.choose('Gemini');
  assert.equal(textOf(env.body()), 'no such model');
});

test('the efforts are asked again: another model has others', async (t) => {
  let levels = ['off', 'high'];
  const env = await modelPage(t, { state: { thinkingLevel: 'high' }, on: { get_available_thinking_levels: () => answer({ success: true, data: { levels } }) } });
  const offered = async () => {
    await env.chip('Effort').click();
    await settled();
    return byTag(env.body(), 'BUTTON').map(textOf);
  };
  assert.deepEqual(await offered(), ['off', 'high']);
  levels = ['low', 'max'];
  await env.says();
  assert.deepEqual(await offered(), ['low', 'max']);
});

for (const [provider, expected] of [['claude-code', ['low', 'high', 'max']], ['antigravity', ['low', 'high', 'max']], ['openai', ['off', 'minimal', 'low', 'medium', 'high']]]) {
  test(`when the efforts can’t be read, a model of ${provider} offers ${expected.join(', ')}`, async (t) => {
    const thinkingLevelMap = { off: null, minimal: null, low: 'low', medium: null, high: 'high', xhigh: null, max: 'max' };
    const env = await modelPage(t, { state: { thinkingLevel: 'high', model: { provider, id: 'm', reasoning: true, thinkingLevelMap } }, on: { get_available_thinking_levels: () => answer({ success: false, error: 'no' }) } });
    await env.chip('Effort').click();
    await settled();
    assert.deepEqual(byTag(env.body(), 'BUTTON').map(textOf), expected);
  });
}

// The permission mode of the session, chosen from its bar.
async function modeSheet(t, { mode = 'normal', provider = 'claude-code', methods = ['get_permission_mode', 'set_permission_mode'], set = () => answer({ ok: true, data: {} }) } = {}) {
  const env = await modelPage(t, { state: { model: { ...nativeModels[0], provider } }, on: {
    capabilities: () => answer({ ok: true, data: { methods } }),
    get_permission_mode: () => answer({ ok: true, data: { mode } }),
    set_permission_mode: set,
  } });
  const rows = () => byTag(env.body(), 'BUTTON').map((b) => ({ name: textOf(byTag(b, 'B')[0]), says: textOf(ofClass(b, 'd')[0]), on: b.getAttribute('aria-checked') === 'true', off: b.getAttribute('disabled') !== null }));
  return { ...env, rows, open: async () => { await env.chip('Permission').click(); await settled(); } };
}

test('the permission mode is chosen for this session, and the bar says it', async (t) => {
  const env = await modeSheet(t);
  assert.equal(textOf(env.chip('Permission')), 'Normal');
  await env.open();
  assert.deepEqual(env.rows().map(({ name, on, off }) => [name, on, off]), [['Normal', true, false], ['Auto', false, false], ['YOLO', false, false], ['Super YOLO', false, false]]);
  assert.match(textOf(env.body()), /only to this session/);
  await byTag(env.body(), 'BUTTON')[2].click();
  await settled();
  assert.deepEqual(env.asked.filter(([name]) => name === 'set_permission_mode'), [['set_permission_mode', { mode: 'yolo' }, 's1']]);
  assert.equal(textOf(env.chip('Permission')), 'YOLO');
  assert.equal(ofClass(env.appEl, 'sheet-back').length, 0, 'the sheet closed');
  // Changed on the computer, the bar follows it.
  await env.hears(desktopEvent('permission_mode_changed', { mode: 'auto' }));
  assert.equal(textOf(env.chip('Permission')), 'Auto');
});

test('a mode chosen elsewhere while this one is answered is the one the bar keeps', async (t) => {
  const set = held(() => answer({ ok: true, data: {} }));
  const env = await modeSheet(t, { set: set.answer });
  await env.open();
  const choosing = byTag(env.body(), 'BUTTON')[2].click(); // not awaited: its answer is held
  await env.hears(desktopEvent('permission_mode_changed', { mode: 'yolo' }));
  await env.hears(desktopEvent('permission_mode_changed', { mode: 'normal' }));
  set.finish();
  await choosing;
  await settled();
  assert.equal(textOf(env.chip('Permission')), 'Normal');
});

test('Antigravity can be put in every mode, Super YOLO too', async (t) => {
  const env = await modeSheet(t, { provider: 'antigravity' });
  await env.open();
  assert.deepEqual(env.rows().map(({ off }) => off), [false, false, false, false]);
  assert.match(env.rows()[3].says, /No permission prompts/);
  await byTag(env.body(), 'BUTTON')[3].click();
  await settled();
  assert.deepEqual(env.asked.filter(([name]) => name === 'set_permission_mode'), [['set_permission_mode', { mode: 'super-yolo' }, 's1']]);
  assert.equal(textOf(env.chip('Permission')), 'Super YOLO');
});

test('a mode the session refuses says why, and the bar keeps the one it has', async (t) => {
  const env = await modeSheet(t, { set: () => answer({ error: 'Auto isn’t in your plan' }, 409) });
  await env.open();
  await byTag(env.body(), 'BUTTON')[1].click();
  await settled();
  assert.match(textOf(env.body()), /Auto isn’t in your plan/);
  assert.equal(textOf(env.chip('Permission')), 'Normal');
});

test('a session that can’t change its mode has no control for it', async (t) => {
  const env = await modeSheet(t, { methods: ['get_permission_mode'] });
  assert.equal(env.chip('Permission'), undefined);
});

test('models that arrive later show in the open list, with what was searched kept', async (t) => {
  let models = nativeModels.slice(0, 2);
  const env = await modelPage(t, { on: { get_available_models: () => answer({ success: true, data: { models } }) } });
  await env.hears({ type: 'available_models_changed' });
  assert.equal(env.times('get_available_models'), 0, 'no list is open');
  await env.chip('Model').click();
  await settled();
  await typed(env.body, 'opus');
  assert.deepEqual(shownRows(env.body()), ['Opus']);
  models = nativeModels;
  await env.hears({ type: 'available_models_changed' });
  assert.equal(searchField(env.body()).value, 'opus');
  assert.deepEqual(shownRows(env.body()), ['Opus', 'Opus', 'Opus of mine']);
});

test('after a snapshot the permission mode and the profile are asked again, and the mode shows in Details', async (t) => {
  let mode = 'super-yolo';
  let profile = 'fable';
  const env = await modelPage(t, { on: {
    get_permission_mode: () => answer({ ok: true, data: { mode } }),
    get_profile_binding: () => answer({ ok: true, data: { kind: 'explicit', profile } }),
  } });
  const details = async () => {
    await buttonNamed(env.root, 'Details: machine, folder, model').click();
    return textOf(env.body());
  };
  assert.match(await details(), /Permission modeSuper YOLO/);
  mode = 'yolo';
  profile = 'work';
  await env.says();
  assert.match(await details(), /Permission modeYOLO/, 'the one it really runs in');
  assert.equal(textOf(env.chip('Profiles')), 'work');
  await env.hears(desktopEvent('permission_mode_changed', { mode: 'normal' }));
  assert.match(await details(), /Permission modeNormal/);
  assert.equal(env.times('set_permission_mode'), 0);
});

test('a snapshot that comes while the session is being read has it read again', async (t) => {
  const first = held(() => answer({ ok: true, data: { mode: 'normal' } }));
  let reads = 0;
  const env = await modelPage(t, { on: { get_permission_mode: () => ((reads += 1) === 1 ? first.answer() : answer({ ok: true, data: { mode: 'yolo' } })) } });
  await env.says();
  first.finish();
  await settled();
  await settled();
  assert.equal(reads, 2);
  await buttonNamed(env.root, 'Details: machine, folder, model').click();
  assert.match(textOf(env.body()), /Permission modeYOLO/);
});

test('a profile chosen elsewhere shows on the chip, and its model is read', async (t) => {
  let profile = 'fable';
  const env = await modelPage(t, { on: { get_profile_binding: () => answer({ ok: true, data: { kind: 'explicit', profile } }), get_state: () => answer({ success: true, data: { model: nativeModels[profile === 'fable' ? 0 : 3] } }) } });
  assert.equal(textOf(env.chip('Profiles')), 'fable');
  profile = 'work';
  await env.hears(desktopEvent('profile_binding_changed'));
  assert.equal(textOf(env.chip('Profiles')), 'work');
  await env.hears(desktopEvent('profile_applied'));
  assert.equal(textOf(env.chip('Model')), 'Opus of mine');
});

test('why a session isn’t where its profile says names the provider as people do', async (t) => {
  const env = await modelPage(t);
  await env.hears({ type: 'extension_ui_request', id: 'profile', method: 'notify', message: 'claude-code/opus did not start: not signed in', notifyType: 'warning' });
  await settled();
  assert.match(textOf(ofClass(env.root, 'tx')[0]), /Anthropic · subscription · opus did not start: not signed in/);
});

test('a session put to sleep again says to choose another permission mode on the computer', async (t) => {
  const why = 'it was put to sleep again: it refused the permission mode auto: no';
  const env = await modelPage(t, { entry: { state: 'idle' }, state: { isStreaming: false }, on: { prompt: () => answer({ success: false, error: why }) } });
  env.composer.value = 'go on';
  await classed(env.root, 'composer')[0].fire('submit');
  await settled();
  assert.match(env.problem(), /it refused the permission mode auto: no.*Choose another permission mode for this session on the computer\./);
  env.stream.fire('ended', { reason: why });
  await settled();
  assert.match(textOf(ofClass(env.root, 'ended')[0]), /Choose another permission mode for this session on the computer\./);
});

test('a session on Claude or Antigravity reads its machine’s profiles itself, and uses one', async (t) => {
  const env = await modelPage(t, { entry: { agent: 'claude' }, on: {
    capabilities: () => answer({ ok: true, data: { methods: ['get_profile_binding', 'apply_profile', 'get_config', 'set_config', 'save_profile', 'list_agent_definitions'] } }),
    get_config: () => answer({ ok: true, data: { status: 'ok', value: { active: 'work', profiles: { work: { orchestrator: { model: 'claude-code/opus' } } } } } }),
    apply_profile: () => answer({ ok: true, data: { status: 'applied', notes: [{ level: 'info', text: 'This session goes on with antigravity/gemini once its work ends.' }] } }),
  } });
  app.state.machines[0].sessions.push({ id: 'near', cwd: '/work/x' });
  await env.chip('Profiles').click();
  await settled();
  await buttonNamed(env.body(), byTag(env.body(), 'BUTTON').find((b) => /^work/.test(textOf(b))).textContent).click();
  await settled();
  const [back] = ofClass(env.appEl, 'sheet-back');
  await buttonNamed(back, 'Use in this session').click();
  await settled();
  for (const method of ['get_config', 'list_agent_definitions', 'save_profile', 'apply_profile']) {
    assert.deepEqual([...new Set(env.asked.filter(([name]) => name === method).map(([, , session]) => session))], ['s1'], method);
  }
  assert.match(textOf(ofClass(back, 'told')[0]), /This session goes on with Gemini · subscription · gemini once its work ends\./);
});

test('a session that doesn’t read the profiles offers none, and no other one is asked', async (t) => {
  const env = await modelPage(t, { on: { capabilities: () => answer({ ok: true, data: { methods: ['get_profile_binding', 'apply_profile'] } }) } });
  assert.equal(env.chip('Profiles'), undefined);
});

// Profiles. A session on `studio` whose Gentle Shell answers as its Desktop
// contract says (gentle-pi, docs/desktop-rpc.md): `shell` is its store, `on` what
// it answers instead to a method, `asked` every request made of it.
const OPUS = 'bridge/claude-opus-5-6';
const ASTRA = 'openai/gpt-6.3-astra';
const SOL = 'openai/gpt-6.2-sol';
const profileModels = [
  { provider: 'bridge', id: 'claude-opus-5-6', name: 'Opus 5.6', api: 'x', reasoning: true },
  { provider: 'openai', id: 'gpt-6.3-astra', name: 'Astra', api: 'openai-responses', reasoning: true },
  { provider: 'openai', id: 'gpt-6.2-sol', name: 'Sol', api: 'openai-responses', reasoning: true },
];
const profileAgents = ['gentle-ai-worker', 'gentle-ai-explore', 'jd-fix-agent', 'mine'];
const refusedWith = (code, message = code) => answer({ ok: false, error: { code, message } });
const lostAnswer = () => answer({ error: 'the session did not answer the request' }, 502);
const saves = (asked) => asked.filter(([method, params]) => method === 'save_profile' && params.draft.config).map(([, params]) => params);
const asksOf = (asked, wanted) => asked.filter(([method]) => method === wanted).map(([, params]) => params);
async function profilesPage(t, { profiles, active = 'work', workflow, binding = { kind: 'explicit', profile: 'fable', origin: 'session' }, on = {}, sessions = 1, commands = [], models = () => answer({ success: true, data: { models: profileModels } }) } = {}) {
  const shell = { active, workflow, binding, profiles: profiles ?? {
    work: { orchestrator: { model: OPUS, thinking: 'high' }, 'gentle-ai-worker': { model: OPUS, thinking: 'high', later: { kept: 1 } }, 'jd-fix-agent': { model: SOL, thinking: 'low' }, elsewhere: { model: 'x/y' } },
    fable: { orchestrator: { model: ASTRA, thinking: 'high', tier: 'fast' } },
  } };
  const asked = [];
  const env = page(t, [studio(Array.from({ length: sessions }, (_, i) => ({ id: `s${i + 1}`, state: 'idle', title: 'Work', cwd: '/work/x' })))], async (path, request) => {
    if (path === 'api/command') {
      const { command } = JSON.parse(request.body);
      if (command.type === 'get_commands') return answer({ success: true, data: { commands: commands.map((name) => ({ name })) } });
      return command.type === 'get_available_models' ? models() : answer({ success: true, data: {} });
    }
    if (path !== 'api/desktop') return answer({ ok: true, data: {} });
    const { method, params } = JSON.parse(request.body);
    if (method === 'capabilities') return gentleShellSays();
    asked.push([method, params]);
    const other = await on[method]?.(params, shell);
    if (other) return other;
    if (method === 'get_config') return answer({ ok: true, data: { store: 'profiles', status: 'ok', value: { active: shell.active, profiles: shell.profiles, workflow: shell.workflow } } });
    if (method === 'get_profile_binding') return answer({ ok: true, data: shell.binding });
    if (method === 'list_agent_definitions') return answer({ ok: true, data: { agents: profileAgents.map((name) => ({ name })) } });
    if (method === 'save_profile') {
      if (!params.draft.config) return refusedWith('invalid_request', 'Invalid save_profile parameters');
      shell.profiles[params.profile] = params.draft.config;
      return answer({ ok: true, data: { profile: params.profile, status: 'saved', notes: [{ level: 'info', text: `Saved "${params.profile}".` }] } });
    }
    if (method === 'apply_profile') {
      shell.binding = { kind: 'explicit', profile: params.profile, origin: 'session' };
      return answer({ ok: true, data: { status: 'applied', notes: [] } });
    }
    return answer({ ok: true, data: {} });
  });
  const enter = async (session = 's1') => {
    const view = app.conversation('m', session);
    env.leaves.push(() => view.leave());
    env.sources.at(-1).fire('snapshot', { messages: [], state: { isStreaming: false }, questions: [] });
    for (let i = 0; i < 6; i += 1) await settle();
  };
  await enter();
  const back = () => ofClass(env.appEl, 'sheet-back')[0];
  const body = () => sheetBodyOf(env);
  const button = (name) => byTag(back(), 'BUTTON').find((b) => b.getAttribute('aria-label') === name || textOf(b) === name || textOf(byTag(b, 'B')[0] ?? b) === name || byTag(b, 'B')[0]?.childNodes[0].textContent === name);
  const tap = async (name) => {
    assert.ok(button(name), `a button “${name}” in: ${textOf(back())}`);
    await button(name).click();
    await settle();
    await settle();
  };
  const open = async (...path) => {
    await ofClass(env.root, 'cbar')[0].childNodes.find((b) => /^Profiles/.test(b.getAttribute('aria-label'))).click();
    await settle();
    await settle();
    for (const name of path) await tap(name);
  };
  // What a row of the sheet says under its name.
  const says = (name) => textOf(button(name) ?? listRows(body()).find((li) => rowName(li) === name)).replace(name, '').trim();
  return { ...env, shell, asked, enter, back, body, button, tap, open, says, title: () => textOf(byTag(back(), 'H2')[0]),
    status: () => ofClass(back(), 'told').map(textOf).join(' '), chip: () => ofClass(env.root, 'cbar')[0].childNodes.find((b) => /^Profiles/.test(b.getAttribute('aria-label'))) };
}

test('the profile chip and the list show the session’s profile, not the default, and name the machine', async (t) => {
  const phone = await profilesPage(t);
  assert.equal(textOf(phone.chip()), 'fable');
  await phone.open();
  assert.equal(phone.title(), 'Profiles on studio');
  assert.deepEqual(shownRows(phone.body()).map((name) => name.replace(/ .*/, '')), ['fablesession', 'workdefault']);
  assert.match(textOf(phone.body()), /In usefable/);
  assert.match(phone.says('fablesession'), /gpt-6\.3-astra · high/);
});

test('what came of saving or applying is brought in sight, wherever the profile was read', async (t) => {
  const phone = await profilesPage(t);
  await phone.open('workdefault', 'Full delegation');
  for (const act of ['Save 1 change', 'Use in this session']) {
    phone.body().scrollTop = 900;
    await phone.tap(act);
    assert.equal(phone.body().scrollTop, 0, act);
  }
});

test('beside a long list the maker chips keep their height, and a profile’s tags go under its name', () => {
  assert.match(rule('.sheet .flt'), /flex-wrap: wrap/);
  assert.match(rule('.sheet .flt'), /overflow: visible/, 'one that scrolls is squeezed to nothing');
  assert.match(rule('.part .opt b'), /flex-wrap: wrap/);
});

test('a session with no profile known shows none, never the default', async (t) => {
  for (const on of [{ get_profile_binding: () => refusedWith('unsupported_method') }, { get_profile_binding: () => answer({ ok: true, data: { kind: 'inherited', profile: null, origin: null } }) }]) {
    await t.test('page', async (t) => {
      const phone = await profilesPage(t, { on });
      assert.equal(textOf(phone.chip()), 'Profile');
    });
  }
});

test('the list searches every word, filters by maker with counts, and shows all again when nothing matches', async (t) => {
  const names = ['solo', ...Array.from({ length: 9 }, (_, i) => `bench-${i + 1}`), 'claude', 'claude-b'];
  const phone = await profilesPage(t, { profiles: Object.fromEntries(names.map((name) => [name, { orchestrator: { model: name.startsWith('claude') ? OPUS : ASTRA, thinking: name === 'claude-b' ? 'low' : 'high' } }])), active: 'solo', binding: { kind: 'explicit', profile: 'claude' } });
  await phone.open();
  const heads = () => ofClass(phone.body(), 'shead').map((head) => [textOf(head), head.getAttribute('aria-expanded')]);
  assert.deepEqual(heads(), [['bench9', 'false'], ['claude1', 'true']], 'more than eight start folded');
  await phone.button('bench9').click();
  assert.deepEqual(heads()[0], ['bench9', 'true']);
  assert.equal(shownRows(phone.body()).length, 12);
  await phone.button('bench9').click();
  const field = searchField(phone.body());
  assert.equal(field.getAttribute('aria-label'), 'Name, model or effort');
  const type = async (text) => { field.value = text; await field.fire('input'); };
  await type('OPUS low');
  assert.deepEqual(shownRows(phone.body()), ['claude-b']);
  assert.equal(countLine(phone.body()), '1 of 12 profiles');
  await type('bench');
  assert.equal(shownRows(phone.body()).length, 9, 'whatever is folded');
  await type('');
  assert.deepEqual(heads()[0], ['bench9', 'false'], 'and it stays folded');
  assert.equal(phone.button('OpenAI 10').getAttribute('aria-pressed'), 'false');
  await phone.button('Claude 2').click();
  assert.equal(phone.button('Claude 2').getAttribute('aria-pressed'), 'true');
  assert.deepEqual(shownRows(phone.body()), ['claudesession', 'claude-b']);
  await type('nothing like it');
  assert.equal(textOf(byTag(noMatch(phone.body()), 'H3')[0]), 'No profile matches');
  await buttonNamed(noMatch(phone.body()), 'Show all 12').click();
  assert.equal(searchField(phone.body()).value, '');
  assert.equal(shownRows(phone.body()).length, 3);
});

test('a profile opens by job, and All agents saves one model for everything with what the phone doesn’t know kept', async (t) => {
  const phone = await profilesPage(t, { workflow: { work: { orchestratorMode: 'full-delegation' } }, active: 'fable' });
  await phone.open('work');
  assert.equal(phone.title(), 'work');
  assert.deepEqual(ofClass(phone.body(), 'opt').map((row) => textOf(byTag(row, 'B')[0])), ['All agents', 'Orchestrator', 'Explore', 'Build2 agents', 'Review2 agents', 'Other agents']);
  assert.match(phone.says('All agents'), /mixed models · mixed effort/);
  assert.match(phone.says('Build2 agents'), /claude-opus-5-6 · high.*1 agent differs from this/);
  await phone.tap('All agents');
  assert.equal(phone.title(), 'All agents');
  await phone.tap('Astra');
  await phone.tap('Back to work');
  assert.match(phone.says('All agents'), /gpt-6\.3-astra · mixed effort/);
  assert.equal(phone.button('Use in this session'), undefined, 'what is applied is the saved version');
  const before = structuredClone(phone.shell.profiles.work);
  await phone.tap('Save 7 changes');
  const [sent, ...more] = saves(phone.asked);
  assert.equal(more.length, 0);
  assert.deepEqual(Object.keys(sent).sort(), ['base', 'draft', 'profile']);
  assert.deepEqual(sent.base, { config: before, orchestratorMode: 'full-delegation', controlledEngineering: false });
  assert.deepEqual(sent.draft, { orchestratorMode: 'full-delegation', controlledEngineering: false, config: {
    orchestrator: { model: ASTRA, thinking: 'high' }, 'gentle-ai-worker': { model: ASTRA, thinking: 'high', later: { kept: 1 } }, 'jd-fix-agent': { model: ASTRA, thinking: 'low' }, elsewhere: { model: 'x/y' },
    'review-refuter': { model: ASTRA }, 'review-validator': { model: ASTRA }, 'gentle-ai-explore': { model: ASTRA }, mine: { model: ASTRA },
  } });
  assert.equal(phone.status(), 'Saved “work”.');
  assert.ok(phone.button('Use in this session'), 'nothing left to save');
});

test('a job sets all its agents, and one of them on its own; effort and inherit too', async (t) => {
  const phone = await profilesPage(t);
  await phone.open('work', 'Build2 agents', 'Opus 5.6', 'medium', 'jd-fix-agent');
  assert.match(textOf(phone.body()), /Only this agent of Build/);
  await phone.tap('Sol');
  await phone.tap('inherit');
  await phone.tap('Back to Build');
  assert.match(phone.says('jd-fix-agent'), /gpt-6\.2-sol · inherited effort/);
  await phone.tap('Back to work');
  await phone.tap('Save 2 changes');
  const [{ draft }] = saves(phone.asked);
  assert.deepEqual([draft.config['gentle-ai-worker'].thinking, draft.config['jd-fix-agent']], ['medium', { model: SOL }]);
});

const subscribed = [...profileModels, { provider: 'claude-code', id: 'opus', name: 'Opus of mine', reasoning: true }, { provider: 'antigravity', id: 'gemini', name: 'Gemini of mine' }];
const withSubscriptions = { models: () => answer({ success: true, data: { models: subscribed } }) };
const NO_REVIEWS = 'Antigravity can’t do reviews: it needs its tools to start, and a review has none.';
const NO_RDD = 'With Antigravity as the orchestrator, RDD (Gentle AI’s code reviews) doesn’t run.';
const isOff = (button) => button.getAttribute('disabled') === '';
const timesSaid = (el, text) => textOf(el).split(text).length - 1;

test('a profile offers Anthropic and Gemini by subscription to the orchestrator, to all and to each role, and only Anthropic to the reviews', async (t) => {
  const phone = await profilesPage(t, withSubscriptions);
  await phone.open('work', 'Orchestrator');
  assert.deepEqual(shownHeads(phone.body()).slice(-2), ['Anthropic · subscription', 'Gemini · subscription']);
  assert.equal(timesSaid(phone.body(), NO_REVIEWS), 0);
  assert.equal(byTag(phone.body(), 'FORM').length, 0, 'no id is written by hand');
  await phone.tap('Opus of mine');
  assert.doesNotMatch(textOf(phone.body()), /claude-code/);
  await phone.tap('Back to work');
  await phone.tap('Explore');
  assert.equal(isOff(phone.button('Gemini of mine')), false);
  await phone.tap('Gemini of mine');
  await phone.tap('Back to work');
  await phone.tap('Review2 agents');
  assert.equal(isOff(phone.button('Opus of mine')), false);
  await phone.tap('Back to work');
  await phone.tap('Save 2 changes');
  const { config } = saves(phone.asked)[0].draft;
  assert.deepEqual([config.orchestrator.model, config['gentle-ai-explore'].model], ['claude-code/opus', 'antigravity/gemini']);
  await phone.tap('All agents');
  assert.equal(timesSaid(phone.body(), NO_REVIEWS), 1);
  assert.equal(isOff(phone.button('Gemini of mine')), false);
  await phone.tap('Opus of mine');
  assert.equal(phone.button('Opus of mine').getAttribute('aria-pressed'), 'true');
  await phone.tap('Back to work');
  assert.match(phone.says('All agents'), /^opus/);
  assert.match(phone.says('Review2 agents'), /^opus/);
});

test('all the agents at once are offered only the efforts that every one’s model takes', async (t) => {
  const taking = (...levels) => Object.fromEntries(['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'].map((level) => [level, levels.includes(level) ? level : null]));
  const models = [{ provider: 'claude-code', id: 'opus', reasoning: true, thinkingLevelMap: taking('low', 'high', 'max') }, { provider: 'antigravity', id: 'gemini', reasoning: true, thinkingLevelMap: taking('low', 'high') }];
  const known = { orchestrator: { model: 'claude-code/opus' }, 'gentle-ai-explore': { model: 'antigravity/gemini' } };
  const phone = await profilesPage(t, { models: () => answer({ success: true, data: { models } }), profiles: { known, work: { ...known, 'gentle-ai-worker': { model: 'claude-code/gone' }, 'jd-fix-agent': { model: 'claude-code/gone' } } } });
  const offered = () => byTag(ofClass(phone.body(), 'levels')[0], 'BUTTON').map(textOf).slice(1);
  await phone.open('known', 'Orchestrator');
  assert.deepEqual(offered(), ['low', 'high', 'max']);
  await phone.tap('Back to known');
  await phone.tap('All agents');
  assert.deepEqual(offered(), ['low', 'high']);
  await phone.tap('Back to known');
  await phone.tap('Back to profiles');
  await phone.open('work', 'Build2 agents');
  assert.deepEqual(offered(), [], 'nobody here knows what it takes');
  await phone.tap('Back to work');
  await phone.tap('All agents');
  assert.deepEqual(offered(), []);
});

test('the reviews show Antigravity’s models off, with why once over them, whatever is searched', async (t) => {
  const phone = await profilesPage(t, { ...withSubscriptions, profiles: { work: { 'gentle-ai-explore': { model: 'antigravity/gemini' } } } });
  await phone.open('work', 'Review2 agents');
  for (const search of ['', 'gemini']) {
    await typed(phone.body, search);
    const group = ofClass(phone.body(), 'grp').filter((grp) => !grp.hidden).at(-1);
    assert.equal(textOf(ofClass(group, 'eyebrow')[0]), 'Gemini · subscription');
    assert.equal(timesSaid(group, NO_REVIEWS), 1);
    assert.equal(timesSaid(phone.body(), NO_REVIEWS), 1);
    assert.equal(shownRows(phone.body()).filter((name) => name === 'Gemini of mine').length, 1);
    assert.equal(isOff(phone.button('Gemini of mine')), true);
  }
  assert.deepEqual(shownRows(phone.body()), ['review-refuter', 'review-validator', 'Gemini of mine'], 'under the agents, only them');
  assert.equal(phone.button('Gemini of mine').getAttribute('aria-pressed'), 'false');
});

test('a review saved on Antigravity says on its row that it doesn’t work and why', async (t) => {
  const phone = await profilesPage(t, { ...withSubscriptions, profiles: { work: { 'review-validator': { model: 'antigravity/gemini' } } } });
  await phone.open('work');
  assert.match(phone.says('Review2 agents'), new RegExp(NO_REVIEWS));
  assert.equal(timesSaid(phone.body(), NO_REVIEWS), 1);
  await phone.tap('Review2 agents');
  assert.match(phone.says('review-validator'), new RegExp(NO_REVIEWS));
  assert.doesNotMatch(phone.says('review-refuter'), new RegExp(NO_REVIEWS));
  await phone.tap('review-validator');
  const chosen = phone.button('Gemini of mine');
  assert.deepEqual([isOff(chosen), chosen.getAttribute('aria-pressed')], [true, 'true']);
  await phone.tap('Opus of mine');
  await phone.tap('Back to Review');
  await phone.tap('Back to work');
  assert.equal(timesSaid(phone.body(), NO_REVIEWS), 0);
});

test('while the orchestrator is on Antigravity its row says that RDD doesn’t run, and nothing is blocked', async (t) => {
  const phone = await profilesPage(t, { ...withSubscriptions, profiles: { work: { orchestrator: { model: 'antigravity/gemini' } } } });
  await phone.open('work');
  assert.ok(phone.says('Orchestrator').endsWith(NO_RDD), 'a saved one');
  assert.ok(phone.button('Use in this session'));
  await phone.tap('Orchestrator');
  await phone.tap('Opus of mine');
  await phone.tap('Back to work');
  assert.equal(timesSaid(phone.body(), NO_RDD), 0);
  await phone.tap('All agents');
  await phone.tap('Gemini of mine');
  assert.equal(timesSaid(phone.body(), NO_RDD), 1, 'as it is chosen');
  await phone.tap('Back to work');
  assert.ok(phone.says('Orchestrator').endsWith(NO_RDD));
  await phone.tap('Full delegation');
  assert.ok(phone.says('Orchestrator').endsWith(NO_RDD), 'it stays');
  await phone.tap(textOf(ofClass(phone.back(), 'acts')[0].childNodes[1]));
  assert.equal(saves(phone.asked)[0].draft.config.orchestrator.model, 'antigravity/gemini');
});

test('a machine without those models offers the ones it always did', async (t) => {
  const phone = await profilesPage(t);
  await phone.open('work', 'All agents');
  assert.doesNotMatch(textOf(phone.body()), /· subscription|Antigravity/);
});

test('models that arrive while a profile is edited are offered there', async (t) => {
  let models = profileModels;
  const phone = await profilesPage(t, { models: () => answer({ success: true, data: { models } }) });
  await phone.open('work', 'Explore');
  await typed(phone.body, 'opus');
  models = [...profileModels, { provider: 'claude-code', id: 'opus', name: 'Opus of mine' }];
  phone.sources.at(-1).fire('record', { type: 'available_models_changed' });
  await settled();
  assert.equal(phone.title(), 'Explore');
  assert.equal(searchField(phone.body()).value, 'opus');
  assert.ok(shownRows(phone.body()).includes('Opus of mine'));
});

test('a profile’s list of models says that more are on their way, until they come', async (t) => {
  let data = { models: profileModels, loading: true };
  const phone = await profilesPage(t, { models: () => answer({ success: true, data }) });
  await phone.open('work', 'Explore');
  const before = countLine(phone.body());
  assert.match(before, /^\d+ models · loading more…$/);
  data = { models: profileModels };
  phone.sources.at(-1).fire('record', { type: 'available_models_changed' });
  await settled();
  assert.equal(phone.title(), 'Explore');
  assert.equal(countLine(phone.body()), before.replace(' · loading more…', ''));
});

test('models that arrive while a profile is being read are offered once it is', async (t) => {
  let models = profileModels;
  const agents = held();
  const phone = await profilesPage(t, { models: () => answer({ success: true, data: { models } }), on: { list_agent_definitions: agents.answer } });
  await phone.open();
  const opened = phone.tap('work');
  models = [...profileModels, { provider: 'claude-code', id: 'opus', name: 'Opus of mine' }];
  phone.sources.at(-1).fire('record', { type: 'available_models_changed' });
  await settled();
  agents.finish();
  await opened;
  await phone.tap('Explore');
  assert.ok(shownRows(phone.body()).includes('Opus of mine'), 'the models of now');
});

test('Fast shows only where the model offers it, says what it costs, and saves', async (t) => {
  const phone = await profilesPage(t);
  await phone.open('work', 'Orchestrator');
  assert.equal(phone.button('Fast'), undefined);
  await phone.tap('Sol');
  assert.match(textOf(phone.button('Fast')), /uses more of your OpenAI plan/);
  assert.equal(phone.button('Fast').getAttribute('role'), 'switch');
  await phone.tap('Fast');
  assert.equal(phone.button('Fast').getAttribute('aria-checked'), 'true');
  await phone.tap('Back to work');
  assert.match(phone.says('Orchestrator'), /gpt-6\.2-sol · high · Fast/);
  await phone.tap('All agents');
  assert.equal(phone.button('Fast').getAttribute('aria-checked'), 'false', 'the fix agent offers it too');
  await phone.tap('Fast');
  await phone.tap('Back to work');
  await phone.tap('Save 3 changes');
  const { config } = saves(phone.asked)[0].draft;
  assert.deepEqual([config.orchestrator.tier, config['jd-fix-agent'].tier, config['gentle-ai-worker'].tier], ['fast', 'fast', undefined]);
});

test('who writes code and Controlled Engineering are edited too, and Discard puts back the saved version', async (t) => {
  const phone = await profilesPage(t);
  await phone.open('work', 'Full delegation', 'Controlled Engineering');
  assert.equal(phone.button('Full delegation').getAttribute('aria-pressed'), 'true');
  assert.equal(phone.button('Controlled Engineering').getAttribute('aria-checked'), 'true');
  assert.ok(phone.button('Save 2 changes'));
  await phone.tap('Discard');
  assert.equal(phone.button('Organic').getAttribute('aria-pressed'), 'true');
  assert.equal(phone.button('Save 2 changes'), undefined);
  await phone.tap('Controlled Engineering');
  await phone.tap('Save 1 change');
  const [{ draft }] = saves(phone.asked);
  assert.deepEqual([draft.orchestratorMode, draft.controlledEngineering], ['organic', true]);
});

test('unsaved edits outlive the profile, the sheet and the conversation, and say so', async (t) => {
  const phone = await profilesPage(t, { sessions: 2 });
  await phone.open('work', 'Full delegation', 'Back to profiles');
  assert.match(textOf(listRows(phone.body())[1]), /^workdefaultunsaved/);
  await phone.tap('Close');
  assert.equal(phone.back(), undefined);
  assert.equal(phone.chip().getAttribute('aria-label'), 'Profiles. There are unsaved changes');
  assert.ok(hasClass(phone.chip(), 'warn'));
  await phone.enter('s2');
  assert.ok(hasClass(phone.chip(), 'warn'));
  await phone.open('workdefaultunsaved');
  assert.equal(phone.status(), 'The changes you hadn’t saved in “work” are back.');
  assert.ok(phone.button('Save 1 change'));
  assert.equal(saves(phone.asked).length, 0);
  await phone.tap('Save 1 change');
  await phone.tap('Close');
  assert.equal(phone.chip().getAttribute('aria-label'), 'Profiles');
});

test('a profile that changed elsewhere isn’t overwritten: the edits go on top of the latest, saved only when asked', async (t) => {
  let first = true;
  const phone = await profilesPage(t, { on: { save_profile: (params, shell) => {
    if (!params.draft.config || !first) return null;
    first = false;
    shell.profiles.work = { ...shell.profiles.work, mine: { model: SOL } };
    return answer({ ok: true, data: { profile: 'work', status: 'stale', notes: [{ level: 'warning', text: 'changed' }] } });
  } } });
  await phone.open('work', 'Orchestrator', 'Astra', 'Back to work', 'Save 1 change');
  assert.match(phone.status(), /^Not saved: “work” changed elsewhere.*save again\.$/);
  assert.equal(saves(phone.asked).length, 1, 'never by itself');
  assert.match(phone.says('Other agents'), /gpt-6\.2-sol/);
  await phone.tap('Save 1 change');
  const again = saves(phone.asked)[1];
  assert.deepEqual([again.base.config.mine, again.base.config.orchestrator.model], [{ model: SOL }, OPUS]);
  assert.deepEqual([again.draft.config.mine, again.draft.config.orchestrator.model], [{ model: SOL }, ASTRA]);
});

test('a save that didn’t happen, or may have, says so, keeps the edits and isn’t tried again', async (t) => {
  for (const [reply, said, offers] of [
    [() => answer({ ok: true, data: { status: 'not_saved', notes: [{ level: 'error', text: 'profiles.json is invalid.' }] } }), /^“work” wasn’t saved: profiles\.json is invalid\. Your changes are still here\.$/],
    [() => refusedWith('profile_apply_busy'), /^Not saved: Gentle Shell is applying a profile right now\./],
    [() => refusedWith('profiles_unavailable', 'Profiles owner unavailable for this session'), /^“work” wasn’t saved: Profiles owner unavailable for this session\. Your changes/],
    [() => answer({ error: 'no session s1' }), /^“work” wasn’t saved: no session s1\./],
    [() => answer({ error: 'save_profile takes no x' }, 400), /^“work” wasn’t saved: save_profile takes no x\./],
    [lostAnswer, /^The answer was lost, so it isn’t known whether “work” was saved\. Your changes are still here\./, 'Read it again'],
    [() => { throw new TypeError('offline'); }, /^The answer was lost/, 'Read it again'],
    [() => refusedWith('internal_error'), /^The answer was lost/, 'Read it again'],
    [() => answer({ ok: true, data: null }), /^The answer was lost/, 'Read it again'],
  ]) {
    await t.test('page', async (t) => {
      const phone = await profilesPage(t, { on: { save_profile: (params) => (params.draft.config ? reply() : null) } });
      await phone.open('work', 'Full delegation', 'Save 1 change');
      assert.match(phone.status(), said);
      assert.equal(saves(phone.asked).length, 1);
      assert.equal(phone.button('Full delegation').getAttribute('aria-pressed'), 'true');
      assert.ok(phone.button('Save 1 change'));
      assert.equal(Boolean(phone.button('Read it again')), Boolean(offers));
    });
  }
});

test('after a lost answer, reading the profile again says whether it was saved', async (t) => {
  for (const [saved, said] of [[true, /^“work” already has your changes\./], [false, /^“work” was read again and doesn’t have these changes\./]]) {
    await t.test('page', async (t) => {
      const phone = await profilesPage(t, { on: { save_profile: (params, shell) => {
        if (!params.draft.config) return null;
        if (saved) shell.profiles.work = params.draft.config;
        return lostAnswer();
      } } });
      await phone.open('work', 'Orchestrator', 'Astra', 'Back to work', 'Save 1 change', 'Read it again');
      assert.match(phone.status(), said);
      assert.equal(Boolean(phone.button('Save 1 change')), !saved);
      assert.equal(saves(phone.asked).length, 1);
    });
  }
});

test('unsaved edits of a profile deleted there are said, not dropped, until discarded', async (t) => {
  const phone = await profilesPage(t, { on: { save_profile: (params, shell) => {
    if (!params.draft.config) return null;
    delete shell.profiles.work;
    return answer({ ok: true, data: { status: 'stale', notes: [] } });
  } } });
  await phone.open('work', 'Full delegation', 'Save 1 change');
  assert.equal(phone.title(), 'Profiles on studio');
  assert.match(textOf(phone.body()), /“work” no longer exists on studio, so its unsaved changes can’t be saved\./);
  await phone.tap('Discard');
  assert.doesNotMatch(textOf(phone.body()), /no longer exists/);
});

test('saving the default says its confirmation is given on the computer, and never sends one', async (t) => {
  const phone = await profilesPage(t, { on: { save_profile: (params) => (params.draft.config
    ? answer({ ok: true, data: { status: 'saved', notes: [{ level: 'info', text: 'Saved "work". The global routing was not refreshed; Make default refreshes it.' }], confirmation: { title: 'Apply?', message: 'x', token: '9b07' } } }) : null) } });
  await phone.open('work', 'Full delegation', 'Save 1 change');
  assert.match(phone.status(), /^Saved “work”\. It is the default for new sessions.*make it the default again on studio: the phone can’t confirm that\.$/);
  assert.equal(phone.button('Save 1 change'), undefined);
  assert.ok(phone.asked.every(([, params]) => !('confirmation' in params)));
});

test('a profile is applied to the session only, and the chip follows', async (t) => {
  const phone = await profilesPage(t);
  await phone.open('workdefault', 'Use in this session');
  assert.deepEqual(asksOf(phone.asked, 'apply_profile'), [{ profile: 'work', mode: 'session' }]);
  assert.equal(phone.status(), 'Using “work” in this session on studio.');
  assert.equal(textOf(phone.chip()), 'work');
  assert.match(textOf(phone.body()), /On studio · In this session · Default for new sessions/);
  assert.ok(phone.button('Apply to this session again'), 'a save doesn’t reach a session that has it');
  for (const other of ['Make default', 'Delete', 'Export', 'Import', 'New profile', 'Rename', 'Duplicate']) assert.equal(phone.button(other), undefined);
});

test('an apply that didn’t happen, or may have, says so and isn’t tried again', async (t) => {
  for (const [reply, said] of [
    [() => answer({ ok: true, data: { status: 'not_applied', notes: [{ level: 'warning', text: 'No sign-in.' }] } }), '“work” wasn’t applied.No sign-in.'],
    [() => refusedWith('profile_apply_busy'), 'Not applied: Gentle Shell is applying a profile right now.'],
    [() => refusedWith('unknown_profile'), 'it no longer exists on studio.'],
    [() => refusedWith('profiles_unavailable', 'no owner'), '“work” wasn’t applied: no owner'],
    [lostAnswer, 'it isn’t known whether this session uses “work”. Nothing was tried again.'],
  ]) {
    await t.test('page', async (t) => {
      const phone = await profilesPage(t, { on: { apply_profile: reply } });
      await phone.open('workdefault', 'Use in this session');
      assert.ok(phone.status().includes(said), `${phone.status()} says ${said}`);
      assert.equal(asksOf(phone.asked, 'apply_profile').length, 1);
      assert.equal(textOf(phone.chip()), 'fable');
    });
  }
});

test('a Gentle Shell that can’t save lists and applies, and says to update it', async (t) => {
  const phone = await profilesPage(t, { on: { save_profile: () => refusedWith('unsupported_method') } });
  await phone.open('workdefault');
  assert.match(textOf(phone.body()), /Update Gentle Shell on studio to edit its profiles from the phone\./);
  for (const edits of ['All agents', 'Full delegation', 'Controlled Engineering']) assert.equal(phone.button(edits), undefined, edits);
  assert.match(textOf(phone.body()), /Orchestratorclaude-opus-5-6 · high/);
  assert.match(textOf(phone.body()), /Controlled Engineering is off/);
  await phone.tap('Use in this session');
  assert.equal(asksOf(phone.asked, 'apply_profile').length, 1);
  assert.equal(saves(phone.asked).length, 0, 'asking whether it can writes nothing');
});

test('when the profiles can’t be read the sheet names the machine and says why', async (t) => {
  const phone = await profilesPage(t, { on: { get_config: () => refusedWith('config_unavailable', 'no session') } });
  await phone.open();
  assert.equal(textOf(phone.body()), 'studio can’t show its profiles here: no sessionRead it again');
});

test('a machine with no profiles says so', async (t) => {
  const none = await profilesPage(t, { profiles: {} });
  await none.open();
  assert.match(textOf(none.body()), /^No profiles on studio yet\./);
});

test('models or agents that can’t be read leave the ones the profile has', async (t) => {
  await t.test('agents', async (t) => {
    const phone = await profilesPage(t, { on: { list_agent_definitions: lostAnswer } });
    await phone.open('workdefault');
    assert.match(textOf(phone.body()), /studio’s agents couldn’t be read/);
    assert.match(phone.says('Other agents'), /y · inherited effort/);
  });
  for (const models of [lostAnswer, () => answer({ success: false, error: 'no models' })]) {
    await t.test('models', async (t) => {
      const phone = await profilesPage(t, { models });
      await phone.open('workdefault', 'Orchestrator');
      assert.match(textOf(phone.body()), /studio’s models couldn’t be read, so only the ones in this profile are listed\./);
      assert.deepEqual(shownRows(phone.body()), ['leave untouched', 'claude-opus-5-6', 'gpt-6.2-sol', 'y']);
      await phone.tap('gpt-6.2-sol');
      await phone.tap('Back to work');
      await phone.tap('Save 1 change');
      assert.equal(saves(phone.asked)[0].draft.config.orchestrator.model, SOL);
    });
  }
});

// A request held until `finish`, as one still in flight; `reply` answers it then.
const held = (reply = () => null) => {
  let finish;
  const until = new Promise((resolve) => { finish = resolve; });
  return { finish, answer: async (...args) => { await until; return reply(...args); } };
};
const settled = async () => { for (let i = 0; i < 6; i += 1) await settle(); };
const heldSave = (reply) => {
  const save = held(reply);
  return { finish: save.finish, on: { save_profile: (params, shell) => (params.draft.config ? save.answer(params, shell) : null) } };
};

test('a save that ends after the sheet was opened again shows what was saved', async (t) => {
  let finish;
  const held = new Promise((resolve) => { finish = resolve; });
  const env = await profilesPage(t, { on: { save_profile: async (params) => { if (params.draft.config) await held; } } });
  await env.open('fable', 'Controlled Engineering');
  const saving = env.button('Save 1 change').click(); // not awaited: its answer is held
  await settle();
  await env.tap('Close');
  await env.open();
  finish();
  await saving;
  await settle();
  assert.doesNotMatch(env.says('fable'), /unsaved/, 'the list says it is saved');
  await env.tap('fable');
  assert.equal(env.button('Controlled Engineering').getAttribute('aria-checked'), 'true', 'the saved version, not the one read before');
});

test('a save that ends while the sheet is being read again isn’t hidden by the older read', async (t) => {
  const save = heldSave();
  const read = held();
  let reads = 0;
  const phone = await profilesPage(t, { on: { ...save.on, get_config: async (params, shell) => {
    const { active, profiles, workflow } = structuredClone({ active: shell.active, profiles: shell.profiles, workflow: shell.workflow });
    reads += 1;
    if (reads === 2) await read.answer();
    return answer({ ok: true, data: { status: 'ok', value: { active, profiles, workflow } } });
  } } });
  await phone.open('work', 'Orchestrator', 'Astra', 'Back to work');
  phone.button('Save 1 change').click();
  await settle();
  await phone.tap('Close');
  await phone.open();
  save.finish();
  await settled();
  read.finish();
  await settled();
  assert.match(phone.says('workdefault'), /gpt-6\.3-astra · high/);
});

test('Discard and Save leave the focus in the sheet', async (t) => {
  const env = await profilesPage(t);
  const focused = () => { for (let at = document.activeElement; at; at = at.parentNode) if (at === env.back()) return true; return false; };
  await env.open('fable', 'Controlled Engineering');
  for (const name of ['Discard', 'Save 1 change']) {
    if (name !== 'Discard') await env.tap('Controlled Engineering');
    env.button(name).focus();
    await env.tap(name);
    assert.ok(focused(), `after ${name}`);
  }
});

test('applying, reading again and discarding a deleted profile leave the focus on the sheet’s title', async (t) => {
  const phone = await profilesPage(t, { on: { save_profile: (params) => (params.draft.config ? lostAnswer() : null) } });
  const press = async (name) => {
    phone.button(name).focus();
    await phone.tap(name);
    assert.equal(document.activeElement?.tagName, 'H2', `after ${name}`);
    assert.ok(phone.back().contains(document.activeElement), `after ${name}`);
  };
  await phone.open('work');
  await press('Use in this session');
  await phone.tap('Full delegation');
  await phone.tap('Save 1 change');
  await press('Read it again');
  await phone.tap('Save 1 change');
  delete phone.shell.profiles.work;
  await press('Read it again');
  await press('Discard');
});

test('an effort or Fast tapped after the profile was read again changes only itself', async (t) => {
  for (const [pick, wanted] of [
    [['low'], { model: SOL, thinking: 'low' }],
    [['Fast'], { model: SOL, thinking: 'high', tier: 'fast' }],
  ]) {
    await t.test(pick[0], async (t) => {
      const save = heldSave((params, shell) => {
        shell.profiles.work = { ...shell.profiles.work, 'jd-fix-agent': { model: OPUS, thinking: 'xhigh' } };
        return answer({ ok: true, data: { status: 'stale', notes: [] } });
      });
      const phone = await profilesPage(t, { on: save.on });
      await phone.open('work', 'Orchestrator', 'Sol', 'Back to work');
      phone.button('Save 1 change').click();
      await settle();
      await phone.tap('Orchestrator'); // its page is drawn before the answer
      const drawn = phone.button(pick[0]);
      save.finish();
      await settled();
      await drawn.click(); // even the button drawn before it
      await phone.tap('Back to work');
      const config = () => saves(phone.asked).at(-1).draft.config;
      await phone.tap(textOf(byTag(phone.back(), 'BUTTON').find((b) => /^Save /.test(textOf(b)))));
      assert.deepEqual(config()['jd-fix-agent'], { model: OPUS, thinking: 'xhigh' }, 'what changed elsewhere stays');
      assert.deepEqual(config().orchestrator, wanted);
    });
  }
});

test('a job on screen shows the profile as it was read again', async (t) => {
  const save = heldSave((params, shell) => {
    shell.profiles.work = { ...shell.profiles.work, 'gentle-ai-explore': { model: SOL, thinking: 'low' } };
    return answer({ ok: true, data: { status: 'stale', notes: [] } });
  });
  const phone = await profilesPage(t, { on: save.on });
  await phone.open('work', 'Full delegation');
  phone.button('Save 1 change').click();
  await settle();
  await phone.tap('Explore');
  save.finish();
  await settled();
  assert.equal(phone.title(), 'Explore');
  assert.equal(phone.button('low').getAttribute('aria-pressed'), 'true');
  assert.equal(phone.button('Sol').getAttribute('aria-pressed'), 'true');
  await phone.tap('Back to work');
  assert.match(phone.status(), /^Not saved: “work” changed elsewhere/, 'and what came of the save is said on the way back');
});

test('a lost save that was written is said as saved when the sheet is opened again', async (t) => {
  const phone = await profilesPage(t, { on: { save_profile: (params, shell) => {
    if (!params.draft.config) return null;
    shell.profiles.work = structuredClone(params.draft.config);
    return lostAnswer();
  } } });
  await phone.open('work', 'Orchestrator', 'Astra', 'Back to work', 'Save 1 change', 'Close');
  await phone.open('workdefaultunsaved');
  assert.equal(phone.status(), '“work” already has your changes. There is nothing left to save.');
  assert.ok(phone.button('Use in this session'));
});

test('edits opened again go on top of what is saved now, also where only what the phone doesn’t know changed', async (t) => {
  const phone = await profilesPage(t);
  await phone.open('work', 'Orchestrator', 'Astra', 'Back to work', 'Close');
  phone.shell.profiles.work = structuredClone(phone.shell.profiles.work);
  phone.shell.profiles.work['gentle-ai-worker'].later = { kept: 2 };
  await phone.open('workdefaultunsaved');
  assert.equal(phone.status(), 'The changes you hadn’t saved in “work” are back.');
  await phone.tap('Save 1 change');
  const [{ base, draft }] = saves(phone.asked);
  assert.deepEqual([base.config['gentle-ai-worker'].later, draft.config['gentle-ai-worker'].later], [{ kept: 2 }, { kept: 2 }]);
  assert.equal(draft.config.orchestrator.model, ASTRA);
});

test('a store that can’t be read is no empty store: it says so, keeps the edits and offers to read it again', async (t) => {
  let status = 'ok';
  const store = (params, shell) => (status === 'ok' ? null : answer({ ok: true, data: { store: 'profiles', status, layers: [] } }));
  const phone = await profilesPage(t, { on: { get_config: store, save_profile: (params) => {
    if (!params.draft.config) return null;
    status = 'invalid';
    return answer({ ok: true, data: { status: 'stale', notes: [] } });
  } } });
  await phone.open('work', 'Full delegation', 'Save 1 change');
  assert.equal(phone.title(), 'work');
  assert.match(phone.status(), /the latest version couldn’t be read\. Your changes are still here\..*Gentle Shell there can’t read its profiles file \(profiles\.json\)\./);
  assert.ok(phone.button('Save 1 change'));
  await phone.tap('Close');
  await phone.open();
  assert.match(textOf(phone.body()), /^studio can’t show its profiles here: Gentle Shell there can’t read its profiles file \(profiles\.json\)\./);
  assert.doesNotMatch(textOf(phone.body()), /no longer exists|No profiles/);
  assert.equal(phone.button('Discard'), undefined);
  status = 'ok';
  phone.button('Read it again').focus();
  await phone.tap('Read it again');
  assert.ok(phone.back().contains(document.activeElement));
  await phone.tap('workdefaultunsaved');
  assert.equal(phone.button('Full delegation').getAttribute('aria-pressed'), 'true');
  assert.ok(phone.button('Save 1 change'));
});

test('a file with no profiles yet reads as none', async (t) => {
  const phone = await profilesPage(t, { on: { get_config: () => answer({ ok: true, data: { store: 'profiles', status: 'missing' } }) } });
  await phone.open();
  assert.match(textOf(phone.body()), /^No profiles on studio yet\./);
});

test('an apply that asks for a confirmation wasn’t done, and says what it asks and where to answer', async (t) => {
  const phone = await profilesPage(t, { on: { apply_profile: () => answer({ ok: true, data: { profile: 'work', mode: 'session', status: 'confirmation_required', confirmation: { title: 'Switch accounts?', message: 'It bills another plan.\nThis session restarts.', token: '9b07' } } }) } });
  await phone.open('workdefault', 'Use in this session');
  assert.deepEqual(byTag(ofClass(phone.back(), 'told')[0], 'P').map(textOf), [
    '“work” wasn’t applied: Gentle Shell asks for a confirmation the phone can’t give. Confirm it on studio.',
    'Switch accounts?', 'It bills another plan.', 'This session restarts.']);
  assert.equal(asksOf(phone.asked, 'apply_profile').length, 1);
  assert.ok(phone.asked.every(([, params]) => !('confirmation' in params)));
  assert.equal(textOf(phone.chip()), 'fable');
});

test('leaving a profile while it is applied offers no second apply, and its outcome waits', async (t) => {
  for (const leave of [['Back to profiles'], ['Close']]) {
    await t.test(leave[0], async (t) => {
      const apply = held(() => answer({ ok: true, data: { status: 'not_applied', notes: [{ level: 'warning', text: 'No sign-in.' }] } }));
      const phone = await profilesPage(t, { on: { apply_profile: apply.answer } });
      const open = async () => (leave[0] === 'Close' ? phone.open('workdefault') : phone.tap('workdefault'));
      await phone.open('workdefault');
      phone.button('Use in this session').click();
      await settle();
      await phone.tap(leave[0]);
      await open();
      assert.ok(phone.button('Applying…').hasAttribute('disabled'));
      await phone.tap(leave[0]);
      apply.finish();
      await settled();
      await open();
      assert.match(phone.status(), /“work” wasn’t applied\.No sign-in\./);
      assert.equal(asksOf(phone.asked, 'apply_profile').length, 1);
      await phone.tap('Back to profiles');
      await phone.tap('workdefault');
      assert.equal(phone.status(), '', 'said once');
    });
  }
});

test('an apply is of its session: another one can still use the profile, and isn’t told about it', async (t) => {
  const apply = held();
  const phone = await profilesPage(t, { sessions: 2, on: { apply_profile: apply.answer } });
  await phone.open('workdefault');
  phone.button('Use in this session').click();
  await settle();
  await phone.tap('Close');
  await phone.enter('s2');
  await phone.open('workdefault');
  assert.equal(phone.button('Use in this session').hasAttribute('disabled'), false);
  apply.finish();
  await settled();
  assert.equal(phone.status(), '');
  assert.ok(phone.button('Use in this session'), 'this session still uses its own');
});

test('what came of saving the default waits for whoever left before it ended', async (t) => {
  const save = heldSave(() => answer({ ok: true, data: { status: 'saved', notes: [], confirmation: { title: 'Apply?', message: 'x', token: '9b07' } } }));
  const phone = await profilesPage(t, { on: save.on });
  await phone.open('work', 'Full delegation');
  phone.button('Save 1 change').click();
  await settle();
  await phone.tap('Back to profiles');
  save.finish();
  await settled();
  await phone.tap('workdefault');
  assert.match(phone.status(), /^Saved “work”\. It is the default for new sessions/);
});

test('a profile’s name wraps beside the sheet’s buttons, however long', () => {
  assert.match(rule('.sheet header h2'), /min-width: 0/);
  assert.match(rule('.sheet header h2'), /overflow-wrap: anywhere/);
  assert.match(rule('.part .notice span'), /overflow-wrap: anywhere/, 'and so does what is said of a deleted profile');
});

// A profile whose lost save is being read again: `finish` ends that read, taken
// before anything that is saved meanwhile.
async function readingAgain(t) {
  const read = held();
  let lost = true;
  let reads = 0;
  const phone = await profilesPage(t, { on: {
    save_profile: (params) => {
      if (!params.draft.config || !lost) return null;
      lost = false;
      return lostAnswer();
    },
    get_config: async (params, shell) => {
      const value = structuredClone({ active: shell.active, profiles: shell.profiles, workflow: shell.workflow });
      reads += 1;
      if (reads === 2) await read.answer();
      return answer({ ok: true, data: { status: 'ok', value } });
    },
  } });
  await phone.open('work', 'Orchestrator', 'Astra', 'Back to work', 'Save 1 change');
  phone.button('Read it again').click();
  await settle();
  return { ...phone, finish: async () => { read.finish(); await settled(); } };
}

test('a profile being read again waits to be saved or discarded, also in a sheet opened meanwhile', async (t) => {
  const phone = await readingAgain(t);
  const waits = () => ['Discard', 'Save 1 change'].map((name) => phone.button(name).hasAttribute('disabled'));
  assert.deepEqual(waits(), [true, true]);
  await phone.tap('Close');
  await phone.open('workdefaultunsaved');
  assert.deepEqual(waits(), [true, true]);
  await phone.finish();
  assert.deepEqual(waits(), [false, false]);
  await phone.tap('Save 1 change');
  assert.equal(phone.status(), 'Saved “work”.');
});

test('a profile being read again waits to be applied when its lost save was written', async (t) => {
  const phone = await readingAgain(t);
  phone.shell.profiles.work = saves(phone.asked)[0].draft.config;
  await phone.tap('Close');
  await phone.open('workdefaultunsaved', 'Back to profiles', 'workdefault');
  assert.ok(phone.button('Use in this session').hasAttribute('disabled'));
  await phone.finish();
  assert.equal(phone.button('Use in this session').hasAttribute('disabled'), false);
});

test('a read older than another profile’s save doesn’t put its old values back', async (t) => {
  const phone = await readingAgain(t);
  await phone.tap('Back to profiles');
  await phone.tap('fablesession');
  for (const name of ['Orchestrator', 'Sol', 'Back to fable', 'Save 2 changes', 'Back to profiles']) await phone.tap(name);
  assert.match(phone.says('fablesession'), /gpt-6\.2-sol · high/);
  await phone.finish();
  assert.match(phone.says('fablesession'), /gpt-6\.2-sol · high/);
});

test('an apply that ends after its session was left and entered again reaches the conversation on screen', async (t) => {
  for (const [lang, reply, other] of [
    ['en-x-apply', () => answer({ ok: true, data: { status: 'applied', notes: [] } })],
    ['en-x-apply-lost', lostAnswer],
    ['en-x-apply-other', () => answer({ ok: true, data: { status: 'applied', notes: [] } }), true],
  ]) {
    await t.test(lang, async (t) => {
      const apply = held();
      const bound = { s1: 'fable', s2: 'fable' };
      const phone = await phoneViews(t, lang, async (path, request) => {
        if (path === 'api/command') return answer({ success: true, data: { models: [] } });
        const { method, params, session } = JSON.parse(request?.body || '{}');
        if (method === 'capabilities') return gentleShellSays();
        if (method === 'get_config') return answer({ ok: true, data: { status: 'ok', value: { active: 'fable', profiles: { fable: {}, work: {} } } } });
        if (method === 'get_profile_binding') return answer({ ok: true, data: { profile: bound[session] } });
        if (method === 'apply_profile') {
          await apply.answer();
          bound[session] = params.profile;
          return reply();
        }
        return answer({ ok: true, data: {} });
      });
      phone.sources[0].fire('machines', [studio(['s1', 's2'].map((id) => ({ id, state: 'idle', title: id, cwd: '/work/x' })))]);
      const enter = async (session) => {
        phone.go(`#/s/m/${session}`);
        phone.sources.at(-1).fire('snapshot', { messages: [], state: { isStreaming: false }, questions: [] });
        await settled();
      };
      const chip = () => ofClass(phone.root, 'cbar')[0].childNodes.find((b) => /^Profiles/.test(b.getAttribute('aria-label')));
      await enter('s1');
      await chip().click();
      await settled();
      const press = async (name) => {
        byTag(ofClass(phone.appEl, 'sheet-back')[0], 'BUTTON').find((b) => textOf(b).startsWith(name)).click();
        await settled();
      };
      await press('work');
      await press('Use in this session');
      phone.go('#/');
      await enter(other ? 's2' : 's1');
      assert.equal(textOf(chip()), 'fable');
      apply.finish();
      await settled();
      assert.equal(textOf(chip()), other ? 'fable' : 'work');
    });
  }
});

test('a profile read older than an apply doesn’t put the previous profile back on the chip', async (t) => {
  const old = held();
  let reads = 0;
  let uses = 'fable';
  const phone = await phoneViews(t, 'en-x-old-binding', async (path, request) => {
    if (path === 'api/command') return answer({ success: true, data: { models: [] } });
    const { method, params } = JSON.parse(request?.body || '{}');
    if (method === 'capabilities') return gentleShellSays();
    if (method === 'get_config') return answer({ ok: true, data: { status: 'ok', value: { active: 'fable', profiles: { fable: {}, work: {} } } } });
    if (method === 'get_profile_binding') {
      const profile = uses;
      reads += 1;
      if (reads === 1) await old.answer(); // the snapshot's own read
      return answer({ ok: true, data: { profile } });
    }
    if (method === 'apply_profile') {
      uses = params.profile;
      return answer({ ok: true, data: { status: 'applied', notes: [] } });
    }
    return answer({ ok: true, data: {} });
  });
  phone.sources[0].fire('machines', [studio([{ id: 's1', state: 'idle', title: 's1', cwd: '/work/x' }])]);
  phone.go('#/s/m/s1');
  phone.sources.at(-1).fire('snapshot', { messages: [], state: { isStreaming: false }, questions: [] });
  await settled();
  const chip = () => ofClass(phone.root, 'cbar')[0].childNodes.find((b) => /^Profiles/.test(b.getAttribute('aria-label')));
  await chip().click();
  await settled();
  for (const name of ['work', 'Use in this session']) {
    byTag(ofClass(phone.appEl, 'sheet-back')[0], 'BUTTON').find((b) => textOf(b).startsWith(name)).click();
    await settled();
  }
  assert.equal(textOf(chip()), 'work');
  old.finish();
  await settled();
  assert.equal(textOf(chip()), 'work');
});

test('a save that ends in another session of the machine clears its unsaved mark', async (t) => {
  const save = held();
  const phone = await phoneViews(t, 'en-x-save-other', async (path, request) => {
    if (path === 'api/command') return answer({ success: true, data: { models: [] } });
    const { method, params } = JSON.parse(request?.body || '{}');
    if (method === 'capabilities') return gentleShellSays();
    if (method === 'get_config') return answer({ ok: true, data: { status: 'ok', value: { active: 'fable', profiles: { fable: {} } } } });
    if (method === 'get_profile_binding') return answer({ ok: true, data: { profile: 'fable' } });
    if (method === 'list_agent_definitions') return answer({ ok: true, data: { agents: [] } });
    if (method === 'save_profile' && params.draft.config) {
      await save.answer();
      return answer({ ok: true, data: { status: 'saved', notes: [] } });
    }
    return answer({ ok: true, data: {} });
  });
  phone.sources[0].fire('machines', [studio(['s1', 's2'].map((id) => ({ id, state: 'idle', title: id, cwd: '/work/x' })))]);
  const enter = async (session) => {
    phone.go(`#/s/m/${session}`);
    phone.sources.at(-1).fire('snapshot', { messages: [], state: { isStreaming: false }, questions: [] });
    await settled();
  };
  const chip = () => ofClass(phone.root, 'cbar')[0].childNodes.find((b) => /^Profiles/.test(b.getAttribute('aria-label')));
  await enter('s1');
  const saved = chip().getAttribute('aria-label');
  await chip().click();
  await settled();
  for (const name of ['fable', 'Controlled Engineering', 'Save 1 change']) {
    byTag(ofClass(phone.appEl, 'sheet-back')[0], 'BUTTON').find((b) => textOf(b).startsWith(name)).click();
    await settled();
  }
  phone.go('#/');
  await enter('s2');
  assert.notEqual(chip().getAttribute('aria-label'), saved, 'still to be saved');
  save.finish();
  await settled();
  assert.equal(chip().getAttribute('aria-label'), saved);
});

test('while searching or with a maker chosen the groups can’t be folded, and offer no toggle', async (t) => {
  const phone = await profilesPage(t, { profiles: Object.fromEntries(['solo', ...Array.from({ length: 9 }, (_, i) => `bench-${i + 1}`)].map((name) => [name, { orchestrator: { model: name === 'solo' ? OPUS : ASTRA } }])), active: 'solo', binding: { kind: 'explicit', profile: 'solo' } });
  await phone.open();
  const heads = () => ofClass(phone.body(), 'shead').map((head) => [head.tagName, textOf(head), head.getAttribute('aria-expanded')]);
  assert.deepEqual(heads(), [['BUTTON', 'bench9', 'false']]);
  const field = searchField(phone.body());
  field.value = 'bench';
  await field.fire('input');
  assert.deepEqual(heads(), [['H3', 'bench9', null]]);
  field.value = '';
  await field.fire('input');
  await phone.tap('OpenAI 9');
  assert.deepEqual(heads(), [['H3', 'bench9', null]]);
  await phone.tap('OpenAI 9');
  assert.deepEqual(heads(), [['BUTTON', 'bench9', 'false']]);
});

// The stylesheet.
// `/resume` and `/reload` from the composer: `desktop` answers the session's
// Desktop requests, `restart` the restart; every POST is kept in `sent`.
const past = (id, extra = {}) => ({ id, firstMessage: `Talk ${id}`, modified: Date.now(), messageCount: 3, project: 'x', current: false, ...extra });
async function slashOf(t, { desktop = () => ({ ok: true, data: {} }), restart = () => answer({ ok: true }), entry = {} } = {}) {
  const sent = [];
  const env = page(t, [studio([{ id: 's1', state: 'idle', title: 'Work', cwd: '/work/x', ...entry }])], async (path, req) => {
    const body = JSON.parse(req.body);
    if (body.method === 'capabilities') return gentleShellSays();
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

test('a switch whose answer is lost opens no thought of the conversation it may have opened', async (t) => {
  const env = await slashOf(t, { desktop: (method) => {
    if (method === 'switch_session') throw new TypeError('network');
    return listing(past('b'));
  } });
  const says = async (text) => {
    env.streams().at(-1).fire('snapshot', { messages: [thinking(text)], state: {}, questions: [] });
    await settle();
  };
  await says('of this one');
  await thoughtRows(env.root)[0].click();
  assert.deepEqual(thoughtsOf(env.root), [['of this one', 'true']]);
  await env.submit('/resume');
  await byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
  await settle();
  await says('of another');
  assert.deepEqual(thoughtsOf(env.root), [['of another', 'false']]);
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

test('a conversation being resumed says so: in the sheet while it switches, then under the one it left', async (t) => {
  let finish;
  const env = await slashOf(t, { desktop: (method) => (method === 'list_sessions'
    ? listing(past('b'))
    : new Promise((resolve) => { finish = resolve; })) });
  const row = () => byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt'));
  const spins = () => [classed(row(), 'spin').length > 0, row().getAttribute('aria-busy')];
  const pick = async () => {
    row().click();
    await settle();
  };
  await env.submit('/resume');
  assert.deepEqual(spins(), [false, null]);
  await pick();
  assert.deepEqual(spins(), [true, 'true'], 'while it switches');
  assert.match(env.transcript(), /the first talk/);
  finish({ ok: true, data: { cancelled: true } });
  await settle();
  assert.deepEqual(spins(), [false, null], 'cancelled');
  assert.match(env.transcript(), /the first talk/, 'it stays open');

  await pick();
  finish({ ok: true, data: { id: 'b', changed: true } });
  await settle();
  await settle(); // and it is drawn
  const tx = classed(env.root, 'tx')[0];
  const waits = () => {
    assert.match(textOf(tx), /^the first talk.*Loading the conversation…$/s);
    assert.equal(classed(tx.childNodes.at(-1), 'spin').length, 1);
  };
  waits();
  const shown = tx.childNodes.at(-1);
  env.streams().at(-1).fire('record', { type: 'message_start', message: { role: 'user', content: 'left behind' } });
  await settle();
  waits();
  assert.equal(tx.childNodes.at(-1), shown, 'it spins on');
  await env.says('talk b');
  assert.match(env.transcript(), /talk b/);
  assert.doesNotMatch(env.transcript(), /Loading|the first talk/);
});

for (const [how, lose] of [
  ['its machine stopped', (env) => env.streams().at(-1).fire('ended', { reason: 'the machine stopped' })],
  ['its host no longer lists it', (env) => {
    app.state.machines = [studio([])];
    for (let i = 0; i < 9; i++) drop(env.streams().at(-1), 2);
  }],
]) {
  test(`a resumed conversation that never comes stops loading: ${how}`, async (t) => {
    const env = await slashOf(t, { desktop: switching });
    await switched(env);
    assert.match(env.transcript(), /Loading the conversation…/);
    lose(env);
    await settle();
    assert.doesNotMatch(env.transcript(), /Loading/);
    assert.match(env.transcript(), /the first talk/, 'what it last had');
    assert.equal(classed(env.root, 'ended')[0].hidden, false);
  });
}

test('a session that ends while it switches shows nothing loading once the switch is answered', async (t) => {
  let finish;
  const env = await slashOf(t, { desktop: (method) => (method === 'list_sessions'
    ? listing(past('b'))
    : new Promise((resolve) => { finish = resolve; })) });
  await env.submit('/resume');
  byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
  await settle();
  env.streams().at(-1).fire('ended', { reason: 'the machine stopped' });
  finish({ ok: true, data: { id: 'b', changed: true } });
  await settle();
  await settle(); // and it is drawn
  assert.doesNotMatch(env.transcript(), /Loading/);
  assert.match(env.transcript(), /the first talk/, 'what it last had');
  assert.equal(classed(env.root, 'ended')[0].hidden, false);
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

// A phone that slept or changed network keeps a connection that looks open and
// brings nothing: only the host's silence tells.
test('an open stream whose host goes silent gives way to a new one', (t) => {
  const { view, streams } = streamsOf(t);
  streams()[0].fire('alive', {});
  t.mock.timers.tick(20000);
  streams()[0].fire('record', {});
  t.mock.timers.tick(20000);
  assert.equal(streams().length, 1, 'anything it says shows that it is there');
  t.mock.timers.tick(5000);
  assert.equal(streams().length, 2);
  assert.equal(streams()[0].readyState, 2, 'the dead one is closed');
  streams()[1].fire('alive', {});
  view.leave();
  t.mock.timers.tick(60000);
  assert.equal(streams().length, 2);
});

// A long conversation takes its time on a slow network, and the page hears
// nothing until all of it came.
test('a conversation still on its way is not taken for silence', (t) => {
  const { streams } = streamsOf(t);
  streams()[0].fire('alive', {});
  t.mock.timers.tick(120000);
  assert.equal(streams().length, 1, 'cut, it would start over and never come');
  streams()[0].fire('record', {});
  t.mock.timers.tick(25000);
  assert.equal(streams().length, 2);
});

test('back in the foreground, the page asks the host again though its stream looks open', async (t) => {
  const { sources } = await phoneViews(t, 'en-x-dead');
  const hosts = () => sources.filter((s) => s.url === 'api/events');
  document.visibilityState = 'hidden';
  document.fire('visibilitychange');
  assert.equal(hosts().length, 1, 'hidden, it opens nothing');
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
  assert.deepEqual([...sheetCss.matchAll(/@keyframes (\w+)/g)].map((m) => m[1]).sort(), ['appear', 'breathe', 'fade', 'glow', 'pop', 'rise', 'shine', 'spin', 'travel']);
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

// ---------------------------------------------------------------------------
// The first tap on a control acts while a field is being edited on a touch
// screen (keepFieldOnTap). Seen on an iPhone: WebKit moved the focus on
// mousedown, the fit above the keyboard dropped, the composer or the sheet
// jumped and the click landed elsewhere, so the first tap only closed the
// keyboard.

// `closest` for the selectors the page asks: tag, .class, [attr] and [attr="value"].
function closestIn(selector) {
  const parts = selector.split(',').map((part) => part.trim().match(/^([a-z]*)((?:\.[\w-]+)*)(?:\[([\w-]+)(?:="([^"]*)")?\])?$/) ?? assert.fail(`unknown selector ${part}`));
  const matches = (n) => parts.some(([, tag, classes, attr, value]) => (!tag || n.tagName === tag.toUpperCase()) &&
    classes.split('.').filter(Boolean).every((cls) => hasClass(n, cls)) &&
    (!attr || (n.hasAttribute(attr) && (value === undefined || n.getAttribute(attr) === value))));
  for (let n = this; n; n = n.parent) if (n.tagName && matches(n)) return n;
  return null;
}

// Installs the rule on the page's document and returns a tap as a browser runs
// it: pointerdown, then mousedown, which moves the focus to what was pressed
// unless prevented, then the click.
// `coarse` (true or false) gives the document a window whose primary pointer
// is coarse or fine; left out, the document has no window.
function tapRule(t, { coarse } = {}) {
  t.mock.method(Dom.prototype, 'closest', closestIn);
  const on = {};
  const view = coarse === undefined ? {} : {
    defaultView: { matchMedia: (query) => ({ matches: query === '(pointer: coarse)' ? coarse : false }) },
  };
  app.keepFieldOnTap({
    addEventListener: (name, fn, capture) => {
      assert.equal(capture, true, `${name} listens in the capture phase`);
      (on[name] ||= []).push(fn);
    },
    get activeElement() { return document.activeElement; },
    ...view,
  });
  const fire = (name, extra) => {
    const event = { type: name, defaultPrevented: false, preventDefault() { this.defaultPrevented = true; }, ...extra };
    for (const fn of on[name] || []) fn(event);
    return event;
  };
  // `pointerType` is 'touch' when left out; null fires no pointerdown, and
  // undefined passed explicitly fires one with no pointerType.
  return async (target, ...given) => {
    const pointerType = given.length ? given[0] : 'touch';
    const control = target.closest('button, input, textarea, select, a[href]');
    let clicks = 0;
    control?.addEventListener('click', () => { clicks += 1; });
    if (pointerType !== null) fire('pointerdown', pointerType === undefined ? { target } : { target, pointerType });
    const down = fire('mousedown', { target });
    const early = clicks;
    if (!down.defaultPrevented && control) document.activeElement = control;
    const focus = document.activeElement;
    await control?.click();
    await settle();
    return { prevented: down.defaultPrevented, focus, early, clicks, control };
  };
}

// The composer's controls and the model sheet's, tapped with `pointerType`
// while the composer (or the sheet's search) is being typed in.
async function tapComposerAndModels(t, pointerType, expect) {
  const sent = [];
  const env = listSheet(t, async (path, request) => {
    if (path === 'api/command' && request?.method === 'POST') {
      const { command } = JSON.parse(request.body);
      sent.push(command);
      if (command.type === 'get_available_models') return answer({ data: { models: modelList } });
    }
    return answer({ ok: true, success: true, data: {} });
  });
  env.stream.fire('snapshot', { messages: [], state: { model: { id: 'opus-5.5', name: 'Opus 5.5', provider: 'anthropic' }, thinkingLevel: 'medium', isStreaming: false }, questions: [] });
  await settle();
  const tap = tapRule(t);
  const composer = classed(env.root, 'composer')[0];
  const field = byTag(composer, 'TEXTAREA')[0];
  const pill = (label) => ofClass(buttonNamed(env.root, label), 'pill')[0];
  for (const [name, target] of [
    ['Send', () => classed(composer, 'act')[0]],
    ['attach', () => byTag(classed(composer, 'attach')[0], 'SVG')[0]],
    ['effort chip', () => pill('Effort: medium. Change it')],
    ['model chip', () => pill('Model: Opus 5.5. Change it')],
  ]) {
    field.focus();
    const tapped = await tap(target(), pointerType);
    expect(name, tapped, field);
  }
  await settle();
  const body = () => sheetBodyOf(env);
  assert.equal(countLine(body()), '5 models', 'the model chip opened its sheet');
  const search = searchField(body());
  search.focus();
  await typed(body, 'gem');
  expect('search clear', await tap(byTag(clearField(body()), 'SVG')[0], pointerType), search);
  assert.equal(search.value, '', 'the search was cleared');
  search.focus();
  await typed(body, 'gpt-5');
  const row = byTag(listRows(body()).find((li) => rowName(li) === 'GPT-5.2'), 'B')[0];
  expect('model row', await tap(row, pointerType), search);
  assert.deepEqual(sent.filter((command) => command.type === 'set_model'), [{ type: 'set_model', provider: 'openai', modelId: 'gpt-5.2' }], 'the model is set once');
}

for (const pointerType of ['touch', 'pen']) {
  test(`with a field being edited, a ${pointerType} tap on a control acts once and the field keeps its focus`, async (t) => {
    await tapComposerAndModels(t, pointerType, (name, tapped, field) => {
      assert.equal(tapped.prevented, true, `${name}: the mousedown keeps the focus`);
      assert.equal(tapped.focus, field, `${name}: the field still has the focus when the click comes`);
      assert.equal(tapped.early, 0, `${name}: the rule clicks nothing itself`);
      assert.equal(tapped.clicks, 1, `${name}: the click runs once`);
    });
  });
}

test('a mouse click on a control moves the focus as before, even with a field being edited', async (t) => {
  await tapComposerAndModels(t, 'mouse', (name, tapped) => {
    assert.equal(tapped.prevented, false, name);
    assert.equal(tapped.focus, tapped.control, `${name}: the focus went to the control`);
    assert.equal(tapped.clicks, 1, name);
  });
});

// Taps injected by automation and assistive tools on Android Chrome arrive with
// pointerType '' (measured: the mousedown moved the focus to Send and the
// keyboard closed). An unknown pointer is a finger only where the primary
// pointer is coarse; a mouse never is, and touch and pen are on any screen.
test('a tap of unknown pointer type keeps the field only on a coarse primary pointer; a mouse never does', async (t) => {
  const { root } = conversationOf(t, { id: 'unknown', state: 'idle', title: 'Unknown', cwd: '/work/x' });
  const composer = classed(root, 'composer')[0];
  const field = byTag(composer, 'TEXTAREA')[0];
  const send = classed(composer, 'act')[0];
  for (const [name, coarse, pointerType, kept] of [
    ['"" on a coarse pointer', true, '', true],
    ['no pointerType on a coarse pointer', true, undefined, true],
    ['no pointerdown yet on a coarse pointer', true, null, true],
    ['"" on a fine pointer', false, '', false],
    ['no pointerdown yet on a fine pointer', false, null, false],
    ['"" with no window', undefined, '', false],
    ['mouse on a coarse pointer', true, 'mouse', false],
    ['touch on a fine pointer', false, 'touch', true],
    ['pen on a fine pointer', false, 'pen', true],
  ]) {
    const tap = tapRule(t, { coarse });
    field.focus();
    const tapped = await tap(send, pointerType);
    assert.equal(tapped.prevented, kept, `${name}: prevented`);
    assert.equal(tapped.focus, kept ? field : send, `${name}: focus`);
    assert.equal(tapped.clicks, 1, `${name}: the click runs once`);
  }
});

test('the New bot sheet’s Cancel and Create act on the first tap while its name is being typed', async (t) => {
  const posts = [];
  const env = openCreate(t, createRoute((body) => {
    posts.push(body);
    return answer({ machine: 'one', bot: { id: '0123456789abcdef', name: 'Notes', cwd: '/Users/me/work', instructions: 'Keep the notes tidy.' } });
  }));
  await settle();
  const tap = tapRule(t);
  await buttonNamed(env.root, 'New bot').click();
  const nameField = () => byTag(sheetOf(env), 'INPUT').find((el) => el.getAttribute('type') === 'text');
  nameField().focus();
  const cancel = await tap(byTag(sheetOf(env), 'BUTTON').find((b) => textOf(b) === 'Cancel'));
  assert.equal(cancel.prevented, true);
  assert.equal(cancel.clicks, 1);
  assert.equal(sheetOf(env), undefined, 'Cancel closed the sheet on the first tap');
  await buttonNamed(env.root, 'New bot').click();
  await chooseWork(env);
  const { field } = await fillText(env);
  field.focus();
  const create = buttonNamed(sheetOf(env), 'Create bot');
  const tapped = await tap(byTag(create, 'SPAN')[0]);
  assert.equal(tapped.prevented, true);
  assert.equal(tapped.focus, field);
  assert.equal(tapped.clicks, 1);
  await settle();
  assert.deepEqual(posts, [{ machine: 'one', name: 'Notes', cwd: '/Users/me/work', instructions: 'Keep the notes tidy.' }], 'one create');
  assert.equal(sheetOf(env), undefined, 'the sheet closes on the bot it made');
});

test('a tap on another field, with nothing being edited, or on transcript text is left to the browser', async (t) => {
  const { root } = conversationOf(t, { id: 'tap', state: 'idle', title: 'Tap', cwd: '/work/x' });
  const tap = tapRule(t);
  const composer = classed(root, 'composer')[0];
  const field = byTag(composer, 'TEXTAREA')[0];
  const send = classed(composer, 'act')[0];
  const make = (tag, attrs = {}) => {
    const el = new Dom(tag);
    for (const [name, value] of Object.entries(attrs)) el.setAttribute(name, value);
    return el;
  };
  // Another field, a select, and a field inside its label take the focus as before.
  const label = make('label');
  const labelled = make('input', { type: 'search' });
  label.append(labelled);
  for (const [name, other] of [['input', make('input', { type: 'text' })], ['textarea', make('textarea')], ['select', make('select')], ['labelled input', labelled]]) {
    field.focus();
    const tapped = await tap(other);
    assert.equal(tapped.prevented, false, name);
    assert.equal(tapped.focus, other, `${name} has the focus`);
  }
  // Nothing being edited: no focus, a button, a read-only field, a checkbox.
  const readOnly = make('input', { type: 'text' });
  readOnly.readOnly = true;
  const checkbox = make('input');
  checkbox.type = 'checkbox';
  for (const [name, focused] of [['nothing', null], ['a button', make('button')], ['a read-only field', readOnly], ['a checkbox', checkbox]]) {
    document.activeElement = focused;
    assert.equal((await tap(send)).prevented, false, name);
  }
  // Plain transcript text is no control: its tap still dismisses the keyboard.
  field.focus();
  field.blur = () => { document.activeElement = null; };
  const tx = classed(root, 'tx')[0];
  const text = make('p');
  tx.append(text);
  document.getSelection = () => ({ isCollapsed: true });
  assert.equal((await tap(text)).prevented, false);
  await tx.fire('click', { target: text });
  assert.equal(document.activeElement, null, 'the keyboard goes');
});

test('question cards give way when the conversation column runs short', () => {
  // Capped at 55dvh but rigid, they pushed the composer under the keyboard
  // (Android Chrome upright: 9 px; on its side most of it): they shrink and
  // scroll inside themselves instead.
  assert.match(rule('.asks'), /flex: 0 1 auto/);
  assert.match(rule('.asks'), /overflow-y: auto/);
});

// ---------------------------------------------------------------------------
// Files attached to a message

const MB = 1024 * 1024;
const doc = (name, size = 8, type = 'application/pdf') => ({ name, type, size });

// A conversation whose `save_file` is answered by `save(command, n)`; `sent` has every
// `save_file`, `prompt` and `steer`. A file reads as its name's bytes.
async function filesOf(t, { working = false, save = (x, n) => answer({ success: true, data: { path: `/up/${n}/${x.name}` } }), message = () => answer({ success: true }), machine } = {}) {
  app.useTexts(botCatalog);
  globalThis.FileReader = class { readAsDataURL(file) { this.result = `data:${file.type};base64,${btoa(file.name)}`; queueMicrotask(() => this.onload()); } };
  t.after(() => { delete globalThis.FileReader; });
  const entry = { id: 's1', state: working ? 'working' : 'idle', title: 'Work', cwd: '/work/x' };
  const env = conversationOf(t, entry, machine?.(entry));
  env.stream.fire('snapshot', { messages: [], state: { isStreaming: working }, questions: [] });
  await settle();
  const sent = [];
  let saves = 0;
  t.mock.method(globalThis, 'fetch', async (path, options) => {
    const { command } = JSON.parse(options.body);
    if (path !== 'api/command' || !['save_file', 'prompt', 'steer'].includes(command.type)) return answer({ success: true, data: {} });
    sent.push(command);
    return command.type === 'save_file' ? save(command, ++saves) : message(command);
  });
  const composer = classed(env.root, 'composer')[0];
  const field = byTag(composer, 'TEXTAREA')[0];
  const picker = byTag(env.root, 'INPUT').find((n) => n.getAttribute('type') === 'file');
  return {
    ...env, sent, field, picker,
    act: classed(env.root, 'act')[0],
    attach: async (...files) => {
      for (const fn of picker.listeners.change) fn({ target: { files, value: '' } });
      await settle();
    },
    submit: async (text = field.value) => {
      field.value = text;
      await composer.fire('submit');
      await settle();
    },
    attached: () => byTag(classed(env.root, 'thumbs')[0], 'LI').map(textOf),
    error: () => textOf(classed(composer, 'err')[0]),
  };
}
const saveOf = (name) => ({ type: 'save_file', name, data: btoa(name) });

test('any file is attached with its name, size and a remove button, and an image still travels as one', async (t) => {
  const { root, picker, attach, attached, submit, act, sent } = await filesOf(t, { working: true });
  assert.equal(picker.getAttribute('accept'), null, 'the clip takes any file');
  assert.equal(act.getAttribute('aria-label'), 'Stop the agent');
  // iOS and Android give many files no type, and some no name.
  await attach(doc('report.pdf', 1536), doc('data', 12, ''), doc('', 3 * MB, ''), { name: 'shot.png', type: 'image/png', size: 8 });
  assert.deepEqual(attached(), ['', 'report.pdf1.5 KB', 'data12 B', 'file3.0 MB']);
  assert.equal(act.getAttribute('aria-label'), 'Send to the running agent', 'a file is something to send');
  await buttonNamed(root, 'Remove file').click();
  await submit('look');
  assert.deepEqual(sent, [
    saveOf('report.pdf'),
    saveOf('data'),
    { type: 'steer', message: 'look\n\nAttached files:\n- /up/1/report.pdf\n- /up/2/data', images: [pic('image/png', btoa('shot.png'))] },
  ]);
  assert.deepEqual(attached(), []);
  assert.equal(act.getAttribute('aria-label'), 'Stop the agent');
});

test('pasted files are attached, and the text copied with one still pastes', async (t) => {
  const { field, attached } = await filesOf(t);
  const paste = async (text) => {
    let kept = true;
    await Promise.all(field.listeners.paste.map((fn) => fn({
      clipboardData: { items: [{ kind: 'string', type: 'text/plain' }, { kind: 'file', type: '', getAsFile: () => doc('notes.zip') }], getData: () => text },
      preventDefault() { kept = false; },
    })));
    await settle();
    return kept;
  };
  assert.equal(await paste(''), false);
  assert.equal(await paste('its text'), true);
  assert.deepEqual(attached(), ['notes.zip8 B', 'notes.zip8 B']);
});

// What was copied on the phone: each item's types; `refused` when it isn't let read.
function copied(t, ...items) {
  const read = async () => {
    if (items[0] === 'refused') throw new DOMException('no', 'NotAllowedError');
    return items.map((types) => ({ types, getType: async (type) => ({ name: '', type, size: 8 }) }));
  };
  Object.defineProperty(globalThis.navigator, 'clipboard', { configurable: true, value: { read } });
  const { navigator } = globalThis; // a page may come with its own
  t.after(() => { delete navigator.clipboard; });
  return (...others) => { items = others; };
}

test('a copied image is pasted by its button, and what can’t be is said', async (t) => {
  const copy = copied(t, ['text/html', 'image/png']);
  const { root, attached, error, submit, sent } = await filesOf(t);
  const press = async () => {
    await buttonNamed(root, 'Paste a copied image').click();
    await settle();
  };
  await press();
  assert.equal(attached().length, 1);
  await submit('look');
  assert.deepEqual(sent, [{ type: 'prompt', message: 'look', images: [pic('image/png', btoa(''))] }]);
  copy(['text/plain']);
  await press();
  assert.match(error(), /no copied image/);
  copy('refused');
  await press();
  assert.match(error(), /didn’t let/);
  assert.equal(attached().length, 0);
});

test('where the browser can’t read what was copied there is no paste button', async (t) => {
  const { root } = await filesOf(t);
  assert.equal(buttonNamed(root, 'Paste a copied image'), undefined);
});

test('a message takes up to 15 MB of files: one past it is refused by name and the others stay', async (t) => {
  const { attach, attached, error } = await filesOf(t);
  await attach(doc('a.mov', 10 * MB), doc('b.mov', 5 * MB + 1), doc('c.mov', 5 * MB), { name: 'big.gif', type: 'image/gif', size: MB });
  assert.deepEqual(attached(), ['', 'a.mov10.0 MB', 'c.mov5.0 MB']);
  assert.match(error(), /b\.mov.*15 MB/);
  assert.doesNotMatch(error(), /[ac]\.mov/);
});

test('files alone make a message of their block, and a command with a file is a message', async (t) => {
  const { attach, submit, sent } = await filesOf(t);
  await attach(doc('a.pdf'));
  await submit('');
  await attach(doc('b.pdf'));
  await submit('/reload');
  assert.deepEqual(sent.filter((x) => x.type !== 'save_file'), [
    { type: 'prompt', message: 'Attached files:\n- /up/1/a.pdf' },
    { type: 'prompt', message: '/reload\n\nAttached files:\n- /up/2/b.pdf' },
  ]);
});

test('files added to a queued message being edited join the ones it names', async (t) => {
  const { attach, submit, sent } = await filesOf(t);
  await attach(doc('b.pdf'));
  await submit('read\n\nAttached files:\n- C:\\up\\a.pdf');
  assert.equal(sent.at(-1).message, 'read\n\nAttached files:\n- C:\\up\\a.pdf\n- /up/1/b.pdf');
});

test('queued messages with files joined with others or a draft keep one block, at the end', async (t) => {
  const block = (...paths) => `Attached files:\n${paths.map((path) => `- ${path}`).join('\n')}`;
  const queue = [`one\n\n${block('/up/a.pdf')}`, block('/up/b.pdf')];
  const { root, stream, sent, field } = await queuedOf(t, { steering: queue }, (x) => (x.type === 'clear_queue' ? taken(queue) : answer({})));
  field.value = 'my draft';
  await buttonNamed(root, 'Edit queued message: one').click();
  await settle();
  assert.equal(field.value, `one\n\nmy draft\n\n${block('/up/a.pdf')}`);
  stream.fire('record', { type: 'queue_update', steering: queue, followUp: [] });
  await settle();
  await buttonNamed(root, 'Send now').click();
  await settle();
  assert.deepEqual(sent.at(-1), { type: 'prompt', message: `one\n\n${block('/up/a.pdf', '/up/b.pdf')}` });
});

test('a failed send keeps the text and the files, and the next one saves only what is missing', async (t) => {
  let broken = 'save';
  const { attach, submit, attached, field, error, sent } = await filesOf(t, {
    save: (x) => (broken === 'save' && x.name === 'b.pdf' ? answer({ success: false, error: 'the disk is full' }) : answer({ success: true, data: { path: `/up/${x.name}` } })),
    message: () => (broken === 'send' ? refusal('the agent said no') : answer({ success: true })),
  });
  await attach(doc('a.pdf'), doc('b.pdf'));
  const names = () => sent.splice(0).map((x) => x.name || x.type);
  await submit('look');
  assert.deepEqual(names(), ['a.pdf', 'b.pdf']);
  assert.equal(error(), 'the disk is full');
  broken = 'send';
  await submit();
  assert.deepEqual(names(), ['b.pdf', 'prompt']);
  assert.equal(error(), 'the agent said no');
  assert.equal(field.value, 'look');
  assert.deepEqual(attached(), ['a.pdf8 B', 'b.pdf8 B']);
  broken = '';
  await submit();
  assert.deepEqual(sent, [{ type: 'prompt', message: 'look\n\nAttached files:\n- /up/a.pdf\n- /up/b.pdf' }]);
  assert.deepEqual([field.value, error(), attached()], ['', '', []]);
});

test('files attached while a send is on its way stay for the next message, with a 15 MB of their own', async (t) => {
  const waiting = [];
  const { attach, submit, attached, error, sent, stream } = await filesOf(t, {
    working: true,
    save: (x) => new Promise((resolve) => { waiting.push(() => resolve(answer({ success: true, data: { path: `/up/${x.name}` } }))); }),
  });
  await attach(doc('a.mov', 10 * MB));
  const sending = submit('one');
  await settle();
  await attach(doc('b.mov', 10 * MB));
  assert.equal(error(), '');
  // The turn ended meanwhile: a steer would wait for one that isn't running.
  stream.fire('record', { type: 'agent_end', messages: [] });
  waiting.shift()();
  await sending;
  await settle();
  assert.deepEqual(sent.at(-1), { type: 'prompt', message: 'one\n\nAttached files:\n- /up/a.mov' });
  assert.deepEqual(attached(), ['b.mov10.0 MB']);
});

test('leaving the screen while its files are saved still sends the message, steering a turn that runs', async (t) => {
  let saved;
  const { attach, submit, sent, view } = await filesOf(t, {
    working: true,
    machine: (entry) => studio([{ ...entry, state: 'idle' }]),
    save: (x) => new Promise((resolve) => { saved = () => resolve(answer({ success: true, data: { path: `/up/${x.name}` } })); }),
  });
  await attach(doc('a.mov'));
  const sending = submit('one');
  await settle();
  view.leave();
  saved();
  await sending;
  // Nobody tells a page that left whether a turn runs: Pi decides.
  assert.deepEqual(sent.at(-1), { type: 'prompt', streamingBehavior: 'steer', message: 'one\n\nAttached files:\n- /up/a.mov' });
});

test('a file removed while the message is on its way is not in it, and those left say they are being sent', async (t) => {
  const waiting = [];
  const { root, attach, submit, attached, sent } = await filesOf(t, {
    save: (x) => new Promise((resolve) => { waiting.push(() => resolve(answer({ success: true, data: { path: `/up/${x.name}` } }))); }),
  });
  await attach(doc('a.pdf'), doc('b.pdf'), doc('c.pdf'));
  const sending = submit('look');
  await settle();
  assert.deepEqual(attached(), ['a.pdfSending…', 'b.pdfSending…', 'c.pdfSending…']);
  await buttonNamed(root, 'Remove a.pdf').click();
  await buttonNamed(root, 'Remove b.pdf').click();
  waiting.shift()();
  await settle();
  waiting.shift()();
  await sending;
  await settle();
  assert.deepEqual(sent.map((x) => x.name || x.message), ['a.pdf', 'c.pdf', 'look\n\nAttached files:\n- /up/c.pdf']);
});

test('a file removed while it was being saved does not stop the message when that fails', async (t) => {
  let fail;
  const { root, attach, submit, sent, error } = await filesOf(t, { save: () => new Promise((resolve) => { fail = () => resolve(refusal('the disk is full')); }) });
  await attach(doc('a.pdf'));
  const sending = submit('look');
  await settle();
  await buttonNamed(root, 'Remove a.pdf').click();
  fail();
  await sending;
  await settle();
  assert.deepEqual(sent.at(-1), { type: 'prompt', message: 'look' });
  assert.equal(error(), '');
});

test('a message refused after leaving waits for the next visit with the files it had saved', async (t) => {
  let refuse;
  const { root, view, attach, submit } = await filesOf(t, { message: () => new Promise((resolve) => { refuse = () => resolve(refusal('no')); }) });
  await attach(doc('a.pdf'));
  const sending = submit('look');
  await settle();
  view.leave();
  refuse();
  await sending;
  await settle();
  const visit = app.conversation('m', 's1');
  const { value } = byTag(classed(root, 'composer')[0], 'TEXTAREA')[0];
  visit.leave();
  assert.equal(value, 'look\n\nAttached files:\n- /up/1/a.pdf');
});

test('files already saved wait with the text when a send fails after leaving, without one removed', async (t) => {
  let fail;
  const { root, view, attach, submit } = await filesOf(t, {
    save: (x) => (x.name === 'c.pdf' ? new Promise((resolve) => { fail = () => resolve(refusal('no')); }) : answer({ success: true, data: { path: `/up/${x.name}` } })),
  });
  await attach(doc('a.pdf'), doc('b.pdf'), doc('c.pdf'));
  const sending = submit('look');
  await settle();
  await buttonNamed(root, 'Remove a.pdf').click();
  view.leave();
  assert.equal(app.state.unsent.size, 0, 'on its way');
  fail();
  await sending;
  await settle();
  assert.deepEqual(app.state.unsent.get('m\ns1'), ['look\n\nAttached files:\n- /up/b.pdf']);
});

test('files saved for a message that was refused wait with its text when the screen is left later', async (t) => {
  const { root, view, attach, submit } = await filesOf(t, { message: () => refusal('no') });
  await attach(doc('a.pdf'));
  await submit('look');
  view.leave();
  const visit = app.conversation('m', 's1');
  const { value } = byTag(classed(root, 'composer')[0], 'TEXTAREA')[0];
  visit.leave();
  assert.equal(value, 'look\n\nAttached files:\n- /up/1/a.pdf');
});

test('a message left with nothing once its files are removed is not sent', async (t) => {
  let saved;
  const { root, attach, submit, sent } = await filesOf(t, { save: () => new Promise((resolve) => { saved = () => resolve(answer({ success: true, data: { path: '/up/a' } })); }) });
  await attach(doc('a.pdf'));
  const sending = submit('');
  await settle();
  await buttonNamed(root, 'Remove a.pdf').click();
  saved();
  await sending;
  await settle();
  assert.deepEqual(sent.map((x) => x.type), ['save_file']);
});

test('attaching more while a send fails keeps the reason it failed', async (t) => {
  let fail;
  const { attach, submit, error } = await filesOf(t, { save: () => new Promise((resolve) => { fail = () => resolve(refusal('the disk is full')); }) });
  await attach(doc('a.pdf'));
  const sending = submit('look');
  await settle();
  let read;
  globalThis.FileReader = class { readAsDataURL() { this.result = 'data:image/png;base64,AA=='; read = () => this.onload(); } };
  await attach({ name: 'p.png', type: 'image/png', size: 8 });
  fail();
  await sending;
  await settle();
  read();
  await settle();
  assert.equal(error(), 'the disk is full');
});

test('the files of a send that failed and those added meanwhile are not sent together past 15 MB', async (t) => {
  let fail;
  const { attach, submit, attached, error, sent } = await filesOf(t, { save: () => new Promise((resolve) => { fail = () => resolve(refusal('no')); }) });
  await attach(doc('a.mov', 10 * MB));
  const sending = submit('one');
  await settle();
  await attach(doc('b.mov', 10 * MB));
  fail();
  await sending;
  await settle();
  sent.length = 0;
  await submit();
  assert.deepEqual(sent, []);
  assert.match(error(), /b\.mov.*15 MB/);
  assert.equal(attached().length, 2);
});

test('a machine whose server is too old to take files says to update it', async (t) => {
  const { attach, submit, attached, error, field } = await filesOf(t, { save: () => answer({ type: 'response', success: false, error: 'Unknown command: save_file' }) });
  await attach(doc('a.pdf'));
  await submit('look');
  assert.match(error(), /Update .*server/);
  assert.doesNotMatch(error(), /Unknown command/);
  assert.deepEqual([field.value, attached()], ['look', ['a.pdf8 B']]);
});

test('a sent message shows its text and the names of its files, each with its whole path', async (t) => {
  const env = await filesOf(t);
  const { root, stream } = env;
  const note = '[Image: original 4000x3000, displayed at 2000x1500. Multiply coordinates by 2.00 to map to original image.]';
  const block = 'Attached files:\n- /up/s1/a b.pdf\n- C:\\up\\s1\\c.txt\n- src/main.rs';
  const shown = async (content) => {
    stream.fire('snapshot', { messages: [{ role: 'user', content }], state: { isStreaming: false }, questions: [] });
    await settle();
    const prompt = classed(root, 'prompt-body')[0];
    return [prompt.children[0].textContent, classed(prompt, 'sent-file').map(textOf)];
  };
  const names = ['a b.pdf', 'c.txt', 'main.rs'];
  assert.deepEqual(await shown(`look\n\n${block}`), ['look', names]);
  assert.deepEqual(await shown(block), ['', names]);
  // The desktop marks a file it copied to this machine: that isn't in its name.
  const marked = 'Attached files:\n- /up/s1/a b.pdf (on studio)\n- C:\\up\\s1\\c.txt (on the pc)\n- docs/plan (on hold)';
  assert.deepEqual(await shown(marked), ['', ['a b.pdf', 'c.txt', 'plan (on hold)']]);
  assert.deepEqual(await shown([{ type: 'text', text: `look\n\n${block}\n${note}` }, pic()]), ['look', names]);
  // Only a block of its own, at the end, is one.
  for (const text of ['look\nAttached files:\n- a', 'Attached files:\n- a\n\nand then', 'Attached files:', `look\n${note}`]) {
    assert.deepEqual(await shown(text), [text, []]);
  }
  await shown(block);
  const second = classed(root, 'sent-file')[1];
  assert.equal(second.getAttribute('title'), 'C:\\up\\s1\\c.txt');
  await second.click();
  assert.match(textOf(sheetBodyOf(env)), /C:\\up\\s1\\c\.txt/);
});

test('a queued message of files alone is listed by their names', async (t) => {
  const { rows } = await queuedOf(t, { steering: ['Attached files:\n- /up/a.pdf\n- /up/b.pdf'] });
  assert.deepEqual(rows(), ['a.pdf, b.pdfEdit']);
});

// The Command center. The host says each session's state, number and names,
// and each machine's cards and folds (`center`): these say them by hand.
const asks = (id, number, question, extra = {}) => ({ id, state: 'waiting', title: `Talk ${id}`, cwd: `/w/${id}`,
  question: question && { method: 'select', title: `Which for ${id}?`, options: ['Red', 'Blue'], asked: Date.now() - 300000, here: true, ...question },
  center: { state: 'needs_you', project: `proj-${id}`, number }, ...extra });
const doing = (id, state, extra = {}) => ({ id, state: 'idle', title: `Talk ${id}`, cwd: `/w/${id}`, center: { state, project: `proj-${id}` }, ...extra });
const boxed = (sessions, extra = {}) => studio(sessions, { sessionsKnown: true, ...extra, center: { place: 0, name: extra.name || 'studio',
  cards: sessions.filter((x) => !['idle', 'asleep', 'unknown'].includes(x.center.state)).map((x) => x.id),
  folded: ['idle', 'asleep', 'unknown'].map((state) => ({ state, sessions: sessions.filter((x) => x.center.state === state).map((x) => x.id) }))
    .filter((group) => group.sessions.length), ...extra.center } });

function centerOf(t, machines, route) {
  const posts = [];
  const reads = []; // the sessions whose details were asked for
  const details = {};
  const env = page(t, machines, async (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [] });
    if (path.startsWith('api/session-details?')) {
      const { searchParams } = new URL(path, 'https://phone.invalid/');
      const asked = [searchParams.get('session'), searchParams.get('subagent')].filter(Boolean).join('/');
      reads.push(asked);
      return answer(details[asked] ?? {});
    }
    const body = JSON.parse(options.body);
    posts.push([path, body]);
    return (await route?.(path, body)) ?? answer({ ok: true, success: true, session: 'fresh' });
  });
  t.mock.method(globalThis, 'setInterval', () => 0);
  const view = app.center();
  env.leaves.push(() => view.leave());
  const [main] = byTag(env.root, 'MAIN');
  let at = 0;
  const down = (after = 1000) => { at += after; return main.fire('pointerdown', { timeStamp: at }); };
  return { ...env, view, posts, reads, details, down,
    feed(...list) { app.state.machines = list; view.machines(); },
    async tap(name, after) {
      const button = typeof name === 'string' ? buttonNamed(env.root, name) : name;
      assert.ok(button, `${name} is there`);
      await down(after);
      if (!button.disabled) await button.click();
      await settled();
    },
    async write(text) {
      const [field] = byTag(env.root, 'TEXTAREA');
      field.value = text;
      await field.fire('input');
    },
    field: () => byTag(env.root, 'TEXTAREA')[0],
    queue: () => classed(env.root, 'center-ask'),
    row: (id) => classed(env.root, 'center-row').find((row) => row.dataset?.key === `row-m\n${id}` || row.getAttribute('data-key') === `row-m\n${id}`),
    panel: () => classed(env.root, 'center-panel')[0],
    said: () => textOf(classed(env.root, 'center-note')[0]),
  };
}
const answersOf = (posts) => posts.filter(([path]) => path === 'api/answer').map(([, body]) => body);

test('Command center: who needs you is listed in the host’s order, answered there, and the next one follows', async (t) => {
  const c = centerOf(t, [boxed([asks('b', 2, { id: 'qb' }), doing('w', 'working'), asks('a', 1, { id: 'qa' })])]);
  assert.match(textOf(c.root), /2 for you/);
  assert.equal(classed(byTag(c.root, 'NAV')[0], 'ct')[0].textContent, '2', 'the tab counts them');
  assert.deepEqual(c.queue().map((row) => row.textContent.includes('Which for a?')), [true, false]);
  for (const text of ['Talk a', 'proj-a', 'studio', '5m']) assert.ok(c.queue()[0].textContent.includes(text), text);
  await c.tap(c.queue()[0]);
  assert.match(textOf(c.panel()), /Which for a\?/);
  await c.tap('Blue');
  assert.deepEqual(c.posts, [['api/answer', { machine: 'm', session: 'a', id: 'qa', value: 'Blue' }]]);
  c.feed(boxed([asks('b', 1, { id: 'qb' }), doing('w', 'working'), doing('a', 'working')]));
  assert.match(textOf(c.panel()), /Which for b\?/, 'the next one opens');
  await c.tap('Red');
  c.feed(boxed([doing('b', 'working'), doing('w', 'working'), doing('a', 'working')]));
  assert.equal(c.panel().hidden, true);
  assert.match(textOf(c.root), /Nobody needs you/);
});

test('Command center: a card the phone knows is in its language, and one it doesn’t know as it came', async (t) => {
  const [title, options, heading, labels] = KNOWN_CARDS[0];
  const [other, others] = UNKNOWN_CARDS[1];
  const c = centerOf(t, [boxed([asks('a', 1, { id: 'qa', title, options }), asks('b', 2, { id: 'qb', title: other, options: others })])]);
  app.useTexts(spanish, botCatalog);
  c.feed(boxed([asks('a', 1, { id: 'qa', title, options, asked: 1 }), asks('b', 2, { id: 'qb', title: other, options: others, asked: 1 })]));
  assert.deepEqual(c.queue().map((row) => textOf(classed(row, 'ct')[0])), [heading, other]);
  await c.tap(c.queue()[0]);
  assert.equal(textOf(classed(c.panel(), 'q')[0]), heading);
  assert.deepEqual(choicesOf(c.panel()).map(textOf), labels);
  await c.tap(labels[1]);
  c.feed(boxed([asks('b', 1, { id: 'qb', title: other, options: others }), doing('a', 'working')]));
  assert.equal(textOf(classed(c.panel(), 'q')[0]), other);
  assert.deepEqual(choicesOf(c.panel()).map(textOf), others);
  await c.tap(others[0]);
  assert.deepEqual(answersOf(c.posts).map(({ id, value }) => [id, value]), [['qa', options[1]], ['qb', others[0]]]);
});

test('Command center: a phone in Spanish reads the cards from the catalogs its page came with', async (t) => {
  const { root, sources } = await phoneViews(t, 'es-AR-x-cards');
  const [title, options, heading] = KNOWN_CARDS[0];
  sources[0].fire('machines', [boxed([asks('a', 1, { id: 'qa', title, options })])]);
  assert.equal(classed(classed(root, 'center-ask')[0], 'ct')[0].textContent, heading);
});

test('Command center: a press answers only the question on screen when it began, never as the next tap of a series', async (t) => {
  const c = centerOf(t, [boxed([asks('a', 1, { id: 'q1' })])]);
  await c.tap(c.queue()[0]);
  await c.down();
  c.feed(boxed([asks('a', 1, { id: 'q2' })]));
  await buttonNamed(c.root, 'Red').click();
  await settled();
  assert.deepEqual(c.posts, [], 'it began on q1');
  await c.tap('Red', 200);
  assert.deepEqual(c.posts, [], 'the second tap of a series');
  await c.tap('Red');
  assert.deepEqual(answersOf(c.posts).map(({ id }) => id), ['q2']);
});

test('Command center: writing between two quick taps ends their series', async (t) => {
  const c = centerOf(t, [boxed([doing('w', 'working')])]);
  await c.tap(c.row('w'));
  await c.write('go on');
  await c.tap('Send', 200);
  assert.deepEqual(c.posts.map(([path]) => path), ['api/command']);
});

test('Command center: a held key answers once', async (t) => {
  const c = centerOf(t, [boxed([asks('a', 1, { id: 'q1' })])]);
  await c.tap(c.queue()[0]);
  const [main] = byTag(c.root, 'MAIN');
  await main.fire('keydown', { key: 'Enter', timeStamp: 1 });
  await buttonNamed(c.root, 'Red').click();
  await settled();
  c.feed(boxed([asks('a', 1, { id: 'q2' })]));
  await main.fire('keydown', { key: 'Enter', repeat: true, timeStamp: 2 });
  await buttonNamed(c.root, 'Red').click();
  await settled();
  assert.deepEqual(answersOf(c.posts).map(({ id }) => id), ['q1']);
});

const OWN = 'Type something.';
test('Command center: own words go through the option that asks for them, and only to the field it opens', async (t) => {
  const list = { id: 'q1', options: ['Red', OWN], own: OWN };
  const c = centerOf(t, [boxed([asks('a', 1, list), asks('b', 2, { id: 'qb' })])]);
  await c.tap(c.queue()[0]);
  assert.equal(buttonNamed(c.root, OWN), undefined, 'the input stands for it');
  await c.write('Green, please');
  await c.tap('Answer');
  assert.deepEqual(answersOf(c.posts).map(({ value }) => value), [OWN]);
  c.feed(boxed([doing('a', 'working'), asks('b', 1, { id: 'qb' })]));
  assert.match(textOf(c.panel()), /Talk a/, 'it waits there');
  c.feed(boxed([asks('b', 1, { id: 'qb' }), asks('a', 2, { id: 'q2', method: 'input', title: 'Which for a?', options: undefined })]));
  await settled();
  assert.deepEqual(answersOf(c.posts).at(-1), { machine: 'm', session: 'a', id: 'q2', value: 'Green, please' });
  assert.equal(c.field().value, '');
});

test('Command center: own words nobody asks for stay written', async (t) => {
  const list = { id: 'q1', options: ['Red', OWN], own: OWN };
  const c = centerOf(t, [boxed([asks('a', 1, list)])]);
  await c.tap(c.queue()[0]);
  await c.write('Green');
  await c.tap('Answer');
  c.feed(boxed([asks('a', 1, { id: 'q9', title: 'Something else?' })]));
  await settled();
  assert.equal(answersOf(c.posts).length, 1);
  assert.equal(c.field().value, 'Green');
  assert.match(c.said(), /weren’t sent/);
});

test('Command center: a refused answer says why and closes nothing', async (t) => {
  const c = centerOf(t, [boxed([asks('a', 1, { id: 'q1', method: 'input', options: undefined })])],
    () => answer({ error: 'that question was already answered, or it expired' }));
  await c.tap(c.queue()[0]);
  await c.write('Mine');
  await c.tap('Answer');
  assert.match(textOf(c.panel()), /already answered, or it expired/);
  assert.equal(c.field().value, 'Mine');
});

test('Command center: what can’t be answered whole there, or an older server doesn’t say, is offered as Open session', async (t) => {
  const c = centerOf(t, [boxed([asks('a', 1, { id: 'q1', options: ['[ ] Red', 'Done'], here: false }), asks('old', 2, null)])]);
  for (const [at, says] of [[0, /Which for a\?/], [1, /doesn’t say what it asks/]]) {
    await c.tap(c.queue()[at]);
    assert.match(textOf(c.panel()), says);
    assert.equal(buttonNamed(c.root, 'Done'), undefined);
    await c.write('words');
    await c.tap('Send');
    assert.ok(byTag(c.panel(), 'A').some((a) => textOf(a) === 'Open session' && a.getAttribute('href').startsWith('#/s/m/')));
  }
  assert.deepEqual(c.posts, []);
});

// A list that takes several, as the host says it: what is `on`, then what ends it.
const KEEP = ['Text', 'Files', 'Links'];
const several = (id, on, extra = {}) => ({ id, title: 'Keep: What?', own: OWN,
  options: [...KEEP.map((label) => `[${on.includes(label) ? 'x' : ' '}] ${label}`), 'Done', OWN],
  marks: [...KEEP.map((label) => ({ on: on.includes(label), label })), null, null], ...extra });
const boxes = (c) => all(c.panel()).filter((n) => n.getAttribute?.('role') === 'checkbox').map((n) => [textOf(n), n.getAttribute('aria-checked')]);
const box = (c, label) => all(c.panel()).find((n) => n.getAttribute?.('role') === 'checkbox' && textOf(n) === label);

test('Command center: several options are marked there and go once, with what ends the list', async (t) => {
  const c = centerOf(t, [boxed([asks('a', 1, several('r1', ['Text']))])]);
  await c.tap(c.queue()[0]);
  assert.deepEqual(boxes(c), [['Text', 'true'], ['Files', 'false'], ['Links', 'false']]);
  // As fast as they are tapped, once the panel is open.
  for (const [label, after] of [['Text', 1000], ['Files', 100], ['Links', 100]]) await c.tap(box(c, label), after);
  assert.deepEqual(boxes(c).map(([, on]) => on), ['false', 'true', 'true']);
  assert.deepEqual(c.posts, [], 'nothing goes until it is sent');
  await c.tap('Done', 100);
  // One round at a time: unmarked first, as all of them marked would end it.
  assert.deepEqual(answersOf(c.posts), [{ machine: 'm', session: 'a', id: 'r1', value: '[x] Text' }]);
  await c.tap('Done');
  await c.tap(box(c, 'Links'));
  c.feed(boxed([asks('a', 1, several('r1', ['Text']))]));
  c.feed(boxed([doing('a', 'working')]));
  await settled();
  assert.equal(c.posts.length, 1, 'neither a press nor the same list sends anything more');
  c.feed(boxed([asks('a', 1, several('r2', []))]));
  await settled();
  c.feed(boxed([asks('a', 1, several('r3', ['Files']))]));
  await settled();
  c.feed(boxed([asks('a', 1, several('r4', ['Files', 'Links']))]));
  await settled();
  assert.deepEqual(answersOf(c.posts).map(({ id, value }) => [id, value]),
    [['r1', '[x] Text'], ['r2', '[ ] Files'], ['r3', '[ ] Links'], ['r4', 'Done']]);
  // The next question of the same call is answered there too.
  c.feed(boxed([asks('a', 1, { id: 'next' })]));
  await c.tap('Red');
  assert.deepEqual(answersOf(c.posts).slice(4), [{ machine: 'm', session: 'a', id: 'next', value: 'Red' }]);
});

test('Command center: the rest of a list isn’t sent to one that changed, nor after a refusal', async (t) => {
  let refuse = false;
  const c = centerOf(t, [boxed([asks('a', 1, several('r1', []))])], () => (refuse ? answer({ error: 'that question was already answered, or it expired' }) : null));
  await c.tap(c.queue()[0]);
  await c.tap(box(c, 'Files'));
  await c.tap('Done');
  c.feed(boxed([asks('a', 1, several('r2', ['Links']))]));
  await settled();
  assert.deepEqual(answersOf(c.posts).map(({ id }) => id), ['r1'], 'someone else marked another');
  assert.deepEqual(boxes(c).map(([, on]) => on), ['false', 'false', 'true']);
  refuse = true;
  await c.tap(box(c, 'Files'));
  await c.tap('Done');
  assert.match(textOf(c.panel()), /already answered, or it expired/);
  c.feed(boxed([asks('a', 1, several('r3', ['Files', 'Links']))]));
  await settled();
  assert.deepEqual(answersOf(c.posts).map(({ id }) => id), ['r1', 'r2']);
});

test('Command center: own words go with what is marked', async (t) => {
  const c = centerOf(t, [boxed([asks('a', 1, several('r1', []))])]);
  await c.tap(c.queue()[0]);
  await c.tap(box(c, 'Files'));
  await c.write('and the logs');
  await c.tap('Answer');
  c.feed(boxed([asks('a', 1, several('r2', ['Files']))]));
  await settled();
  c.feed(boxed([asks('a', 1, { id: 'w', method: 'input', title: 'Keep: What?', options: undefined })]));
  await settled();
  assert.deepEqual(answersOf(c.posts).map(({ id, value }) => [id, value]), [['r1', '[ ] Files'], ['r2', OWN], ['w', 'and the logs']]);
  assert.equal(c.field().value, '');
});

{
  const long = 'Read this before the review runs. '.repeat(60).trim();
  const cut = { options: undefined, cut: true, here: false };
  for (const [method, listed, dialog, does, payload] of [
    ['select', cut, { title: long, options: ['Run it', 'Not now'] }, (c) => c.tap('Run it'), { value: 'Run it' }],
    ['confirm', cut, { title: 'Go?', message: long }, (c) => c.tap('Approve'), { confirmed: true }],
    ['editor', { options: undefined, here: false }, { title: 'Edit it', prefill: 'one\ntwo' }, async (c) => {
      const [form] = byTag(c.panel(), 'FORM');
      const [field] = byTag(form, 'TEXTAREA');
      assert.equal(field.textContent, 'one\ntwo');
      field.value = 'one';
      await field.fire('input');
      c.feed(...app.state.machines);
      assert.equal(byTag(c.panel(), 'TEXTAREA')[0], field, 'the field stays while the list goes on');
      await c.down();
      await form.fire('submit');
      await settled();
    }, { value: 'one' }],
  ]) {
    test(`Command center: a ${method} the list has no room for is read whole and answered there`, async (t) => {
      const c = centerOf(t, [boxed([asks('a', 1, { id: `q-${method}`, method, title: 'Read this…', ...listed })])]);
      c.details.a = { dialog: { id: `q-${method}`, method, here: true, ...dialog } };
      await c.tap(c.queue()[0]);
      assert.ok(textOf(c.panel()).includes(dialog.message || dialog.title), method);
      assert.doesNotMatch(textOf(c.panel()), /in its conversation/);
      // Only its own answers: no free words for it.
      await c.write('sure');
      await c.tap(byTag(classed(c.root, 'center-box-input')[0], 'BUTTON').at(-1));
      assert.deepEqual(c.posts, [], method);
      await c.write('');
      await does(c);
      assert.deepEqual(answersOf(c.posts), [{ machine: 'm', session: 'a', id: `q-${method}`, ...payload }]);
    });
  }
}

test('Command center: own words reach the field of a question the list has no room for', async (t) => {
  const cut = { title: 'Read this…', options: undefined, cut: true, here: false };
  const c = centerOf(t, [boxed([asks('a', 1, { id: 'q1', ...cut })])]);
  const title = 'Read this before the review runs. '.repeat(60).trim();
  c.details.a = { dialog: { id: 'q1', method: 'select', here: true, title, options: ['Yes', OWN], own: OWN } };
  await c.tap(c.queue()[0]);
  await c.write('Only the server');
  await c.tap('Answer');
  c.details.a = { dialog: { id: 'q2', method: 'input', here: true, title } };
  c.feed(boxed([asks('a', 1, { id: 'q2', ...cut, method: 'input' })]));
  await settled();
  assert.deepEqual(answersOf(c.posts).map(({ id, value }) => [id, value]), [['q1', OWN], ['q2', 'Only the server']]);
});

test('Command center: a question that can’t be read whole says why it isn’t answered there', async (t) => {
  const c = centerOf(t, [boxed([asks('a', 1, { id: 'q1', options: undefined, cut: true, here: false })])]);
  const fetched = globalThis.fetch;
  let fail;
  globalThis.fetch = (path, options) => (path.startsWith('api/session-details?') ? new Promise((_, no) => { fail = no; }) : fetched(path, options));
  await c.tap(c.queue()[0]);
  assert.match(textOf(c.panel()), /Reading what it is about…/);
  assert.doesNotMatch(textOf(c.panel()), /in its conversation/);
  fail(new TypeError('gone'));
  await settled();
  assert.match(textOf(c.panel()), /couldn’t be read\..*answered in its conversation/);
});

for (const [kind, question, name] of [['choice', { id: 'q1' }, 'Red'], ['list that takes several', several('q1', []), 'Done']]) {
  test(`Command center: a ${kind} isn’t answered while the list is stale`, async (t) => {
    const c = centerOf(t, [boxed([asks('a', 1, question)])]);
    await c.tap(c.queue()[0]);
    const old = buttonNamed(c.root, name);
    app.state.linked = false;
    await c.down();
    await old.click(); // before the page draws again
    await settled();
    assert.deepEqual(c.posts, []);
    c.feed(...app.state.machines);
    for (const button of byTag(classed(c.panel(), 'ask')[0], 'BUTTON')) assert.notEqual(button.getAttribute('disabled'), null, textOf(button));
  });
}

test('Command center: a tap chooses a session, another or Close goes back, and each keeps what was written to it', async (t) => {
  const c = centerOf(t, [boxed([doing('w', 'working'), doing('i', 'idle')])]);
  await c.write('for a new one');
  await c.tap(c.row('w'));
  assert.equal(c.field().value, '');
  assert.match(textOf(c.panel()), /Talk w.*Working.*proj-w/);
  await c.write('for w');
  await c.tap(c.row('w'));
  assert.equal(c.field().value, 'for a new one');
  await c.tap(c.row('w'));
  assert.equal(c.field().value, 'for w');
  await c.tap('Close');
  assert.equal(c.field().value, 'for a new one');
  await c.tap(c.row('w'));
  await c.tap('Send');
  assert.deepEqual(c.posts, [['api/command', { machine: 'm', session: 'w', command: { type: 'prompt', message: 'for w', streamingBehavior: 'steer' } }]]);
  assert.equal(c.field().value, '');
  // The new session's text is another test's too: this page keeps it.
  await c.tap('Close');
  await c.write('');
});

test('Command center: with nobody chosen the text starts a session, and one it can’t reach keeps it', async (t) => {
  let fail = false;
  const c = centerOf(t, [boxed([doing('w', 'working', { since: 5 })])], (path) => (fail && path === 'api/command' ? answer({ error: 'no agent' }) : null));
  await c.write('build it');
  await c.tap('Send');
  assert.deepEqual(c.posts, [['api/open', { machine: 'm', cwd: '/w/w' }],
    ['api/command', { machine: 'm', session: 'fresh', command: { type: 'prompt', message: 'build it', streamingBehavior: 'steer' } }]]);
  assert.equal(c.field().value, '');
  fail = true;
  await c.write('again');
  await c.tap('Send');
  assert.equal(c.field().value, 'again');
  assert.match(c.said(), /no agent/);
  await c.write('');
});

test('Command center: a pasted image goes with its message, to whom it was pasted for, and stays when it isn’t sent', async (t) => {
  copied(t, ['image/png']);
  globalThis.FileReader = class { readAsDataURL(file) { this.result = `data:${file.type};base64,AA==`; queueMicrotask(() => this.onload()); } };
  t.after(() => { delete globalThis.FileReader; });
  let fail = true;
  const c = centerOf(t, [boxed([doing('w', 'working', { since: 5 }), doing('f', 'failed'), asks('a', 1)])], (path) => (fail && path === 'api/command' ? answer({ error: 'no agent' }) : null));
  const images = () => byTag(classed(c.root, 'thumbs')[0], 'LI').length;
  await c.tap(c.row('w'));
  await c.tap('Paste a copied image');
  assert.equal(images(), 1);
  await c.tap(c.row('f'));
  assert.equal(images(), 0, 'it is for the other one');
  await c.tap(c.row('w'));
  await c.tap('Send');
  assert.equal(images(), 1);
  assert.match(c.said(), /no agent/);
  fail = false;
  await c.write('look');
  await c.tap('Send');
  assert.deepEqual(c.posts.at(-1), ['api/command', { machine: 'm', session: 'w', command: { type: 'prompt', message: 'look', streamingBehavior: 'steer', images: [{ type: 'image', mimeType: 'image/png', data: 'AA==' }] } }]);
  assert.equal(images(), 0);
  // A new session takes it along.
  await c.tap('Close');
  await c.tap('Paste a copied image');
  await c.tap('Send');
  assert.deepEqual(c.posts.slice(-2).map(([path, { command }]) => [path, command?.images?.length]), [['api/open', undefined], ['api/command', 1]]);
  assert.equal(images(), 0);
});

test('Command center: an image goes to whom it was pasted for, though another is chosen while it is read', async (t) => {
  copied(t, ['image/png']);
  globalThis.FileReader = class { readAsDataURL(file) { this.result = `data:${file.type};base64,AA==`; queueMicrotask(() => this.onload()); } };
  t.after(() => { delete globalThis.FileReader; });
  const c = centerOf(t, [boxed([doing('w', 'working'), doing('f', 'failed')])]);
  const images = () => byTag(classed(c.root, 'thumbs')[0], 'LI').length;
  const { read } = navigator.clipboard;
  let go;
  navigator.clipboard.read = () => new Promise((done) => { go = () => done(read()); });
  await c.tap(c.row('w'));
  const pasted = buttonNamed(c.root, 'Paste a copied image').click();
  await c.tap(c.row('f'));
  go();
  await pasted;
  await settled();
  assert.equal(images(), 0);
  await c.tap(c.row('w'));
  assert.equal(images(), 1);
  await c.tap('Remove image 1');
  assert.equal(images(), 0);
});

test('Command center: how a message went names whom it was for when another is chosen by then', async (t) => {
  let end;
  const c = centerOf(t, [boxed([doing('w', 'working'), doing('f', 'failed')])], (path) => (path === 'api/command' ? new Promise((done) => { end = done; }) : undefined));
  for (const [how, said] of [[{ success: true }, '“Talk w”: Sent.'], [{ error: 'no agent' }, '“Talk w”: no agent']]) {
    await c.tap(c.row('w'));
    await c.write('go on');
    const sent = c.tap('Send');
    await settled();
    await c.tap(c.row('f'));
    end(answer(how));
    await sent;
    assert.equal(c.said(), said);
  }
});

test('Command center: a box per machine in the host’s order, quiet ones folded with their counts, and one out of reach says so', async (t) => {
  const c = centerOf(t, [
    boxed([doing('u', 'unknown', { state: 'working' })], { id: 'far', name: 'far', host: false, status: 'unreachable', lastSeen: null, sessionsKnown: false, center: { place: 1 } }),
    boxed([doing('w', 'working'), doing('f', 'failed'), doing('i', 'idle'), doing('j', 'idle'), doing('z', 'asleep')]),
  ]);
  const boxes = classed(c.root, 'center-box');
  assert.deepEqual(boxes.map((box) => textOf(byTag(box, 'H2')[0])), ['studio', 'far Not reachable']);
  assert.match(textOf(c.root), /Nobody needs you on the machines that answer/);
  assert.deepEqual(classed(boxes[0], 'center-row').map((row) => textOf(classed(row, 'center-state')[0])), ['Working', 'Failed']);
  assert.doesNotMatch(textOf(boxes[1]), /Working/, 'nothing is claimed of it');
  const fold = buttonNamed(boxes[0], '2 idle · 1 asleep');
  assert.equal(fold.getAttribute('aria-expanded'), 'false');
  await c.tap(fold);
  assert.equal(classed(classed(c.root, 'center-box')[0], 'center-row').length, 5);
});

test('Command center: Send starts a session only where it said when the press began', async (t) => {
  const at = (id, since) => boxed([doing('w', 'working', { since: 5 }), ...(id ? [doing(id, 'idle', { since })] : [])]);
  const c = centerOf(t, [at()]);
  const place = () => textOf(classed(c.root, 'center-pick')[0]);
  await c.write('build it');
  const presses = [() => c.down(), () => byTag(c.root, 'MAIN')[0].fire('keydown', { key: 'Enter', timeStamp: 1 })];
  for (const [n, press] of presses.entries()) {
    await press();
    c.feed(at(`new${n}`, 50 + n));
    await buttonNamed(c.root, 'Send').click();
    await settled();
    assert.deepEqual(c.posts, [], 'it began on another folder');
    assert.equal(c.field().value, 'build it');
    assert.match(place(), new RegExp(`new${n} · studio`));
    assert.match(c.said(), new RegExp(`Nothing was sent.*new${n}.*studio`));
  }
  await c.tap('Send');
  assert.deepEqual(c.posts[0], ['api/open', { machine: 'm', cwd: '/w/new1' }]);
});

const plan = { done: 2, doing: 1, blocked: 1, total: 5, rev: 1, now: 'Check it on Windows' };
const tasks = [
  { title: 'Find it', status: 'done' }, { title: 'Rewrite', status: 'done' },
  { title: 'Check it on Windows', status: 'in_progress', note: 'cutting the network' },
  { title: 'Agree', status: 'blocked', note: 'waits for Remote' }, { title: 'Guide', status: 'pending' },
];

test('Command center: a running session shows its to-do in its row, and all of it once chosen, live', async (t) => {
  const c = centerOf(t, [boxed([doing('w', 'working', { todo: plan })])]);
  const row = () => classed(c.row('w'), 'center-todo')[0];
  assert.equal(textOf(row()), 'Check it on Windows2 of 5');
  const parts = (el) => classed(el, 'todo-bar')[0].childNodes.map((part) => part.className);
  assert.deepEqual(parts(row()), ['done', 'done', 'doing', 'blocked', '']);
  assert.deepEqual(c.reads, [], 'only the chosen one is asked for');
  c.details.w = { todo: tasks };
  await c.tap(c.row('w'));
  const lines = () => byTag(classed(c.panel(), 'plan')[0], 'LI').map((line) => [line.className, textOf(line)]);
  assert.deepEqual(lines(), [
    ['done', '✓Find itDone'], ['done', '✓RewriteDone'],
    ['in_progress', '◐Check it on Windowscutting the networkDoing'],
    ['blocked', '!Agreewaits for RemoteBlocked'], ['pending', 'GuidePending'],
  ]);
  c.feed(boxed([doing('w', 'working', { todo: plan, title: 'Renamed' })]));
  await settled();
  assert.deepEqual(c.reads, ['w'], 'the same to-do is not read again');
  c.details.w = { todo: tasks.slice(0, 1) };
  c.feed(boxed([doing('w', 'working', { todo: { ...plan, rev: 2 } })]));
  await settled();
  assert.equal(lines().length, 1);
  // Past 12 one bar, and the list opens around the task under way.
  c.details.w = { todo: Array.from({ length: 30 }, (_, n) => ({ title: `Task ${n}`, status: n < 15 ? 'done' : n > 15 ? 'pending' : 'in_progress' })) };
  c.feed(boxed([doing('w', 'working', { todo: { done: 15, doing: 1, blocked: 0, total: 30, rev: 3, now: 'Task 15' } })]));
  await settled();
  assert.equal(parts(row()).length, 1);
  assert.equal(lines().length, 12);
  assert.ok(lines().some(([, text]) => text.includes('Task 15')));
  await c.tap('18 more');
  assert.equal(lines().length, 30);
});

test('Command center: a long to-do opens around the task in progress, or the first unfinished one when none is', async (t) => {
  const c = centerOf(t, [boxed([doing('w', 'working', { todo: { done: 0, doing: 1, blocked: 0, total: 40, rev: 1 } })])]);
  const long = (now) => Array.from({ length: 40 }, (_, n) => ({ title: `Task ${n}.`, status: n === now ? 'in_progress' : n >= 1 && n < 5 ? 'done' : 'pending' }));
  const shown = () => byTag(classed(c.panel(), 'plan')[0], 'LI').map((line) => Number(/Task (\d+)\./.exec(textOf(line))[1]));
  c.details.w = { todo: long(30) };
  await c.tap(c.row('w'));
  assert.ok(shown().includes(30), shown().join());
  c.details.w = { todo: long(-1) };
  c.feed(boxed([doing('w', 'working', { todo: { done: 4, doing: 0, blocked: 0, total: 40, rev: 2 } })]));
  await settled();
  assert.ok(shown().includes(0), shown().join());
});

test('Command center: a failed read of what a session said is read again when it says something new or is chosen again, and what was read stays while it still holds', async (t) => {
  const asking = (extra) => boxed([asks('a', 1, { id: 'q1', asked: 1 }, { todo: plan, ...extra })]);
  const c = centerOf(t, [asking()]);
  let fail = true;
  const fetched = globalThis.fetch;
  globalThis.fetch = (path, options) => {
    if (!fail || !path.startsWith('api/session-details?')) return fetched(path, options);
    c.reads.push('failed');
    return Promise.reject(new TypeError('gone'));
  };
  const about = { question: { id: 'q1', number: 1, of: 2, context: { risk: 'Old links' } }, todo: tasks };
  c.details.a = about;
  const lines = () => (classed(c.panel(), 'plan')[0] ? byTag(classed(c.panel(), 'plan')[0], 'LI').length : 0);
  await c.tap(c.queue()[0]);
  assert.deepEqual([c.reads, lines()], [['failed'], 0]);
  // Drawn again, or a list that says nothing new of it: no other read.
  await c.write('x');
  c.feed(asking(), boxed([doing('z', 'idle')], { id: 'other', name: 'other' }));
  await settled();
  assert.deepEqual(c.reads, ['failed']);
  fail = false;
  c.feed(asking({ title: 'Renamed' }));
  await settled();
  assert.deepEqual([c.reads, lines()], [['failed', 'a'], 5]);
  assert.match(textOf(c.panel()), /Old links/);
  // The to-do moved on and its read failed: its old tasks go, the question's stay.
  fail = true;
  c.feed(asking({ todo: { ...plan, rev: 2 } }));
  await settled();
  assert.equal(lines(), 0);
  assert.match(textOf(c.panel()), /Old links/);
  // Read again and failed again: what still holds stays.
  c.feed(asking({ todo: { ...plan, rev: 2 }, title: 'Again' }));
  await settled();
  assert.match(textOf(c.panel()), /Old links/);
  fail = false;
  c.reads.length = 0;
  await c.tap(c.queue()[0]);
  await c.tap(c.queue()[0]);
  assert.deepEqual([c.reads, lines()], [['a'], 5]);
});

test('Command center: after a failed read, tasks stay only under the to-do they were read with', async (t) => {
  const asking = (rev, id) => boxed([asks('a', 1, { id, asked: 1 }, { todo: { ...plan, rev } })]);
  const c = centerOf(t, [asking(1, 'q1')]);
  const lines = () => byTag(c.panel(), 'LI').length;
  c.details.a = { todo: tasks };
  await c.tap(c.queue()[0]);
  assert.equal(lines(), 5);
  // The second to-do is still being read when another question opens, and
  // that read fails: what is there is the first one's.
  const fetched = globalThis.fetch;
  let gone = () => new Promise(() => {});
  globalThis.fetch = (path, options) => (path.startsWith('api/session-details?') ? gone() : fetched(path, options));
  c.feed(asking(2, 'q1'));
  gone = () => Promise.reject(new TypeError('gone'));
  c.feed(asking(2, 'q2'));
  await settled();
  assert.equal(lines(), 0);
  // Under the one it was read with, it stays.
  globalThis.fetch = fetched;
  c.feed(asking(3, 'q2'));
  await settled();
  globalThis.fetch = (path, options) => (path.startsWith('api/session-details?') ? gone() : fetched(path, options));
  c.feed(asking(3, 'q3'));
  await settled();
  assert.equal(lines(), 5);
});

test('Command center: nothing is asked of a session that is no longer listed', async (t) => {
  const c = centerOf(t, [boxed([doing('w', 'working', { todo: plan })])]);
  await c.tap(c.row('w'));
  assert.deepEqual(c.reads, ['w']);
  c.feed(boxed([doing('z', 'idle')]));
  await settled();
  assert.deepEqual(c.reads, ['w']);
  assert.match(textOf(c.panel()), /isn’t there anymore/);
});

test('Command center: nothing is said of the to-do of a session that stopped or can’t be known', async (t) => {
  const c = centerOf(t, [boxed([doing('w', 'working', { todo: plan })])]);
  c.details.w = { todo: tasks };
  await c.tap(c.row('w'));
  const none = (why) => {
    assert.equal(classed(c.root, 'todo-bar').length, 0, why);
    assert.equal(classed(c.root, 'plan').length, 0, why);
  };
  assert.equal(classed(c.panel(), 'plan').length, 1);
  app.state.linked = false;
  c.feed(boxed([doing('w', 'working', { todo: plan })]));
  none('the list stopped');
  app.state.linked = true;
  c.feed(boxed([doing('w', 'unknown', { todo: plan })], { status: 'unreachable' }));
  none('out of reach');
  c.feed(boxed([doing('w', 'idle', { todo: plan })]));
  none('it stopped');
});

test('Command center: failed sessions come after who needs you, with why, until they are well', async (t) => {
  const failed = [doing('f', 'failed', { failed: '529 overloaded' }), doing('d', 'failed', { state: 'error', error: 'exit code 3\nmore' })];
  const c = centerOf(t, [boxed([...failed, asks('a', 1, { id: 'q1' })])]);
  const all = textOf(c.root);
  assert.ok(all.indexOf('1 for you') < all.indexOf('2 failed') && all.indexOf('2 failed') < all.indexOf('Needs you'), all);
  const rows = () => classed(c.root, 'center-failed');
  assert.deepEqual(rows().map(textOf), ['Talk f529 overloadedproj-f · studioFailed', 'Talk dexit code 3proj-d · studioFailed']);
  await c.tap(rows()[0]);
  assert.match(textOf(c.panel()), /Failed.*529 overloaded/);
  c.feed(boxed([doing('f', 'idle'), doing('d', 'working')]));
  assert.equal(rows().length, 0);
  assert.doesNotMatch(textOf(c.root), /failed|529/i);
});

test('Command center: an open question shows what was said about it, only what came, and a press begun before it answers nothing', async (t) => {
  const c = centerOf(t, [boxed([asks('a', 1, { id: 'q1' })])]);
  let give;
  c.details.a = {};
  const fetched = globalThis.fetch;
  globalThis.fetch = async (path, options) => (path.startsWith('api/session-details?') ? new Promise((done) => { give = (data) => done(answer(data)); }) : fetched(path, options));
  await c.tap(c.queue()[0]);
  await c.down();
  give({ question: { id: 'q1', number: 1, of: 2, descriptions: { Red: 'Warm' }, context: { happening: 'Two versions', ifUnanswered: 'It waits' } } });
  await settled();
  await byTag(c.panel(), 'BUTTON').find((b) => b.textContent.startsWith('Red')).click();
  await settled();
  assert.deepEqual(c.posts, [], 'the options moved under the press');
  assert.match(textOf(c.panel()), /Question 1 of 2/);
  assert.deepEqual(byTag(c.panel(), 'DT').map(textOf), ['What is happening', 'If you don’t answer']);
  assert.deepEqual(byTag(c.panel(), 'DD').map(textOf), ['Two versions', 'It waits']);
  await c.tap(byTag(c.panel(), 'BUTTON').find((b) => textOf(b) === 'RedWarm'));
  assert.deepEqual(answersOf(c.posts), [{ machine: 'm', session: 'a', id: 'q1', value: 'Red' }]);
  // Said of the question before: not of this one.
  c.feed(boxed([asks('a', 1, { id: 'q2' })]));
  give({ question: { id: 'q1', number: 1, of: 2, context: { risk: 'Old' } } });
  await settled();
  assert.equal(byTag(c.panel(), 'DT').length, 0);
  assert.doesNotMatch(textOf(c.panel()), /1 of 2/);
});

test('Command center: a question answered in its conversation shows every option, and one just asked waits for no time', async (t) => {
  const c = centerOf(t, [boxed([asks('a', 1, { id: 'q1', here: false })])]);
  c.details.a = { question: { id: 'q1', number: 1, of: 1, descriptions: { Guide: '5 pages', Website: '' } } };
  await c.tap(c.queue()[0]);
  await settled();
  assert.deepEqual(byTag(classed(c.panel(), 'ask-options')[0], 'LI').map(textOf), ['Guide 5 pages', 'Website']);
  assert.doesNotMatch(textOf(c.panel()), /waiting now/);
});

test('Command center: back from a session opened there leads there, with what was written', async (t) => {
  const { root, sources, go, follow } = await phoneViews(t, 'en-x-center-back');
  sources[0].fire('machines', [boxed([doing('w', 'working')])]);
  const field = () => byTag(root, 'TEXTAREA')[0];
  await classed(root, 'center-row')[0].click();
  field().value = 'half a thought';
  await field().fire('input');
  await follow(byTag(classed(root, 'center-panel')[0], 'A').find((a) => textOf(a) === 'Open session'));
  assert.equal(location.hash, '#/s/m/w');
  const back = ofClass(root, 'back')[0];
  assert.equal(back.getAttribute('aria-label'), 'Back to the Command center');
  assert.equal(back.getAttribute('href'), '#/');
  await follow(back);
  assert.equal(textOf(byTag(root, 'H1')[0]), 'Command center');
  // On the card it was opened from.
  assert.equal(textOf(byTag(classed(root, 'center-panel')[0], 'H2')[0]), 'Talk w');
  assert.equal(field().value, 'half a thought');
});

test('Command center: a row says what the session did last or how it stopped, how long ago, and where', async (t) => {
  const now = Date.now();
  const c = centerOf(t, [boxed([doing('w', 'working', { since: now - 300000 }), doing('f', 'failed', { failed: '529', since: now }), doing('i', 'idle', { since: now, restored: true })]),
    boxed([doing('g', 'unknown', { state: 'error', error: 'Build failed\nPrivate trace', since: now })], { id: 'v', name: 'vps', status: 'unreachable', center: { place: 1 } })]);
  await c.tap('1 idle');
  await c.tap('1 sessions from before');
  const rows = classed(c.root, 'center-row');
  assert.deepEqual(rows.map((row) => [ofClass(row, 'ct')[0].textContent, ofClass(row, 'ca').map(textOf).join(), byTag(row, 'TIME').map(textOf).join()]),
    [['Talk w', '', '5m'], ['Talk f', '', 'now'], ['Talk i', 'Restored after a restart', 'now'], ['Talk g', 'Build failed', '']]);
  assert.equal(byTag(rows[0], 'SMALL')[0].getAttribute('title'), '/w/w');
  assert.equal(byTag(rows[0], 'TIME')[0].getAttribute('datetime'), new Date(now - 300000).toISOString());
  // The app's robot, in the colour of its state.
  const tiles = rows.map((row) => classed(row, 'state-tile')[0]);
  assert.deepEqual(tiles.map((tile) => [byTag(tile, 'USE')[0].getAttribute('href'), tile.className]),
    ['working', 'error', 'open', 'offline'].map((state) => ['#i-bot', `state-tile ${state}`]));
  assert.equal(classed(rows[3], 'spin').length, 0);
});

test('Command center: Asleep in the phone’s language, and nothing works or sleeps once the host is gone', async (t) => {
  const c = centerOf(t, [boxed([asks('a', 1, { id: 'q' }), doing('w', 'working'), doing('z', 'asleep', { hibernated: true })])]);
  const word = (id) => textOf(classed(c.row(id), 'center-state')[0]);
  await c.tap('1 asleep');
  assert.equal(word('z'), 'Asleep');
  app.useTexts(JSON.parse(readFileSync(new URL('../../../core/locales/es.json', import.meta.url), 'utf8')));
  c.feed(boxed([asks('a', 1, { id: 'q' }), doing('w', 'working'), doing('z', 'asleep', { hibernated: true, title: 'Otra' })]));
  assert.equal(word('z'), 'En reposo');
  app.useTexts(botCatalog);
  app.state.linked = false;
  c.feed(...app.state.machines);
  assert.deepEqual([word('w'), word('z'), word('a')], ['Not known now', 'Not known now', 'Needs you']);
  assert.equal(classed(c.root, 'spin').length, 0);
  assert.ok(buttonNamed(c.root, '1 sessions from before'), 'the fold says the same');
});

test('Command center: a machine out of reach says Offline in its filter, and with no machines it says how to add one', async (t) => {
  const c = centerOf(t, [boxed([doing('w', 'working')]), boxed([], { id: 'v', name: 'vps', status: 'unreachable', center: { place: 1 } })]);
  const chips = () => classed(c.root, 'fb').map(textOf);
  assert.deepEqual(chips(), ['All', 'studio', 'vps · Offline']);
  await c.tap(classed(c.root, 'fb')[2]);
  assert.deepEqual(classed(c.root, 'center-row'), []);
  await c.tap(classed(c.root, 'fb')[0]);
  assert.equal(classed(c.root, 'center-row').length, 1);
  c.feed();
  assert.match(textOf(c.root), /No machines yet/);
  assert.doesNotMatch(textOf(c.root), /Nobody needs you/);
  assert.equal(classed(c.root, 'center-find')[0].hidden, true);
});

const helper = (id, name, state, extra = {}) => ({ id, name, agent: `gentle-ai-${name.toLowerCase()}`, task: `Task ${id}`, state, ...extra });
const crew = (shown, extra = {}) => ({ subagents: { shown, more: 0, rev: 1, ...extra } });
const three = [helper('w1', 'Worker 1', 'running'), helper('w2', 'Worker 2', 'waiting'), helper('v', 'Verify', 'failed')];
const hanging = (c) => classed(c.root, 'subagent').filter((one) => one.tagName === 'BUTTON');

test('Command center: subagents hang under their session as agents of their own, and the rest are in its panel', async (t) => {
  const c = centerOf(t, [boxed([doing('w', 'working', { todo: plan, ...crew(three, { more: 2 }) })])]);
  assert.deepEqual(hanging(c).map(textOf), ['Worker 1Task w1working', 'Worker 2Task w2waiting', 'VerifyTask vfailed']);
  for (const one of [c.row('w'), ...hanging(c)]) assert.equal(byTag(one, 'USE')[0].getAttribute('href'), '#i-bot');
  assert.equal(classed(c.row('w'), 'subagent').length, 0, 'outside its session’s card');
  assert.deepEqual(c.reads, []);
  const all = [...three, helper('d', 'Docs', 'finished'), helper('s', 'Scout', 'stopped')];
  c.details.w = { todo: tasks, subagents: all };
  await c.tap('2 more subagents');
  assert.deepEqual(c.reads, ['w']);
  const listed = () => classed(c.panel(), 'subagent').map(textOf);
  assert.equal(listed().length, 5);
  assert.deepEqual(listed().slice(0, 2), ['ScoutTask sstopped', 'DocsTask dfinished']);
  // Another change of theirs is read again, though none of the shown changed.
  c.details.w = { subagents: all.slice(0, 4) };
  c.feed(boxed([doing('w', 'working', { todo: plan, ...crew(three, { more: 1, rev: 2 }) })]));
  await settled();
  assert.equal(listed().length, 4);
});

test('Command center: the panel shows five subagents, those at work and then the latest, and the rest when asked', async (t) => {
  const every = Array.from({ length: 9 }, (_, n) => helper(`s${n}`, `Agent ${n}`, n === 1 ? 'running' : n === 3 ? 'waiting' : 'finished'));
  const c = centerOf(t, [boxed([doing('many', 'working', crew([every[0], every[1], every[3]], { more: 6 }))])]);
  c.details.many = { subagents: every };
  await c.tap(c.row('many'));
  const names = () => classed(c.panel(), 'subagent').map((one) => textOf(byTag(one, 'STRONG')[0]).split(' ')[1]).join('');
  const more = () => buttonNamed(c.panel(), '4 more subagents');
  assert.equal(names(), '31876');
  await c.tap(more());
  assert.equal(names(), '318765420');
  assert.equal(more().getAttribute('aria-expanded'), 'true');
  // One of the rest is chosen, and back from it the list is as it was.
  await c.tap(classed(c.panel(), 'subagent').at(-1));
  assert.match(textOf(c.panel()), /Agent 0.*Subagent of “Talk many”/);
  await c.tap('See “Talk many”');
  assert.equal(names(), '318765420');
  await c.tap(more());
  assert.equal(names(), '31876');
});

for (const [what, subagents, tasks] of [
  ['each say their task in a line, beside what they do, and nothing without one', [helper('a0', 'Worker 1', 'running', { task: 'Write the tests' }),
    helper('a1', 'Worker 2', 'finished', { task: 'Map the links' }), helper('a2', 'Docs', 'finished', { task: undefined })], ['Write the tests', 'Map the links', null]],
  ['still list on a server that doesn’t say their tasks', null, [null, null, null]],
]) {
  test(`a conversation’s subagents ${what}`, async (t) => {
    const env = conversationOf(t, { id: 's1', state: 'working', title: 'Work', cwd: '/work/x' });
    t.mock.method(globalThis, 'fetch', async (path, options) => {
      if (path.startsWith('api/session-details?')) return answer(subagents ? { subagents } : { error: 'unknown request' });
      if (JSON.parse(options.body).method === 'capabilities') return gentleShellSays();
      const agents = ['running', 'completed', 'completed'].map((status, n) => ({ id: `a${n}`, agent: 'worker', status, lastStep: status, ...(!n && { activeTool: 'bash' }) }));
      return answer({ ok: true, success: true, data: JSON.parse(options.body).method === 'list_subagents' ? { agents } : {} });
    });
    env.stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
    await settled();
    await all(env.root).find((n) => n.getAttribute?.('aria-label')?.startsWith('Subagents:')).click();
    await settled();
    const rows = byTag(sheetBodyOf(env), 'LI');
    assert.deepEqual(rows.map((li) => classed(li, 'run-task').map(textOf)[0] ?? null), tasks);
    assert.match(textOf(rows[0]), /running bash/);
    assert.match(rule('.runs .run-task'), /text-overflow: ellipsis; white-space: nowrap/);
  });
}

for (const [who, more, buttons] of [['Gentle Shell', ['get_job_output', 'cancel_job'], ['Output', 'Stop']], ['Claude, which only lists them', [], []]]) {
  test(`the background processes of ${who} offer only what the session does`, async (t) => {
    const env = conversationOf(t, { id: 's1', state: 'working', title: 'Work', cwd: '/work/x' });
    t.mock.method(globalThis, 'fetch', async (path, options) => {
      const { method } = JSON.parse(options.body);
      if (method === 'capabilities') return answer({ ok: true, data: { methods: ['list_jobs', ...more], events: [] } });
      return answer({ ok: true, success: true, data: { jobs: [{ id: 'b1', label: 'Run the suite', status: 'running', startedAt: Date.now(), endedAt: null, exitCode: null }] } });
    });
    env.stream.fire('snapshot', { messages: [], state: {}, questions: [] });
    await settled();
    await all(env.root).find((n) => n.getAttribute?.('aria-label') === 'Background processes: 1').click();
    await settled();
    const [row] = byTag(sheetBodyOf(env), 'LI');
    assert.match(textOf(row), /Run the suite/);
    assert.deepEqual(byTag(row, 'BUTTON').map(textOf), buttons);
  });
}

test('a subagent that waits for a permission is at work, and can be cancelled', async (t) => {
  const env = conversationOf(t, { id: 's1', state: 'working', title: 'Work', cwd: '/work/x' });
  const asked = [];
  t.mock.method(globalThis, 'fetch', async (path, options) => {
    if (path.startsWith('api/session-details?')) return answer({});
    const { method, params } = JSON.parse(options.body);
    asked.push([method, params]);
    if (method === 'capabilities') return gentleShellSays();
    return answer({ ok: true, success: true, data: method === 'list_subagents' ? { agents: [{ id: 'a0', agent: 'worker', status: 'waiting' }, { id: 'a1', agent: 'worker', status: 'completed' }] } : {} });
  });
  env.stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  await settled();
  const chip = all(env.root).find((n) => n.getAttribute?.('aria-label')?.startsWith('Subagents:'));
  assert.equal(textOf(chip), '1', 'the one at work');
  await chip.click();
  await settled();
  const [cancel, ...others] = byTag(sheetBodyOf(env), 'BUTTON').filter((b) => textOf(b) === 'Cancel');
  assert.deepEqual(others, []);
  await cancel.click();
  await settled();
  assert.deepEqual(asked.filter(([method]) => method === 'cancel_subagent'), [['cancel_subagent', { id: 'a0' }]]);
});

test('a conversation’s subagents say their cost only when it is known', async (t) => {
  const env = conversationOf(t, { id: 's1', state: 'working', title: 'Work', cwd: '/work/x' });
  const agents = [['completed', null], ['running', 0], ['completed', 0], ['completed', 0.27]]
    .map(([status, cost], n) => ({ id: `a${n}`, agent: 'worker', status, lastStep: status, turns: 1, usage: { total: 5, cost } }));
  t.mock.method(globalThis, 'fetch', async (path, options) => {
    if (path.startsWith('api/session-details?')) return answer({ error: 'unknown request' });
    if (JSON.parse(options.body).method === 'capabilities') return gentleShellSays();
    return answer({ ok: true, success: true, data: JSON.parse(options.body).method === 'list_subagents' ? { agents } : {} });
  });
  env.stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  await settled();
  await all(env.root).find((n) => n.getAttribute?.('aria-label')?.startsWith('Subagents:')).click();
  await settled();
  const said = byTag(sheetBodyOf(env), 'LI').map((li) => classed(li, 'meta').map(textOf)[0]);
  assert.deepEqual(said, ['1 turns', '1 turns', '1 turns · $0.000', '1 turns · $0.270']);
});

test('a conversation’s subagents are listed, and can be stopped, before their tasks arrive', async (t) => {
  const env = conversationOf(t, { id: 's1', state: 'working', title: 'Work', cwd: '/work/x' });
  let tell;
  t.mock.method(globalThis, 'fetch', async (path, options) => (path.startsWith('api/session-details?')
    ? new Promise((resolve) => { tell = () => resolve(answer({ subagents: [helper('a0', 'Worker 1', 'running', { task: 'Write the tests' })] })); })
    : JSON.parse(options.body).method === 'capabilities' ? gentleShellSays()
      : answer({ ok: true, success: true, data: JSON.parse(options.body).method === 'list_subagents' ? { agents: [{ id: 'a0', agent: 'worker', status: 'running' }] } : {} })));
  env.stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  await settled();
  await all(env.root).find((n) => n.getAttribute?.('aria-label')?.startsWith('Subagents:')).click();
  await settled();
  const stop = buttonNamed(sheetBodyOf(env), 'Cancel');
  assert.ok(stop);
  assert.equal(classed(sheetBodyOf(env), 'run-task').length, 0);
  tell();
  await settled();
  assert.deepEqual(classed(sheetBodyOf(env), 'run-task').map(textOf), ['Write the tests']);
  assert.equal(buttonNamed(sheetBodyOf(env), 'Cancel'), stop, 'the list isn’t drawn again');
});

// `pi_rpc::extensions`: the widget of the agents of `run_agent`.
const runAgentsSay = (...agents) => ({ type: 'extension_ui_request', id: 'w', method: 'setWidget', widgetKey: 'gentle-run-agents',
  ...(agents.length && { widgetLines: ['{}', JSON.stringify({ kind: 'event', event: 'agents_update', data: { agents: agents.map(([id, status]) => ({ id, agent: 'reviewer', status, lastStep: status })) } })] }) });

test('the agents of run_agent are listed beside a conversation’s own, and each stops its own way', async (t) => {
  const env = conversationOf(t, { id: 's1', state: 'working', title: 'Work', cwd: '/work/x' });
  const asked = [];
  t.mock.method(globalThis, 'fetch', async (path, options) => {
    if (path.startsWith('api/session-details?')) return answer({});
    const body = JSON.parse(options.body);
    if (body.method === 'capabilities') return gentleShellSays();
    if (body.method === 'cancel_subagent' || body.command?.type === 'prompt') asked.push(body.params || body.command);
    return answer({ ok: true, success: true, data: body.method === 'list_subagents' ? { agents: [{ id: 'a0', agent: 'worker', status: 'running' }] } : {} });
  });
  const chip = () => all(env.root).find((n) => n.getAttribute?.('aria-label')?.startsWith('Subagents:'));
  const count = () => chip().getAttribute('aria-label');
  const rows = () => byTag(sheetBodyOf(env), 'LI').map((li) => textOf(li).match(/^(worker|reviewer)(running|completed|cancelled)/)?.slice(1).join(' '));
  const stops = () => all(sheetBodyOf(env)).filter((n) => n.tagName === 'BUTTON' && textOf(n) === 'Cancel');
  env.stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  await settled();
  assert.equal(count(), 'Subagents: 1');
  env.stream.fire('record', runAgentsSay(['agent-1', 'running'], ['agent-2', 'completed']));
  await settled();
  assert.equal(count(), 'Subagents: 3');
  await chip().click();
  await settled();
  assert.deepEqual(rows(), ['worker running', 'reviewer running', 'reviewer completed']);
  assert.equal(stops().length, 2);
  await stops()[1].click();
  await settled();
  await stops()[0].click();
  await settled();
  assert.deepEqual(asked, [{ type: 'prompt', message: '/gentle-run-agents:stop agent-1' }, { id: 'a0' }]);
  // It says so once it stopped.
  env.stream.fire('record', runAgentsSay(['agent-1', 'cancelled'], ['agent-2', 'completed']));
  await settled();
  assert.deepEqual(rows(), ['worker running', 'reviewer cancelled', 'reviewer completed']);
  // Another conversation has none.
  env.stream.fire('record', runAgentsSay());
  await settled();
  assert.equal(count(), 'Subagents: 1');
});

test('Command center: a chosen subagent says what it needs, was asked, did and got, and what is written names it to its session', async (t) => {
  const listed = (extra = {}) => boxed([asks('b9', 1, { id: 'q1' }, { ...crew(three), ...extra })]);
  const c = centerOf(t, [listed()]);
  c.details['b9/w1'] = { subagent: { ...three[0], needs: 'answer', question: 'Which wait?', asked: 'Write the tests.', said: '**Halfway** there',
    cut: true, steps: [{ text: 'Read a.rs', state: 'failed' }, { text: 'Bash cargo test', state: 'running' }] } };
  await c.tap(hanging(c)[0]);
  assert.deepEqual(c.reads, ['b9/w1']);
  const says = textOf(c.panel());
  for (const part of ['Worker 1', 'Task w1', 'Subagent of “Talk b9”', 'It asked “Talk b9”', 'Which wait?', 'Write the tests.', 'Read a.rs', 'Bash cargo test',
    'Only its latest steps', 'Halfway there', 'It only listens to “Talk b9”', 'doesn’t answer the question “Talk b9” has']) assert.ok(says.includes(part), `${part}: ${says}`);
  assert.equal(classed(c.panel(), 'choices').length, 0, 'the session’s question can’t be answered here');
  const text = 'Pay $& {task} $$';
  await c.write(text);
  await c.tap('Send');
  assert.deepEqual(c.posts, [['api/command', { machine: 'm', session: 'b9', command: { type: 'prompt', streamingBehavior: 'steer',
    message: `About your subagent gentle-ai-worker 1 (Task w1): ${text}` } }]]);
  assert.match(c.said(), /Sent to “Talk b9”, about Worker 1/);
  assert.equal(c.field().value, '');
  // Each keeps its own words.
  await c.write('for the first');
  await c.tap(hanging(c)[1]);
  assert.equal(c.field().value, '');
  await c.tap(hanging(c)[0]);
  assert.equal(c.field().value, 'for the first');
  await c.tap('See “Talk b9”');
  assert.match(textOf(c.panel()), /Which for b9\?/);
  assert.equal(c.field().value, '');
});

test('Command center: what isn’t known of a subagent is said so, and one no longer told keeps only that', async (t) => {
  const c = centerOf(t, [boxed([doing('w', 'working', crew(three))])]);
  c.details['w/v'] = { subagent: { ...three[2], needs: 'nothing', failure: 'exit code 3' } };
  await c.tap(hanging(c)[2]);
  let says = textOf(c.panel());
  for (const part of ['It stopped because it failed', 'exit code 3', 'Its task isn’t known here', 'What it did isn’t known here']) assert.ok(says.includes(part), `${part}: ${says}`);
  c.feed(boxed([doing('w', 'working', crew(three.slice(0, 2), { rev: 2 }))]));
  c.details['w/v'] = {};
  c.feed(boxed([doing('w', 'working', crew(three.slice(0, 2), { rev: 3 }))]));
  await settled();
  says = textOf(c.panel());
  assert.match(says, /Verify/);
  assert.match(says, /“Talk w” no longer lists this subagent/);
  assert.doesNotMatch(says, /exit code 3|failed/);
});

test('Command center: a failed read of a subagent says so, and a new word of its session reads it again', async (t) => {
  const c = centerOf(t, [boxed([doing('w', 'working', crew(three))])]);
  const fetched = globalThis.fetch;
  globalThis.fetch = (path, options) => (path.startsWith('api/session-details?') ? Promise.reject(new TypeError('gone')) : fetched(path, options));
  await c.tap(hanging(c)[0]);
  assert.match(textOf(c.panel()), /couldn’t be read/);
  assert.doesNotMatch(textOf(c.panel()), /no longer lists/);
  globalThis.fetch = fetched;
  c.details['w/w1'] = { subagent: { ...three[0], needs: 'nothing', steps: [] } };
  c.feed(boxed([doing('w', 'working', { ...crew(three), title: 'Renamed' })]));
  await settled();
  assert.match(textOf(c.panel()), /nothing to read of what it did/);
});

test('Command center: no subagents are told of a session out of reach, gone or on an older server', async (t) => {
  const c = centerOf(t, [boxed([doing('w', 'working', crew(three)), doing('o', 'working')])]);
  assert.equal(hanging(c).length, 3);
  await c.tap(hanging(c)[0]);
  const reads = c.reads.length;
  c.feed(boxed([doing('w', 'unknown', crew(three))], { status: 'unreachable' }));
  await c.tap('1 sessions from before');
  assert.equal(hanging(c).length, 0);
  assert.doesNotMatch(textOf(c.panel()), /working/);
  c.feed(boxed([doing('o', 'working')]));
  await settled();
  assert.equal(c.reads.length, reads);
  assert.match(textOf(c.panel()), /isn’t there anymore/);
});

for (const gone of [false, true]) {
  test(`Command center: a message about a subagent that fails after it was dropped comes back to ${gone ? 'its session, as it is gone' : 'it'}`, async (t) => {
    const id = gone ? 'dropped2' : 'dropped1';
    const listed = (crewNow) => boxed([doing(id, 'working', crewNow)]);
    let fail;
    const c = centerOf(t, [listed(crew(three))], (path) => (path === 'api/command' ? new Promise((_, no) => { fail = no; }) : undefined));
    c.details[`${id}/w1`] = { subagent: { ...three[0], needs: 'nothing' } };
    await c.tap(hanging(c)[0]);
    await c.write('Stop at 30 s');
    const sent = c.tap('Send'); // ends once the send does
    await settled();
    await c.tap('Close');
    if (gone) c.feed(listed(crew(three.slice(1), { rev: 2 })));
    assert.equal(c.field().value, '');
    fail(new TypeError('gone'));
    await sent;
    assert.match(c.said(), /No confirmation came back/);
    assert.equal(c.field().value, 'Stop at 30 s');
    const to = textOf(classed(c.root, 'center-to')[0]);
    if (gone) {
      assert.equal(to, `Talk ${id}`);
      assert.match(c.said(), new RegExp(`Worker 1 is no longer listed, so your text is now for “Talk ${id}”`));
    } else {
      assert.equal(to, `Worker 1 · Talk ${id}`);
      assert.match(textOf(c.panel()), /Subagent of/);
    }
  });
}

test('Command center: the open panel’s subagents agree with the list when their session rests or works again', async (t) => {
  const done = [helper('d1', 'Docs', 'finished'), helper('d2', 'Scout', 'finished'), helper('d3', 'Verify', 'finished'), helper('d4', 'Judge', 'finished')];
  const all = [...done, three[0]];
  const working = boxed([doing('rest', 'working', crew([done[0], done[1], three[0]], { more: 2 }))]);
  const c = centerOf(t, [working]);
  c.details.rest = { subagents: all };
  await c.tap(c.row('rest'));
  const states = () => classed(c.panel(), 'subagent').map((one) => textOf(classed(one, 'center-state')[0]));
  assert.deepEqual(states(), ['working', 'finished', 'finished', 'finished', 'finished']);
  // It rests, and the read of that is on its way, then it fails.
  const fetched = globalThis.fetch;
  let fail;
  globalThis.fetch = (path, options) => (path.startsWith('api/session-details?') ? new Promise((_, no) => { fail = no; }) : fetched(path, options));
  c.feed(boxed([doing('rest', 'idle', crew(done.slice(0, 3), { more: 1 }))]));
  assert.ok(!states().includes('working'), states().join());
  fail(new TypeError('gone'));
  await settled();
  assert.ok(!states().includes('working'), states().join());
  globalThis.fetch = fetched;
  c.feed(working);
  await settled();
  assert.equal(states()[0], 'working');
});

test('Command center: a chosen subagent at work is read again every 30 s, until it ends or is dropped, and not by a hidden page', async (t) => {
  const c = centerOf(t, [boxed([doing('tick', 'working', crew(three))])]);
  const tick = async () => {
    globalThis.setInterval.mock.calls.filter(({ arguments: [, ms] }) => ms === 30000).at(-1).arguments[0]();
    await settled();
    return c.reads.splice(0).length;
  };
  assert.equal(await tick(), 0);
  c.details['tick/w1'] = { subagent: { ...three[0], needs: 'nothing', steps: [] } };
  await c.tap(hanging(c)[0]);
  c.reads.length = 0;
  assert.equal(await tick(), 1);
  assert.equal(await tick(), 1);
  document.visibilityState = 'hidden';
  assert.equal(await tick(), 0);
  document.visibilityState = 'visible';
  c.details['tick/w1'] = { subagent: { ...three[0], state: 'finished', needs: 'nothing', steps: [] } };
  assert.equal(await tick(), 1);
  assert.equal(await tick(), 0, 'it ended');
  c.details['tick/w2'] = { subagent: { ...three[1], needs: 'answer' } };
  await c.tap(hanging(c)[1]);
  await c.tap('Close');
  c.reads.length = 0;
  assert.equal(await tick(), 0, 'nobody is chosen');
});

test('Command center: a chosen subagent the list only counts keeps what was read of it while it is read again', async (t) => {
  const listed = (state, rev) => boxed([doing('count', state, crew(three, { more: 1, rev }))]);
  const c = centerOf(t, [listed('working', 1)]);
  const all = [...three, helper('d', 'Docs', 'finished'), helper('w4', 'Worker 4', 'running')];
  c.details.count = { subagents: all };
  const pick = async (n) => {
    await c.tap(c.row('count'));
    await c.tap(classed(c.panel(), 'subagent')[n]);
  };
  const fetched = globalThis.fetch;
  const hang = () => { globalThis.fetch = (path, options) => (path.startsWith('api/session-details?') ? new Promise(() => {}) : fetched(path, options)); };
  c.details['count/d'] = { subagent: { ...all[3], needs: 'nothing', said: 'The guide is ready' } };
  await pick(1);
  assert.match(textOf(c.panel()), /The guide is ready/);
  hang();
  c.feed(listed('working', 2));
  assert.match(textOf(c.panel()), /The guide is ready/, 'until the new read comes');
  // At work, it says nothing once its session rests.
  globalThis.fetch = fetched;
  await c.tap('Close');
  c.details['count/w4'] = { subagent: { ...all[4], needs: 'nothing', said: 'Half way' } };
  await pick(0);
  assert.match(textOf(c.panel()), /Half way/);
  hang();
  c.feed(listed('idle', 3));
  assert.doesNotMatch(textOf(c.panel()), /Half way/);
});

// Where the rows of the boxes are: 60 px each, one under the other, in a page
// of 700.
function laidOut(t) {
  t.mock.method(Dom.prototype, 'getBoundingClientRect', function rect() {
    if (hasClass(this, 'scroll')) return { top: 0, bottom: 700, left: 0, right: 390 };
    let top = this;
    while (top.parent) top = top.parent;
    const rows = classed(top, 'center-box').flatMap((box) => all(box).filter((n) => n.tagName === 'BUTTON'));
    const at = rows.indexOf(this);
    return at < 0 ? { top: 0, bottom: 0, left: 0, right: 0 } : { top: 100 + at * 60, bottom: 160 + at * 60, left: hasClass(this, 'subagent') ? 40 : 10, right: 380 };
  });
}
const here = (session, agent) => ({ machine: 'm', session, ...(agent && { agent, name: agent }) });
const tells = (from, to, said, text) => ({ from, to, said, text });
const flying = (c) => ({ lights: classed(c.root, 'air-light').map((n) => n.className), notes: classed(c.root, 'air-note').map(textOf), last: classed(c.root, 'center-last').filter((n) => !n.hidden).map(textOf) });

test('Command center: a message goes by its line, then who gets it says who wrote and what, and a tap on the last one chooses them', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1e12 });
  laidOut(t);
  const c = centerOf(t, [boxed([doing('w', 'working', crew(three)), doing('v', 'working')])]);
  assert.deepEqual(flying(c), { lights: [], notes: [], last: [] });
  c.view.messages([tells(here('w', 'w1'), here('w'), 'result', 'All green')]);
  assert.deepEqual(flying(c), { lights: ['air-light result homeward'], notes: [], last: ['Worker 1 to Talk w: All green'] });
  t.mock.timers.tick(420);
  assert.deepEqual(flying(c), { lights: [], notes: ['From Worker 1: All green'], last: ['Worker 1 to Talk w: All green'] });
  // The rows drawn again keep it, and it goes by itself; the last one stays.
  c.feed(boxed([doing('w', 'working', crew(three)), doing('v', 'working', { title: 'Renamed' })]));
  assert.equal(flying(c).notes.length, 1);
  t.mock.timers.tick(2280);
  assert.deepEqual([flying(c).notes.length, flying(c).last.length], [0, 1]);
  await c.tap(classed(c.root, 'center-last')[0]);
  assert.equal(textOf(classed(c.root, 'center-to')[0]), 'Talk w');
  // To a subagent; the tap chooses whom it was to when it began.
  c.view.messages([tells(here('w'), here('w', 'w2'), 'reply', 'Use the short one')]);
  const [last] = classed(c.root, 'center-last');
  await last.fire('pointerdown');
  c.view.messages([tells({ you: true }, here('v'), 'message', 'Go on')]);
  assert.deepEqual(flying(c), { lights: ['air-light reply'], notes: ['From you: Go on'], last: ['You to Renamed: Go on'] });
  await last.click();
  assert.equal(textOf(classed(c.root, 'center-to')[0]), 'Worker 2 · Talk w');
  // A press that ended elsewhere leaves nothing for the next one, by keyboard
  // or by finger.
  for (const ends of ['pointercancel', 'keydown']) {
    c.view.messages([tells(here('w'), here('w', 'w2'), 'reply', 'Again')]);
    await last.fire('pointerdown');
    c.view.messages([tells({ you: true }, here('v'), 'message', 'Go on')]);
    await last.fire(ends);
    await last.click();
    assert.equal(textOf(classed(c.root, 'center-to')[0]), 'Renamed', ends);
  }
});

test('Command center: one light goes on each line and four in all, and those behind one go together', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1e12 });
  laidOut(t);
  const c = centerOf(t, [boxed([doing('a', 'working', crew(three)), doing('b', 'working', crew(three))])]);
  const lights = () => flying(c).lights.length;
  c.view.messages(['one', 'two', 'three'].map((text) => tells(here('a'), here('a', 'w1'), 'message', text)));
  assert.equal(lights(), 1);
  t.mock.timers.tick(420);
  assert.deepEqual(flying(c).notes, ['From Talk a: one']);
  assert.equal(lights(), 0, 'its line waits until who gets it shone');
  t.mock.timers.tick(220);
  assert.equal(lights(), 1);
  t.mock.timers.tick(420);
  assert.deepEqual(flying(c).notes, ['From Talk a: three'], 'the last one is read');
  t.mock.timers.tick(220);
  assert.equal(lights(), 0);
  c.view.messages(['a', 'b'].flatMap((id) => three.map((one) => tells(here(id), here(id, one.id), 'task', 'Go'))));
  assert.equal(lights(), 4);
  t.mock.timers.tick(420);
  t.mock.timers.tick(220);
  assert.equal(lights(), 2);
});

test('Command center: with reduced motion a message is said the same and nothing travels', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1e12 });
  laidOut(t);
  globalThis.matchMedia = (query) => ({ matches: query.includes('reduce') });
  t.after(() => { delete globalThis.matchMedia; });
  const c = centerOf(t, [boxed([doing('w', 'working', crew(three))])]);
  c.view.messages([tells(here('w', 'w1'), here('w'), 'question', 'Which port?')]);
  assert.deepEqual(flying(c), { lights: [], notes: ['From Worker 1: Which port?'], last: ['Worker 1 to Talk w: Which port?'] });
});

test('Command center: a hidden page shows no message, and none from before once it is back', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1e12 });
  laidOut(t);
  const c = centerOf(t, [boxed([doing('w', 'working', crew(three))])]);
  const one = [tells(here('w'), here('w', 'w1'), 'task', 'Go')];
  c.view.messages(one);
  assert.equal(flying(c).lights.length, 1);
  const none = { lights: [], notes: [], last: [] };
  const turn = (to) => {
    document.visibilityState = to;
    return document.fire('visibilitychange');
  };
  await turn('hidden');
  assert.deepEqual(flying(c), none);
  c.view.messages(one);
  assert.deepEqual(flying(c), none);
  await turn('visible');
  c.view.messages(one); // what waited in the stream
  t.mock.timers.tick(999);
  assert.deepEqual(flying(c), none);
  t.mock.timers.tick(1);
  c.view.messages(one);
  assert.equal(flying(c).lights.length, 1);
});

test('Command center: two sessions that wrote to each other say so on the line of their facts, the latest pairs only', (t) => {
  const ids = ['a', 'b', 'c', 'd', 'e', 'f'];
  const c = centerOf(t, [boxed(ids.map((id) => doing(id, 'working')))]);
  const says = (id) => classed(c.row(id), 'center-wrote').map(textOf);
  c.view.messages([tells(here('a'), here('b'), 'message', 'Hi')]);
  assert.deepEqual([says('a'), says('b'), says('c')], [['Wrote to Talk b · proj-a'], ['Talk a wrote to it · proj-b'], []]);
  c.view.messages([tells(here('b'), here('a'), 'message', 'Hi you')]);
  assert.deepEqual(says('a'), ['Talk b wrote to it · proj-a']);
  c.view.messages(['c', 'd', 'e'].map((id) => tells(here(id), here('f'), 'message', 'Hi')));
  c.view.messages([tells({ name: 'Elsewhere' }, here('f'), 'message', 'Hi')]);
  assert.deepEqual([says('a'), says('c')], [[], ['Wrote to Talk f · proj-c']]);
  assert.deepEqual(says('f'), ['Elsewhere wrote to it · proj-f']);
  // Nothing of it takes a tap.
  assert.match(rule('.center-air'), /pointer-events: none/);
});

test('Command center: a subagent’s step breaks only between words', async (t) => {
  const c = centerOf(t, [boxed([doing('steps', 'working', crew(three))])]);
  c.details['steps/w1'] = { subagent: { ...three[0], needs: 'nothing', steps: [{ text: 'Bash cargo test -- --nocapture', state: 'done' }] } };
  await c.tap(hanging(c)[0]);
  const [line] = byTag(classed(c.panel(), 'subagent-steps')[0], 'LI');
  assert.equal(textOf(line), 'Bash cargo test -- --nocapture');
  assert.deepEqual(classed(line, 'word').map(textOf), ['Bash', 'cargo', 'test', '--', '--nocapture']);
  assert.match(sheetCss, /\.subagent-steps \.word \{ display: inline-block; max-width: 100% \}/);
});

test('the Plan sheet names each task’s state', async (t) => {
  const env = conversationOf(t, { id: 's5', state: 'working', title: 'Plan', cwd: '/w' });
  const list = ['done', 'in_progress', 'blocked', 'pending', 'dropped'].map((status) => ({ title: `Task ${status}`, status }));
  env.stream.fire('snapshot', { messages: [{ role: 'assistant', content: [{ type: 'toolCall', id: 't', name: 'todo', arguments: {} }] },
    { role: 'toolResult', toolCallId: 't', content: '', details: { gentleTodo: { tasks: list } } }], state: { isStreaming: true }, questions: [] });
  await settle();
  await classed(env.root, 'todo-pill')[0].click();
  assert.equal(byTag(env.appEl, 'H2').at(-1).textContent, 'Plan');
  assert.deepEqual(classed(env.appEl, 'ps').map(textOf), ['Done', 'Doing', 'Blocked', 'Pending', 'Dropped']);
});

// Last: the folder chosen here is kept until the page closes, for any test after.
test('Command center: a session starts in the folder chosen, and with no place for it the text waits', async (t) => {
  const near = boxed([], { id: 'near', name: 'near' });
  const far = (extra) => boxed([doing('x', 'idle'), doing('y', 'idle')], { id: 'far', name: 'far', host: false, ...extra });
  const c = centerOf(t, [near]);
  const picked = () => textOf(classed(c.root, 'center-pick')[0]);
  const folders = () => byTag(c.appEl, 'BUTTON').filter((b) => hasClass(b, 'opt'));
  await c.write('build it');
  assert.equal(picked(), 'Choose a workspace');
  await c.tap('Send');
  assert.equal(byTag(c.appEl, 'H2')[0]?.textContent, 'Start the session in', 'the chooser opens');
  assert.equal(folders().length, 0);
  await buttonNamed(c.appEl, 'Close').click();
  assert.deepEqual(c.posts, []);
  assert.equal(c.field().value, 'build it');

  c.feed(near, far());
  await c.tap(classed(c.root, 'center-pick')[0]);
  await folders().find((b) => textOf(b).startsWith('y')).click();
  assert.match(picked(), /y · far/);
  c.feed(near, far({ status: 'unreachable' }));
  assert.equal(picked(), 'Choose a workspace', 'its machine went: no other takes its place unsaid');
  await c.tap('Send');
  await buttonNamed(c.appEl, 'Close').click();
  assert.deepEqual(c.posts, []);
  assert.equal(c.field().value, 'build it');
  c.feed(near, far());
  await c.tap('Send');
  assert.deepEqual(c.posts, [['api/open', { machine: 'far', cwd: '/w/y' }],
    ['api/command', { machine: 'far', session: 'fresh', command: { type: 'prompt', message: 'build it', streamingBehavior: 'steer' } }]]);
});

// A session's card, as its details say it.
const card = { asked: 'Fix the build', said: 'One line is **missing**.', model: 'big-1', effort: 'high',
  steps: [{ text: 'Read src/a.rs', state: 'done' }, { text: 'Bash make', state: 'failed' }], context: { tokens: 4150, window: 200000 } };
const parts = (panel) => all(panel).filter((n) => n.tagName === 'H3').map((n) => n.childNodes[0].textContent);

test('Command center: a session’s card says what it was asked, did and said, its to-do, its subagents and what it runs on', async (t) => {
  const crew = [{ id: 'w1', name: 'Worker 1', agent: 'worker 1', state: 'finished', task: 'Task w1' }];
  const c = centerOf(t, [boxed([doing('w', 'working', { state: 'working', todo: plan, subagents: { shown: crew, more: 0, rev: 1 } }), asks('a', 1, { id: 'q' }),
    doing('i', 'idle'), doing('z', 'asleep', { hibernated: true }), doing('f', 'failed', { failed: '529 overloaded' })])]);
  for (const id of ['w', 'a', 'i', 'z', 'f']) c.details[id] = { ...card, todo: tasks, subagents: crew };
  await c.tap('1 idle · 1 asleep');
  for (const id of ['w', 'i', 'z']) {
    await c.tap(c.row(id));
    assert.deepEqual(parts(c.panel()), ['What it was last asked', 'What it did lately', 'What it last said', 'Its to-do', 'Its subagents'], id);
    for (const text of ['Fix the build', 'Read src/a.rs', 'Bash make', 'One line is missing.', 'Worker 1', 'big-1 · high', `${(4150).toLocaleString()} / ${(200000).toLocaleString()} · 2%`]) {
      assert.ok(textOf(c.panel()).includes(text), `${id}: ${text}`);
    }
  }
  await c.tap(c.queue()[0]);
  const order = textOf(c.panel());
  assert.ok(order.indexOf('Which for a?') < order.indexOf('Fix the build'), 'what it needs comes first');
  await c.tap(classed(c.root, 'center-failed')[0]);
  assert.match(textOf(c.panel()), /529 overloaded.*Fix the build/);
  // One out of reach is as it was listed, with nothing read as if it were now.
  c.feed(boxed([doing('w', 'unknown', { state: 'idle' })], { status: 'unreachable' }));
  await c.tap(c.row('w') || '1 sessions from before');
  if (c.row('w') && c.panel().hidden) await c.tap(c.row('w'));
  assert.doesNotMatch(textOf(c.panel()), /Fix the build/);
});

test('Command center: a card says what isn’t known of a session, and with an older server that its machine is to be updated', async (t) => {
  const c = centerOf(t, [boxed([doing('w', 'working', { todo: plan })])]);
  c.details.w = { card: true };
  await c.tap(c.row('w'));
  assert.match(textOf(c.panel()), /What it did isn’t known here\./);
  await c.tap('Close');
  c.details.w = {};
  await c.tap(c.row('w'));
  assert.doesNotMatch(textOf(c.panel()), /isn’t known here/);
  assert.match(textOf(c.panel()), /Update Gentle Shell on studio to see here what this session was asked, did and said\./);
  assert.deepEqual(parts(c.panel()), ['Its to-do']);
  assert.equal(classed(c.panel(), 'kvs').length, 0);
});

test('Command center: a session at rest shows the to-do it left, and one of another list never counts as this one', async (t) => {
  const c = centerOf(t, [boxed([doing('w', 'working', { todo: plan })])]);
  c.details.w = { todo: tasks };
  await c.tap(c.row('w'));
  const lines = () => byTag(classed(c.panel(), 'plan')[0] ?? c.panel(), 'LI').map((line) => classed(line, 'pt')[0]?.textContent);
  assert.equal(lines()[0], 'Find it');
  // The list moved on: until its own tasks come, the old ones aren't its.
  let give;
  const fetched = globalThis.fetch;
  globalThis.fetch = (path, options) => (path.startsWith('api/session-details?') ? new Promise((done) => { give = done; }) : fetched(path, options));
  c.feed(boxed([doing('w', 'working', { todo: { done: 0, doing: 0, blocked: 0, total: 1, rev: 9 } })]));
  assert.match(textOf(c.panel()), /0 of 1/);
  assert.equal(classed(c.panel(), 'plan').length, 0);
  give(answer({ todo: [{ title: 'New one', status: 'pending' }] }));
  await settled();
  assert.deepEqual(lines(), ['New one']);
  globalThis.fetch = fetched;
  c.details.w = { todo: [{ title: 'New one', status: 'done' }] };
  c.feed(boxed([doing('w', 'idle')]));
  await settled();
  assert.match(textOf(c.panel()), /Its to-do1 of 1/);
});

test('Command center: a long text shows its first lines, and all of it when asked', async (t) => {
  const c = centerOf(t, [boxed([doing('w', 'working')])]);
  c.details.w = { ...card, asked: 'word '.repeat(300) };
  await c.tap(c.row('w'));
  assert.equal(classed(c.panel(), 'clamped').length, 1);
  await c.tap('Show all of it');
  assert.equal(classed(c.panel(), 'clamped').length, 0);
  await c.tap('Show less');
  assert.equal(classed(c.panel(), 'clamped').length, 1);
  assert.match(rule('.center-panel .clamped'), /overflow: hidden/);
});

test('Command center: a subagent’s card says what it runs on, spent and took, only what is known; and one of a session asleep opens', async (t) => {
  const one = { id: 'w1', name: 'Worker 1', agent: 'worker 1', state: 'finished' };
  const c = centerOf(t, [boxed([doing('z', 'asleep', { hibernated: true })])]);
  c.details.z = { subagents: [one] };
  c.details['z/w1'] = { subagent: { ...one, needs: 'nothing', model: 'lab/big-1 · high', tokens: 34210, cost: 0.27, elapsed: 65000, turns: 3, toolCalls: 7 } };
  await c.tap('1 asleep');
  await c.tap(c.row('z'));
  await c.tap(classed(c.panel(), 'subagent')[0]);
  const rows = () => classed(c.panel(), 'kv').map((row) => row.childNodes.map(textOf).join(': '));
  assert.deepEqual(rows(), ['Model: lab/big-1 · high', `Tokens: ${(34210).toLocaleString()}`, 'Cost: $0.270', 'Time: 1m 5s', 'Turns: 3', 'Tools used: 7']);
  assert.match(textOf(c.panel()), /What it did isn’t known here/);
  c.details['z/w1'] = { subagent: { ...one, needs: 'nothing', cost: null } };
  await c.tap(buttonNamed(c.panel(), 'Back to “Talk z”') || 'See “Talk z”');
  await c.tap(classed(c.panel(), 'subagent')[0]);
  assert.deepEqual(rows(), []);
});

test('Command center: a long word breaks inside its card, which is one column no wider than the page', () => {
  for (const box of ['.center-panel:not([hidden])', '.ask']) {
    assert.match(rule(box), /grid-template-columns: minmax\(0, 1fr\)/, box);
    assert.match(rule(box), /overflow-wrap: anywhere/, box);
  }
});

// -- Back

const headingOf = (root) => textOf(byTag(root, 'H1')[0]);
const cardOf = (root) => { const panel = classed(root, 'center-panel')[0]; return panel && !panel.hidden ? textOf(byTag(panel, 'H2')[0]) : null; };
const arrow = (root) => ofClass(root, 'back')[0];

for (const [how, step] of [['its own arrow', async (v) => {
  const inCard = classed(v.root, 'center-back')[0];
  if (inCard && cardOf(v.root)) await inCard.click();
  else await v.follow(arrow(v.root));
  await nextTurn();
}], ['the browser’s Back', (v) => v.back()]]) {
  test(`Back, by ${how}, goes from a conversation to its subagent’s card, its session’s and the list, with everything as it was`, async (t) => {
    const v = await phoneViews(t, `en-x-back-${how.length}`, (path) => (path.startsWith('api/session-details?') ? answer({}) : assert.fail(path)));
    const { root, sources } = v;
    const crew = { shown: [{ id: 'w1', name: 'Worker 1', agent: 'worker 1', state: 'running' }], more: 0, rev: 1 };
    sources[0].fire('machines', [boxed([doing('w', 'working', { subagents: crew }), doing('i', 'idle')])]);
    await buttonNamed(root, '1 idle').click();
    await searchSessions(root, 'Talk');
    const scroll = () => classed(root, 'scroll')[0];
    scroll().scrollTop = 120;
    await classed(root, 'center-row')[0].click();
    const field = () => byTag(root, 'TEXTAREA')[0];
    field().value = 'half a thought';
    await field().fire('input');
    await classed(classed(root, 'center-panel')[0], 'subagent')[0].click();
    assert.equal(cardOf(root), 'Worker 1');
    await step(v);
    assert.deepEqual([cardOf(root), field().value], ['Talk w', 'half a thought']);
    scroll().scrollTop = 40;
    await v.follow(byTag(classed(root, 'center-panel')[0], 'A').find((a) => textOf(a) === 'Open session'));
    assert.equal(location.hash, '#/s/m/w');
    await step(v);
    assert.deepEqual([headingOf(root), cardOf(root), field().value, scroll().scrollTop], ['Command center', 'Talk w', 'half a thought', 40]);
    await step(v);
    assert.deepEqual([headingOf(root), cardOf(root), scroll().scrollTop], ['Command center', null, 120]);
    assert.equal(byTag(root, 'INPUT').find((el) => el.getAttribute('type') === 'search').value, 'Talk');
  });
}

test('a card has its way back above it, 44 px, in the phone’s language; its × and another card leave no step behind', async (t) => {
  const v = await phoneViews(t, 'es-x-back-card', (path) => (path.startsWith('api/session-details?') ? answer({}) : assert.fail(path)));
  const { root, sources } = v;
  const crew = { shown: [{ id: 'w1', name: 'Worker 1', agent: 'worker 1', state: 'running' }], more: 0, rev: 1 };
  sources[0].fire('machines', [boxed([doing('w', 'working', { subagents: crew }), doing('v', 'working')])]);
  const depth = history.entries.length;
  const panel = classed(root, 'center-panel')[0];
  await classed(root, 'center-row')[0].click();
  assert.equal(panel.childNodes[0].getAttribute('data-key'), 'back');
  assert.equal(textOf(panel.childNodes[0]), 'Volver al Centro de mando');
  assert.match(rule('.ghost'), /min-height: 44px/);
  await classed(panel, 'subagent')[0].click();
  assert.equal(textOf(panel.childNodes[0]), 'Volver a “Talk w”');
  await classed(root, 'center-row')[1].click();
  await nextTurn();
  assert.equal(cardOf(root), 'Talk v', 'another card takes the place of both');
  await v.back();
  assert.equal(cardOf(root), null);
  await classed(root, 'center-row')[0].click();
  await classed(panel, 'subagent')[0].click();
  await all(classed(root, 'center-to')[0]).find((n) => n.getAttribute?.('data-key') === 'close').click();
  await nextTurn();
  assert.equal(cardOf(root), null);
  assert.equal(headingOf(root), 'Centro de mando');
  await classed(root, 'center-row')[0].click();
  assert.equal(history.entries.length, depth + 1, 'closed, they are no step to go back over');
});

for (const from of ['its card', 'its subagent’s card']) {
  test(`closing a session opened from ${from} goes back to the list, ready for a new session`, async (t) => {
    const posts = [];
    const v = await phoneViews(t, `en-x-close-${from.length}`, (path, options) => {
      if (path.startsWith('api/session-details?')) return answer({});
      posts.push([path, JSON.parse(options.body)]);
      return answer({ ok: true });
    });
    const { root, sources } = v;
    const crew = { shown: [{ id: 'w1', name: 'Worker 1', agent: 'worker 1', state: 'running' }], more: 0, rev: 1 };
    const other = doing('v', 'working');
    sources[0].fire('machines', [boxed([doing('w', 'working', { subagents: crew }), other])]);
    const placeholder = () => byTag(root, 'TEXTAREA')[0].placeholder;
    const fresh = placeholder();
    const panel = () => classed(root, 'center-panel')[0];
    await classed(root, 'center-row')[0].click();
    if (from !== 'its card') await classed(panel(), 'subagent')[0].click();
    v.go('#/s/m/w');
    await buttonNamed(root, 'Details: machine, folder, model').click();
    await buttonNamed(v.appEl, 'Close this session…').click();
    await buttonNamed(v.appEl, 'Close session').click();
    await nextTurn();
    await nextTurn();
    assert.deepEqual(posts, [['api/close', { machine: 'm', session: 'w' }]]);
    // Its machine may take a while to stop listing it.
    for (const listed of [true, false]) {
      if (!listed) sources[0].fire('machines', [boxed([other])]);
      assert.deepEqual([headingOf(root), panel().hidden, placeholder()], ['Command center', true, fresh]);
      assert.doesNotMatch(textOf(root), /isn’t there anymore/);
    }
    assert.equal(history.state.cards?.length ?? 0, 0, 'no card is left to go back over');
  });
}

for (const [hash, above, title] of [['#/s/m/w', 'Back to the Command center', 'Command center'], ['#/spaces/folder/m/@%2Fw%2Fw', 'Back to Spaces', 'Spaces'],
  ['#/machines', 'Back to the Command center', 'Command center'], ['#/settings', 'Back to the Command center', 'Command center']]) {
  test(`${hash}, opened directly, goes back to the screen above it, by its arrow and by the browser’s Back`, async (t) => {
    for (const how of ['arrow', 'browser']) {
      const v = await phoneViews(t, `en-x-direct-${encodeURIComponent(hash)}-${how}`, (path) => (path === 'api/workspaces' ? answer({ workspaces: [] }) : answer({})), hash);
      v.sources[0].fire('machines', [boxed([doing('w', 'working')])]);
      assert.equal(location.hash, hash);
      assert.equal(arrow(v.root).getAttribute('aria-label'), above);
      if (how === 'arrow') await v.follow(arrow(v.root));
      else await v.back();
      assert.equal(headingOf(v.root), title);
    }
  });
}

test('Back leads to the screen each one was opened from, and never between two of them', async (t) => {
  const v = await phoneViews(t, 'en-x-origin', (path) => (path === 'api/workspaces' ? answer({ workspaces: [] }) : answer({})));
  const { root, sources } = v;
  sources[0].fire('machines', [boxed([doing('w', 'working'), doing('i', 'idle')])]);
  await v.follow(linkByHref(root, '#/spaces'));
  await searchSessions(root, 'w');
  await v.follow(linkByHref(root, '#/machines'));
  assert.equal(arrow(root).getAttribute('aria-label'), 'Back to Spaces', 'New session, from Spaces');
  await v.follow(arrow(root));
  assert.equal(headingOf(root), 'Spaces');
  assert.equal(byTag(root, 'INPUT').find((el) => el.getAttribute('type') === 'search').value, 'w');
  // A notification of another session, while one is being read.
  await v.follow(linkByHref(root, '#/'));
  v.go('#/s/m/w');
  v.go('#/s/m/i');
  assert.equal(arrow(root).getAttribute('aria-label'), 'Back to “Talk w”');
  const seen = [];
  for (let n = 0; n < 4; n += 1) {
    await v.back();
    seen.push(headingOf(root));
  }
  assert.deepEqual(seen, ['Talk w', 'Command center', 'Spaces', 'Command center']);
});

// -- a text on its way, and one written for a folder still to choose

test('Command center: a text on its way goes once though the screen is left, and what is written after it stays', async (t) => {
  let give;
  const c = centerOf(t, [boxed([doing('w', 'working')])], () => new Promise((done) => { give = done; }));
  await c.tap(c.row('w'));
  await c.write('go on');
  await c.down();
  buttonNamed(c.root, 'Send').click(); // it waits for its answer
  await settled();
  assert.equal(c.posts.length, 1);
  c.view.leave();
  const again = app.center();
  c.leaves.push(() => again.leave());
  await c.row('w').click();
  const send = () => byTag(classed(c.root, 'center-box-input')[0], 'BUTTON').at(-1);
  assert.equal(c.field().value, 'go on');
  assert.equal(send().disabled, true, 'it is still on its way');
  send().click();
  await c.write('go on, and test');
  give(answer({ ok: true, success: true }));
  await settled();
  assert.equal(c.posts.length, 1);
  assert.equal(c.said(), 'Sent.');
  assert.equal(c.field().value, 'go on, and test');
  assert.equal(send().disabled, false);
});

test('Command center: what was written for a new session waits, unsent, in the one started in another folder', async (t) => {
  copied(t, ['image/png']);
  globalThis.FileReader = class { readAsDataURL(file) { this.result = `data:${file.type};base64,AA==`; queueMicrotask(() => this.onload()); } };
  t.after(() => { delete globalThis.FileReader; });
  const posts = [];
  const v = await phoneViews(t, 'en-x-other-folder', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [] });
    if (path.startsWith('api/browse?')) return answer({ path: '/w', entries: [] });
    if (options?.method === 'POST') posts.push(path);
    return answer({ session: 'w' });
  });
  const { root, appEl, sources } = v;
  sources[0].fire('machines', [boxed([doing('w', 'working')])]);
  const field = () => byTag(root, 'TEXTAREA')[0];
  field().value = 'a new idea';
  await field().fire('input');
  await buttonNamed(root, 'Paste a copied image').click();
  await settled();
  assert.equal(byTag(classed(root, 'thumbs')[0], 'LI').length, 1);
  await classed(root, 'center-pick')[0].click();
  await nextTurn();
  await v.follow(byTag(appEl, 'A').find((a) => textOf(a) === 'Another folder'));
  assert.equal(headingOf(root), 'Machines');
  await nextTurn();
  if (!byTag(root, 'BUTTON').some((b) => /\/w|w$/.test(textOf(b)) && hasClass(b, 'primary') && !b.disabled)) {
    await byTag(root, 'BUTTON').find((b) => /studio/.test(textOf(b))).click();
    await nextTurn();
  }
  await byTag(root, 'BUTTON').find((b) => hasClass(b, 'primary')).click();
  await nextTurn();
  v.go(location.hash);
  assert.equal(location.hash, '#/s/m/w');
  assert.equal(field().value, 'a new idea');
  assert.equal(byTag(classed(root, 'thumbs')[0], 'LI').length, 1, 'its image goes along');
  assert.deepEqual(posts, ['api/open'], 'nothing was sent');
  v.go('#/');
  assert.equal(byTag(classed(root, 'thumbs')[0], 'LI').length, 0, 'and is for no other');
});

test('a new session opens without a choice of what runs it: its profile decides', async (t) => {
  const asked = [];
  const { root, sources, go } = await phoneViews(t, 'en-x-new', (path, options) => {
    asked.push(path.split('?')[0]);
    if (path.startsWith('api/browse?')) return answer({ path: '/work', entries: [] });
    if (path === 'api/workspaces') return answer({ workspaces: [] });
    assert.deepEqual(JSON.parse(options.body), { machine: 'm', cwd: '/work' });
    return answer({ session: 'n1' });
  });
  sources[0].fire('machines', [studio([])]);
  go('#/machines');
  await settled();
  assert.equal(byTag(root, 'UL').filter((ul) => ul.getAttribute('role') === 'radiogroup').length, 1, 'only the machines');
  await buttonNamed(root, 'Start in work').click();
  await settled();
  assert.ok(asked.includes('api/open'));
  assert.ok(!asked.includes('api/agents'));
});

test('a workspace adds an agent as any other, and no row says what runs it', async (t) => {
  const opened = [];
  const saved = [{ name: 'Web', root: '/web', color: 'teal' }];
  const { root, sources, go, follow } = await phoneViews(t, 'en-x-add', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: saved });
    opened.push([path, JSON.parse(options.body)]);
    return answer({ session: 'n1' });
  });
  sources[0].fire('machines', [studio([{ id: 'agy', cwd: '/web', title: 'Talk', state: 'idle', agent: 'antigravity' }], { sessionsKnown: true })]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, 'Web'));
  await settled();
  assert.doesNotMatch(textOf(linkByHref(root, '#/s/m/agy')), /Antigravity/);
  await buttonNamed(root, 'Add agent').click();
  const choices = all(root).filter((n) => n.getAttribute?.('role') === 'menuitem');
  assert.equal(textOf(choices[0]), 'Agent');
  assert.equal(choices.length, 2, 'an agent or a terminal');
  await choices[0].click();
  await settled();
  assert.deepEqual(opened, [['api/open', { machine: 'm', cwd: '/web' }]]);
});

test('Command center: a new session starts without a choice of agent, and no row says what runs one', async (t) => {
  const c = centerOf(t, [boxed([doing('w', 'working', { agent: 'claude' }), doing('i', 'working')])]);
  await settled();
  assert.doesNotMatch(textOf(c.row('w')), /Claude/);
  await c.tap(classed(c.root, 'center-pick')[0]);
  await byTag(sheetBodyOf(c), 'BUTTON').find((b) => textOf(b).startsWith('w')).click();
  await settled();
  assert.equal(classed(c.root, 'center-pick').length, 1);
  await c.write('build it');
  await c.tap('Send');
  assert.deepEqual(c.posts[0], ['api/open', { machine: 'm', cwd: '/w/w' }]);
});

test('a session that is over starts again in its folder, whatever ran it', async (t) => {
  const env = await agentScreen(t, { methods: [], entry: { agent: 'claude' } });
  env.sources.at(-1).fire('ended', { reason: 'closed' });
  await settled();
  await byTag(ofClass(env.root, 'ended')[0], 'BUTTON')[0].click();
  await settled();
  assert.deepEqual(env.opened, [{ machine: 'm', cwd: '/work/x' }]);
});

// A session's screen whose agent announces `methods` and answers a command
// with what `on` says of it.
async function agentScreen(t, { methods, on = {}, entry = {} }) {
  const asked = [];
  const opened = [];
  const env = page(t, [studio([{ id: 's1', state: 'idle', title: 'Work', cwd: '/work/x', ...entry }])], async (path, req) => {
    const body = JSON.parse(req.body);
    if (path === 'api/open') opened.push(body);
    if (path === 'api/desktop') {
      asked.push(body.method);
      return body.method === 'capabilities' ? (typeof methods === 'function' ? methods() : answer({ ok: true, data: { methods } })) : answer({ ok: true, data: {} });
    }
    const type = body.command?.type;
    if (type) asked.push(type === 'prompt' ? body.command.message : type);
    return on[type] ? answer({ type: 'response', success: false, error: on[type] }) : answer({ success: true, data: {}, session: 'n1', _path: path, _body: body });
  });
  const view = app.conversation('m', 's1');
  env.leaves.push(() => view.leave());
  const says = async () => {
    env.sources.at(-1).fire('snapshot', { messages: [], state: { isStreaming: false, model: { id: 'opus', name: 'Opus' }, thinkingLevel: 'high' }, questions: [] });
    await settled();
  };
  await says();
  const chips = () => ofClass(env.root, 'cbar')[0].childNodes.map((b) => b.getAttribute('aria-label').split(/[: ]/)[0]);
  return { ...env, asked, opened, says, chips, chip: (name) => ofClass(env.root, 'cbar')[0].childNodes.find((b) => b.getAttribute('aria-label').startsWith(name)) };
}

test('a session shows only what its agent announces, and is never asked for the rest', async (t) => {
  const env = await agentScreen(t, { methods: ['capabilities', 'get_snapshot', 'list_subagents', 'cancel_subagent'], entry: { agent: 'claude' } });
  assert.doesNotMatch(textOf(ofClass(env.root, 'convhead')[0]), /Claude/);
  assert.deepEqual(env.chips(), ['Model', 'Effort', 'Context', 'Subagents']);
  assert.deepEqual(env.asked.filter((name) => !name.startsWith('get_s')), ['capabilities', 'list_subagents']);
  // Without past conversations to list, `/resume` is a message like any other.
  const field = byTag(env.root, 'TEXTAREA').find((n) => n.getAttribute('id') === 'composer');
  field.value = '/resume';
  await classed(env.root, 'composer')[0].fire('submit');
  await settled();
  assert.equal(env.asked.at(-1), '/resume');
  assert.equal(ofClass(env.appEl, 'sheet-back').length, 0);
});

test('Gentle Shell keeps every control, unnamed, and a lost announcement is asked for again', async (t) => {
  let lost = true;
  const methods = ['list_subagents', 'list_jobs', 'get_changes', 'get_profile_binding', 'get_config'];
  const env = await agentScreen(t, { methods: () => (lost ? answer({ error: 'no answer' }, 502) : answer({ ok: true, data: { methods } })) });
  const every = ['Model', 'Effort', 'Context', 'Profiles', 'Subagents', 'Background', 'Changes'];
  assert.doesNotMatch(textOf(ofClass(env.root, 'convhead')[0]), /Gentle Shell/);
  assert.deepEqual(env.chips(), every);
  assert.ok(!env.asked.includes('list_jobs'), 'nothing it has not announced');
  lost = false;
  await env.says();
  assert.deepEqual(env.chips(), every);
  for (const method of methods.slice(0, 4)) assert.ok(env.asked.includes(method), method);
});

test('a control goes once its session says it doesn’t know the command, and stays after any other failure', async (t) => {
  const env = await agentScreen(t, { methods: [], on: { get_session_stats: 'Unknown command: get_session_stats', set_thinking_level: 'Unknown command: set_thinking_level', get_available_models: 'no network' } });
  assert.deepEqual(env.chips(), ['Model', 'Effort']);
  await env.chip('Effort').click();
  await settled();
  await byTag(sheetBodyOf(env), 'BUTTON')[0].click();
  await settled();
  await env.chip('Model').click();
  await settled();
  assert.deepEqual(env.chips(), ['Model']);
});

test('Stats asks a session that announces the usage, and none that doesn’t', async (t) => {
  const asked = [];
  const { root, sources, go } = await phoneViews(t, 'en-x-stats', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [] });
    const { session, method } = JSON.parse(options.body);
    asked.push([session, method]);
    if (method === 'capabilities') return answer({ ok: true, data: { methods: session === 'gs' ? ['get_subscription_usage'] : ['capabilities'] } });
    return answer({ ok: true, data: { providers: [{ provider: 'openai', limits: [] }] } });
  });
  sources[0].fire('machines', [studio([{ id: 'cc', state: 'working' }, { id: 'gs', state: 'idle' }]),
    studio([{ id: 'only', state: 'idle' }], { id: 'far', host: false })]);
  go('#/stats');
  await settled();
  assert.deepEqual(asked.toSorted(), [['cc', 'capabilities'], ['gs', 'capabilities'], ['gs', 'get_subscription_usage'], ['only', 'capabilities']]);
  assert.match(textOf(root), /OpenAI/);
  assert.match(textOf(root), /No subscription usage reported/);
});

test('Stats goes on to the next session when one fails, and tells why only when none answers', async (t) => {
  const usage = ['get_subscription_usage'];
  const fails = (why) => answer({ ok: false, error: { message: why } });
  const { root, sources, go } = await phoneViews(t, 'en-x-stats-fails', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [] });
    const { session, method } = JSON.parse(options.body);
    if (session.startsWith('lost')) return fails(`${session} is gone`);
    if (method === 'capabilities') return answer({ ok: true, data: { methods: session === 'none' ? [] : usage } });
    if (session === 'broken') return fails('broken has none');
    return answer({ ok: true, data: { providers: [{ provider: session === 'gs' ? 'openai' : 'anthropic', limits: [] }] } });
  });
  const sessions = (...ids) => ids.map((id) => ({ id, state: 'idle' }));
  const shown = async (machine, ...ids) => {
    sources[0].fire('machines', [studio(sessions(...ids), { id: machine, host: false })]);
    go('#/machines');
    await settled();
    go('#/stats');
    await settled();
    return textOf(root);
  };
  assert.match(await shown('a', 'lost', 'gs'), /OpenAI/);
  assert.match(await shown('b', 'broken', 'gs'), /OpenAI/);
  const refused = await shown('c', 'lost', 'none');
  assert.match(refused, /No subscription usage reported/);
  assert.doesNotMatch(refused, /is gone/);
  const lost = await shown('d', 'lost', 'lost2');
  assert.match(lost, /lost is gone/);
  assert.doesNotMatch(lost, /lost2/);
  // One that has it and can't say it isn't one without it.
  assert.match(await shown('e', 'broken', 'none'), /broken has none/);
});
