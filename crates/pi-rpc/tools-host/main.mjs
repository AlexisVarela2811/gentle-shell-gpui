// The tools host: runs Pi extensions, unchanged, for an agent that is not Pi.
// It stands in for the part of Pi's API that gentle_ui, Gentle Design and the
// questions use; anything else they ask for fails with its name.
//
// node main.mjs --gentle-pi DIR [--session FILE] [--session-id ID] EXTENSION.ts...
//   DIR   the gentle-pi package: the extensions' packages come from it
//   FILE  the session's Pi JSONL, read once to bring back its surfaces
//   ID    the native conversation's identity, even before FILE exists
//   The working directory is the project's.
//
// JSONL on stdio; diagnostics go to stderr.
// In:  {id,op:"call",tool,args} {id,op:"cancel"} {id,op:"command",name,args}
//      {op:"ui_response",id,value|confirmed|cancelled} {op:"idle",value}
// Out: {op:"ready",tools:[{name,description,inputSchema,guidelines}],commands:[{name,description}],failed:[{path,error}]}
//        again whenever the active tools change
//      {id,op:"update",result} {id,op:"result",result:{content,details},isError}
//        with cancelled:true, it ended because it was cancelled
//      {id,op:"ran",error?}: the command ended, after all it had to say
//      {op:"record",record,call?}: a Pi record to pass on as is; a dialog says the call it is of
//      {op:"prompt",text,images?,deliverAs?,customType?}: for the agent.
//        deliverAs: "steer", "followUp" or "nextTurn" (keep it for the next prompt);
//        absent, start a turn. customType: its card already went out as a record,
//        so it is not a message of the user's.
// The end of stdin ends the host and what it started.
import { randomUUID } from 'node:crypto';
import { existsSync, realpathSync } from 'node:fs';
import { register } from 'node:module';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

const { values: options, positionals: paths } = parseArgs({
  allowPositionals: true,
  options: { 'gentle-pi': { type: 'string' }, session: { type: 'string' }, 'session-id': { type: 'string' } },
});
if (!options['gentle-pi'] || paths.length === 0) {
  console.error('usage: node main.mjs --gentle-pi DIR [--session FILE] [--session-id ID] EXTENSION.ts...');
  process.exit(2);
}

// stdout is the protocol's: whatever an extension prints goes to stderr.
const write = process.stdout.write.bind(process.stdout);
process.stdout.write = process.stderr.write.bind(process.stderr);
const send = (line) => write(`${JSON.stringify(line)}\n`);
const log = (message) => console.error(`tools host: ${message}`);
const messageOf = (error) => (error instanceof Error ? error.message : String(error));

process.env.GENTLE_DESIGN_OPEN_BROWSER = '0'; // the app shows the canvas
process.env.GENTLE_SHELL_INTERACTIVE_HOST = '1'; // the questions may use dialogs

// Real paths: Node names modules by them, and pnpm's gentle-pi is a link.
const urlOf = (path) => pathToFileURL(existsSync(path) ? realpathSync(path) : resolve(path)).href;
const extensions = paths.map((path) => ({ path, url: urlOf(path) }));
register('./hooks.mjs', import.meta.url, {
  data: { anchor: urlOf(join(options['gentle-pi'], 'package.json')), own: [import.meta.url, ...extensions.map(({ url }) => url)] },
});
const { validateToolArguments } = await import('@earendil-works/pi-ai');
const { SessionManager } = await import('@earendil-works/pi-coding-agent');

const cwd = process.cwd();
const sessionManager = options.session ? SessionManager.open(options.session) : SessionManager.inMemory(cwd);
// In memory Pi generates an unrelated ID. The translator owns the log and its ID.
if (options['session-id']) sessionManager.getSessionId = () => options['session-id'];
const tools = new Map();
const commands = new Map();
const handlers = new Map(['session_start', 'session_tree', 'session_shutdown', 'before_agent_start'].map((event) => [event, []]));
const listeners = new Map(); // of pi.events, the extensions' own bus
const calls = new Map(); // running calls' AbortControllers, by call id
const dialogs = new Map(); // open dialogs' answers, by request id
const failed = [];
let active = new Set(); // tools the agent may use
let idle = true;
let started = false;

/** `api` as Pi's `name`: asking for anything else fails with what is missing. */
const standIn = (name, api) => new Proxy(api, {
  get(target, key) {
    if (key in target || typeof key === 'symbol') return target[key];
    throw new Error(`${name}.${key} is not available in the tools host`);
  },
});

/** The schema without TypeBox's own marks (such as `~optional`). */
const plainSchema = (schema) => JSON.parse(JSON.stringify(schema, (key, value) => (key.startsWith('~') ? undefined : value)));

function announce() {
  const offered = [...tools.values()].filter((tool) => active.has(tool.name));
  send({
    op: 'ready',
    tools: offered.map(({ name, description, parameters, promptGuidelines }) => ({ name, description, inputSchema: plainSchema(parameters), guidelines: promptGuidelines ?? [] })),
    commands: [...commands].map(([name, { description }]) => ({ name, description })),
    failed,
  });
}

const record = (value, call) => send({ op: 'record', record: value, call });
const uiRequest = (request, call) => {
  const id = randomUUID();
  record({ type: 'extension_ui_request', id, ...request }, call);
  return id;
};

/** Asks the user; a dismissed dialog, or a call cancelled meanwhile, gives undefined. */
function ask({ signal, id: call } = {}, request) {
  if (signal?.aborted) return Promise.resolve(undefined);
  return new Promise((done) => {
    const id = uiRequest(request, call);
    const cancel = () => finish(undefined);
    const finish = (answer) => {
      dialogs.delete(id);
      signal?.removeEventListener('abort', cancel);
      done(answer);
    };
    dialogs.set(id, (response) => finish(response.cancelled ? undefined : response.value));
    signal?.addEventListener('abort', cancel);
  });
}

/** `call`: the `id` and `signal` of the one it is for, if any. */
const context = (call) => standIn('ctx', {
  cwd,
  mode: 'rpc',
  hasUI: true,
  sessionManager,
  isIdle: () => idle,
  ui: standIn('ctx.ui', {
    select: (title, choices) => ask(call, { method: 'select', title, options: choices }),
    input: (title, placeholder) => ask(call, { method: 'input', title, placeholder }),
    notify: (message, notifyType) => { uiRequest({ method: 'notify', message, notifyType }); },
    setWidget: (widgetKey, widgetLines) => { uiRequest({ method: 'setWidget', widgetKey, widgetLines }); },
  }),
});

/** An extension's message: its card, and its text for the agent. */
function sendMessage({ customType, content, display, details }, { triggerTurn, deliverAs } = {}) {
  record({ type: 'message_end', message: { role: 'custom', customType, content, display, details, timestamp: Date.now() } });
  // As Pi: a busy agent gets it now unless triggerTurn is false; an idle one only when it is true.
  const now = idle ? triggerTurn : triggerTurn !== false;
  // Preserve explicit follow-ups: the agent may be busy by the time the translator reads this.
  const delivery = deliverAs === 'followUp' ? deliverAs : idle ? undefined : deliverAs ?? 'steer';
  send({ op: 'prompt', text: content, deliverAs: now ? delivery : 'nextTurn', customType });
}

function sendUserMessage(content, { deliverAs } = {}) {
  const blocks = typeof content === 'string' ? [{ type: 'text', text: content }] : content;
  const images = blocks.filter((block) => block.type === 'image');
  const text = blocks.filter((block) => block.type === 'text').map((block) => block.text).join('\n');
  send({ op: 'prompt', text, images: images.length > 0 ? images : undefined, deliverAs });
}

const events = standIn('pi.events', {
  on: (channel, listener) => { listeners.set(channel, [...(listeners.get(channel) ?? []), listener]); },
  emit: (channel, payload) => { for (const listener of listeners.get(channel) ?? []) listener(payload); },
});

/** Pi's API for one extension; what it registers waits in `own` until it has loaded whole. */
const piFor = (own) => standIn('pi', {
  events,
  sendMessage,
  sendUserMessage,
  registerTool: (tool) => { own.tools.push(tool); },
  registerCommand: (name, command) => { own.commands.push([name, command]); },
  on: (event, handler) => {
    if (!handlers.has(event)) throw new Error(`pi.on("${event}") is not available in the tools host`);
    own.handlers.push([event, handler]);
  },
  getCommands: () => [...commands.keys()].map((name) => ({ name })),
  getActiveTools: () => [...active],
  setActiveTools: (names) => {
    const changed = names.length !== active.size || names.some((name) => !active.has(name));
    active = new Set(names);
    if (changed && started) announce();
  },
});

async function load({ path, url }) {
  try {
    const own = { tools: [], commands: [], handlers: [] };
    await (await import(url)).default(piFor(own));
    for (const tool of own.tools) {
      tools.set(tool.name, tool);
      if (tool.defaultActive !== false) active.add(tool.name);
    }
    for (const [name, command] of own.commands) commands.set(name, command);
    for (const [event, handler] of own.handlers) handlers.get(event).push(handler);
  } catch (error) {
    failed.push({ path, error: messageOf(error) });
    log(`${path} did not load: ${error?.stack ?? error}`);
  }
}

/** Runs an event's handlers; one that fails doesn't stop the rest. */
async function emit(type, event = {}) {
  const results = [];
  for (const handler of handlers.get(type)) {
    try {
      results.push(await handler({ type, ...event }, context()));
    } catch (error) {
      log(`${type}: ${error?.stack ?? error}`);
    }
  }
  return results;
}

async function call({ id, tool: name, args = {} }) {
  const controller = new AbortController();
  calls.set(id, controller);
  let result;
  let isError = false;
  try {
    const tool = tools.get(name);
    if (!tool) throw new Error(`Tool "${name}" not found`);
    const params = validateToolArguments(tool, { name, arguments: tool.prepareArguments ? tool.prepareArguments(args) : args });
    result = await tool.execute(id, params, controller.signal, (partial) => send({ id, op: 'update', result: partial }), context({ id, signal: controller.signal }));
  } catch (error) {
    result = { content: [{ type: 'text', text: messageOf(error) }], details: {} };
    isError = true;
  }
  calls.delete(id);
  send({ id, op: 'result', result, isError, cancelled: controller.signal.aborted || undefined });
}

async function command({ id, name, args = '' }) {
  let error;
  try {
    const found = commands.get(name);
    if (!found) throw new Error(`no command "${name}"`);
    await found.handler(args, context());
  } catch (thrown) {
    error = messageOf(thrown);
  }
  send({ id, op: 'ran', error });
}

async function setIdle({ value }) {
  const starts = idle && !value;
  idle = value;
  if (!starts) return;
  // The agent's prompt is its own, so changes to these options go nowhere;
  // a message a handler gives joins the turn that starts.
  const systemPromptOptions = { promptGuidelines: [], toolGuidelines: {}, appendSystemPrompt: '' };
  for (const result of await emit('before_agent_start', { systemPromptOptions })) {
    if (result?.message) sendMessage(result.message);
  }
}

const operations = {
  call,
  command,
  idle: setIdle,
  // After what came with it: the user may have decided just before.
  cancel: ({ id }) => { setImmediate(() => calls.get(id)?.abort()); },
  ui_response: (response) => dialogs.get(response.id)?.(response),
};

function receive(line) {
  let message;
  try {
    message = JSON.parse(line);
  } catch (error) {
    return log(`unreadable line: ${error.message}`);
  }
  const operation = Object.hasOwn(operations, message?.op) ? operations[message.op] : undefined;
  if (!operation) return log(`unknown op ${JSON.stringify(message?.op)}`);
  operation(message);
}

for (const extension of extensions) await load(extension);
await emit('session_start', { reason: 'startup' });
started = true;
announce();

// Not readline: it also splits at U+2028, which JSON strings may hold.
let rest = '';
for await (const chunk of process.stdin.setEncoding('utf8')) {
  const lines = (rest + chunk).split('\n');
  rest = lines.pop();
  for (const line of lines) if (line.trim()) receive(line);
}

for (const controller of calls.values()) controller.abort();
await emit('session_shutdown', { reason: 'quit' });
process.exit(0);
