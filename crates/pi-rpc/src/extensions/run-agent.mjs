// Gives a Gentle Shell session `run_agent`, `wait_agent` and `cancel_agent`:
// agents of other providers, the user's own Claude and Antigravity among them.
// The engine that runs them is the program that started this session (`agent-rpc
// gentle-shell`; its protocol is in crates/pi-rpc/src/agents/engine.rs): one for
// each session, started at its first message. Its agents are shown in a widget
// of their own, because Gentle Shell's always has its whole list.
// It also tells the session's model, once and unseen, that another agent went on
// with the conversation meanwhile (`handover`).
// Written by the server at each start: changes made here are lost.
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { resolve as resolvePath } from 'node:path';

const {
  GENTLE_SHELL_AGENTS_PROGRAM: PROGRAM,
  GENTLE_SHELL_AGENTS_SESSIONS: SESSIONS,
  GENTLE_SHELL_AGENTS_HARNESS: HARNESS,
} = process.env;
/** Its lines: the activity document and the `agents_update` event, as the engine
 * tells them. */
const WIDGET = 'gentle-run-agents';
const STOP_COMMAND = 'gentle-run-agents:stop';
/** With the question's id after it, the widget that marks the dialog written
 * right before. Clearing it is how the app learns that nobody waits for the
 * answer any more: Pi writes nothing for a dialog that is aborted. */
const QUESTION_MARK = 'gentle-run-agents:question:';
/** Who Gentle Shell can't run: only the engine knows these. */
const OTHERS = ['claude-code', 'antigravity'];
const ACTIVE = ['running', 'queued', 'waiting'];
/** The most a session's message waits for the engine to say its tools. */
const LIST_MS = 10_000;
/** The engine gives its agents less than this to end. */
const END_MS = 3_000;
/** What there is when the engine never started: it says why. */
const UNAVAILABLE = {
  name: 'run_agent',
  description: "Gives a task to another agent, which can be of another provider. It isn't available now: calling it tries again, and says why when it can't.",
  inputSchema: {
    type: 'object',
    properties: { role: { type: 'string', description: 'Which agent.' }, task: { type: 'string', description: 'What it has to do.' } },
    required: ['role', 'task'],
  },
};

const HANDOVER = 'gentle-agent.handover';

/** The last ODD document that the texts of `value` name, of those there are: as
 * `named_in` in crates/pi-rpc/src/agents/handover.rs. */
function oddDocument(value, cwd) {
  if (value && typeof value === 'object') {
    for (const item of Object.values(value).reverse()) {
      const found = oddDocument(item, cwd);
      if (found) return found;
    }
  }
  if (typeof value !== 'string') return;
  const text = value.replaceAll('\\', '/');
  for (const { 0: path, index } of [...text.matchAll(/odd\/tasks\/[\p{L}\p{N}._-]*\.md/gu)].reverse()) {
    // It can be in another folder than this one.
    const folder = text.slice(0, index).split(/[\s"'`()[\]<>=,;]/).pop();
    const found = [folder + path, path].find((path) => existsSync(resolvePath(cwd, path)));
    if (found) return found;
  }
}

class Engine {
  /** It answered something: it isn't mute, only late. */
  answered = false;
  /** The profile it was told, as JSON. */
  profile = 'null';
  #waiting = new Map();
  #next = 0;
  #stderr = '';

  constructor(cwd, { asked, closed, tasks, ended }) {
    const args = ['agent-rpc', 'gentle-shell', '--mode', 'rpc', '--sessions', SESSIONS, '--harness', HARNESS];
    const child = this.child = spawn(PROGRAM, args, { cwd, stdio: 'pipe', windowsHide: true });
    const over = (why) => {
      if (this.why) return;
      this.why = why;
      for (const { reject } of this.#waiting.values()) reject(new Error(why));
      this.#waiting.clear();
      ended(why);
    };
    child.on('error', (error) => over(`Couldn't start ${PROGRAM}: ${error.message}`));
    // After its last words.
    child.on('close', (code, signal) => over(this.#stderr.trim() || `What runs other agents ended (${signal ?? code})`));
    child.stdin.on('error', () => {});
    child.stderr.setEncoding('utf8').on('data', (text) => { this.#stderr = (this.#stderr + text).slice(-2000); });
    let rest = '';
    child.stdout.setEncoding('utf8').on('data', (text) => {
      const lines = (rest + text).split('\n');
      rest = lines.pop();
      for (const line of lines) {
        let record;
        try { record = JSON.parse(line); } catch { continue; }
        this.#received(record, { asked, closed, tasks });
      }
    });
    // It never keeps the session's process open.
    for (const held of [child, child.stdin, child.stdout, child.stderr]) held.unref?.();
  }

  #received(record, { asked, closed, tasks }) {
    if (record.type === 'extension_ui_response') return closed(record.id);
    if (record.type === 'extension_ui_request') {
      if (record.method !== 'setWidget') return asked(record);
      if (record.widgetKey === 'gentle-agents') this.activity = JSON.parse(record.widgetLines[0]);
      // It comes right after the activity, about the same.
      else if (this.activity) tasks(this.activity, JSON.parse(record.widgetLines[0]));
      return;
    }
    if (record.method === 'notifications/progress') return this.#waiting.get(record.params.progressToken)?.progress?.(record.params.message);
    const waiting = !record.type && this.#waiting.get(record.id);
    if (!waiting) return;
    this.#waiting.delete(record.id);
    this.answered = true;
    if (record.error) waiting.reject(new Error(record.error.message));
    else waiting.resolve(record.result);
  }

  tell(record) {
    if (!this.why) this.child.stdin.write(`${JSON.stringify(record)}\n`);
  }

  command(record) {
    this.tell({ id: `s${this.#next += 1}`, ...record });
  }

  /** `left(id)` is told when `signal` ends the wait before the answer. */
  request(method, params, { signal, progress, left } = {}) {
    return new Promise((resolve, reject) => {
      if (this.why) return reject(new Error(this.why));
      const id = this.#next += 1;
      const leave = () => {
        if (!this.#waiting.delete(id)) return;
        left?.(id);
        reject(new Error(signal.reason?.name === 'TimeoutError' ? "What runs other agents didn't answer" : 'Stopped'));
      };
      const done = (settle) => (value) => {
        signal?.removeEventListener('abort', leave);
        settle(value);
      };
      this.#waiting.set(id, { resolve: done(resolve), reject: done(reject), progress });
      this.tell({ jsonrpc: '2.0', id, method, params: progress ? { ...params, _meta: { progressToken: id } } : params });
      if (signal?.aborted) leave();
      else signal?.addEventListener('abort', leave, { once: true });
    });
  }

  /** The session ends, and its agents with it: once they have. */
  end() {
    if (this.why) return;
    this.child.ref();
    return new Promise((resolve) => {
      const late = setTimeout(() => this.child.kill('SIGKILL'), END_MS);
      this.child.once('close', () => { clearTimeout(late); resolve(); });
      this.child.stdin.end();
    });
  }
}

export default function runAgent(pi) {
  // An agent of an agent has none of this.
  if (!PROGRAM || process.env.GENTLE_PI_AGENTS_CHILD === '1') return;
  let session; // the context of its last event
  let engine;
  let listed; // the tools as they were registered
  let roles = new Map(); // by whom each runs, as the engine said
  let rolesOf; // with this profile
  let silent = false; // an engine that never answered: a call tries again
  let shown; // the last tasks told
  let modes; // who knows the permission mode
  let telling = Promise.resolve();
  const dialogs = new Map();

  function show(activity, update) {
    shown = { activity, update };
    session.ui.setWidget(WIDGET, [JSON.stringify(activity), JSON.stringify(update)]);
  }

  /** Nobody runs the ones at work any more. */
  function allEnded(status, error) {
    if (!shown) return;
    const { activity, update } = shown;
    const tasks = activity.tasks.map((task) => (ACTIVE.includes(task.summary.status)
      ? { ...task, summary: { ...task.summary, status, error, lastStep: status, endedAt: Date.now() } } : task));
    const agents = update.data.agents.map((one) => (ACTIVE.includes(one.status)
      ? { ...one, status, lastStep: status, activeTool: undefined } : one));
    show({ ...activity, tasks, summary: { running: 0, queued: 0, waiting: 0, finished: tasks.length } }, { ...update, data: { agents } });
  }

  function closeDialogs() {
    for (const dialog of dialogs.values()) dialog.abort();
    dialogs.clear();
  }

  async function ask(from, { id, method, title, options, message, placeholder, prefill, timeout }) {
    const dialog = new AbortController();
    dialogs.set(id, dialog);
    const { ui } = session;
    const how = { signal: dialog.signal, timeout };
    const closed = new Promise((resolve) => dialog.signal.addEventListener('abort', () => resolve(), { once: true }));
    const shows = {
      select: () => ui.select(title, options, how),
      confirm: () => ui.confirm(title, message, how),
      input: () => ui.input(title, placeholder, how),
      editor: () => ui.editor(title, prefill),
    };
    let answer;
    try {
      const shown = shows[method]?.();
      if (shown) ui.setWidget(QUESTION_MARK + id, []);
      answer = await Promise.race([shown, closed]);
    } catch { /* a no */ }
    // Closed meanwhile: nobody waits for it. An answered one's mark stays: the
    // app forgot it with its answer, and could read a clear before that.
    if (!dialogs.delete(id)) return ui.setWidget(QUESTION_MARK + id, undefined);
    from.tell({ type: 'extension_ui_response', id,
      ...(typeof answer === 'string' ? { value: answer } : answer === true ? { confirmed: true } : { cancelled: true }) });
  }

  /** Tells the engine the permission mode, one change after another. Gentle
   * Shell says it through the channel its own interface uses. */
  function tellMode() {
    if (!modes) {
      pi.events.emit('gentle:yolo:host-ui', { context: session, respond(adapter) {
        if (modes || !adapter.readMode) return adapter.dispose();
        modes = adapter;
        modes.observe(tellMode);
      } });
    }
    telling = telling.then(async () => {
      let mode = 'normal'; // which asks for everything
      try { mode = await modes?.readMode() ?? mode; } catch { /* not known */ }
      if (!engine || engine.mode === mode) return;
      engine.mode = mode;
      engine.command({ type: 'set_permission_mode', mode });
    });
    return telling;
  }

  function tellModel(model) {
    if (model) engine?.command({ type: 'set_model', provider: model.provider, modelId: model.id });
  }

  function running() {
    if (engine) return engine;
    const started = engine = new Engine(session.cwd, {
      // One that ends has nobody to ask for.
      asked: (dialog) => { if (engine === started) ask(started, dialog); },
      closed: (id) => {
        dialogs.get(id)?.abort();
        dialogs.delete(id);
      },
      tasks: (activity, update) => { if (engine === started) show(activity, update); },
      ended: (why) => {
        if (engine !== started) return;
        // The next call starts another.
        engine = undefined;
        closeDialogs();
        allEnded('failed', why);
      },
    });
    tellModel(session.model);
    tellMode();
    return started;
  }

  /** This session's profile, as Gentle Shell keeps it: the one chosen here, else
   * the one it started with, which can be none. Not known in one that follows
   * the files: then the engine reads them. */
  function profile() {
    const id = session.sessionManager.getSessionId();
    const bound = globalThis[Symbol.for('gentle-pi:session-profile-bindings')]?.get(id);
    const follows = process.env.GENTLE_PI_PROFILE_FOLLOW === '1';
    const told = (own) => JSON.stringify(own && { name: own.name, agents: own.modelProfiles ?? {} });
    if (bound?.origin === 'user') return told(bound);
    if (follows) return told(null);
    if (bound) return told(bound);
    const frozen = globalThis[Symbol.for('gentle-pi:session-profile-freeze')]?.frozen?.get(id);
    const none = globalThis[Symbol.for('gentle-pi:session-profile-startup-none')]?.has(id);
    return told(none ? {} : frozen ? frozen.profile ?? {} : null);
  }

  function tellProfile() {
    const own = profile();
    if (engine.profile === own) return;
    engine.profile = own;
    engine.command({ type: 'set_profile', profile: JSON.parse(own) });
  }

  /** Gentle Shell sends its model the whole conversation: only what isn't in it
   * is left to say, once for each time another agent went on with it. */
  function handover() {
    const entries = session.sessionManager.getBranch();
    const last = entries.findLast(({ customType, message }) => customType === HANDOVER || message?.role === 'assistant');
    if (!OTHERS.includes(last?.message?.provider)) return;
    const said = entries.filter(({ message }) => ['user', 'assistant'].includes(message?.role)).map(({ message }) => message.content);
    const document = oddDocument(said, session.cwd);
    const content = `[A note from Gentle Shell. The user doesn't see it: don't mention it.]
You go on with this same conversation. Before you answer, read what Engram has about this work, with mem_context and mem_search.${document ? `\nThe work follows the ODD document ${document}: read it too.` : ''}`;
    // Not a turn of its own: it goes before the message that starts this one.
    pi.sendMessage({ customType: HANDOVER, content, display: false }, { triggerTurn: false });
  }

  const register = ({ name, description, inputSchema }) => pi.registerTool({
    name,
    label: name,
    description,
    parameters: inputSchema,
    async execute(_id, args, signal, onUpdate, context) {
      silent = false;
      const asked = running();
      if (name === 'run_agent') {
        await tellMode();
        if (engine) tellProfile();
      }
      const result = await asked.request('tools/call', { name, arguments: args }, {
        signal,
        progress: (text) => onUpdate?.({ content: [{ type: 'text', text }], details: {} }),
        // The user stopped the turn, or only this call isn't waited for.
        left: (requestId) => (!context.signal || context.signal.aborted
          ? asked.command({ type: 'abort' })
          : asked.tell({ jsonrpc: '2.0', method: 'notifications/cancelled', params: { requestId } })),
      });
      if (result.isError) throw new Error(result.content.map(({ text }) => text).join('\n'));
      return { content: result.content, details: {} };
    },
  });

  async function offer() {
    const own = profile();
    // Another profile's say nothing of this one, which stays to be asked.
    if (own !== rolesOf) [roles, rolesOf] = [new Map(), undefined];
    let tools = [UNAVAILABLE];
    if (!silent) {
      let asked;
      try {
        asked = running();
        tellProfile();
        ({ tools } = await asked.request('tools/list', {}, { signal: AbortSignal.timeout(LIST_MS) }));
        [roles, rolesOf] = [new Map(Object.entries(tools[0]._meta?.roles ?? {})), own];
      } catch {
        // One that answered before is only late, and may have agents at work.
        silent = !!asked && !asked.why && !asked.answered;
        if (silent) {
          asked.child.kill('SIGKILL');
          engine = undefined;
        }
      }
    }
    if (listed && tools[0] === UNAVAILABLE) return;
    // A role or the profile can have changed.
    const said = JSON.stringify(tools);
    if (said === listed) return;
    tools.forEach(register);
    listed = tools[0] === UNAVAILABLE ? undefined : said;
  }

  pi.registerCommand(STOP_COMMAND, {
    description: 'Used by the app: stops an agent of run_agent',
    handler: async (id) => engine?.command({ type: 'cancel_subagent', taskId: id.trim() }),
  });
  pi.on('session_start', (_event, context) => { session = context; });
  pi.on('before_agent_start', async (_event, context) => {
    session = context;
    handover();
    await offer();
  });
  pi.on('model_select', ({ model }) => tellModel(model));
  // Gentle Shell would look for a provider it doesn't have.
  pi.on('tool_call', async ({ toolName, input }) => {
    if (toolName !== 'subagent_run') return;
    // Another profile was chosen since the engine said who runs each role.
    if (rolesOf !== profile()) await offer();
    const by = roles.get(input.agent);
    if (!OTHERS.includes(by?.provider)) return;
    const model = by.model ? ` and model ${JSON.stringify(by.model)}` : '';
    return { block: true, reason: `${JSON.stringify(input.agent)} runs in ${by.provider}, which subagent_run can't start. Call run_agent instead, with role ${JSON.stringify(input.agent)}, provider ${JSON.stringify(by.provider)}${model}, and a task that says everything it needs.` };
  });
  // Also the questions of agents nobody waits for: the app closes them all.
  pi.on('agent_settled', ({ aborted }) => { if (aborted) engine?.command({ type: 'abort' }); });
  pi.on('session_shutdown', async ({ reason }) => {
    const ending = engine;
    engine = undefined;
    modes?.dispose();
    closeDialogs();
    // Another conversation has none of these.
    if (shown && ['new', 'resume', 'fork'].includes(reason)) session.ui.setWidget(WIDGET, undefined);
    else allEnded('cancelled');
    await ending?.end();
  });
}
