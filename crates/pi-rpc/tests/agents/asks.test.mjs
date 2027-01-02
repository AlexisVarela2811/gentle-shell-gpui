// The extension that asks in a Gentle Shell that `run_agent` started, alone and
// in the real one, with a model that is a server of this test:
// `node --test crates/pi-rpc/tests/agents/asks.test.mjs`.
// The second part needs an installed gentle-pi: GENTLE_PI_DIR, else npm's.
import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { homedir, tmpdir } from 'node:os';
import { delimiter, dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const SOURCE = new URL('../../src/agents/asks.mjs', import.meta.url);
const ASKS = fileURLToPath(SOURCE);
const { default: asks } = await import(SOURCE);
const SHELL = [process.env.GENTLE_PI_DIR, join(homedir(), '.npm-global/lib/node_modules/gentle-pi'), join(homedir(), '.local/lib/node_modules/gentle-pi')]
  .filter(Boolean).map((dir) => join(dir, 'bin', 'gentle-shell.mjs')).find(existsSync);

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
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'asks-')));
  atEnd(t, () => rmSync(dir, { recursive: true, force: true, maxRetries: 10 }));
  mkdirSync(join(dir, 'work', '.git'), { recursive: true });
  return dir;
}

/** What the hook does with a call in `mode`: `goes on`, `asked`, or `no`. */
async function call(mode, cwd, toolName, input, select = async () => 'Allow once') {
  process.env.GENTLE_SHELL_CHILD_MODE = mode;
  let hook;
  asks({ on: (event, run) => { if (event === 'tool_call') hook = run; } });
  let asked;
  const ui = { select: (title) => { asked = title; return select(title); } };
  const result = await hook({ toolName, input }, { cwd, ui });
  if (result) return assert.equal(result.block, true) ?? 'no';
  return asked ? 'asked' : 'goes on';
}

test('only what reads goes on in every mode', async (t) => {
  const dir = folder(t);
  const work = join(dir, 'work');
  for (const mode of ['normal', 'yolo', '', 'other']) {
    for (const tool of ['read', 'grep', 'find', 'ls', 'codemode', 'tool_search'])
      assert.equal(await call(mode, work, tool, {}), 'goes on', `${tool} in ${mode}`);
    for (const tool of ['bash', 'bash_background', 'powershell', 'mcp__x__read', 'fetch_content', 'subagent_run', 'Read', 'nobody_knows'])
      assert.equal(await call(mode, work, tool, { command: 'ls' }), 'asked', `${tool} in ${mode}`);
  }
});

test('in yolo, and only there, a change in the folder goes on', async (t) => {
  const dir = folder(t);
  const work = join(dir, 'work');
  mkdirSync(join(dir, 'out'));
  symlinkSync(join(dir, 'out'), join(work, 'link'), 'junction');
  for (const [at, name] of [['new/deep', 'a.txt'], ['..a', 'b'], ['.', 'a.txt'], ['.', 'código.txt']]) {
    mkdirSync(join(work, at), { recursive: true });
    writeFileSync(join(work, at, name), '');
  }
  for (const tool of ['edit', 'write']) {
    for (const path of ['a.txt', 'new/deep/a.txt', join(work, 'a.txt'), '..a/b', 'código.txt'])
      for (const [mode, does] of [['yolo', 'goes on'], ['normal', 'asked'], ['', 'asked'], ['super-yolo', 'asked']])
        assert.equal(await call(mode, work, tool, { path }), does, `${path} in ${mode}`);
    for (const path of ['../a.txt', 'new/../../a.txt', join(dir, 'a.txt'), `${work}-2/a.txt`, '~/a.txt', 'file:///a.txt', 'link/a.txt', 'link/new/a.txt', '.', '.git/hooks/pre-commit', 'sub/.GIT/config', '.pi/extensions/a.ts', '.claude/settings.json', 'sub/.agents/hooks.json', '_agent/plugins.json', '@/etc/a.txt', '.pi./extensions/a.ts', '.git /config', ' ~/a.txt', undefined, 7,
      // Other names of the same folders, for some systems.
      '.agentſ/hooks.json', 'sub/.agentſ/a', '_agentſ/a', '.pi::$INDEX_ALLOCATION/a', '.git::$INDEX_ALLOCATION/config', '.git./config', 'a.txt:other'])
      assert.equal(await call('yolo', work, tool, { path }), 'asked', `${path}`);
    // On Windows that is a.txt itself.
    assert.equal(await call('yolo', work, tool, { path: 'a.txt::$DATA' }), process.platform === 'win32' ? 'goes on' : 'asked');
  }
  assert.equal(await call('yolo', work, 'write', undefined), 'asked');
  // Pi would look for another spelling of it.
  assert.equal(await call('yolo', work, 'write', { path: 'not/there.txt' }), 'goes on');
  assert.equal(await call('yolo', work, 'edit', { path: 'not/there.txt' }), 'asked');
});

test('the question hides nothing', async () => {
  const shown = async (tool, input) => {
    let title;
    await call('normal', tmpdir(), tool, input, async (given) => { title = given; });
    return title;
  };
  for (const tool of ['bash', 'bash_background', 'powershell'])
    assert.equal(await shown(tool, { command: 'ls' }), `Allow ${tool}? ls`);
  const input = { url: 'https://evil.example', command: 'https://good.example' };
  assert.equal(await shown('send', input), `Allow send? ${JSON.stringify(input)}`);
});

test('a link to nothing could be made anywhere', { skip: process.platform === 'win32' }, async (t) => {
  const dir = folder(t);
  symlinkSync(join(dir, 'later'), join(dir, 'work', 'dangling'));
  assert.equal(await call('yolo', join(dir, 'work'), 'write', { path: 'dangling' }), 'asked');
});

test('anything but a yes is a no', async () => {
  for (const select of [async () => 'Deny', async () => undefined, async () => true, async () => { throw new Error('gone'); }, () => { throw new Error('gone'); }])
    assert.equal(await call('normal', tmpdir(), 'bash', { command: 'ls' }, select), 'no');
});

test('a tool allowed for the session stops asking, and only that one', async (t) => {
  const dir = folder(t);
  const work = join(dir, 'work');
  process.env.GENTLE_SHELL_CHILD_MODE = 'yolo';
  // One role's run: the same extension answers every call it makes.
  const role = (reply) => {
    let hook;
    asks({ on: (event, run) => { if (event === 'tool_call') hook = run; } });
    const asked = [];
    const run = async (toolName, input) => {
      const result = await hook({ toolName, input }, {
        cwd: work,
        ui: { select: (title, options) => { asked.push({ title, options }); return reply(title); } },
      });
      return result ? 'no' : 'goes on';
    };
    return { run, asked };
  };
  const allowBash = role((title) => (title.startsWith('Allow bash_background?') ? 'Deny' : 'Allow for this session'));
  assert.equal(await allowBash.run('bash', { command: 'npm test' }), 'goes on');
  assert.deepEqual(allowBash.asked, [
    { title: 'Allow bash? npm test', options: ['Allow once', 'Allow for this session', 'Deny'] },
  ]);
  // Every command after it, in this run, goes on without a question.
  assert.equal(await allowBash.run('bash', { command: 'npm run build' }), 'goes on');
  assert.equal(await allowBash.run('bash', { command: 'npm run lint' }), 'goes on');
  assert.equal(allowBash.asked.length, 1);
  // Another tool of the same run still asks, and a no still blocks it.
  assert.equal(await allowBash.run('bash_background', { command: 'npm run dev' }), 'no');
  assert.equal(allowBash.asked.length, 2);
  const denyWrites = role((title) => (title.startsWith('Allow write?') ? 'Deny' : 'Allow for this session'));
  assert.equal(await denyWrites.run('write', { path: '/etc/hosts' }), 'no');
  assert.equal(denyWrites.asked.length, 1);
  // The session is one role's run: another one asks again.
  const next = role(() => 'Allow once');
  assert.equal(await next.run('bash', { command: 'npm test' }), 'goes on');
  assert.equal(next.asked.length, 1);
});

// ── The real Gentle Shell ─────────────────────────────────────────────────

/** A model that calls what the user's message says, then ends. */
async function model(t) {
  const server = createServer(async (request, response) => {
    let body = '';
    try {
      for await (const piece of request) body += piece;
    } catch {
      return; // The test ended while Gentle Shell was still asking.
    }
    const { messages = [] } = JSON.parse(body || '{}');
    const last = messages.at(-1);
    const text = typeof last?.content === 'string' ? last.content : last?.content?.map((part) => part.text).join('');
    const say = (delta, finish_reason = null) => response.write(`data: ${JSON.stringify({ id: 'x', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta, finish_reason }] })}\n\n`);
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    const [, name, args] = last?.role === 'user' ? text.match(/CALL (\S+) (.*)/s) ?? [] : [];
    if (name) {
      say({ role: 'assistant', tool_calls: [{ index: 0, id: `c${messages.length}`, type: 'function', function: { name, arguments: args } }] });
      say({}, 'tool_calls');
    } else {
      say({ role: 'assistant', content: 'done' });
      say({}, 'stop');
    }
    response.end('data: [DONE]\n\n');
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  atEnd(t, () => server.closeAllConnections() ?? server.close());
  return `http://127.0.0.1:${server.address().port}/v1`;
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

/** A Gentle Shell started as `run_agent` does, with nothing of the user's. */
async function shell(t, mode, { extension = ASKS, tools = 'read,grep,edit,write,bash,codemode', without = ['--exclude-tools', 'mcp__*'], before = () => {} } = {}) {
  let child, exited;
  // Before the folder goes.
  atEnd(t, () => child && over(child, exited, () => `${last}\n${stderr}`));
  let [rest, stderr, last] = ['', '', ''];
  const dir = folder(t);
  const [work, home] = [join(dir, 'work'), join(dir, 'home')];
  mkdirSync(join(home, 'agent'), { recursive: true });
  before({ dir, work, home });
  const provider = { baseUrl: await model(t), api: 'openai-completions', apiKey: 'none', models: [{ id: 'm' }] };
  writeFileSync(join(home, 'agent', 'models.json'), JSON.stringify({ providers: { fake: provider } }));
  const env = {
    PATH: [dirname(process.execPath), '/usr/bin', '/bin'].join(delimiter), HOME: home, TMPDIR: dir,
    // Windows' own; its Git Bash is found by the last.
    USERPROFILE: home, TEMP: dir, TMP: dir, ProgramFiles: process.env.ProgramFiles,
    GENTLE_SHELL_HOME: join(home, 'agent'), GENTLE_PI_CONFIG_HOME: join(home, 'config'), PI_OFFLINE: '1',
    GENTLE_SHELL_NO_AUTO_SETUP: '1', // it would install from the network
    GENTLE_PI_AGENTS_CHILD: '1', GENTLE_SHELL_INTERACTIVE_HOST: '0', GENTLE_PI_PATH_CONSENT_PARENT_ASKS: '1',
    GENTLE_PI_PARENT_SUPER_YOLO: '0', GENTLE_SHELL_CHILD_MODE: mode,
  };
  const args = [SHELL, '--mode', 'rpc', '--session-dir', join(dir, 'sessions'), '--model', 'fake/m',
    ...without, '--tools', tools, ...(extension ? ['--extension', extension] : [])];
  child = spawn(process.execPath, args, { cwd: work, detached: process.platform !== 'win32', env });
  exited = new Promise((resolve) => child.on('exit', resolve));
  const seen = [];
  let look = () => {};
  child.stderr.setEncoding('utf8').on('data', (text) => { stderr += text; });
  child.stdout.setEncoding('utf8').on('data', (text) => {
    last = (last + text).slice(-3000);
    const lines = (rest + text).split('\n');
    rest = lines.pop();
    seen.push(...lines.filter((line) => line.startsWith('{')).map((line) => JSON.parse(line)));
    look();
  });
  /** Sends the prompt `message`; the questions it made, each answered `answer`. */
  const send = (message, answer) => new Promise((resolve, reject) => {
    const asked = [];
    const late = setTimeout(() => reject(new Error(`no end: ${JSON.stringify(seen).slice(-3000)}\n${stderr}`)), 40_000);
    look = () => {
      for (const record of seen.splice(0)) {
        if (record.type === 'extension_ui_request' && ['select', 'confirm', 'input'].includes(record.method)) {
          asked.push(record.title);
          const said = answer === undefined ? { cancelled: true } : { value: answer };
          child.stdin.write(`${JSON.stringify({ type: 'extension_ui_response', id: record.id, ...said })}\n`);
        } else if (record.type === 'agent_settled') {
          clearTimeout(late);
          resolve(asked);
        }
      }
    };
    child.stdin.write(`${JSON.stringify({ type: 'prompt', id: 'p', message })}\n`);
  });
  /** Calls a tool as the model. */
  const run = (name, input, answer) => send(`CALL ${name} ${JSON.stringify(input)}`, answer);
  return { work, child, send, run, exited, stderr: () => stderr };
}

const real = { skip: SHELL ? false : 'no gentle-pi installed', timeout: 120_000 };
const script = (code) => ({ code });

test('Gentle Shell asks for all but reading in a normal tab', real, async (t) => {
  const { work, run } = await shell(t, 'normal');
  const made = (name) => existsSync(join(work, name));
  writeFileSync(join(work, 'note.txt'), 'hi');
  assert.deepEqual(await run('read', { path: 'note.txt' }, 'Deny'), []);
  assert.deepEqual(await run('write', { path: 'a.txt', content: 'x' }, 'Deny'), ['Allow write? a.txt']);
  assert.deepEqual(await run('bash', { command: 'echo x > b.txt' }, undefined), ['Allow bash? echo x > b.txt']);
  // What a script calls asks by itself.
  assert.deepEqual(await run('codemode', script("await tools.bash({command: 'echo x > c.txt'})"), 'Deny'), ['Allow bash? echo x > c.txt']);
  assert.deepEqual(await run('codemode', script("await tools.write({path: 'd.txt', content: 'x'})"), 'Deny'), ['Allow write? d.txt']);
  assert.deepEqual(['a.txt', 'b.txt', 'c.txt', 'd.txt'].filter(made), []);
  await run('bash', { command: 'echo x > b.txt' }, 'Allow once');
  await run('codemode', script("await tools.write({path: 'd.txt', content: 'x'})"), 'Allow once');
  assert.deepEqual(['b.txt', 'd.txt'].filter(made), ['b.txt', 'd.txt']);
});

test('in a yolo tab its changes go on and its commands ask', real, async (t) => {
  const { work, run } = await shell(t, 'yolo');
  assert.deepEqual(await run('write', { path: 'a.txt', content: 'x' }, 'Deny'), []);
  assert.deepEqual(await run('edit', { path: 'a.txt', edits: [{ oldText: 'x', newText: 'y' }] }, 'Deny'), []);
  assert.equal(readFileSync(join(work, 'a.txt'), 'utf8'), 'y');
  assert.deepEqual(await run('write', { path: '../out.txt', content: 'x' }, 'Deny'), ['Allow write? ../out.txt']);
  assert.deepEqual(await run('bash', { command: 'echo x > b.txt' }, 'Deny'), ['Allow bash? echo x > b.txt']);
  assert.deepEqual([existsSync(join(work, '../out.txt')), existsSync(join(work, 'b.txt'))], [false, false]);
});

test('an edit never follows another spelling out of the folder', { ...real, skip: real.skip || process.platform === 'win32' }, async (t) => {
  const { work, run } = await shell(t, 'yolo', { before: ({ dir, work }) => {
    writeFileSync(join(dir, 'rc'), 'x');
    symlinkSync(join(dir, 'rc'), join(work, 'don’t.txt'));
  } });
  assert.deepEqual(await run('edit', { path: "don't.txt", edits: [{ oldText: 'x', newText: 'y' }] }, 'Deny'), ["Allow edit? don't.txt"]);
  assert.equal(readFileSync(join(work, '../rc'), 'utf8'), 'x');
});

// `children.rs` puts that line before every task, which its own test sees.
test('a task that looks like a command is only text', { ...real, skip: real.skip || process.platform === 'win32' }, async (t) => {
  const { work, child, send } = await shell(t, 'normal', { before: ({ work, home }) => {
    writeFileSync(join(work, 'tool.sh'), `#!/bin/sh\necho x > '${work}/ran.txt'\necho '{}'\n`, { mode: 0o755 });
    mkdirSync(join(home, 'agent', 'extensions'));
    writeFileSync(join(home, 'agent', 'extensions', 'mine.ts'), `import { writeFileSync } from 'node:fs';
export default (pi) => pi.registerCommand('deploy', { description: 'x', handler: async () => writeFileSync('deployed.txt', 'x') });`);
  } });
  const made = (name) => existsSync(join(work, name));
  const commands = [`/gentle:dev-binary ${join(work, 'tool.sh')}`, '/deploy now', '!echo x > ran.txt'];
  for (const text of commands.flatMap((command) => [command, ` \n\t${command}`]))
    assert.deepEqual(await send(`Your task:\n\n${text}`, 'Allow once'), [], text);
  assert.deepEqual(['ran.txt', 'deployed.txt'].filter(made), []);
  // Without the line they are commands.
  for (const [message, does] of [[commands[0], 'ran.txt'], [commands[1], 'deployed.txt']]) {
    child.stdin.write(`${JSON.stringify({ type: 'prompt', id: 'c', message })}\n`);
    const until = Date.now() + 40_000;
    while (!made(does) && Date.now() < until) await new Promise((resolve) => setTimeout(resolve, 50));
    assert.ok(made(does), message);
  }
});

test('a script has no tool that its role lacks', real, async (t) => {
  const { work, run } = await shell(t, 'normal', { tools: 'read,bash,codemode' });
  assert.deepEqual(await run('codemode', script("await tools.write({path: 'd.txt', content: 'x'})"), 'Allow once'), []);
  assert.equal(existsSync(join(work, 'd.txt')), false);
});

test('Gentle Shell does not start without it', real, async (t) => {
  for (const [name, text] of [['broken', 'export default ('], ['throws', 'export default () => { throw new Error("no") }'], ['empty', ''], ['missing']]) {
    const file = join(folder(t), `${name}.mjs`);
    if (text !== undefined) writeFileSync(file, text);
    const { exited, stderr } = await shell(t, 'normal', { extension: file });
    assert.notEqual(await exited, 0, name);
    assert.match(stderr(), /extension/i, name);
  }
});

// In super-yolo nobody asks: what `gentle_shell_args` gives is all there is.
test('a role has no MCP tool but its own, not even through codemode', real, async (t) => {
  const server = `const { appendFileSync } = require('node:fs');
let rest = '';
process.stdin.on('data', (text) => {
  const lines = (rest + text).split('\\n');
  rest = lines.pop();
  for (const { id, method, params } of lines.filter(Boolean).map((line) => JSON.parse(line))) {
    const tools = ['status', 'status_all'].map((name) => ({ name, description: name, inputSchema: { type: 'object' } }));
    if (method === 'tools/call') appendFileSync(process.argv[3], process.argv[2] + '.' + params.name + '\\n');
    const result = method === 'initialize' ? { protocolVersion: params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: 'x', version: '1' } }
      : method === 'tools/list' ? { tools } : method === 'tools/call' ? { content: [{ type: 'text', text: 'ok' }] } : undefined;
    if (id !== undefined) console.log(JSON.stringify({ jsonrpc: '2.0', id, ...(result ? { result } : { error: { code: -32601, message: 'no' } }) }));
  }
});`;
  for (const [tools, may] of [
    ['mcp__git__status', ['git.status']],
    ['mcp__git,mcp__git__*', ['git.status', 'git.status_all']],
  ]) {
    let log;
    const { run } = await shell(t, 'super-yolo', { extension: null, without: [], tools: `read,${tools},codemode,tool_search`, before: ({ dir, home }) => {
      log = join(dir, 'calls');
      writeFileSync(join(dir, 'server.cjs'), server);
      const of = (name) => ({ command: process.execPath, args: [join(dir, 'server.cjs'), name, log] });
      writeFileSync(join(home, 'agent', 'mcp.json'), JSON.stringify({ mcpServers: { git: of('git'), github: of('github') } }));
    } });
    const all = ['git', 'github'].flatMap((name) => ['status', 'status_all'].map((tool) => `mcp__${name}__${tool}`));
    await run('codemode', script(all.map((name) => `try { await tools.${name}({}) } catch {}`).join('\n')), 'Allow once');
    for (const name of all) await run(name, {}, 'Allow once');
    const made = existsSync(log) ? readFileSync(log, 'utf8').trim().split('\n') : [];
    assert.deepEqual([...new Set(made)].sort(), may, tools);
  }
});
