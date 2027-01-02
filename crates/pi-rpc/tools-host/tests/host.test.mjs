// The tools host with the real extensions, as the translator drives it:
// `node --test crates/pi-rpc/tools-host/tests/host.test.mjs`.
// It needs an installed gentle-pi: GENTLE_PI_DIR, else Gentle Shell's own, else npm's.
import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const MAIN = fileURLToPath(new URL('../main.mjs', import.meta.url));
const GENTLE_UI = fileURLToPath(new URL('../../../app/src/features/genui/gentle-ui.ts', import.meta.url));
const GENTLE_PI = [
  process.env.GENTLE_PI_DIR,
  join(homedir(), '.gentle-shell/current/node_modules/gentle-pi'),
  join(homedir(), '.local/lib/node_modules/gentle-pi'),
].find((dir) => dir && existsSync(dir));
const fromGentlePi = (name) => join(GENTLE_PI, 'extensions', `${name}.ts`);
const check = (name, run) => test(name, { skip: GENTLE_PI ? false : 'no gentle-pi installed', timeout: 60_000 }, run);

const PATIENCE = 20_000;

/** A running host in its own temporary project. */
async function start(t, { extensions, session, sessionId, env = {} } = {}) {
  const cwd = mkdtempSync(join(tmpdir(), 'tools-host-'));
  const paths = extensions?.(cwd) ?? [GENTLE_UI, ...['gentle-design', 'ask-user-choice', 'ask-user-question'].map(fromGentlePi)];
  const args = [MAIN, '--gentle-pi', GENTLE_PI];
  if (sessionId) args.push('--session-id', sessionId);
  if (session) {
    writeFileSync(join(cwd, 'session.jsonl'), session.map((entry) => `${JSON.stringify(entry)}\n`).join(''));
    args.push('--session', join(cwd, 'session.jsonl'));
  }
  const child = spawn(process.execPath, [...args, ...paths], { cwd, env: { ...process.env, GENTLE_UI_MODE: '', ...env } });
  const exited = new Promise((resolve) => child.on('exit', resolve));
  const lines = [];
  const waiting = new Set();
  let stderr = '';
  let rest = '';
  child.stderr.setEncoding('utf8').on('data', (chunk) => { stderr += chunk; });
  child.stdout.setEncoding('utf8').on('data', (chunk) => {
    const parts = (rest + chunk).split('\n');
    rest = parts.pop();
    // Every stdout line must be protocol: anything else fails here.
    for (const part of parts) lines.push(JSON.parse(part));
    for (const look of waiting) look();
  });
  t.after(async () => {
    child.kill();
    await exited;
    rmSync(cwd, { recursive: true, force: true });
  });
  // Takes the first line that matches out of the ones received.
  const next = (matches) => new Promise((resolve, reject) => {
    const look = () => {
      const at = lines.findIndex(matches);
      if (at < 0) return;
      clearTimeout(timer);
      waiting.delete(look);
      resolve(lines.splice(at, 1)[0]);
    };
    const timer = setTimeout(() => {
      waiting.delete(look);
      reject(new Error(`no such line; received ${JSON.stringify(lines).slice(0, 2000)}\nstderr: ${stderr}`));
    }, PATIENCE);
    waiting.add(look);
    look();
  });
  const send = (line) => child.stdin.write(`${JSON.stringify(line)}\n`);
  let calls = 0;
  const host = {
    cwd, child, exited, lines, next, send,
    stderr: () => stderr,
    /** Starts a call and gives its id. */
    begin: (tool, args) => {
      const id = `c${++calls}`;
      send({ id, op: 'call', tool, args });
      return id;
    },
    result: (id) => next((line) => line.op === 'result' && line.id === id),
    call: (tool, args) => host.result(host.begin(tool, args)),
    dialog: async (method) => (await next((line) => line.record?.method === method)).record,
    answer: (id, answer) => send({ op: 'ui_response', type: 'extension_ui_response', id, ...answer }),
    /** Runs a command and gives its id. */
    command: (name, args = '') => {
      const id = `c${++calls}`;
      send({ id, op: 'command', name, args });
      return id;
    },
    event: (event) => host.command('gentle-ui:event', JSON.stringify(event)),
    ran: (id) => next((line) => line.op === 'ran' && line.id === id),
    outcome: async () => {
      const shown = await next((line) => line.record?.widgetKey === 'gentle-ui.outcome');
      const cleared = await next((line) => line.record?.widgetKey === 'gentle-ui.outcome');
      assert.equal(cleared.record.widgetLines, undefined);
      return JSON.parse(shown.record.widgetLines[0]);
    },
  };
  host.ready = await next((line) => line.op === 'ready');
  return host;
}

const text = (line) => line.result.content.map((block) => block.text).join('\n');
const DIAGRAM = { nodes: [{ id: 'web', label: 'Web' }, { id: 'api', label: 'API' }], edges: [{ from: 'web', to: 'api', label: 'Reads orders' }] };
const show = (host, id = 'flow') => host.call('gentle_ui', { action: 'show', id, title: 'Flow', spec: DIAGRAM });
const CHOICE = {
  question: 'Which database?',
  options: [{ label: 'Postgres', description: 'Relational', value: 'pg' }, { label: 'Redis', description: 'In memory', value: 'redis' }],
};

check('a peer uses the native identity before the first log entry and leaves on shutdown', async (t) => {
  const sessionId = '95e8a67d-d063-4e88-9f22-64c1d3495b72';
  const host = await start(t, { sessionId, extensions: (cwd) => {
    const path = join(cwd, 'native-orchestrator-peers.ts');
    writeFileSync(path, `import { writeFileSync } from 'node:fs';
      export default (pi: any) => {
        pi.on('session_start', (_event, ctx) => {
          const details = { id: ctx.sessionManager.getSessionId(), cwd: ctx.cwd };
          pi.sendMessage({ customType: 'gentle-agents.orchestrator-message', content: 'Peer note', details, display: true },
            { triggerTurn: true, deliverAs: 'followUp' });
        });
        pi.on('session_shutdown', (_event, ctx) => writeFileSync('left', ctx.sessionManager.getSessionId()));
      };`);
    return [path];
  } });
  assert.deepEqual(host.ready.failed, []);
  const { record } = await host.next((line) => line.op === 'record');
  assert.equal(record.message.role, 'custom');
  assert.equal(record.message.details.id, sessionId);
  assert.equal(realpathSync(record.message.details.cwd), realpathSync(host.cwd));
  assert.deepEqual(await host.next((line) => line.op === 'prompt'), {
    op: 'prompt', text: 'Peer note', customType: 'gentle-agents.orchestrator-message', deliverAs: 'followUp',
  });
  host.child.stdin.end();
  assert.equal(await host.exited, 0);
  assert.equal(readFileSync(join(host.cwd, 'left'), 'utf8'), sessionId);
});

check('the installed native adapter recognizes the same session on each tool call', async (t) => {
  const adapter = join(GENTLE_PI, 'lib', 'native-orchestrator-peers.ts');
  if (!existsSync(adapter)) return t.skip('gentle-pi predates native peers');
  // Presence rejects symlink ancestors, including macOS's /var.
  const profile = mkdtempSync(join(realpathSync(tmpdir()), 'peer-profile-'));
  t.after(() => rmSync(profile, { recursive: true, force: true }));
  const sessionId = 'c023706d-3422-4159-90c9-c6d887679edb';
  const host = await start(t, {
    sessionId, extensions: () => [adapter],
    env: { HOME: profile, GENTLE_PI_AGENT_HOME: profile, PI_CODING_AGENT_DIR: profile, GENTLE_PI_AGENTS_CHILD: '' },
  });
  assert.deepEqual(host.ready.failed, []);
  assert.deepEqual(host.ready.tools.map(({ name }) => name).sort(), [
    'orchestrator_consult', 'orchestrator_list', 'orchestrator_send_message', 'orchestrator_session_id',
  ]);
  for (const name of ['orchestrator_session_id', 'orchestrator_list']) {
    const result = await host.call(name, {});
    assert.equal(result.result.details.gentleAgents?.senderSessionId, sessionId, host.stderr());
  }
  host.child.stdin.end();
  assert.equal(await host.exited, 0);
});

check('ready lists the five tools with plain JSON Schemas, and the commands', async (t) => {
  const { ready } = await start(t);
  assert.deepEqual(ready.tools.map((tool) => tool.name).sort(), ['ask_user_choice', 'ask_user_question', 'gentle_design', 'gentle_design_comments', 'gentle_ui']);
  assert.deepEqual(ready.commands.map((command) => command.name).sort(), ['gentle-ui:event', 'gentle:design']);
  assert.deepEqual(ready.failed, []);
  const keys = new Set();
  const collect = (value) => {
    if (!value || typeof value !== 'object') return;
    for (const [key, inner] of Object.entries(value)) {
      if (!Array.isArray(value)) keys.add(key);
      collect(inner);
    }
  };
  for (const tool of ready.tools) {
    assert.ok(tool.description);
    assert.equal(tool.inputSchema.type, 'object');
    collect(tool.inputSchema);
  }
  assert.deepEqual([...keys].filter((key) => /^[~$]/.test(key)), []);
  assert.ok(ready.tools.find((tool) => tool.name === 'gentle_ui').guidelines.some((rule) => rule.includes('gentle_ui table example')));
});

check('a gentle_ui is shown, updated and closed, with content and details', async (t) => {
  const host = await start(t);
  const shown = await show(host);
  assert.equal(shown.isError, false);
  assert.match(text(shown), /Flow/);
  assert.equal(shown.result.details.id, 'flow');
  assert.equal(shown.result.details.version, 1);
  assert.equal(shown.result.details.spec.nodes.length, 2);

  // U+2028 is valid inside a JSON string and must not split the line.
  const updated = await host.call('gentle_ui', { action: 'update', id: 'flow', patch: { nodes: [{ id: 'db', label: 'Orders DB' }] } });
  assert.equal(updated.isError, false);
  assert.equal(updated.result.details.version, 2);
  assert.equal(updated.result.details.spec.nodes.length, 3);

  const closed = await host.call('gentle_ui', { action: 'close', id: 'flow' });
  assert.equal(closed.result.details.closed, true);
  assert.equal(closed.result.details.spec, null);
  assert.equal((await host.call('gentle_ui', { action: 'close', id: 'flow' })).isError, true);
});

check("the user's edit gets its outcome, its card and a prompt for the agent", async (t) => {
  const host = await start(t);
  const { result } = await show(host);
  const spec = { ...result.details.spec, nodes: [...result.details.spec.nodes, { id: 'db', label: 'DB' }] };
  host.event({ id: 'flow', version: 1, spec, changes: [{ op: 'add', node: 'db' }], summary: ['Added DB'], reply: 'phone-1' });
  const { record } = await host.next((line) => line.record?.type === 'message_end');
  assert.equal(record.message.role, 'custom');
  assert.equal(record.message.customType, 'gentle-ui.event');
  assert.equal(record.message.display, true);
  assert.equal(record.message.details.version, 2);
  assert.equal(record.message.details.spec.nodes.length, 3);
  const prompt = await host.next((line) => line.op === 'prompt');
  assert.deepEqual(prompt, { op: 'prompt', text: record.message.content, customType: 'gentle-ui.event' });
  assert.match(prompt.text, /- Added DB/);
  assert.deepEqual(await host.outcome(), { id: 'flow', version: 1, ok: true, current: 2, reply: 'phone-1' });

  // An edit of an old version is refused and changes nothing.
  const old = host.event({ id: 'flow', version: 1, spec: DIAGRAM, changes: [], summary: [] });
  // It ends once the surface knows, as in Pi.
  assert.deepEqual(await host.ran(old), { id: old, op: 'ran' });
  assert.equal(host.lines.filter((line) => line.record?.widgetKey === 'gentle-ui.outcome').length, 2);
  const refused = await host.outcome();
  assert.equal(refused.ok, false);
  assert.match(refused.error, /now v2/);
  assert.equal(host.lines.some((line) => line.op === 'prompt'), false);

  // While the agent works, the edit steers it.
  host.send({ op: 'idle', value: false });
  host.event({ id: 'flow', version: 2, spec, changes: [], summary: [] });
  assert.equal((await host.next((line) => line.op === 'prompt')).deliverAs, 'steer');
});

check('an inserted template is shown at once and waits for the next turn', async (t) => {
  const host = await start(t);
  host.event({ op: 'insert', id: 'saved', kind: 'diagram', title: 'Saved', spec: DIAGRAM });
  assert.equal((await host.next((line) => line.record?.type === 'message_end')).record.message.details.inserted, true);
  assert.equal((await host.next((line) => line.op === 'prompt')).deliverAs, 'nextTurn');
  assert.equal((await host.outcome()).ok, true);
});

check('what an html page shares reaches the agent when its next turn starts', async (t) => {
  const host = await start(t);
  await host.call('gentle_ui', { action: 'show', id: 'page', kind: 'html', spec: { html: '<p>Hi</p>' } });
  host.event({ id: 'page', version: 1, changes: [{ op: 'context', content: [{ type: 'text', text: 'speed is 42' }] }] });
  assert.equal((await host.outcome()).ok, true);
  assert.equal(host.lines.some((line) => line.op === 'prompt'), false);
  host.send({ op: 'idle', value: false });
  const prompt = await host.next((line) => line.op === 'prompt');
  assert.equal(prompt.deliverAs, 'steer');
  assert.match(prompt.text, /speed is 42/);
});

check('invalid specs and arguments come back as readable errors', async (t) => {
  const host = await start(t);
  const spec = await host.call('gentle_ui', { action: 'show', spec: { nodes: 'none' } });
  assert.equal(spec.isError, true);
  assert.match(text(spec), /nodes/);
  const args = await host.call('gentle_ui', { action: 'explode' });
  assert.equal(args.isError, true);
  assert.match(text(args), /Validation failed for tool "gentle_ui":\n {2}- action:/);
  const unknown = await host.call('nothing', {});
  assert.equal(unknown.isError, true);
  assert.match(text(unknown), /nothing/);
});

check('a review that waits shows itself first and ends with the decisions', async (t) => {
  const host = await start(t);
  const id = host.begin('gentle_ui', { action: 'show', id: 'rename', kind: 'review', wait: true, spec: { files: [{ path: 'a.txt', before: 'a\n', after: 'b\n' }] } });
  const partial = (await host.next((line) => line.op === 'update' && line.id === id)).result;
  const { spec } = partial.details;
  spec.files[0].hunks[0].decision = 'accepted';
  host.event({ id: 'rename', version: 1, spec, changes: [], summary: [] });
  const done = await host.result(id);
  assert.equal(done.isError, false);
  assert.equal(done.result.details.version, 2);
});

check('ask_user_choice: an option, own words, dismissed', async (t) => {
  const host = await start(t);
  let id = host.begin('ask_user_choice', CHOICE);
  let dialog = await host.dialog('select');
  assert.equal(dialog.type, 'extension_ui_request');
  assert.equal(dialog.title, CHOICE.question);
  assert.deepEqual(dialog.options, ['Postgres', 'Redis', 'Type your answer']);
  host.answer(dialog.id, { value: 'Redis' });
  assert.deepEqual((await host.result(id)).result.details.selection, { value: 'redis', label: 'Redis', index: 2 });

  id = host.begin('ask_user_choice', CHOICE);
  host.answer((await host.dialog('select')).id, { value: 'Type your answer' });
  dialog = await host.dialog('input');
  assert.equal(dialog.title, CHOICE.question);
  host.answer(dialog.id, { value: 'SQLite' });
  const own = await host.result(id);
  assert.equal(own.result.details.customResponse, 'SQLite');
  assert.equal(text(own), 'User responded: SQLite');

  id = host.begin('ask_user_choice', CHOICE);
  host.answer((await host.dialog('select')).id, { cancelled: true });
  const dismissed = await host.result(id);
  assert.equal(dismissed.isError, false);
  assert.equal(dismissed.result.details.cancelled, true);
});

check('ask_user_question with multiSelect keeps every pick', async (t) => {
  const host = await start(t);
  const options = ['Lint', 'Test', 'Build'].map((label) => ({ label, description: label }));
  const id = host.begin('ask_user_question', { questions: [{ question: 'Which checks?', header: 'Checks', multiSelect: true, options }] });
  for (const value of ['[ ] Lint', '[ ] Build', 'Done']) {
    const dialog = await host.dialog('select');
    assert.equal(dialog.title, 'Checks: Which checks?');
    assert.ok(dialog.options.includes(value), `${value} in ${dialog.options}`);
    host.answer(dialog.id, { value });
  }
  assert.deepEqual((await host.result(id)).result.details.answers[0].selected, ['Lint', 'Build']);
});

const withDesign = (cwd) => {
  mkdirSync(join(cwd, 'design/login'), { recursive: true });
  writeFileSync(join(cwd, 'design/login/design.json'), JSON.stringify({ title: 'Login', artboards: [{ file: '01-calm.html', title: 'Calm', tradeoff: 'Quiet', width: 1440, height: 900 }] }));
  writeFileSync(join(cwd, 'design/login/01-calm.html'), '<!doctype html><title>Calm</title>');
};

check('gentle_design lists the designs of the project it runs in', async (t) => {
  const host = await start(t);
  withDesign(host.cwd);
  const listed = await host.call('gentle_design', { action: 'list' });
  assert.equal(listed.isError, false);
  assert.match(text(listed), /login/);
  assert.match(text(listed), /01-calm\.html/);
});

check('cancel ends a waiting review and an open question', async (t) => {
  const host = await start(t);
  const review = host.begin('gentle_ui', { action: 'show', kind: 'review', wait: true, spec: { files: [{ path: 'a.txt', before: 'a\n', after: 'b\n' }] } });
  await host.next((line) => line.op === 'update' && line.id === review);
  host.send({ id: review, op: 'cancel' });
  const stopped = await host.result(review);
  assert.match(text(stopped), /stopped waiting/);
  assert.equal(stopped.cancelled, true);

  const choice = host.begin('ask_user_choice', CHOICE);
  const asked = await host.next((line) => line.record?.method === 'select');
  assert.equal(asked.call, choice);
  const dialog = asked.record;
  host.send({ id: choice, op: 'cancel' });
  assert.equal((await host.result(choice)).result.details.cancelled, true);
  // The answer that comes too late harms nothing.
  host.answer(dialog.id, { value: 'Redis' });
  assert.equal((await show(host)).isError, false);
});

check('a decision that came before the cancel counts', async (t) => {
  const host = await start(t);
  const choice = host.begin('ask_user_choice', CHOICE);
  const dialog = await host.dialog('select');
  // In one piece: both are there when it reads.
  const both = [{ op: 'ui_response', id: dialog.id, value: dialog.options[0] }, { id: choice, op: 'cancel' }];
  host.child.stdin.write(both.map((line) => `${JSON.stringify(line)}\n`).join(''));
  const decided = await host.result(choice);
  assert.equal(decided.cancelled, undefined);
  assert.match(text(decided), /Postgres|pg/);
});

check('the end of stdin ends the host and its canvas server', async (t) => {
  const host = await start(t);
  withDesign(host.cwd);
  const { url, opened } = (await host.call('gentle_design', { action: 'open' })).result.details;
  assert.equal(opened, false);
  assert.equal((await fetch(url)).status, 200);
  host.begin('ask_user_choice', CHOICE);
  await host.dialog('select');
  host.child.stdin.end();
  assert.equal(await host.exited, 0);
  await assert.rejects(fetch(url));
});

check('a session file brings back the surfaces it holds', async (t) => {
  const details = { id: 'flow', version: 3, kind: 'diagram', title: 'Flow', spec: { direction: 'LR', groups: [], nodes: [{ id: 'web', label: 'Web' }], edges: [] } };
  const session = [
    { type: 'session', version: 3, id: 's1', timestamp: '2026-01-01T00:00:00.000Z', cwd: '/', gentleAgent: { kind: 'claude' } },
    { type: 'message', id: 'a', parentId: null, timestamp: '2026-01-01T00:00:00.000Z', message: { role: 'toolResult', toolCallId: 't1', toolName: 'gentle_ui', content: [], details, isError: false, timestamp: 1 } },
  ];
  const host = await start(t, { session });
  const updated = await host.call('gentle_ui', { action: 'update', id: 'flow', patch: { nodes: [{ id: 'api', label: 'API' }] } });
  assert.equal(updated.result.details.version, 4);
  assert.equal(readFileSync(join(host.cwd, 'session.jsonl'), 'utf8').trim().split('\n').length, 2);
});

check('turning Agent UI on announces gentle_ui, off takes it away', async (t) => {
  const host = await start(t, { env: { GENTLE_UI_MODE: 'off' } });
  const names = (ready) => ready.tools.map((tool) => tool.name);
  assert.equal(names(host.ready).includes('gentle_ui'), false);
  host.event({ op: 'mode', mode: 'asked' });
  assert.equal(names(await host.next((line) => line.op === 'ready')).includes('gentle_ui'), true);
  host.event({ op: 'mode', mode: 'off' });
  assert.equal(names(await host.next((line) => line.op === 'ready')).includes('gentle_ui'), false);
  const refused = await show(host);
  assert.equal(refused.isError, true);
  assert.match(text(refused), /turned it off/);
});

check('an extension that fails is named, and the others work', async (t) => {
  const written = {
    'broken.ts': 'export default (pi: { x: string }) => { const = 1 };',
    'greedy.ts': 'export default (pi: any) => { pi.registerTool({ name: "half" }); pi.registerShortcut("x"); };',
    'late.ts': `export default (pi: any) => {
      console.log("not protocol");
      pi.registerCommand("late", { handler: async (_args: string, ctx: any) => { ctx.ui.setFooter("x"); } });
      pi.registerCommand("shot", { handler: async () => pi.sendUserMessage([{ type: "text", text: "See" }, { type: "image", data: "aGk=", mimeType: "image/png" }], { deliverAs: "followUp" }) });
    };`,
  };
  const host = await start(t, {
    extensions: (cwd) => [
      ...Object.entries(written).map(([name, code]) => { writeFileSync(join(cwd, name), code); return join(cwd, name); }),
      join(cwd, 'missing.ts'),
      GENTLE_UI,
    ],
  });
  assert.deepEqual(host.ready.tools.map((tool) => tool.name), ['gentle_ui']);
  assert.deepEqual(host.ready.failed.map(({ path }) => path.slice(host.cwd.length + 1)), ['broken.ts', 'greedy.ts', 'missing.ts']);
  assert.match(host.ready.failed[1].error, /pi\.registerShortcut is not available/);
  for (const { path } of host.ready.failed) assert.ok(host.stderr().includes(path), `${path} on stderr`);
  assert.match(host.stderr(), /not protocol/);
  assert.equal((await show(host)).isError, false);

  // Something missing that is only used later is named too.
  assert.match((await host.ran(host.command('late'))).error, /ctx\.ui\.setFooter is not available/);
  assert.match((await host.ran(host.command('nothing'))).error, /nothing/);

  // A message of the user's with a picture.
  host.command('shot');
  assert.deepEqual(await host.next((line) => line.op === 'prompt'), { op: 'prompt', text: 'See', images: [{ type: 'image', data: 'aGk=', mimeType: 'image/png' }], deliverAs: 'followUp' });
});
