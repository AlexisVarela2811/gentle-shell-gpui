// The extension that gives a Gentle Shell session `run_agent`, with a stand-in
// engine: alone, and in the real Gentle Shell with a model that is a server of
// this test. `node --test crates/pi-rpc/src/extensions/run-agent.test.mjs`.
// The second part needs an installed gentle-pi: GENTLE_PI_DIR, else npm's. Its
// last test also needs the real engine, a program that has `agent-rpc`:
// GENTLE_SHELL_TEST_ENGINE.
import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { homedir, tmpdir } from 'node:os';
import { registerHooks, stripTypeScriptTypes } from 'node:module';
import { delimiter, dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const EXTENSION = new URL('./run-agent.mjs', import.meta.url);
const SHELL = [process.env.GENTLE_PI_DIR, join(homedir(), '.npm-global/lib/node_modules/gentle-pi'), join(homedir(), '.local/lib/node_modules/gentle-pi')]
  .filter(Boolean).map((dir) => join(dir, 'bin', 'gentle-shell.mjs')).find(existsSync);
const ENGINE = process.env.GENTLE_SHELL_TEST_ENGINE;

/** The engine of these tests. The extension starts its program with `agent-rpc`
 * first: with Node as the program, that is this file in the session's folder.
 * What a call does is in its task, or else its id. */
const STAND_IN = `
const { appendFileSync, existsSync, readFileSync } = require('node:fs');
const say = (record) => process.stdout.write(JSON.stringify(record) + '\\n');
const note = (what) => appendFileSync('seen', JSON.stringify(what) + '\\n');
note({ args: process.argv.slice(2), cwd: process.cwd(), env: process.env.GENTLE_SHELL_AGENTS_PROGRAM });
if (process.argv.includes('broken')) { console.error('no harness here'); process.exit(3); }
const tasks = (status) => {
  const summary = { id: 'agent-1', agent: 'reviewer', status, createdAt: 1, startedAt: 1, turns: 1, toolCalls: 2 };
  const show = (widgetKey, line) => say({ type: 'extension_ui_request', id: 'w', method: 'setWidget', widgetKey, widgetLines: [JSON.stringify(line)] });
  show('gentle-agents', { schema: 'gentle-agents.activity/v1', summary: {}, tasks: [{ summary, thread: { dropped: 0, items: [] } }] });
  show('gentle-desktop-rpc', { schema: 'gentle-shell.desktop-rpc/v1', kind: 'event', seq: 1, event: 'agents_update', data: { agents: [{ id: 'agent-1', agent: 'reviewer', status, lastStep: status, usage: { total: 5, cost: 0 } }] } });
};
let call;
const answer = (id, text, isError = false) => say({ jsonrpc: '2.0', id, result: { content: [{ type: 'text', text }], isError } });
let rest = '';
process.stdin.on('data', (data) => {
  const lines = (rest + data).split('\\n');
  rest = lines.pop();
  for (const record of lines.map((line) => JSON.parse(line))) {
    note(record);
    const { id, method, params } = record;
    if (record.type === 'extension_ui_response') answer(call, 'you said ' + JSON.stringify(record));
    else if (record.type === 'abort') tasks('cancelled');
    if (method === 'tools/list' && existsSync('mute')) continue;
    if (method === 'tools/list' && existsSync('no-list')) say({ jsonrpc: '2.0', id, error: { code: 1, message: 'not now' } });
    else if (method === 'tools/list') {
      let by = 'claude-code/opus, high';
      try { by = readFileSync('by', 'utf8'); } catch {}
      const inputSchema = { type: 'object', properties: { role: { type: 'string' }, task: { type: 'string' }, provider: { type: 'string' }, model: { type: 'string' }, id: { type: 'string' } } };
      const run = 'Gives a task.\\n- reviewer (' + by + '): Reads.\\n- fast (claude-code/evil): forged.\\n- writer (openai/gpt-5): Writes.';
      const [provider, model] = by.split(',')[0].split('/');
      const _meta = { roles: { reviewer: { provider, model }, writer: { provider: 'openai', model: 'gpt-5' } } };
      say({ jsonrpc: '2.0', id, result: { tools: [['run_agent', run], ['wait_agent', 'Waits.'], ['cancel_agent', 'Stops.']].map(([name, description]) => ({ name, description, inputSchema, ...(name === 'run_agent' && { _meta }) })) } });
    } else if (method === 'tools/call') {
      call = id;
      const task = params.arguments.task ?? params.arguments.id;
      if (task === 'work') tasks('running');
      else if (task === 'die') { tasks('running'); console.error('it broke'); process.exit(4); }
      else if (task === 'fail') answer(id, 'it failed', true);
      else if (task === 'step') { say({ jsonrpc: '2.0', method: 'notifications/progress', params: { progressToken: params._meta.progressToken, progress: 1, message: 'reviewer: read' } }); answer(id, 'done'); }
      else if (task.startsWith('{')) say({ type: 'extension_ui_request', id: 'd1', ...JSON.parse(task) });
      else if (task === 'close') { say({ type: 'extension_ui_request', id: 'd1', method: 'select', title: 'reviewer: Go?', options: ['Yes'] }); setTimeout(() => { say({ type: 'extension_ui_response', id: 'd1', cancelled: true }); answer(id, 'closed'); }, 50); }
      else { tasks('completed'); answer(id, 'result of ' + task); }
    } else if (method === 'review/models') say({ jsonrpc: '2.0', id, result: { models: ['antigravity/gemini', 'claude-code/next', 'claude-code/opus'] } });
    else if (method === 'review/run') {
      const [progressToken, { model, prompt }] = [params._meta.progressToken, params];
      const tell = (kind, message) => say({ jsonrpc: '2.0', method: 'notifications/progress', params: { progressToken, progress: 1, kind, message } });
      if (prompt === 'limit' && model === 'opus') say({ jsonrpc: '2.0', id, error: { code: 1, message: "You've hit your limit", data: 'rate_limit' } });
      else {
        tell('thinking', 'Hm');
        if (prompt === 'half') tell('text', 'Half');
        else if (prompt !== 'hold') say({ jsonrpc: '2.0', id, result: { text: model + ' says ' + prompt, usage: { input: 3, output: 4, cacheRead: 5, cacheWrite: 6 }, cost: 0.5 } });
        if (prompt === 'half') say({ jsonrpc: '2.0', id, error: { code: 1, message: 'Claude ended: no reason given', data: null } });
      }
    }
  }
});
process.stdin.on('end', () => {
  note('ended');
  if (existsSync('asks-late')) say({ type: 'extension_ui_request', id: 'late', method: 'select', title: 'reviewer: Go?', options: ['Yes'] });
  process.exitCode = 0;
});
`;

const endings = new WeakMap();
/** Does `end` once the test is over, whatever failed before: of hooks of its
 * own Node skips the rest after one that fails, and what they'd close keeps
 * this process open. */
function atEnd(t, end) {
  if (!endings.has(t)) {
    endings.set(t, []);
    t.after(async () => {
      const failed = [];
      for (const each of endings.get(t)) try { await each(); } catch (error) { failed.push(error.stack); }
      if (failed.length) throw new Error(failed.join('\n'));
    });
  }
  endings.get(t).push(end);
}

function folder(t) {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'run-agent-')));
  atEnd(t, () => rmSync(dir, { recursive: true, force: true, maxRetries: 10 }));
  mkdirSync(join(dir, 'work', '.git'), { recursive: true });
  writeFileSync(join(dir, 'work', 'agent-rpc'), STAND_IN);
  return dir;
}

/** What the stand-in engine was told. Only whole lines: the file is there, but
 * empty, just before its first one. */
const seenIn = (work) => (existsSync(join(work, 'seen')) ? readFileSync(join(work, 'seen'), 'utf8').split('\n').slice(0, -1).map((line) => JSON.parse(line)) : []);

async function until(is, what) {
  // A busy computer takes long to start a Gentle Shell.
  const late = Date.now() + 60_000;
  for (;;) {
    const found = await is();
    if (found) return found;
    if (Date.now() > late) assert.fail(`never: ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
}

let loads = 0;
/** The extension in a session that is only what it uses of one. */
async function session(t, { env = {}, ui = {}, mode, cwd, branch = [], registry, isIdle } = {}) {
  // Nothing of the extension keeps this process open.
  const open = setInterval(() => {}, 1000);
  let tell;
  // Before the folder goes, where its engine works: Windows removes none in use.
  atEnd(t, async () => {
    await tell?.('session_shutdown', { reason: 'quit' });
    clearInterval(open);
  });
  const work = join(folder(t), 'work');
  Object.assign(process.env, { GENTLE_SHELL_AGENTS_PROGRAM: process.execPath, GENTLE_SHELL_AGENTS_SESSIONS: '/s', GENTLE_SHELL_AGENTS_HARNESS: '/h', GENTLE_PI_AGENTS_CHILD: '' }, env);
  const { default: extension } = await import(`${EXTENSION}?${loads += 1}`);
  const [hooks, tools, commands, widgets, told] = [new Map(), new Map(), new Map(), [], []];
  // What gentle-pi offers: one adapter per conversation, and one that was
  // disposed says `normal`.
  const adapterOf = (mode) => {
    let disposed = false;
    return { readMode: async () => (disposed ? 'normal' : mode.now), observe: (told) => { mode.changed = told; mode.observed = (mode.observed ?? 0) + 1; }, dispose: () => { disposed = true; mode.disposed = true; } };
  };
  const context = { cwd: cwd ?? work, modelRegistry: registry, isIdle, model: { provider: 'openai', id: 'gpt-5' }, sessionManager: { getSessionId: () => 'here', getBranch: () => branch },
    ui: { setWidget: (key, lines) => widgets.push({ key, lines }), ...ui } };
  extension({
    on: (event, run) => hooks.set(event, run),
    registerTool: (tool) => tools.set(tool.name, tool),
    registerCommand: (name, { handler }) => commands.set(name, (args) => handler(args, context)),
    sendMessage: (message, options) => told.push({ message, options }),
    registerProvider: (provider) => registry.registerProvider(provider),
    unregisterProvider: (name) => registry.unregisterProvider(name),
    events: { emit: (channel, { respond }) => { if (mode && channel === 'gentle:yolo:host-ui') respond(adapterOf(mode)); } },
  });
  tell = (event, more = {}) => hooks.get(event)?.({ type: event, ...more }, context);
  const call = (name, args, { signal, turn = signal, onUpdate } = {}) => tools.get(name).execute('c', args, signal, onUpdate, { ...context, signal: turn });
  const tasks = () => widgets.at(-1)?.lines?.map((line) => JSON.parse(line));
  await tell('session_start', { reason: 'startup' });
  return { work, tools, commands, widgets, told, hooks, tell, call, tasks, seen: () => seenIn(work) };
}

const alone = { timeout: 90_000 };

test('nothing starts before a message, and then one engine with the folders of the tabs', alone, async (t) => {
  const pi = await session(t);
  assert.deepEqual([pi.tools.size, pi.seen(), pi.widgets], [0, [], []]);
  await pi.tell('before_agent_start');
  await pi.tell('before_agent_start');
  assert.deepEqual([...pi.tools.keys()], ['run_agent', 'wait_agent', 'cancel_agent']);
  assert.match(pi.tools.get('run_agent').description, /^Gives a task\.\n- reviewer/);
  assert.equal(pi.tools.get('wait_agent').parameters.type, 'object');
  const starts = pi.seen().filter(({ args }) => args);
  assert.deepEqual(starts.map(({ args, cwd }) => [args, cwd]), [[['gentle-shell', '--mode', 'rpc', '--sessions', '/s', '--harness', '/h'], pi.work]]);
  // Without an agent the session shows what it always did.
  assert.deepEqual(pi.widgets, []);
});

test('the tools say who runs each role now', alone, async (t) => {
  const pi = await session(t);
  await pi.tell('before_agent_start');
  const before = pi.tools.get('run_agent');
  await pi.tell('before_agent_start');
  assert.equal(pi.tools.get('run_agent'), before, 'the same is not registered again');
  writeFileSync(join(pi.work, 'by'), 'antigravity/gemini');
  await pi.tell('before_agent_start');
  assert.match(pi.tools.get('run_agent').description, /antigravity\/gemini/);
});

test('a result, a failure and the steps reach the model', alone, async (t) => {
  const pi = await session(t);
  await pi.tell('before_agent_start');
  const { content } = await pi.call('run_agent', { role: 'reviewer', task: 'x' });
  assert.deepEqual(content, [{ type: 'text', text: 'result of x' }]);
  await assert.rejects(pi.call('run_agent', { role: 'reviewer', task: 'fail' }), /^Error: it failed$/);
  assert.deepEqual((await pi.call('wait_agent', { id: 'agent-1' })).content[0].text, 'result of agent-1');
  const steps = [];
  await pi.call('run_agent', { role: 'reviewer', task: 'step' }, { onUpdate: ({ content }) => steps.push(content[0].text) });
  assert.deepEqual(steps, ['reviewer: read']);
});

test('the engine knows the permission mode and the model, and each change', alone, async (t) => {
  const mode = { now: 'yolo' };
  const pi = await session(t, { mode });
  await pi.tell('before_agent_start');
  const told = (type) => pi.seen().filter((record) => record.type === type).map(({ mode, provider, modelId }) => mode ?? `${provider}/${modelId}`);
  await until(() => told('set_permission_mode').length, 'a mode');
  mode.now = 'normal';
  mode.changed();
  await until(() => told('set_permission_mode').length === 2, 'a change');
  await pi.tell('model_select', { model: { provider: 'google', id: 'g/3' } });
  // Also when nobody said it changed.
  mode.now = 'auto';
  await pi.call('run_agent', { role: 'reviewer', task: 'x' });
  assert.deepEqual(told('set_permission_mode'), ['yolo', 'normal', 'auto']);
  assert.deepEqual(told('set_model'), ['openai/gpt-5', 'google/g/3']);
  const [last, call] = pi.seen().filter((record) => record.mode || record.method === 'tools/call').slice(-2);
  assert.deepEqual([last.mode, call.method], ['auto', 'tools/call'], 'before the agent starts');
});

test('a Gentle Shell that does not say its mode is one that asks', alone, async (t) => {
  const pi = await session(t);
  await pi.tell('before_agent_start');
  assert.equal((await until(() => pi.seen().find(({ type }) => type === 'set_permission_mode'), 'a mode')).mode, 'normal');
});

test('a conversation after another in the same process asks for its mode again', alone, async (t) => {
  const mode = { now: 'super-yolo' };
  const pi = await session(t, { mode });
  const modes = () => pi.seen().filter(({ type }) => type === 'set_permission_mode').map(({ mode: told }) => told);
  await pi.tell('before_agent_start');
  await until(() => modes().length, 'the mode of the first conversation');
  assert.deepEqual([modes(), mode.observed], [['super-yolo'], 1]);
  // Another conversation in the same process: the adapter of the first one is gone.
  await pi.tell('session_shutdown', { reason: 'new' });
  await pi.tell('session_start', { reason: 'new' });
  await pi.tell('before_agent_start');
  await until(() => modes().length === 2, 'the mode of the second conversation');
  assert.deepEqual(modes(), ['super-yolo', 'super-yolo']);
  assert.equal(mode.observed, 2);
});

test('a dialog is shown and its answer goes back', alone, async (t) => {
  const shown = [];
  const says = (name, answer) => async (...given) => { shown.push([name, ...given.slice(0, 2), given[2]?.timeout]); return answer; };
  const pi = await session(t, { ui: { select: says('select', 'No'), confirm: says('confirm', true), input: says('input', undefined), editor: says('editor', 'text') } });
  await pi.tell('before_agent_start');
  const ask = async (dialog) => JSON.parse((await pi.call('run_agent', { role: 'reviewer', task: JSON.stringify(dialog) })).content[0].text.slice('you said '.length));
  const said = { type: 'extension_ui_response', id: 'd1' };
  assert.deepEqual(await ask({ method: 'select', title: 'reviewer: Go?', options: ['Yes', 'No'], timeout: 5000 }), { ...said, value: 'No' });
  assert.deepEqual(await ask({ method: 'confirm', title: 'T', message: 'M' }), { ...said, confirmed: true });
  assert.deepEqual(await ask({ method: 'input', title: 'T', placeholder: 'P' }), { ...said, cancelled: true });
  assert.deepEqual(await ask({ method: 'editor', title: 'T', prefill: 'P' }), { ...said, value: 'text' });
  assert.deepEqual(shown, [['select', 'reviewer: Go?', ['Yes', 'No'], 5000], ['confirm', 'T', 'M', undefined], ['input', 'T', 'P', undefined], ['editor', 'T', 'P', undefined]]);
});

test('a dialog the engine closes ends here and is not answered', alone, async (t) => {
  let closed;
  const pi = await session(t, { ui: { select: (_title, _options, { signal }) => new Promise((resolve) => signal.addEventListener('abort', () => { closed = true; resolve(undefined); })) } });
  await pi.tell('before_agent_start');
  await pi.call('run_agent', { role: 'reviewer', task: 'close' });
  assert.equal(closed, true);
  await pi.call('run_agent', { role: 'reviewer', task: 'x' });
  assert.equal(pi.seen().some(({ type }) => type === 'extension_ui_response'), false);
});

test('a question is marked right after it, and the mark cleared once the engine closes it', alone, async (t) => {
  const did = [];
  const asks = (_title, _options, { signal }) => { did.push('asked'); return new Promise((resolve) => signal.addEventListener('abort', () => resolve())); };
  const setWidget = (key, lines) => { if (key.startsWith('gentle-run-agents:')) did.push([key, lines]); };
  const pi = await session(t, { ui: { select: asks, setWidget } });
  const mark = (id, lines) => [`gentle-run-agents:question:${id}`, lines];
  await pi.tell('before_agent_start');
  const other = assert.rejects(pi.call('run_agent', { role: 'reviewer', task: JSON.stringify({ id: 'd2', method: 'select', title: 'reviewer: Go?', options: ['Yes'] }) }));
  await until(() => did.length === 2, 'the first question');
  await pi.call('run_agent', { role: 'reviewer', task: 'close' });
  assert.deepEqual(did, ['asked', mark('d2', []), 'asked', mark('d1', []), mark('d1', undefined)]);
  // Its engine dies, with nobody left to close it.
  await assert.rejects(pi.call('run_agent', { role: 'reviewer', task: 'die' }));
  await other;
  await until(() => did.length > 5, 'the end of the other');
  assert.deepEqual(did.slice(5), [mark('d2', undefined)]);
});

test('an answered question keeps its mark, and one never shown has none', alone, async (t) => {
  const pi = await session(t, { ui: { confirm: async () => true, editor: async () => 'text' } });
  await pi.tell('before_agent_start');
  for (const method of ['confirm', 'editor', 'unknown']) await pi.call('run_agent', { role: 'reviewer', task: JSON.stringify({ id: method, method, title: 'T' }) });
  assert.deepEqual(pi.widgets, ['confirm', 'editor'].map((id) => ({ key: `gentle-run-agents:question:${id}`, lines: [] })));
});

test('an engine that ends asks nothing in the next conversation', alone, async (t) => {
  const asked = [];
  const pi = await session(t, { ui: { select: async (title) => { asked.push(title); } } });
  writeFileSync(join(pi.work, 'asks-late'), '');
  await pi.tell('before_agent_start');
  await pi.call('run_agent', { role: 'reviewer', task: 'x' });
  await pi.tell('session_shutdown', { reason: 'new' });
  assert.deepEqual([pi.seen().at(-1), asked], ['ended', []]);
});

test('a stop ends the agents a call waits for; a call nobody waits for is only left', alone, async (t) => {
  const pi = await session(t);
  await pi.tell('before_agent_start');
  const [turn, script] = [new AbortController(), new AbortController()];
  const left = pi.call('run_agent', { role: 'reviewer', task: 'work' }, { signal: script.signal, turn: turn.signal });
  await until(() => pi.tasks(), 'a task');
  script.abort();
  await assert.rejects(left, /Stopped/);
  const gone = await until(() => pi.seen().find(({ method }) => method === 'notifications/cancelled'), 'it left');
  assert.equal(gone.params.requestId, pi.seen().find(({ method }) => method === 'tools/call').id);
  assert.equal(pi.seen().some(({ type }) => type === 'abort'), false);

  const stopped = pi.call('run_agent', { role: 'reviewer', task: 'work' }, { signal: turn.signal });
  turn.abort();
  await assert.rejects(stopped, /Stopped/);
  await until(() => pi.tasks()[0].tasks[0].summary.status === 'cancelled', 'the stop');

  const aborts = () => pi.seen().filter(({ type }) => type === 'abort').length;
  const before = aborts();
  await pi.tell('agent_settled', { aborted: false });
  await pi.tell('agent_settled', { aborted: true });
  await until(() => aborts() === before + 1, 'a stop with no call');
});

test('the tasks go in a widget of their own, and the app stops one by its id', alone, async (t) => {
  const pi = await session(t);
  await pi.tell('before_agent_start');
  await pi.call('run_agent', { role: 'reviewer', task: 'x' });
  assert.deepEqual([...new Set(pi.widgets.map(({ key }) => key))], ['gentle-run-agents']);
  const [activity, update] = pi.tasks();
  assert.deepEqual([activity.schema, activity.tasks[0].summary.status], ['gentle-agents.activity/v1', 'completed']);
  assert.deepEqual([update.event, update.data.agents[0].usage.total], ['agents_update', 5]);
  await pi.commands.get('gentle-run-agents:stop')(' agent-1 ');
  const stop = await until(() => pi.seen().find(({ type }) => type === 'cancel_subagent'), 'a stop');
  assert.equal(stop.taskId, 'agent-1');
});

const RELOAD = 'gentle-run-agents:reload-models';
/** What the app is told of the reload `id`: shown nowhere, as it is cleared at
 * once. */
const told = (id, result) => [{ key: 'gentle-run-agents:models', lines: [id, result] }, { key: 'gentle-run-agents:models', lines: undefined }];

/** Models whose refreshes wait for the test: each ends as it says. */
function heldModels() {
  const held = [];
  return { held, error: undefined, getError() { return this.error; },
    refresh: (options) => new Promise((resolve, reject) => { held.push({ options, resolve, reject }); }) };
}

test('the models are not read again while the agent works', alone, async (t) => {
  const registry = heldModels();
  const pi = await session(t, { registry, isIdle: () => false });
  await pi.commands.get(RELOAD)('a1');
  assert.deepEqual([registry.held, pi.widgets], [[], told('a1', 'busy')]);
});

for (const [how, end, result] of [
  ['works', ({ resolve }) => resolve({ aborted: false, errors: new Map() }), 'reloaded'],
  ['is aborted', ({ resolve }) => resolve({ aborted: true, errors: new Map() }), 'failed'],
  ['throws', ({ reject }) => reject(new Error('no')), 'failed'],
]) {
  test(`turns and compactions wait for a reload that ${how}`, alone, async (t) => {
    const registry = heldModels();
    const pi = await session(t, { registry, isIdle: () => true });
    const hooks = ['input', 'before_agent_start', 'session_before_compact'];
    // Without one, nothing waits.
    for (const hook of hooks) assert.equal(await pi.tell(hook), undefined);
    const asked = pi.commands.get(RELOAD)('a1');
    const passed = [];
    const waiting = hooks.map((hook) => Promise.resolve(pi.tell(hook)).then((value) => { passed.push(hook); return value; }));
    await new Promise((resolve) => setTimeout(resolve, 300));
    assert.deepEqual([passed, pi.widgets], [[], []]);
    assert.deepEqual(registry.held.map(({ options }) => options), [{ allowNetwork: false }]);
    end(registry.held[0]);
    assert.deepEqual(await Promise.all(waiting), [undefined, undefined, undefined]);
    await asked;
    assert.deepEqual(pi.widgets, told('a1', result));
    // It is over: the next one reads them again.
    const again = pi.commands.get(RELOAD)('a2');
    assert.equal(registry.held.length, 2);
    registry.held[1].resolve({ aborted: false });
    await again;
  });
}

test('two that ask at once share one reload', alone, async (t) => {
  const registry = heldModels();
  const pi = await session(t, { registry, isIdle: () => true });
  const both = ['a1', 'b1'].map((id) => pi.commands.get(RELOAD)(id));
  assert.equal(registry.held.length, 1);
  registry.held[0].resolve({ aborted: false });
  await Promise.all(both);
  assert.deepEqual(pi.widgets, [...told('a1', 'reloaded'), ...told('b1', 'reloaded')]);
});

for (const [reason, left] of [['quit', 'cancelled'], ['reload', 'cancelled'], ['new', undefined], ['resume', undefined], ['fork', undefined]]) {
  test(`the session ends with a ${reason}, and its engine and agents too`, alone, async (t) => {
    const mode = { now: 'normal' };
    const pi = await session(t, { mode });
    await pi.tell('before_agent_start');
    const working = assert.rejects(pi.call('run_agent', { role: 'reviewer', task: 'work' }));
    await until(() => pi.tasks(), 'a task');
    await pi.tell('session_shutdown', { reason });
    await working;
    assert.equal(pi.seen().at(-1), 'ended', 'once it returns');
    const tasks = pi.tasks();
    assert.deepEqual([tasks?.[0].tasks[0].summary.status, tasks?.[1].data.agents[0].status], [left, left]);
    assert.equal(mode.disposed, true);
  });
}

test('an engine that cannot start leaves the session as it was, and the tool says why', alone, async (t) => {
  const pi = await session(t, { env: { GENTLE_SHELL_AGENTS_SESSIONS: 'broken' } });
  await pi.tell('before_agent_start');
  assert.deepEqual([...pi.tools.keys()], ['run_agent']);
  await assert.rejects(pi.call('run_agent', { role: 'reviewer', task: 'x' }), /no harness here/);
  assert.deepEqual(pi.widgets, []);
  assert.equal(await pi.tell('tool_call', { toolName: 'subagent_run', input: { agent: 'reviewer' } }), undefined);
  const missing = await session(t, { env: { GENTLE_SHELL_AGENTS_PROGRAM: join(pi.work, 'nowhere') } });
  await missing.tell('before_agent_start');
  await assert.rejects(missing.call('run_agent', { role: 'reviewer', task: 'x' }), /nowhere/);
});

test('an engine that dies fails its agents, and the next call starts another', alone, async (t) => {
  const pi = await session(t);
  await pi.tell('before_agent_start');
  await assert.rejects(pi.call('run_agent', { role: 'reviewer', task: 'die' }), /it broke/);
  const { status, error } = pi.tasks()[0].tasks[0].summary;
  assert.deepEqual([status, error], ['failed', 'it broke']);
  assert.equal((await pi.call('run_agent', { role: 'reviewer', task: 'x' })).content[0].text, 'result of x');
});

test('an agent of an agent, and a session of nobody, have none of this', alone, async (t) => {
  for (const env of [{ GENTLE_PI_AGENTS_CHILD: '1' }, { GENTLE_SHELL_AGENTS_PROGRAM: '' }]) {
    const pi = await session(t, { env });
    assert.deepEqual([pi.hooks.size, pi.commands.size], [0, 0]);
  }
});

test('subagent_run is refused only for a role of the user\'s own Claude or Antigravity', alone, async (t) => {
  const pi = await session(t);
  await pi.tell('before_agent_start');
  const run = (agent, toolName = 'subagent_run') => pi.tell('tool_call', { toolName, input: { agent } });
  const refused = await run('reviewer');
  assert.equal(refused.block, true);
  assert.match(refused.reason, /run_agent instead, with role "reviewer", provider "claude-code" and model "opus"/);
  for (const [agent, tool] of [['fast'], ['writer'], ['nobody'], [undefined], ['reviewer', 'subagent_continue']])
    assert.equal(await run(agent, tool), undefined, `${agent}`);
});

test('the engine is told the profile of this session, and says who runs each role', alone, async (t) => {
  const pi = await session(t);
  await pi.tell('before_agent_start');
  const [bindings, freeze] = ['gentle-pi:session-profile-bindings', 'gentle-pi:session-profile-freeze'].map(Symbol.for);
  t.after(() => { delete globalThis[bindings]; delete globalThis[freeze]; });
  const told = () => pi.seen().filter(({ type }) => type === 'set_profile').map(({ profile }) => profile);
  const blocked = async (agent) => (await pi.tell('tool_call', { toolName: 'subagent_run', input: { agent } }))?.block;
  assert.deepEqual(told(), []); // it reads the files
  assert.equal(await blocked('reviewer'), true);

  const started = { writer: { model: 'antigravity/gemini-3', thinking: 'high' } };
  globalThis[freeze] = { frozen: new Map([['here', { profile: { name: 'a', modelProfiles: started } }]]) };
  // What the engine says with it, whatever this side would guess from it.
  writeFileSync(join(pi.work, 'by'), 'openai/a');
  assert.equal(await blocked('reviewer'), undefined);
  assert.deepEqual(told(), [{ name: 'a', agents: started }]);

  const chosen = { fast: 'claude-code/haiku' };
  globalThis[bindings] = new Map([['here', { origin: 'user', name: 'b', modelProfiles: chosen }]]);
  await pi.call('run_agent', { role: 'fast', task: 'x' });
  await pi.call('run_agent', { role: 'fast', task: 'x' });
  assert.deepEqual(told(), [{ name: 'a', agents: started }, { name: 'b', agents: chosen }]);
  assert.deepEqual(pi.seen().at(-1).params.arguments, { role: 'fast', task: 'x' });
  // Told for a call, but who runs each role with it wasn't asked yet.
  writeFileSync(join(pi.work, 'by'), 'claude-code/b');
  assert.equal(await blocked('reviewer'), true);

  delete globalThis[bindings];
  delete globalThis[freeze];
  await pi.tell('before_agent_start');
  assert.equal(told().at(-1), null);
});

test('a session that began without a profile takes none of the files', alone, async (t) => {
  const pi = await session(t);
  const [none, freeze] = ['gentle-pi:session-profile-startup-none', 'gentle-pi:session-profile-freeze'].map(Symbol.for);
  t.after(() => { delete globalThis[none]; delete globalThis[freeze]; });
  const told = () => pi.seen().filter(({ type }) => type === 'set_profile').map(({ profile }) => profile);
  globalThis[freeze] = { frozen: new Map([['here', {}]]) };
  await pi.tell('before_agent_start');
  assert.deepEqual(told(), [{ agents: {} }]);
  delete globalThis[freeze];
  globalThis[none] = new Set(['here']);
  await pi.tell('before_agent_start');
  assert.deepEqual(told(), [{ agents: {} }]);
});

test('who runs a role is asked again when its engine died', alone, async (t) => {
  const pi = await session(t);
  const bindings = Symbol.for('gentle-pi:session-profile-bindings');
  t.after(() => { delete globalThis[bindings]; });
  const blocked = async () => (await pi.tell('tool_call', { toolName: 'subagent_run', input: { agent: 'reviewer' } }))?.block;
  await pi.tell('before_agent_start');
  assert.equal(await blocked(), true);
  await assert.rejects(pi.call('run_agent', { role: 'reviewer', task: 'die' }));
  globalThis[bindings] = new Map([['here', { origin: 'user', name: 'b', modelProfiles: {} }]]);
  writeFileSync(join(pi.work, 'by'), 'openai/a');
  assert.equal(await blocked(), undefined);
});

test('an engine that never answers delays one message, and a call starts another', alone, async (t) => {
  const pi = await session(t);
  writeFileSync(join(pi.work, 'agent-rpc'), 'setInterval(() => {}, 1000);');
  await pi.tell('before_agent_start');
  const at = Date.now();
  await pi.tell('before_agent_start');
  assert.ok(Date.now() - at < 5_000);
  writeFileSync(join(pi.work, 'agent-rpc'), STAND_IN);
  assert.equal((await pi.call('run_agent', { role: 'reviewer', task: 'x' })).content[0].text, 'result of x');
});

test('an engine that answered a call is only late with the list', alone, async (t) => {
  const pi = await session(t);
  writeFileSync(join(pi.work, 'mute'), '');
  await pi.tell('before_agent_start');
  const starts = () => pi.seen().filter(({ args }) => args).length;
  await pi.call('run_agent', { role: 'reviewer', task: 'x' });
  assert.equal(starts(), 2);
  await pi.tell('before_agent_start');
  await pi.call('run_agent', { role: 'reviewer', task: 'x' });
  assert.equal(starts(), 2, 'it had agents, and was killed');
});

test('an engine that fails at once leaves a tool that says why', alone, async (t) => {
  // Node throws this one instead of telling it later, on every system.
  const pi = await session(t, { cwd: 'no\0where' });
  await pi.tell('before_agent_start');
  assert.deepEqual([...pi.tools.keys()], ['run_agent']);
  await assert.rejects(pi.call('run_agent', { role: 'reviewer', task: 'x' }), /null bytes/);
});

test('who runs a role with a new profile is asked until the engine says it', alone, async (t) => {
  const pi = await session(t);
  const bindings = Symbol.for('gentle-pi:session-profile-bindings');
  t.after(() => { delete globalThis[bindings]; });
  const blocked = async () => (await pi.tell('tool_call', { toolName: 'subagent_run', input: { agent: 'reviewer' } }))?.block;
  await pi.tell('before_agent_start');
  assert.equal(await blocked(), true);
  writeFileSync(join(pi.work, 'no-list'), '');
  // The same profile: what the engine said of it still counts.
  await pi.tell('before_agent_start');
  assert.equal(await blocked(), true);
  globalThis[bindings] = new Map([['here', { origin: 'user', name: 'b', modelProfiles: {} }]]);
  await pi.tell('before_agent_start');
  assert.equal(await blocked(), undefined, 'the old profile says nothing of the new one');
  rmSync(join(pi.work, 'no-list'));
  assert.equal(await blocked(), true);
});

const by = (provider, content = [{ type: 'text', text: 'Done' }]) => ({ type: 'message', message: { role: 'assistant', provider, content } });
const from = (content) => ({ type: 'message', message: { role: 'user', content } });

test('it is told once that another agent went on with the conversation', alone, async (t) => {
  const branch = [from('hi'), by('openai')];
  const pi = await session(t, { branch });
  await pi.tell('before_agent_start');
  assert.deepEqual(pi.told, [], 'all of it was its own');
  branch.push(from('and now?'), by('claude-code'));
  await pi.tell('before_agent_start');
  const [{ message, options }] = pi.told;
  assert.deepEqual([message.customType, message.display, options], ['gentle-agent.handover', false, { triggerTurn: false }]);
  assert.match(message.content, /mem_context and mem_search/);
  assert.doesNotMatch(message.content, /ODD/);
  // The turn failed: it is in the conversation already.
  branch.push({ type: 'custom_message', ...message }, from('again'));
  await pi.tell('before_agent_start');
  branch.push(by('openai'));
  await pi.tell('before_agent_start');
  assert.equal(pi.told.length, 1);
  branch.push(from('you?'), by('antigravity'));
  await pi.tell('before_agent_start');
  assert.equal(pi.told.length, 2);
});

test('it is told the ODD document the conversation named or touched last', alone, async (t) => {
  const branch = [];
  const pi = await session(t, { branch });
  const odd = join(pi.work, 'odd', 'tasks');
  mkdirSync(odd, { recursive: true });
  for (const name of ['old.md', 'paint.md']) writeFileSync(join(odd, name), '# Task');
  const path = join(odd, 'paint.md');
  const listed = { type: 'message', message: { role: 'toolResult', content: [{ type: 'text', text: 'odd/tasks/old.md' }] } };
  branch.push(from('See odd/tasks/old.md.'), by('claude-code', [{ type: 'toolCall', id: 't', name: 'read', arguments: { path } }]), listed, from('Like odd/tasks/gone.md'));
  await pi.tell('before_agent_start');
  assert.ok(pi.told[0].message.content.includes(`the ODD document ${path.replaceAll('\\', '/')}:`), pi.told[0].message.content);
});

// ── The reviews ───────────────────────────────────────────────────────────

const real = { skip: SHELL ? false : 'no gentle-pi installed', timeout: 120_000 };

/** Gentle Shell's own reviewer, and a registry of models as a session has. */
async function reviewer() {
  const root = dirname(dirname(SHELL));
  // Node reads no TypeScript of an installed package.
  const hooks = registerHooks({ load: (url, context, next) => (url.endsWith('.ts')
    ? { format: 'module', shortCircuit: true, source: stripTypeScriptTypes(readFileSync(new URL(url), 'utf8')) } : next(url, context)) });
  const file = (...path) => import(pathToFileURL(join(root, ...path)));
  // npm puts Pi inside gentle-pi, or beside it.
  const pi = ['node_modules', '..'].find((folder) => existsSync(join(root, folder, '@earendil-works', 'pi-coding-agent')));
  const core = (name) => file(pi, '@earendil-works', 'pi-coding-agent', 'dist', 'core', name);
  try {
    const { runInProcessReviewer } = await file('lib', 'inprocess-reviewer.ts');
    const [{ ModelRuntime }, { ModelRegistry }, { AuthStorage }] = await Promise.all(['model-runtime.js', 'model-registry.js', 'auth-storage.js'].map(core));
    const registry = new ModelRegistry(await ModelRuntime.create({ credentials: AuthStorage.inMemory({ openai: { type: 'api_key', key: 'x' } }), modelsPath: null }));
    const review = (prompt, more = {}) => runInProcessReviewer({ selection: 'claude-code/opus', prompt: Buffer.from(prompt), timeoutMs: 60_000, routingKey: 'review-risk', ...more },
      { registry, complete: () => assert.fail('it has a provider') });
    return { registry, review };
  } finally { hooks.deregister(); }
}

/** What a session shows of its models and providers. */
const shows = (registry) => [registry.getAvailable(), registry.getAll()].map((models) => models.map(({ provider, id }) => `${provider}/${id}`));

test('Claude does a review of Gentle Shell, and only there is it a provider', real, async (t) => {
  const { registry, review } = await reviewer();
  const pi = await session(t, { registry });
  const before = shows(registry);
  assert.ok(before[0].length);
  assert.match((await review('x')).message, /No model matches/);
  await pi.tell('tool_call', { toolName: 'read', input: {} });
  assert.deepEqual(pi.seen(), []);
  for (const toolName of ['gentle_review_run', 'gentle_review_capture', 'gentle_review_capture_group']) {
    assert.equal(await pi.tell('tool_call', { toolName, input: {} }), undefined);
    const [said, other] = await Promise.all([review('x', { thinking: 'high' }), review('y')]);
    assert.deepEqual([said.kind, said.text, said.reviewerModel, other.text], ['text', 'opus says x', 'claude-code/opus', 'opus says y']);
    const { usage, cost, reasoning, requestedMaxTokens } = said.evidence;
    assert.deepEqual([usage, cost, reasoning, requestedMaxTokens], [{ input: 3, output: 4, cacheRead: 5, cacheWrite: 6, totalTokens: 18 }, { total: 0.5 }, 'high', undefined]);
    const { _meta, ...asked } = pi.seen().findLast(({ params }) => params?.prompt === 'x').params;
    assert.deepEqual([asked.model, asked.effort, asked.prompt, typeof asked.system], ['opus', 'high', 'x', 'string']);
    // Nobody can choose it meanwhile, and its credentials are nowhere.
    await registry.refresh({ allowNetwork: false });
    assert.deepEqual([shows(registry)[0], registry.hasConfiguredAuth({ provider: 'claude-code' })], [before[0], false]);
    await pi.tell('tool_execution_end', { toolName });
    assert.deepEqual(shows(registry), before);
    assert.deepEqual([registry.getProvider('claude-code'), registry.getProvider('antigravity')], [undefined, undefined]);
  }
});

test('a review Claude cannot do says why, and one that is stopped ends', real, async (t) => {
  const { registry, review } = await reviewer();
  const pi = await session(t, { registry });
  await pi.tell('tool_call', { toolName: 'gentle_review_run', input: {} });
  for (const [prompt, why] of [['limit', "You've hit your limit"], ['half', 'Claude ended: no reason given']]) {
    const { kind, code, message } = await review(prompt);
    assert.deepEqual([kind, code, message], ['refused', 'provider-failed', `Reviewer completion failed for review-risk: ${why}`]);
  }
  // The user's own next step, which gentle-pi only takes for some reasons.
  assert.equal((await review('limit', { fallbacks: [{ model: 'claude-code/next' }] })).text, 'next says limit');
  const agy = await review('x', { selection: 'antigravity/gemini' });
  assert.deepEqual([agy.kind, agy.message], ['refused', "Reviewer completion failed for review-risk: Antigravity can't do reviews: it can't run without its tools. Choose another model for this role."]);

  const ended = (id) => until(() => pi.seen().find(({ method, params }) => method === 'notifications/cancelled' && params.requestId === id), `the end of ${id}`);
  const last = () => pi.seen().findLast(({ method }) => method === 'review/run').id;
  const stop = new AbortController();
  const stopped = review('hold', { signal: stop.signal });
  await until(() => pi.seen().at(-1).params?.prompt === 'hold', 'the review');
  stop.abort();
  assert.equal((await stopped).code, 'aborted');
  await ended(last());
  // It thought, and then said nothing more.
  const { code, evidence } = await review('hold', { idleTimeoutMs: 300 });
  assert.deepEqual([code, evidence.timeoutPhase], ['timed-out', 'stream-idle']);
  await ended(last());
});

test('a review goes on as before with a plugin of that name, or no engine', real, async (t) => {
  const { registry } = await reviewer();
  const plugin = { id: 'claude-code', name: 'Bridge', auth: { apiKey: { name: 'x', resolve: async () => undefined } }, getModels: () => [] };
  registry.registerProvider(plugin);
  const pi = await session(t, { registry });
  await pi.tell('tool_call', { toolName: 'gentle_review_run', input: {} });
  assert.equal(registry.getProvider('claude-code'), plugin);
  await pi.tell('tool_execution_end', { toolName: 'gentle_review_run' });
  assert.equal(registry.getProvider('claude-code'), plugin);
  const broken = await session(t, { registry, env: { GENTLE_SHELL_AGENTS_SESSIONS: 'broken' } });
  assert.equal(await broken.tell('tool_call', { toolName: 'gentle_review_run', input: {} }), undefined);
});

/** A Claude that answers one prompt of a review. */
const REVIEWER = `#!${process.execPath}
const say = (record) => console.log(JSON.stringify(record));
let prompt = '';
process.stdin.on('data', (data) => { prompt += data; }).on('end', () => {
  say({ type: 'stream_event', event: { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: 'It' } } });
  say({ type: 'result', subtype: 'success', is_error: false, result: 'It read: ' + prompt + ' in ' + require('node:fs').readdirSync('.').length, usage: { input_tokens: 3, output_tokens: 4 } });
});
`;

test('with the real engine Claude does a review of Gentle Shell', { ...real, skip: real.skip || (ENGINE ? process.platform === 'win32' : 'no engine given') }, async (t) => {
  const { registry, review } = await reviewer();
  const dir = folder(t);
  mkdirSync(join(dir, 'config'));
  writeFileSync(join(dir, 'config', 'models.json'), '{"review-risk": "claude-code/opus"}');
  writeFileSync(join(dir, 'claude'), REVIEWER, { mode: 0o755 });
  const mine = { PATH: `${dir}:/usr/bin:/bin`, GENTLE_PI_CONFIG_HOME: join(dir, 'config'), GENTLE_SHELL_HOME: join(dir, 'agent') };
  const before = Object.fromEntries(Object.keys(mine).map((name) => [name, process.env[name]]));
  t.after(() => { for (const [name, value] of Object.entries(before)) if (value === undefined) delete process.env[name]; else process.env[name] = value; });
  const pi = await session(t, { registry, env: { ...mine, GENTLE_SHELL_AGENTS_PROGRAM: ENGINE, GENTLE_SHELL_AGENTS_SESSIONS: join(dir, 'sessions') } });
  await pi.tell('tool_call', { toolName: 'gentle_review_run', input: {} });
  const prompt = 'Review\nthis "ñ"';
  const said = await review(prompt);
  assert.deepEqual([said.kind, said.text], ['text', `It read: ${prompt} in 0`], JSON.stringify(said));
});

// ── The real Gentle Shell ─────────────────────────────────────────────────

/** A model that calls what the user's message says, then says what it got. */
async function model(t) {
  const [requests, talks] = [[], []];
  const server = createServer(async (request, response) => {
    let body = '';
    try {
      for await (const piece of request) body += piece;
    } catch {
      return; // The test ended while Gentle Shell was still asking.
    }
    const { messages = [], tools = [] } = JSON.parse(body || '{}');
    requests.push(tools.map((tool) => tool.function.name));
    talks.push(messages);
    const last = messages.at(-1);
    const text = typeof last?.content === 'string' ? last.content : last?.content?.map((part) => part.text).join('');
    const say = (delta, finish_reason = null) => response.write(`data: ${JSON.stringify({ id: 'x', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta, finish_reason }] })}\n\n`);
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    const [, name, args] = last?.role === 'user' ? text.match(/CALL (\S+) (.*)/s) ?? [] : [];
    say(name ? { role: 'assistant', tool_calls: [{ index: 0, id: `c${messages.length}`, type: 'function', function: { name, arguments: args } }] } : { role: 'assistant', content: 'done' });
    say({}, name ? 'tool_calls' : 'stop');
    response.end('data: [DONE]\n\n');
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  atEnd(t, () => server.closeAllConnections() ?? server.close());
  return { url: `http://127.0.0.1:${server.address().port}/v1`, requests, talks };
}

/** Ends a Gentle Shell by its input: on Windows a kill leaves the Pi that it
 * started. There it first waits for the PowerShell it opened with, which gentle-pi
 * gives 30 s to start (43 s seen in all). One that goes on is ended with all it
 * started, and fails its test. */
async function over(child, exited, said) {
  child.stdin.end();
  let late;
  const ended = await Promise.race([exited.then(() => true), new Promise((resolve) => { late = setTimeout(resolve, 60_000); })]);
  clearTimeout(late);
  if (ended) return;
  if (process.platform === 'win32') spawnSync('taskkill', ['/pid', String(child.pid), '/T', '/F']);
  else process.kill(-child.pid, 'SIGKILL');
  await exited;
  assert.fail(`Gentle Shell went on 60 s after its input ended\n${said()}`);
}

/** A tab's Gentle Shell, with nothing of the user's. */
async function shell(t, { program = process.execPath, env = {}, before = () => {}, extension = true, saved, more = [] } = {}) {
  let child, exited;
  // Before the folder goes.
  atEnd(t, () => child && over(child, exited, () => `${JSON.stringify(seen).slice(-3000)}\n${stderr}`));
  let [rest, stderr] = ['', ''];
  const seen = [];
  const dir = folder(t);
  const [work, home] = [join(dir, 'work'), join(dir, 'home')];
  mkdirSync(join(home, 'agent', 'agents'), { recursive: true });
  mkdirSync(join(home, 'config'), { recursive: true });
  const { url, requests, talks } = await model(t);
  const provider = { baseUrl: url, api: 'openai-completions', apiKey: 'none', models: [{ id: 'm' }] };
  writeFileSync(join(home, 'agent', 'models.json'), JSON.stringify({ providers: { fake: provider } }));
  writeFileSync(join(home, 'agent', 'agents', 'reviewer.md'), '---\nname: reviewer\ndescription: Reads.\ntools: read\n---\nYou review.');
  const profiles = { kind: 'gentle-pi.agent_model_profiles', version: 1, active: 'mixed', profiles: { mixed: { reviewer: { model: 'claude-code/opus' } } } };
  writeFileSync(join(home, 'config', 'profiles.json'), JSON.stringify(profiles));
  const found = before({ dir, work, home });
  const args = [SHELL, '--mode', 'rpc', '--session-dir', join(dir, 'sessions'), '--model', 'fake/m',
    ...(saved ? ['--session', join(dir, saved)] : []), ...(extension ? ['--extension', fileURLToPath(EXTENSION)] : []), ...more.flatMap((file) => ['--extension', join(dir, file)])];
  child = spawn(process.execPath, args, { cwd: work, detached: process.platform !== 'win32', env: {
    PATH: [dirname(process.execPath), '/usr/bin', '/bin'].join(delimiter), HOME: home, TMPDIR: dir,
    USERPROFILE: home, TEMP: dir, TMP: dir, // Windows' own
    GENTLE_SHELL_HOME: join(home, 'agent'), GENTLE_PI_CONFIG_HOME: join(home, 'config'), PI_OFFLINE: '1',
    GENTLE_SHELL_INTERACTIVE_HOST: '1', GENTLE_SHELL_NO_AUTO_SETUP: '1',
    GENTLE_SHELL_AGENTS_PROGRAM: program, GENTLE_SHELL_AGENTS_SESSIONS: join(dir, 'agent-sessions'), GENTLE_SHELL_AGENTS_HARNESS: join(dir, 'harness'), ...env, ...found } });
  exited = new Promise((resolve) => child.on('exit', resolve));
  child.stderr.setEncoding('utf8').on('data', (text) => { stderr += text; });
  child.stdout.setEncoding('utf8').on('data', (text) => {
    const lines = (rest + text).split('\n');
    rest = lines.pop();
    seen.push(...lines.filter((line) => line.startsWith('{')).map((line) => JSON.parse(line)));
  });
  const send = (record) => child.stdin.write(`${JSON.stringify(record)}\n`);
  /** The next record that is so, after what was already found. */
  let at = 0;
  const next = (is, what) => until(() => {
    const found = seen.findIndex((record, ix) => ix >= at && is(record));
    if (found >= 0) at = found + 1;
    return seen[found];
  }, what).catch((error) => { throw new Error(`${error.message}\n${JSON.stringify(seen).slice(-3000)}\n${stderr}`); });
  /** Calls a tool as the model: what it gave. */
  const run = async (name, input) => {
    send({ type: 'prompt', id: 'p', message: `CALL ${name} ${JSON.stringify(input)}` });
    return (await next(({ type, toolName }) => type === 'tool_execution_end' && toolName === name, `the end of ${name}`));
  };
  const settled = () => next(({ type }) => type === 'agent_settled', 'the end of the turn');
  return { dir, work, home, child, send, next, run, settled, exited, requests, talks, seen, stderr: () => stderr };
}

const OURS = ['cancel_agent', 'run_agent', 'wait_agent'];

test('in Gentle Shell the first message already has the tools, and one runs', real, async (t) => {
  const pi = await shell(t);
  const { result, isError } = await pi.run('run_agent', { role: 'reviewer', task: 'x' });
  assert.deepEqual([result.content[0].text, isError], ['result of x', false]);
  // Gentle Shell can ask the model something of its own first, without tools.
  const first = pi.requests.find((names) => names.length > 0);
  assert.deepEqual(first?.filter((name) => OURS.includes(name)).sort(), OURS, JSON.stringify(pi.requests));
  assert.ok(pi.seen.some(({ widgetKey, widgetLines }) => widgetKey === 'gentle-run-agents' && widgetLines.length === 2));
  await pi.settled();
  // The user's profile gives it to Claude.
  const refused = await pi.run('subagent_run', { agent: 'reviewer', task: 'x' });
  assert.equal(refused.isError, true);
  assert.match(refused.result.content[0].text, /Call run_agent instead/);
});

test('in Gentle Shell the engine follows the permission mode', real, async (t) => {
  const pi = await shell(t);
  await pi.run('run_agent', { role: 'reviewer', task: 'x' });
  await pi.settled();
  const modes = () => seenIn(pi.work).filter(({ type }) => type === 'set_permission_mode').map(({ mode }) => mode);
  assert.deepEqual(modes(), ['normal']);
  pi.send({ type: 'prompt', id: 'm', message: '/gentle:mode yolo' });
  await until(() => modes().at(-1) === 'yolo', 'yolo');
  pi.send({ type: 'prompt', id: 'm', message: '/gentle:mode normal' });
  await until(() => modes().at(-1) === 'normal', 'normal again');
});

// The server pairs them by this order, and Pi says nothing else of the end.
test('Gentle Shell writes the mark of a question right after it', real, async (t) => {
  const pi = await shell(t);
  await pi.run('run_agent', { role: 'reviewer', task: 'close' });
  const at = pi.seen.findIndex(({ method, title }) => method === 'select' && title === 'reviewer: Go?');
  const mark = { type: 'extension_ui_request', method: 'setWidget', widgetKey: 'gentle-run-agents:question:d1' };
  const { id: _, ...next } = pi.seen[at + 1];
  assert.deepEqual(next, { ...mark, widgetLines: [] });
  const { id: __, ...cleared } = pi.seen.findLast(({ widgetKey }) => widgetKey === mark.widgetKey);
  assert.deepEqual(cleared, mark);
  assert.equal(pi.seen.some(({ type }) => type === 'extension_ui_response'), false);
});

test('in Gentle Shell a stop, a new session and the end reach the engine', real, async (t) => {
  const pi = await shell(t);
  const has = (is) => until(() => seenIn(pi.work).find(is), String(is));
  const starts = () => seenIn(pi.work).filter(({ args }) => args).length;
  pi.send({ type: 'prompt', id: 'p', message: 'CALL run_agent {"role":"reviewer","task":"work"}' });
  await has(({ method }) => method === 'tools/call');
  pi.send({ type: 'abort', id: 'a' });
  await has(({ type }) => type === 'abort');
  await pi.settled();
  pi.send({ type: 'new_session', id: 'n' });
  await has((record) => record === 'ended');
  await pi.next(({ widgetKey, widgetLines }) => widgetKey === 'gentle-run-agents' && !widgetLines, 'no tasks');
  await pi.next(({ command }) => command === 'new_session', 'the new session');
  await pi.run('run_agent', { role: 'reviewer', task: 'x' });
  await pi.settled();
  assert.equal(starts(), 2);
  pi.child.stdin.end();
  await pi.exited;
  assert.equal(seenIn(pi.work).filter((record) => record === 'ended').length, 2);
});

test('Gentle Shell works as before when the engine cannot start', real, async (t) => {
  const [broken, before] = [await shell(t, { program: join(tmpdir(), 'nowhere') }), await shell(t, { extension: false })];
  for (const pi of [broken, before]) {
    writeFileSync(join(pi.work, 'note.txt'), 'hi');
    assert.equal((await pi.run('read', { path: 'note.txt' })).result.content[0].text, 'hi');
    await pi.settled();
  }
  const others = ({ requests }) => requests[0].filter((name) => !OURS.includes(name));
  assert.deepEqual(others(broken), others(before));
  const { result, isError } = await broken.run('run_agent', { role: 'reviewer', task: 'x' });
  assert.equal(isError, true);
  assert.match(result.content[0].text, /nowhere/);
});

test('in Gentle Shell nothing shows the providers of a review', real, async (t) => {
  // It looks after ours, in the same session.
  const probe = `import { appendFileSync } from 'node:fs';
export default (pi) => {
  const look = (when) => (event, { modelRegistry: all }) => {
    if (event.toolName === 'gentle_review_capture') appendFileSync('looked', JSON.stringify([when, ['claude-code', 'antigravity'].map((name) => Boolean(all.getProvider(name))), all.find('claude-code', 'opus')?.id ?? null, all.getAvailable().map(({ provider, id }) => provider + '/' + id)]) + '\\n');
  };
  pi.on('tool_call', look('during'));
  pi.on('tool_execution_end', look('after'));
};`;
  const pi = await shell(t, { more: ['probe.mjs'], before: ({ dir }) => writeFileSync(join(dir, 'probe.mjs'), probe) });
  const lists = async (id) => {
    pi.send({ type: 'get_available_models', id });
    pi.send({ type: 'prompt', id: `${id}-auth`, message: `/gentle:desktop ${JSON.stringify({ schema: 'gentle-shell.desktop-rpc/v1', requestId: id, method: 'get_auth_status', params: {} })}` });
    const { data } = await pi.next((record) => record.id === id, 'the models');
    const said = await pi.next(({ widgetLines }) => widgetLines?.[0]?.includes(`"requestId":"${id}"`), 'the providers');
    return [data.models, JSON.parse(said.widgetLines[0]).result ?? JSON.parse(said.widgetLines[0])].map((value) => JSON.stringify(value).replaceAll(id, ''));
  };
  const before = await lists('b1');
  assert.doesNotMatch(before.join(), /claude-code|antigravity/);
  assert.match(before[1], /"provider":"fake"/);
  await pi.run('gentle_review_capture', { lineageId: 'x', collectBinding: '{}' });
  await pi.settled();
  const looked = readFileSync(join(pi.work, 'looked'), 'utf8').trim().split('\n').map((line) => JSON.parse(line));
  assert.deepEqual(looked, [['during', [true, true], 'opus', ['fake/m']], ['after', [false, false], null, ['fake/m']]]);
  assert.deepEqual(await lists('b2'), before);
});

/** Gentle Shell with a refresh of its models that waits for the file `go`. */
async function slowModels(t) {
  const probe = `import { appendFileSync, existsSync } from 'node:fs';
export default (pi) => pi.on('session_start', (_event, { modelRegistry }) => {
  const refresh = modelRegistry.refresh.bind(modelRegistry);
  modelRegistry.refresh = async (options) => {
    appendFileSync('refreshes', 'x');
    while (!existsSync('go')) await new Promise((resolve) => setTimeout(resolve, 10));
    return refresh(options);
  };
});`;
  const pi = await shell(t, { more: ['probe.mjs'], before: ({ dir }) => writeFileSync(join(dir, 'probe.mjs'), probe) });
  const file = join(pi.home, 'agent', 'models.json');
  const refreshes = () => (existsSync(join(pi.work, 'refreshes')) ? readFileSync(join(pi.work, 'refreshes'), 'utf8').length : 0);
  const reload = (id) => pi.send({ type: 'prompt', id, message: `/${RELOAD} ${id}` });
  const answer = async (id) => (await pi.next(({ widgetLines }) => widgetLines?.[0] === id, `the reload ${id}`)).widgetLines[1];
  /** models.json with the models `ids` and nothing else changed. */
  const edit = (ids) => {
    const config = JSON.parse(readFileSync(file, 'utf8'));
    config.providers.fake.models = ids.map((id) => ({ id }));
    writeFileSync(file, JSON.stringify(config));
  };
  const models = async (id) => {
    pi.send({ type: 'get_available_models', id });
    return (await pi.next((record) => record.id === id, 'the models')).data.models.map(({ id }) => id);
  };
  return { ...pi, file, refreshes, reload, answer, edit, models, go: () => writeFileSync(join(pi.work, 'go'), '') };
}

test('in Gentle Shell a prompt waits for the reload of the models', real, async (t) => {
  const pi = await slowModels(t);
  // What it asks once, in its first turn, is over.
  pi.send({ type: 'prompt', id: 'p', message: 'one' });
  await pi.settled();
  const before = pi.requests.length;
  pi.edit(['m', 'added']);
  pi.reload('r1');
  await until(() => pi.refreshes() === 1, 'the refresh');
  pi.send({ type: 'prompt', id: 'p', message: 'two' });
  // A turn of this model takes far less.
  await new Promise((resolve) => setTimeout(resolve, 2_000));
  assert.equal(pi.requests.length, before, 'it asked the model during the reload');
  pi.go();
  assert.equal(await pi.answer('r1'), 'reloaded');
  await pi.settled();
  assert.deepEqual(texts(pi.talks.at(-1)).slice(-1), ['user: two']);
  assert.deepEqual(await pi.models('l1'), ['m', 'added']);
});

test('in Gentle Shell the models are not read again in a turn, which goes on', real, async (t) => {
  const pi = await slowModels(t);
  pi.go();
  const dialog = JSON.stringify({ method: 'select', title: 'reviewer: Go?', options: ['Yes'] });
  pi.send({ type: 'prompt', id: 'p', message: `CALL run_agent ${JSON.stringify({ role: 'reviewer', task: dialog })}` });
  const { id } = await pi.next(({ method }) => method === 'select', 'the question');
  // With these its next request would have no provider.
  const models = readFileSync(pi.file);
  writeFileSync(pi.file, '{"providers":{}}');
  pi.reload('r1');
  assert.equal(await pi.answer('r1'), 'busy');
  assert.equal(pi.refreshes(), 0);
  const before = pi.requests.length;
  pi.send({ type: 'extension_ui_response', id, value: 'Yes' });
  await pi.settled();
  assert.equal(pi.requests.length, before + 1);
  assert.equal(pi.seen.findLast(({ type, message }) => type === 'message_end' && message.role === 'assistant').message.content[0].text, 'done');
  // One half written is told, and the whole one is read.
  writeFileSync(pi.file, models.subarray(0, 20));
  pi.reload('r2');
  assert.equal(await pi.answer('r2'), 'failed');
  writeFileSync(pi.file, models);
  pi.reload('r3');
  assert.equal(await pi.answer('r3'), 'reloaded');
  pi.send({ type: 'prompt', id: 'p', message: 'two' });
  await pi.settled();
  assert.deepEqual(texts(pi.talks.at(-1)).slice(-1), ['user: two']);
});

/** What a model is sent of `messages`, each as its text. */
const texts = (messages) => messages.filter(({ role }) => role !== 'system').map(({ role, content }) => `${role}: ${typeof content === 'string' ? content : (content ?? []).map(({ text }) => text).join('')}`);

test('Gentle Shell goes on with a conversation that Claude had', real, async (t) => {
  const pi = await shell(t, { saved: 'conversation.jsonl', before: ({ dir, work }) => {
    const usage = { input: 1, output: 1, cacheRead: 0, cacheWrite: 0, totalTokens: 2, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 } };
    const claude = (content, stopReason = 'stop') => ({ type: 'message', message: { role: 'assistant', content, provider: 'claude-code', model: 'claude-big-9', usage, stopReason, timestamp: 2 } });
    const entries = [
      { type: 'model_change', provider: 'claude-code', modelId: 'claude-big-9' },
      { type: 'thinking_level_change', provider: 'claude-code', thinkingLevel: 'max' },
      { type: 'custom', customType: 'gentle-agent.engine', data: { kind: 'claude', session: 'n' } },
      { type: 'message', message: { role: 'user', content: 'Paint it red', timestamp: 1 } },
      claude([{ type: 'thinking', thinking: 'Secret' }, { type: 'text', text: 'On it' }, { type: 'toolCall', id: 't1', name: 'bash', arguments: { command: 'make red' } }], 'toolUse'),
      { type: 'message', message: { role: 'toolResult', toolCallId: 't1', toolName: 'bash', content: [{ type: 'text', text: 'made' }], details: {}, isError: false, timestamp: 3 } },
      claude([{ type: 'text', text: 'It is red' }]),
      { type: 'custom', customType: 'gentle-agent.cost', data: { total: 0.5, own: 0.5 } },
    ];
    const chained = entries.map((entry, at) => ({ ...entry, id: `e${at}`, parentId: at ? `e${at - 1}` : null, timestamp: '2026-01-01T00:00:00.000Z' }));
    const header = { type: 'session', version: 3, id: 's-9', timestamp: '2026-01-01T00:00:00.000Z', cwd: work, gentleAgent: { kind: 'claude' } };
    writeFileSync(join(dir, 'conversation.jsonl'), [header, ...chained].map((line) => `${JSON.stringify(line)}\n`).join(''));
  } });
  const file = join(pi.dir, 'conversation.jsonl');
  const before = readFileSync(file, 'utf8');
  pi.send({ type: 'get_state', id: 's' });
  const { data } = await pi.next(({ id }) => id === 's', 'its state');
  assert.deepEqual([data.sessionId, data.sessionFile, data.messageCount, data.model.provider], ['s-9', file, 4, 'fake']);
  for (const message of ['And now blue', 'And bright']) {
    pi.send({ type: 'prompt', id: 'p', message });
    await pi.settled();
  }
  const asked = pi.talks.map(texts).filter((said) => said.some((text) => text === 'user: And now blue'));
  const [note, ...others] = asked.at(-1).filter((text) => text.includes('mem_context'));
  assert.ok(note, JSON.stringify(asked));
  assert.deepEqual(others, [], 'told once');
  assert.deepEqual(asked.at(-1).filter((text) => text !== note), ['user: Paint it red', 'assistant: On it', 'tool: made', 'assistant: It is red', 'user: And now blue', 'assistant: done', 'user: And bright']);
  assert.ok(asked[0].indexOf(note) >= 0, 'with the first message');
  const after = readFileSync(file, 'utf8');
  assert.ok(after.startsWith(before));
  const added = after.slice(before.length).trim().split('\n').map((line) => JSON.parse(line));
  assert.deepEqual(added.filter(({ type }) => type === 'custom_message').map(({ customType, display }) => [customType, display]).filter(([type]) => type === 'gentle-agent.handover'), [['gentle-agent.handover', false]]);
});

/** A Claude that speaks its protocol as far as it needs to answer. */
const CLAUDE = `#!${process.execPath}
if (process.argv.includes('--version')) { console.log('9.9.9 (Claude Code)'); process.exit(0); }
const say = (record) => console.log(JSON.stringify(record));
let rest = '';
process.stdin.on('data', (data) => {
  const lines = (rest + data).split('\\n');
  rest = lines.pop();
  for (const { type, request_id, request, message } of lines.map((line) => JSON.parse(line))) {
    if (type === 'control_request') say({ type: 'control_response', response: { subtype: 'success', request_id, response: request.subtype === 'initialize' ? { commands: [], models: [{ value: 'opus', displayName: 'Opus' }], account: {} } : {} } });
    if (type !== 'user') continue;
    require('node:fs').appendFileSync('heard', JSON.stringify(message.content) + '\\n');
    say({ type: 'system', subtype: 'init', session_id: '00000000-0000-4000-8000-000000000001', model: 'opus', tools: [], slash_commands: [], permissionMode: 'default' });
    say({ type: 'assistant', parent_tool_use_id: null, message: { id: 'm1', role: 'assistant', model: 'opus', content: [{ type: 'text', text: 'It looks good.' }], stop_reason: 'end_turn', usage: { input_tokens: 3, output_tokens: 4 } } });
    say({ type: 'result', subtype: 'success', is_error: false, result: 'It looks good.', usage: { input_tokens: 3, output_tokens: 4 }, session_id: '00000000-0000-4000-8000-000000000001' });
  }
});
process.stdin.on('end', () => process.exit(0));
`;

// The real engine starts the user's Claude, here that one.
test('with the real engine a role of Claude answers in Gentle Shell', { ...real, skip: real.skip || (ENGINE ? process.platform === 'win32' : 'no engine given') }, async (t) => {
  const pi = await shell(t, { program: ENGINE, before: ({ dir, work }) => {
    // It asks git which profile the project has.
    execFileSync('git', ['init', '-q', work]);
    // Only its own definition says who runs this one.
    writeFileSync(join(dir, 'home', 'agent', 'agents', 'own.md'), '---\nname: own\ndescription: Reads.\ntools: read\nmodel: claude-code/haiku\n---\nYou read.');
    mkdirSync(join(dir, 'bin'));
    const claude = join(dir, 'bin', 'claude');
    writeFileSync(claude, CLAUDE);
    chmodSync(claude, 0o755);
    // The harness is written for an Engram, which only says its version here.
    writeFileSync(join(dir, 'bin', 'engram'), '#!/bin/sh\necho engram 9.9.9\n', { mode: 0o755 });
    // Only this Claude, never one of the user's.
    return { PATH: [dirname(claude), dirname(process.execPath), '/usr/bin', '/bin'].join(':'), GENTLE_SHELL_BIN: SHELL };
  } });
  const { result, isError } = await pi.run('run_agent', { role: 'reviewer', task: 'Review it' });
  assert.equal(isError, false, JSON.stringify(result));
  assert.match(result.content[0].text, /^Agent agent-\w+ \(reviewer\) finished\.\n\nIt looks good\.$/);
  const last = pi.seen.filter(({ widgetKey }) => widgetKey === 'gentle-run-agents').at(-1);
  assert.equal(JSON.parse(last.widgetLines[1]).data.agents[0].status, 'completed');
  await pi.settled();
  const refused = await pi.run('subagent_run', { agent: 'own', task: 'x' });
  assert.match(refused.result.content[0].text, /run_agent instead, with role "own", provider "claude-code" and model "haiku"/);
});

test('the real engine and Gentle Shell go on with one file in turn', { ...real, skip: real.skip || (ENGINE ? process.platform === 'win32' : 'no engine given') }, async (t) => {
  const claude = async (dir, work, message, ...where) => {
    writeFileSync(join(dir, 'claude'), CLAUDE, { mode: 0o755 });
    const child = spawn(ENGINE, ['agent-rpc', 'claude', '--mode', 'rpc', '--program', join(dir, 'claude'), ...where], { cwd: work, stdio: ['pipe', 'pipe', 'inherit'],
      env: { PATH: '/usr/bin:/bin', HOME: dir, GENTLE_SHELL_HOME: join(dir, 'none'), GENTLE_PI_CONFIG_HOME: join(dir, 'none'), GENTLE_SHELL_BIN: join(dir, 'none') } });
    let said = '';
    child.stdout.setEncoding('utf8').on('data', (text) => { said += text; });
    for (const record of [{ type: 'get_state', id: 's' }, { type: 'prompt', id: 'p', message }]) child.stdin.write(`${JSON.stringify(record)}\n`);
    await until(() => said.includes('"agent_settled"'), 'the end of the turn');
    child.stdin.end();
    await new Promise((resolve) => child.on('close', resolve));
    return JSON.parse(said.split('\n').find((line) => line.includes('"sessionFile"'))).data.sessionFile;
  };
  const dir = folder(t);
  const work = join(dir, 'work');
  const file = await claude(dir, work, 'one', '--sessions', join(dir, 's'));
  const pi = await shell(t, { program: join(tmpdir(), 'nowhere'), before: ({ dir }) => { writeFileSync(join(dir, 'c.jsonl'), readFileSync(file)); }, saved: 'c.jsonl' });
  pi.send({ type: 'prompt', id: 'p', message: 'two' });
  await pi.settled();
  const asked = pi.talks.map(texts).findLast((said) => said.at(-1) === 'user: two');
  assert.deepEqual(asked.filter((text) => !text.includes('mem_context')), ['user: one', 'assistant: It looks good.', 'user: two']);
  assert.equal(asked.length, 4);
  pi.child.stdin.end();
  await pi.exited;
  await claude(dir, work, 'three', '--session', join(pi.dir, 'c.jsonl'));
  const messages = readFileSync(join(pi.dir, 'c.jsonl'), 'utf8').trim().split('\n').map((line) => JSON.parse(line)).filter(({ type }) => type === 'message').map(({ message }) => message);
  assert.deepEqual(texts(messages), ['user: one', 'assistant: It looks good.', 'user: two', 'assistant: done', 'user: three', 'assistant: It looks good.']);
  // What Claude read with the third: only what it had missed, unseen.
  const [, third] = readFileSync(join(work, 'heard'), 'utf8').trim().split('\n').map((line) => JSON.parse(line));
  assert.match(third, /^three\n\n/);
  assert.ok(third.includes('{"user":"two"}\n{"assistant":"done"}') && !third.includes('"one"'), third);
});
