// Gentle Shell on the phone: the host's sessions across every machine, by
// state; a session's conversation; and new sessions. It speaks the host
// server's HTTP API: Server-Sent Events in (api/events, api/session) and JSON
// POSTs out (api/command, api/answer, api/open, api/restart, api/workspaces/create,
// api/workspaces/rename, api/bot-create), plus api/browse.
// Agent text is untrusted: it only ever reaches the page as text nodes.

import { h, append, icon, s } from './dom.js';
import { codeBlock, markdown, setCopyLabels } from './rich.js';
import { surface, snapshotOf, eventMessage, kindName, diffBlock } from './surfaces.js';
import * as rules from './profiles.js';

// Absent when the unit tests import the pure helpers below; they give their
// own with `useShell`.
let screen = globalThis.document?.getElementById('screen');
let banner = globalThis.document?.getElementById('banner');
export function useShell(root, bar) {
  screen = root;
  banner = bar;
}

// The phone's own words come from the catalog the host puts in the page
// (crates/core/locales, `phone.ui.*`); a text the catalog lacks reads as its key.
let words = null;
let english = null; // the words the agents ask their cards in
export function useTexts(catalog, wire = catalog) {
  words = catalog;
  english = wire;
  setCopyLabels({ copy: ui('copy_code'), copied: ui('copied') });
}
function ui(name, vars = {}) {
  const text = (words || botTexts)?.[`phone.ui.${name}`] ?? name;
  // In one pass: what a value says is never taken for a place or a pattern.
  return fill(text, vars);
}
// The permission modes, from the one that asks the most, in the app's words.
const MODES = ['normal', 'auto', 'yolo', 'super-yolo'];
const modeText = (mode, what = '') => (words || botTexts)?.[`session.permissions.mode_${mode.replace('-', '_')}${what}`] ?? mode;
const fill = (text, vars) => text.replace(/\{(\w+)\}/g, (all, k) => (k in vars ? String(vars[k]) : all));

// ---------------------------------------------------------------------------
// Formatting

function basename(path) {
  if (!path) return '';
  const trimmed = String(path).replace(/[\\/]+$/, '');
  return trimmed.split(/[\\/]/).pop() || trimmed || '/';
}

function clip(text, max) {
  const line = String(text);
  return line.length > max ? `${line.slice(0, max - 1)}…` : line;
}

function firstLine(text, max = 120) {
  return clip(String(text || '').trim().split('\n')[0] || '', max);
}

// A file's size as the desktop's cards show it: "12 B", "2.0 KB", "3.0 MB".
function sizeText(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  const kb = (bytes / 1024).toFixed(1);
  return kb < 1024 ? `${kb} KB` : `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

// The providers as people know them, by Gentle Shell's ids. The ones of a
// subscription say so: the same company can be there by API key too.
const PROVIDER_NAMES = { anthropic: 'Claude', 'claude-code': 'Anthropic', openai: 'OpenAI', 'openai-codex': 'ChatGPT (Codex)', google: 'Gemini', antigravity: 'Gemini', 'google-gemini-cli': 'Gemini CLI', 'github-copilot': 'GitHub Copilot', xai: 'Grok' };
const providerName = (id) => (rules.SUBSCRIPTIONS.includes(id) ? ui('provider_subscription', { name: PROVIDER_NAMES[id] }) : PROVIDER_NAMES[id] || id);
// `text` with the subscriptions' `provider/model` as people know them.
const withNames = (text) => String(text).replace(/\b(claude-code|antigravity)\/(?=\S)/g, (_, id) => `${providerName(id)} · `);

function plural(n, one, many = `${one}s`) {
  return `${n.toLocaleString()} ${n === 1 ? one : many}`;
}

// A unix-ms time a Date can hold; anything else reads as an unknown time.
export function validTime(ms) {
  return typeof ms === 'number' && Number.isFinite(ms) && Math.abs(ms) <= 8.64e15;
}
const UNKNOWN_TIME = 'unknown time';

export function ago(ms) {
  if (!validTime(ms)) return UNKNOWN_TIME;
  const s = Math.max(0, Math.round((Date.now() - ms) / 1000));
  if (s < 10) return 'now';
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const hours = Math.floor(m / 60);
  if (hours < 24) return `${hours}h`;
  return `${Math.floor(hours / 24)}d`;
}

function agoText(ms) {
  const age = ago(ms);
  return age === 'now' ? ui('time_now') : age;
}

function clock(ms) {
  if (!validTime(ms)) return UNKNOWN_TIME;
  const at = new Date(ms);
  const time = at.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  if (at.toDateString() === new Date().toDateString()) return time;
  return `${at.toLocaleDateString([], { month: 'short', day: 'numeric' })} ${time}`;
}

function elapsed(ms) {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${s % 60}s`;
  return `${Math.floor(m / 60)}h ${m % 60}m`;
}

// "Last seen 10:02", or nothing for a machine that never answered.
function lastSeen(machine) {
  return machine.lastSeen ? ui('last_seen', { time: clock(machine.lastSeen) }) : '';
}

// Said once: "Not reachable · Last seen 10:02", or just "Not reachable".
function unreachableText(machine) {
  return [ui('not_reachable'), lastSeen(machine)].filter(Boolean).join(' · ');
}

// A line of markdown as plain words, for a card's one line of text.
export function plainLine(text) {
  return String(text || '').trim().split('\n').map((l) => l.replace(/^\s{0,3}(?:#{1,6}\s+|[-*+]\s+|\d+[.)]\s+|>\s?)/, '')
    .replace(/(\*\*|__|~~)(.+?)\1/g, '$2').replace(/[*`]/g, '').replace(/!?\[([^\]]*)\]\([^)]*\)/g, '$1').trim()).find(Boolean) || '';
}

// A folder or a path, its leaf strong and the rest quiet; cut at its start when long.
// `leaf` false shows only the folder it is in, for a row that names the leaf itself.
function pathView(path, leaf = true) {
  const trimmed = String(path).replace(/[\\/]+$/, '');
  const at = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  return h('span', { class: 'path', title: String(path) }, h('bdi', {}, trimmed.slice(0, at + 1), leaf ? h('b', {}, trimmed.slice(at + 1) || trimmed) : null));
}

const OS = { macos: 'macOS', darwin: 'macOS', linux: 'Linux', windows: 'Windows' };
function osName(os) {
  return OS[String(os || '').toLowerCase()] || os || '';
}
function osIcon(os) {
  const name = String(os || '').toLowerCase();
  if (name === 'windows') return 'desk';
  if (name === 'macos' || name === 'darwin') return 'laptop';
  return 'server';
}

// ---------------------------------------------------------------------------
// Host connection: the machines and their sessions

export const state = {
  machines: null, // null until the first `machines` event
  linked: false, // the events stream is open
  tried: false, // a connection attempt finished, either way
  unfolded: new Set(), // the machines whose folded sessions the Command center shows
  filter: null, // the machine the session views show, or all
  unsent: new Map(), // `${machine}\n${session}` -> texts not sent when its screen was left
  unsentImages: new Map(), // the same, of the images pasted for a session before it was there
  profileEdits: new Map(), // `${machine}\n${profile}` -> its edits (`editOf`) and what came of them, kept until the page closes
  latest: new Map(), // `${machine}\n${session}` -> {lead, code} seen in its records
};

const key = (machine, session) => `${machine}\n${session}`;
const sessionHref = (machine, session) =>
  `#/s/${encodeURIComponent(machine)}/${encodeURIComponent(session)}`;

function hostMachine() {
  return (state.machines || []).find((m) => m.host) || null;
}
function hostName() {
  return hostMachine()?.name || 'the host';
}
function findSession(machineId, sessionId) {
  const machine = (state.machines || []).find((m) => m.id === machineId) || null;
  const session = machine?.sessions?.find((s) => s.id === sessionId) || null;
  return { machine, session };
}

// How long a stream gets to open: the host answers one as soon as it is asked.
const OPEN_WITHIN = 10000;
// How long an open one may say nothing: the host says `alive` every 15 s.
const SILENT = 25000;

// One EventSource with automatic reconnection. The browser retries on its
// own after a dropped connection; when it gives up (an HTTP error), retry
// with backoff. A retry can also hang for good, as those a phone was in when
// it was locked do: one that doesn't open in time gives way to a new one, and
// so does any that isn't open when the phone comes back online or to the
// foreground. A connection can also die without a word, and looks open for
// good: one that goes silent gives way too.
// `onLink(up, refusals)` counts the refusals since the stream last opened.
function stream(url, handlers, onLink) {
  let source = null;
  let timer = 0;
  let retry = 0;
  let refusals = 0;
  let stopped = false;
  let alive = false; // whether its host says `alive`
  let heard = 0; // when it last said something, from its first news on
  const open = () => {
    clearTimeout(timer);
    if (stopped) return;
    source?.close();
    alive = false;
    heard = 0;
    source = new EventSource(url);
    timer = setTimeout(revive, OPEN_WITHIN);
    source.addEventListener('open', () => {
      clearTimeout(timer);
      retry = 0;
      refusals = 0;
      onLink(true, 0);
    });
    source.addEventListener('error', () => {
      const refused = source.readyState === EventSource.CLOSED;
      if (refused) refusals++;
      onLink(false, refusals);
      clearTimeout(timer);
      if (!stopped) {
        timer = setTimeout(revive, refused ? Math.min(15000, 1000 * 2 ** retry++) : OPEN_WITHIN);
      }
    });
    const hears = () => {
      if (stopped) return;
      heard = Date.now();
      clearTimeout(timer);
      timer = setTimeout(open, SILENT);
    };
    // The first `alive` comes as it opens. What follows may be a long
    // conversation on a slow network, which is heard only once it is whole.
    source.addEventListener('alive', () => {
      if (alive) hears();
      alive = true;
    });
    for (const [name, handle] of Object.entries(handlers)) {
      source.addEventListener(name, (event) => {
        if (alive) hears();
        let data;
        try {
          data = JSON.parse(event.data);
        } catch {
          return;
        }
        handle(data);
      });
    }
  };
  const revive = () => {
    // Asleep, its timer slept too.
    const silent = heard && Date.now() - heard > SILENT;
    if (!stopped && (silent || source?.readyState !== EventSource.OPEN)) open();
  };
  open();
  return {
    revive,
    reopen: open,
    // Closed until `reopen`, or `revive` as the page comes back.
    pause() {
      clearTimeout(timer);
      source?.close();
    },
    close() {
      stopped = true;
      clearTimeout(timer);
      source?.close();
    },
  };
}

// A session's latest action holds only while its session keeps the state
// and since it was seen under.
function forgetStaleLatest(before, after) {
  const sessions = (list) => new Map((list || []).flatMap((m) => (m?.sessions || []).map((s) => [key(m.id, s.id), s])));
  const was = sessions(before);
  const now = sessions(after);
  for (const k of [...state.latest.keys()]) {
    const prev = was.get(k);
    const next = now.get(k);
    if (prev && (!next || next.state !== prev.state || next.since !== prev.since)) state.latest.delete(k);
  }
}

let events = null; // the host's machines stream, opened by boot()
// A reopened stream is not a fresh host listing yet. Never write from its cached machine list.
let workspaceCreationHost = null;
function openEvents() {
  return stream(
    'api/events',
    {
      machines(list) {
        if (!Array.isArray(list)) return;
        forgetStaleLatest(state.machines, list);
        for (const machine of list) {
          for (const session of machine?.sessions || []) {
            const agent = workspaceAgentKey(machine.id, session.id);
            listedAgents.add(agent);
            pendingWorkspaceAgents.delete(agent);
          }
          // A machine lists a session before it answers its open: one that a
          // later complete list leaves out was closed.
          if (!sessionsKnown(machine, false)) continue;
          for (const [agent, pending] of pendingWorkspaceAgents) {
            if (pending.machine === machine.id) pendingWorkspaceAgents.delete(agent);
          }
        }
        state.machines = list;
        workspaceCreationHost = list.find((m) => m?.host === true && m.status === 'connected') || null;
        state.linked = true;
        state.tried = true;
        refreshWorkspaceReturnAgent();
        showBanner();
        view?.machines?.(list);
      },
      // What was just told, once: nothing repeats it.
      messages(list) {
        if (Array.isArray(list)) view?.messages?.(list);
      },
    },
    (up) => {
      const changed = state.linked !== up;
      if (!up) workspaceCreationHost = null;
      state.linked = up;
      state.tried = true;
      showBanner();
      // What is on screen is the last the host said: redraw it dimmed and still.
      if (changed && state.machines) view?.machines?.(state.machines);
    },
  );
}

function reviveAll() {
  events?.revive();
  view?.revive?.();
}

// The host's link is down after it was tried: what the screens hold is stale.
const isStale = () => !state.linked && state.tried;

function showBanner() {
  let text = null;
  if (isStale()) {
    text = state.machines
      ? `Disconnected from ${hostName()}. Reconnecting…`
      : "Can't reach the host. Retrying…";
  } else if (view?.streamDown?.()) {
    text = 'Lost this session’s live updates. Reconnecting…';
  }
  banner.hidden = !text;
  banner.replaceChildren(...(text ? [icon('off'), h('span', {}, text)] : []));
  screen?.classList?.toggle('stale', isStale());
}

// ---------------------------------------------------------------------------
// POSTs and GETs, with the host's refusal as the error

// `why` something failed, with what to do when the session couldn't start in
// its permission mode: it doesn't run, so it takes none from here.
const withMode = (why) => (/\bit was put to sleep again:/.test(why) ? `${sentence(why)} ${ui('mode_refused')}` : why);

async function request(url, body) {
  let response;
  try {
    response = await fetch(url, body === undefined
      ? { headers: { accept: 'application/json' } }
      : { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  } catch {
    throw new Error(`Couldn't reach ${hostName()}. Check the connection and try again.`);
  }
  let data = null;
  try {
    data = await response.json();
  } catch {
    // An empty or non-JSON body; the status says the rest.
  }
  if (!response.ok || data?.success === false || data?.error || data?.type === 'error') {
    // An extension's refusal is an object, the host's a text.
    const error = new Error(withMode(data?.error?.message || data?.error?.code || data?.error || data?.message || `${hostName()} answered ${response.status} ${response.statusText}`.trim()));
    error.status = response.status;
    error.code = data?.error?.code;
    error.refused = response.ok && typeof data?.error === 'string';
    throw error;
  }
  return data;
}

// A Desktop request (`method`, `params`) to Gentle Shell's extension in a
// session: its `data`, or the extension's refusal as the error.
async function desktop(machine, session, method, params = {}) {
  const answer = await request('api/desktop', { machine, session, method, params });
  if (answer?.ok === false) throw new Error(answer.error?.message || answer.error?.code || `${method} failed`);
  return answer?.data ?? null;
}
// What a session announces it answers to `desktop`: nothing else is asked of
// it, whichever agent it runs.
async function announcedBy(machine, session) {
  const data = await desktop(machine, session, 'capabilities');
  return new Set(Array.isArray(data?.methods) ? data.methods : []);
}
// Whether a request that failed was answered, by the extension or the host: a
// lost answer doesn't say whether what it asked for happened.
const wasAnswered = (error) => (error.code
  ? error.code !== 'internal_error'
  : Boolean(error.refused) || (error.status >= 400 && ![502, 504].includes(error.status)));

// A bottom sheet over the screen (full screen with `full`), closed by its
// button, the backdrop or Escape. The page behind is inert and Tab stays in
// the sheet. It answers its close function; `onClose` runs once it is gone,
// however it was closed. `turn` shows another page in the same sheet, with a
// way `back` ({label, go}) and its own footer; `hold` puts the focus on the
// title when what had it was redrawn away.
let sheetOpen = null;
const FOCUSABLE = 'button, [href], input, textarea, select, [tabindex]:not([tabindex="-1"])';
export function openSheet(title, content, { full = false, footer = null, closeLabel = 'Close', lang = null, onClose = null } = {}) {
  sheetOpen?.();
  const back = h('div', { class: `sheet-back${full ? ' full' : ''}` });
  const body = h('div', { class: 'sheet-body' });
  append(body, content);
  const app = document.querySelector('.app');
  const behind = [...(app.children || [])].filter((el) => !el.inert);
  const close = () => {
    if (sheetOpen !== close) return;
    back.remove();
    document.removeEventListener('keydown', onKey);
    for (const el of behind) el.inert = false;
    if (sheetOpen === close) sheetOpen = null;
    opener?.focus?.();
    onClose?.();
  };
  const onKey = (event) => {
    if (event.key === 'Escape') {
      close();
    } else if (event.key === 'Tab') {
      const stops = [...back.querySelectorAll(FOCUSABLE)].filter((el) => !el.disabled && !el.hidden);
      if (!stops.length) return;
      const at = document.activeElement;
      if (event.shiftKey && (at === stops[0] || at === heading)) {
        event.preventDefault();
        stops.at(-1).focus();
      } else if (!event.shiftKey && at === stops.at(-1)) {
        event.preventDefault();
        stops[0].focus();
      }
    }
  };
  const opener = document.activeElement;
  const heading = h('h2', { tabindex: '-1' }, title);
  const closer = h('button', { class: 'iconbtn', type: 'button', 'aria-label': closeLabel, onclick: close }, icon('x'));
  const header = h('header', {}, heading, closer);
  const shell = h('section', { class: 'sheet', role: 'dialog', 'aria-modal': 'true', 'aria-label': title, lang },
    h('span', { class: 'grab', 'aria-hidden': 'true' }),
    header,
    body);
  const turn = (name, page, { back: to = null, footer: foot = null } = {}) => {
    heading.textContent = name;
    shell.setAttribute('aria-label', name);
    header.replaceChildren(...[to && h('button', { class: 'iconbtn', type: 'button', 'aria-label': to.label, onclick: to.go }, icon('back')), heading, closer].filter(Boolean));
    body.replaceChildren();
    append(body, page);
    body.scrollTop = 0;
    footer?.remove();
    footer = foot;
    if (footer) shell.append(footer);
    heading.focus();
  };
  // A sheet with a footer keeps its one action out of the scroll, as the
  // screen's own footer does.
  if (footer) shell.append(footer);
  back.append(shell);
  back.addEventListener('click', (e) => {
    if (e.target === back) close();
  });
  document.addEventListener('keydown', onKey);
  for (const el of behind) el.inert = true;
  app.append(back);
  heading.focus();
  sheetOpen = close;
  const hold = () => {
    if (!back.contains(document.activeElement)) heading.focus();
  };
  return { close, body, turn, hold };
}

function confirmSessionClose(machine, name, confirm, closeLabel) {
  const error = h('p', { class: 'err', role: 'alert' });
  const go = h('button', { class: 'btn danger', type: 'button', onclick: async () => {
    if (go.disabled || !sheet.body.isConnected) return;
    go.disabled = true;
    error.textContent = '';
    try {
      await confirm();
    } catch (err) {
      error.textContent = err.message;
      go.disabled = false;
    }
  } }, ui('close_confirm'));
  const sheet = openSheet(ui('close_title'), [
    h('p', { class: 'msg' }, ui('close_body', { name, machine: machine?.name || ui('its_machine') })),
    h('div', { class: 'acts' }, h('button', { class: 'btn sec', type: 'button', onclick: () => sheet.close() }, ui('cancel')), go),
    error,
  ], { closeLabel });
  return sheet;
}

// The magnifier a search row shows: the page's sprite has no search icon.
function magnifier() {
  return s('svg', { class: 'i', 'aria-hidden': 'true', viewBox: '0 0 24 24' },
    s('circle', { cx: '11', cy: '11', r: '7' }), s('path', { d: 'm16.5 16.5 4 4' }));
}

// A sheet's list with the search row on top: the reader types, the rows narrow
// as they go, and the count says how many are left in words. `groups` is
// [{label, rows}] where a row is {text, node}: a group keeps its header while
// one of its rows is shown, and a query that matches nothing is its own state.
// One with `about` ({text, node}) has that instead of rows: it is searched too,
// and isn't counted.
// `more` says beside the count that others are on their way.
// `kept` holds what is typed ({text}), for a list drawn again.
function searchable({ search, noun, headline, every, groups, more = false, kept = { text: '' }, say = {
  clear: 'Clear the search',
  asked: (text) => `Nothing here is called “${text}”.`,
  count: (shown, total, text) => (text ? `${shown} of ${total} ${noun} · matching “${text}”` : `${total} ${noun}`),
} }) {
  const input = h('input', { type: 'search', placeholder: search, 'aria-label': search, autocomplete: 'off', 'data-key': 'search' });
  input.value = kept.text;
  const clear = h('button', { class: 'iconbtn', type: 'button', 'aria-label': say.clear, hidden: true, onclick: reset }, icon('x'));
  const count = h('p', { class: 'count', role: 'status', 'aria-live': 'polite' });
  const asked = h('p', {});
  const empty = h('div', { class: 'no-match', hidden: true }, h('h3', {}, headline), asked,
    h('button', { class: 'btn', type: 'button', onclick: reset }, every));
  const blocks = groups.map((group) => {
    const list = h('ul', { class: 'opts' }, group.rows.map((row) => row.node));
    return { rows: group.rows, about: group.about, block: group.label ? h('div', { class: 'grp' }, h('h3', { class: 'eyebrow' }, group.label), group.note ? h('p', { class: 'hint' }, group.note) : null, group.about ? group.about.node : list) : list };
  });
  const total = groups.reduce((sum, group) => sum + group.rows.length, 0);

  function draw() {
    kept.text = input.value;
    const text = input.value.trim();
    const needle = text.toLowerCase();
    let shown = 0;
    let told = false;
    for (const { block, rows, about } of blocks) {
      let here = 0;
      for (const row of rows) {
        const hit = !needle || row.text.toLowerCase().includes(needle);
        row.node.hidden = !hit;
        if (hit) here += 1;
      }
      shown += here;
      const tells = !!about && about.text.toLowerCase().includes(needle);
      told ||= tells;
      block.hidden = !here && !tells;
    }
    empty.hidden = !(needle && !shown && !told);
    clear.hidden = !text;
    asked.textContent = say.asked(text);
    count.textContent = [say.count(shown, total, text), more && ui('models_loading')].filter(Boolean).join(' · ');
  }

  function reset() {
    input.value = '';
    draw();
    input.focus();
  }

  input.addEventListener('input', draw);
  draw();
  return [
    h('div', { class: 'find', role: 'search' }, h('label', {}, magnifier(), input), clear),
    count,
    blocks.map(({ block }) => block),
    empty,
  ];
}

// A picked or pasted image as a prompt's `images` carry it, base64. One
// larger than IMAGE_SIDE px a side, or heavier than 1.5 MB, is redrawn at
// most that size as JPEG; any other keeps its type and bytes.
const IMAGE_SIDE = 1600;
const IMAGE_TYPES = new Set(['image/png', 'image/jpeg', 'image/webp', 'image/gif']);
async function readImage(file) {
  let blob = file;
  let type = file.type;
  try {
    const bitmap = await createImageBitmap(file);
    const scale = Math.min(1, IMAGE_SIDE / Math.max(bitmap.width, bitmap.height));
    if (scale < 1 || file.size > 1.5e6) {
      const canvas = document.createElement('canvas');
      canvas.width = Math.round(bitmap.width * scale);
      canvas.height = Math.round(bitmap.height * scale);
      canvas.getContext('2d').drawImage(bitmap, 0, 0, canvas.width, canvas.height);
      type = 'image/jpeg';
      blob = await new Promise((resolve) => canvas.toBlob(resolve, type, 0.85));
    }
    bitmap.close?.();
  } catch {
    // A format the browser can't draw (an animated GIF): sent as it is.
  }
  const url = await dataUrl(blob, 'Couldn’t read the image.');
  return { type: 'image', mimeType: type, data: url.slice(url.indexOf(',') + 1), url };
}

// A button that takes the images copied on this device: a phone's keyboard
// doesn't paste one in a field of text. `take` gets them, and `whom` they were
// for as it was pressed; `say` why not.
// None where the browser can't read what was copied.
function pasteButton(take, say, whom) {
  if (!globalThis.navigator?.clipboard?.read) return null;
  return h('button', { class: 'attach', type: 'button', 'aria-label': ui('paste_image'), onclick: async () => {
    const to = whom?.();
    say('');
    let copied;
    try {
      copied = await navigator.clipboard.read();
    } catch {
      return say(ui('paste_refused'));
    }
    const typed = copied.map((item) => [item, item.types.find((type) => IMAGE_TYPES.has(type))]).filter(([, type]) => type);
    if (!typed.length) return say(ui('paste_none'));
    try {
      await take(await Promise.all(typed.map(([item, type]) => item.getType(type))), to);
    } catch (error) {
      say(error.message);
    }
  } }, icon('paste'));
}
const pastedFiles = (event) => [...(event.clipboardData?.items || [])].filter((x) => x.kind === 'file').map((x) => x.getAsFile()).filter(Boolean);

// The image `n` waiting to be sent, and the button that takes it out.
const imageThumb = (image, n, remove) => h('li', {}, h('img', { src: image.url, alt: ui('image_n', { n }) }),
  h('button', { class: 'x', type: 'button', 'aria-label': ui('remove_image_n', { n }), onclick: remove }, icon('x')));
const sentImages = (images) => images.map(({ type, mimeType, data }) => ({ type, mimeType, data }));

// `blob` as a data URL, or an error saying `problem`.
function dataUrl(blob, problem) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(new Error(problem));
    reader.readAsDataURL(blob);
  });
}

// The most the files of one message add up to, in bytes; images don't count.
const FILES_LIMIT = 15 * 1024 * 1024;
const tooMuch = (files) => files.reduce((sum, { size }) => sum + size, 0) > FILES_LIMIT;

// A message's block naming its files by path, one per line, as the desktop
// writes and reads it (`gentle_core::attachments`).
const FILES_HEADER = 'Attached files:';

// `text` with `paths` in its block, after those it names already.
function withFiles(text, paths) {
  const before = splitFiles(text);
  const block = [FILES_HEADER, ...[...before.files, ...paths].map((path) => `- ${path}`)].join('\n');
  return before.text ? `${before.text}\n\n${block}` : block;
}

// What Pi writes after the text of a message for each image it resized.
const IMAGE_NOTE = /^\[Image: original [1-9]\d*x[1-9]\d*, displayed at [1-9]\d*x[1-9]\d*\. Multiply coordinates by \d+\.\d{2} to map to original image\.\]$/;

// A message's text without its files' block, and the paths the block names.
// Only a block of its own at the end is one, but for the notes of its `images`.
function splitFiles(text, images = 0) {
  let lines = String(text).trimEnd().split('\n').map((line) => line.replace(/\r$/, ''));
  for (let left = images; left > 0 && IMAGE_NOTE.test(lines.at(-1)); left--) {
    lines = lines.slice(0, -1).join('\n').trimEnd().split('\n');
  }
  let at = lines.length;
  while (at > 0 && lines[at - 1].startsWith('- ') && lines[at - 1].length > 2) at--;
  if (at === lines.length || lines[at - 1] !== FILES_HEADER || (at > 1 && lines[at - 2])) return { text, files: [] };
  return { text: lines.slice(0, Math.max(at - 2, 0)).join('\n').trimEnd(), files: lines.slice(at).map((line) => line.slice(2)) };
}

// Several messages' texts as one, a blank line apart, their files in one block.
function joined(texts) {
  const parts = texts.filter((text) => text.trim()).map((text) => splitFiles(text));
  const text = parts.map((part) => part.text).filter(Boolean).join('\n\n');
  const files = parts.flatMap((part) => part.files);
  return files.length ? withFiles(text, files) : text;
}

// Whether a subagent or a background process is still going.
const isLiveAgent = (a) => /run|queue|start|active|wait/i.test(String(a?.status || ''));
const isLiveJob = (j) => /run/i.test(String(j?.status || ''));

const percentText = (p) => (typeof p === 'number' && Number.isFinite(p) ? `${Math.round(p)}%` : '—');
const money = (n) => (typeof n === 'number' && Number.isFinite(n) ? `$${n.toFixed(n < 1 ? 3 : 2)}` : '');
const number = (n) => (typeof n === 'number' && Number.isFinite(n) ? n.toLocaleString() : '');
const count = (n) => (typeof n === 'number' && Number.isFinite(n) ? n.toLocaleString() : '—');

// ---------------------------------------------------------------------------
// Profiles: the library of the session's machine, one of them by job, and its
// unsaved edits. The rules are profiles.js; Gentle Shell there reads, saves and
// applies them.

const isEdited = (edit) => rules.changeCount(edit.base, edit.draft) > 0;
const unsavedProfiles = (machineId) => [...state.profileEdits.values()].filter((edit) => edit.machine === machineId && isEdited(edit));
const sentence = (text) => (/[.!?…]$/.test(text) ? text : `${text}.`);
const told = (text, tone = '') => ({ lines: [{ text, tone }] });
const NOTE_TONES = { warning: 'warn', error: 'bad' };

// What the open Profiles sheet shows, null while none is open. A save or an apply
// may end after its sheet was closed and another opened: it is told here.
let library = null; // {machine, session, store, using, show, modelsChanged}
// How many saves and applies were done: a read one of them overtook may be older
// than it, so it is made again.
let landed = 0;
async function latest(read) {
  for (;;) {
    const before = landed;
    const got = await read();
    if (before === landed) return got;
  }
}

function profilesSheet({ machine, session, ask, readModels, loadingMore, readProfile, applied, edited, closed }) {
  const place = { machine: machine.name || ui('its_machine') };
  const title = ui('profiles_on', place);
  const loading = () => h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), ui('profiles_loading', place));
  const sheet = openSheet(title, null, { full: true, closeLabel: ui('workspace_dismiss'), lang: botLang, onClose: () => {
    library = null;
    closed();
  } });
  // `store` is null until it is read; `using` is the session's profile.
  const view = { machine: machine.id, session, store: null, using: null, show, modelsChanged };
  library = view;
  const readStore = async () => {
    const answer = await ask('get_config', { store: 'profiles' });
    if (!['ok', 'missing'].includes(answer?.status)) throw new Error(ui('profiles_unreadable'));
    return rules.readProfiles(answer);
  };
  // The open sheet, when it shows this machine's profiles.
  const showing = () => (library?.machine === machine.id ? library : null);
  const tell = (outcome) => {
    const open = showing();
    if (open) open.show(outcome);
    else edited();
  };
  const names = () => view.store.profiles.map(([name]) => name);
  // What editing needs, null for what can't be read: the models, the agents,
  // and whether Gentle Shell there saves a profile. `save_profile` with nothing
  // to save writes nothing; one that has it says the parameters are invalid.
  let details;
  let remodel = null; // gives the profile on screen the models read again
  async function modelsChanged() {
    const models = await readModels().catch(() => null);
    if (!models || !details) return;
    details = details.then(([, ...rest]) => [models, ...rest]);
    remodel?.(models);
  }

  async function load() {
    refill(sheet.body, loading());
    sheet.hold();
    let store;
    let using;
    try {
      [store, using] = await latest(() => Promise.all([readStore(), readProfile()]));
    } catch (error) {
      refill(sheet.body, [h('p', { class: 'err' }, ui('profiles_failed', { ...place, error: error.message })),
        h('button', { class: 'btn sec', type: 'button', onclick: load }, ui('profiles_read_again'))]);
      sheet.hold();
      return;
    }
    if (library !== view) return;
    Object.assign(view, { store, using });
    details = Promise.all([
      readModels().catch(() => null),
      ask('list_agent_definitions').then((data) => data.agents.map((agent) => agent.name)).catch(() => null),
      names().length ? ask('save_profile', { profile: names()[0], draft: {}, base: {} }).then(() => true, (error) => error.code !== 'unsupported_method') : true,
    ]);
    showList();
  }

  // -- the list

  let shown = null; // the edit on screen, null while the list is
  let redraw = null; // draws its page again, null until it is drawn
  let maker = null;
  let scrolled = 0; // how far down the list was when a profile opened
  const folds = new Map();
  const input = h('input', { type: 'search', placeholder: ui('profiles_search'), 'aria-label': ui('profiles_search'), autocomplete: 'off', oninput: drawList });
  const clear = h('button', { class: 'iconbtn', type: 'button', 'aria-label': ui('profiles_search_clear'), onclick: () => {
    input.value = '';
    drawList();
    input.focus();
  } }, icon('x'));
  const chips = h('div', { class: 'flt', role: 'group', 'aria-label': ui('profiles_makers') });
  const count = h('p', { class: 'count', role: 'status' });
  const rows = h('div', { class: 'part' });

  const profileRow = ([name, config]) => {
    const edit = state.profileEdits.get(key(machine.id, name));
    const tags = [name === view.using && 'session', name === view.store.active && 'default', edit && isEdited(edit) && 'unsaved'].filter(Boolean);
    const { entry } = rules.jobRoute(config, [rules.ORCHESTRATOR]);
    return h('li', {}, h('button', { class: `opt compact${name === view.using ? ' on' : ''}`, type: 'button', 'data-key': `profile ${name}`, onclick: () => openProfile(name) },
      h('span', { class: 'ol' }, h('b', {}, name, tags.map((tag) => h('span', { class: 'tag' }, ui(`profiles_tag_${tag}`)))),
        h('span', { class: 'd mono' }, entry.model ? [rules.shortModel(entry.model), entry.thinking].filter(Boolean).join(' · ') : ui('profiles_untouched'))),
      icon('chev', 'go')));
  };

  // Searching, or with a maker chosen, every match shows: there is nothing to fold.
  const searching = () => Boolean(input.value.trim() || maker);
  function groupHead({ word, count: members, open, folds: canFold }) {
    const text = word ?? ui(canFold ? 'profiles_others' : 'profiles_all');
    if (!canFold) return h('h3', { class: 'eyebrow' }, text);
    if (searching()) return h('h3', { class: 'shead' }, h('span', { class: 'eyebrow' }, text), h('span', { class: 'count' }, members));
    return h('button', { class: 'shead', type: 'button', 'aria-expanded': String(open), 'data-key': `group ${word}`, onclick: () => {
      folds.set(word, open);
      drawList();
    } }, h('span', { class: 'eyebrow' }, text), h('span', { class: 'count' }, members), icon('chev', 'tw'));
  }

  function drawList() {
    const total = view.store.profiles.length;
    const drawn = [];
    // A profile deleted there takes no edits: say so instead of losing them.
    for (const edit of unsavedProfiles(machine.id).filter(({ profile }) => !view.store.saved(profile))) {
      drawn.push(h('div', { class: 'notice bad' }, h('span', {}, ui('profiles_gone', { ...place, profile: edit.profile })),
        h('button', { class: 'btn sec small', type: 'button', onclick: () => {
          state.profileEdits.delete(key(machine.id, edit.profile));
          edited();
          drawList();
          sheet.hold();
        } }, ui('profiles_discard'))));
    }
    let matches = 0;
    let list = null;
    for (const row of rules.libraryRows(view.store.profiles, { query: input.value, maker, used: rules.inUse(names(), view.using, view.store.active), folds })) {
      if (row.profile == null) {
        list = h('ul', { class: 'opts' });
        drawn.push(row.inUse ? h('h3', { class: 'eyebrow' }, ui('profiles_in_use')) : groupHead(row.group), !row.group || row.group.open ? list : null);
      } else {
        matches += 1;
        list.append(profileRow(view.store.profiles[row.profile]));
      }
    }
    if (!total) drawn.push(h('p', { class: 'hint' }, ui('profiles_empty', place)));
    else if (!matches && !list) {
      drawn.push(h('div', { class: 'no-match' }, h('h3', {}, ui('profiles_no_match')), h('p', {}, ui('profiles_no_match_hint')),
        h('button', { class: 'btn', type: 'button', onclick: () => {
          input.value = '';
          maker = null;
          drawList();
          input.focus();
        } }, ui('profiles_show_all', { n: total }))));
    }
    refill(rows, drawn);
    const known = rules.makers(view.store.profiles);
    refill(chips, known.map(([name, n]) => h('button', { class: 'fb', type: 'button', 'aria-pressed': String(name === maker), 'data-key': `maker ${name}`, onclick: () => {
      maker = name === maker ? null : name;
      drawList();
    } }, h('span', {}, `${name} ${n}`))));
    chips.hidden = known.length < 2; // one maker leaves nothing to filter
    clear.hidden = !input.value;
    count.hidden = !matches || !searching();
    count.textContent = ui('profiles_matches', { n: matches, total });
  }

  function showList(from) {
    shown = null;
    redraw = null;
    remodel = null;
    drawList();
    sheet.turn(title, [view.store.profiles.length ? [h('div', { class: 'find', role: 'search' }, h('label', {}, magnifier(), input), clear), chips, count] : null, rows]);
    if (!from) return;
    sheet.body.scrollTop = scrolled;
    focusOn(`profile ${from}`);
  }
  // Where the reader came from, once they go back to it.
  const focusOn = (name) => [...sheet.body.querySelectorAll('[data-key]')].find((el) => el.dataset.key === name)?.focus({ preventScroll: true });

  // -- one profile

  // What came of saving or applying, unless it is about another session.
  const noteOf = ({ note }) => (note && (!note.session || note.session === session) ? note : null);

  // The edits of a profile, on top of what is saved now; or none yet. Those a
  // request is still about are kept, and so is an outcome nobody read.
  function editOf(name) {
    const saved = view.store.saved(name);
    const left = state.profileEdits.get(key(machine.id, name));
    if (left?.saving) return left; // its answer says what is saved
    const wasEdited = left && isEdited(left);
    if (left && (wasEdited || left.reading || left.applying.size || (left.note && !left.note.read))) {
      const moved = rules.changeCount(left.base, saved) > 0;
      left.draft = rules.rebase(left.base, left.draft, saved);
      left.base = saved;
      if (wasEdited && !isEdited(left)) left.note = told(ui('profiles_read_same', { profile: name }));
      else if (wasEdited && moved) left.note = told(ui('profiles_moved', { profile: name }), 'warn');
      else if (wasEdited) left.note ??= told(ui('profiles_restored', { profile: name }));
      return left;
    }
    // `applying` holds the sessions it is being applied to.
    const edit = { machine: machine.id, profile: name, base: saved, draft: saved, note: null, saving: false, reading: false, applying: new Set() };
    state.profileEdits.set(key(machine.id, name), edit);
    return edit;
  }

  // Draws what the sheet shows again; `outcome` is the edit something came of,
  // said at the top of its profile.
  function show(outcome) {
    edited();
    if (!view.store) return;
    if (!shown) drawList();
    else if (!view.store.saved(shown.profile)) showList();
    else redraw?.(outcome === shown);
    sheet.hold();
  }

  async function openProfile(name) {
    scrolled = sheet.body.scrollTop;
    const edit = editOf(name);
    shown = edit;
    redraw = null;
    remodel = null;
    const back = { label: ui('profiles_back_list'), go: () => showList(name) };
    sheet.turn(name, loading(), { back });
    let models;
    let reported;
    let editable;
    let read;
    do {
      read = details;
      [models, reported, editable] = await read;
    } while (read !== details); // the models were read again meanwhile
    if (shown !== edit) return;
    let reroute = null; // draws the open job again with other models
    remodel = (read) => {
      models = read;
      if (reroute) reroute();
      else redraw?.();
      sheet.hold();
    };
    const agents = rules.agentJobs(rules.assignmentNames(reported ?? Object.keys(edit.base.config).filter((agent) => agent !== rules.ORCHESTRATOR)));
    const everyone = agents.flatMap(([, keys]) => keys);
    const levels = (model) => rules.supportedLevels(models || [], model);
    const offers = (model) => rules.offersFast(models || [], model);
    const change = (next) => {
      edit.draft = { ...edit.draft, ...next };
      edit.note = null;
      edited();
    };

    const inheritedModel = (agent) => ui(agent === rules.ORCHESTRATOR ? 'profiles_untouched' : rules.isReviewRole(agent) ? 'profiles_pi_default' : 'profiles_inherit');
    // The effort a model runs `level` as.
    const effortText = (model, level) => {
      const takes = levels(model);
      return takes && !takes.includes(level) ? `${level} → ${rules.clampLevel(level, takes)}` : level;
    };
    // A route in one line; `agent` says how it inherits.
    const routeText = ({ model, thinking, tier }, agent) => [
      model ? rules.shortModel(model) : inheritedModel(agent),
      thinking ? effortText(model, thinking) : model ? ui('profiles_inherit_effort') : '',
      tier === 'fast' ? ui('profiles_fast') : '',
    ].filter(Boolean).join(' · ');
    const allText = () => {
      const { config } = edit.draft;
      const model = rules.sharedModel(config, everyone);
      const thinking = rules.sharedThinking(config, everyone);
      return [
        model === rules.MIXED ? ui('profiles_mixed_models') : model ? rules.shortModel(model) : ui('profiles_inherit'),
        thinking === rules.MIXED ? ui('profiles_mixed_effort') : thinking || ui('profiles_inherit_effort'),
        rules.fastState(config, everyone, offers) ? ui('profiles_fast') : '',
      ].filter(Boolean).join(' · ');
    };
    // Why something of the agents `keys` won't work as they are, or null.
    const troubleOf = (keys) => {
      const { config } = edit.draft;
      if (keys.includes(rules.ORCHESTRATOR) && rules.skipsRdd(config)) return ui('profiles_no_rdd');
      return rules.hasBrokenReview(config, keys) ? ui('profiles_reviews_own') : null;
    };
    const routeRow = ({ id, name: label, many, value, note, trouble, go }) => h('li', {}, h(editable ? 'button' : 'div', { class: 'opt compact', type: editable ? 'button' : null, 'data-key': id, onclick: editable ? go : null },
      h('span', { class: 'ol' }, h('b', {}, label, many ? h('span', { class: 'count' }, many) : null), h('span', { class: 'd mono' }, value), note ? h('span', { class: 'd' }, note) : null, trouble ? h('span', { class: 'd warn' }, trouble) : null),
      editable ? icon('chev', 'go') : null));
    const switchRow = (symbol, label, note, on, flip) => h('div', { class: 'sgroup' }, h('button', { class: 'srow', type: 'button', role: 'switch', 'aria-checked': String(on), 'data-key': label, onclick: flip },
      h('span', { class: 'ci' }, icon(symbol)), h('b', {}, label), h('span', { class: 'd' }, note), h('span', { class: `toggle${on ? ' on' : ''}`, 'aria-hidden': 'true' })));

    // -- a job, one agent or all of them: effort, Fast and model

    function openRoute({ id, name: label, hint, keys, all, inside, back: from }, kept = { text: '' }) {
      const agent = keys.length > 1 ? null : keys[0];
      const page = { id, name: label, hint, keys, all, inside, back: from };
      reroute = () => {
        const typing = document.activeElement?.type === 'search';
        const { scrollTop } = sheet.body;
        openRoute(page, kept);
        if (typing) focusOn('search');
        sheet.body.scrollTop = scrollTop;
      };
      const now = () => {
        const { config } = edit.draft;
        return all ? { model: rules.sharedModel(config, keys), thinking: rules.sharedThinking(config, keys) } : rules.jobRoute(config, keys).entry;
      };
      const choices = h('div', { class: 'part' });
      const marks = [];
      const drawRoute = () => {
        drawChoices();
        for (const mark of marks) mark();
      };
      const set = (config) => {
        change({ config });
        drawRoute();
      };

      function drawChoices() {
        const { config } = edit.draft;
        const { model, thinking } = now();
        const drawn = [];
        if (keys.includes(rules.ORCHESTRATOR) && rules.skipsRdd(config)) drawn.push(h('p', { class: 'line warn' }, ui('profiles_no_rdd')));
        if (keys.some((name) => rules.takesEffort(config, name))) {
          const offered = rules.offeredLevels(config, edit.base.config, keys, levels);
          const takes = model === rules.MIXED ? null : levels(model);
          const level = takes && thinking && thinking !== rules.MIXED ? rules.clampLevel(thinking, takes) : thinking ?? null;
          const choice = (value, text) => h('button', { type: 'button', 'aria-pressed': String(value === level), 'data-key': `effort ${value}`, onclick: () => set(rules.setThinking(edit.draft.config, keys, value, levels)) }, text);
          drawn.push(h('h3', { class: 'eyebrow' }, [ui('profiles_effort'), thinking === rules.MIXED ? ui('profiles_mixed_effort') : ''].filter(Boolean).join(' · ')),
            h('div', { class: 'levels', role: 'group', 'aria-label': ui('profiles_effort') },
              choice(null, ui(rules.isReviewRole(agent) ? 'profiles_pi_default' : 'profiles_inherit')), offered.map((value) => choice(value, value))));
        } else {
          drawn.push(h('p', { class: 'hint' }, ui('profiles_follows_model')));
        }
        const fast = rules.fastState(config, keys, offers);
        if (fast !== null) {
          drawn.push(switchRow('gauge', ui('profiles_fast'), (all ? ui('profiles_fast_all') : '') + ui('profiles_fast_hint'), fast,
            () => set(rules.setFast(edit.draft.config, edit.base.config, keys, !fast, offers))));
        }
        if (!all && !inside && (keys.length > 1 || id === 'other')) {
          drawn.push(h('h3', { class: 'eyebrow' }, ui('profiles_one_agent')), h('ul', { class: 'opts' }, keys.map((name) => routeRow({
            id: name, name, value: routeText(rules.jobRoute(config, [name]).entry, name), trouble: troubleOf([name]),
            go: () => openRoute({ id: name, name, hint: ui('profiles_agent_hint', { job: label }), keys: [name], inside: true, back: { label: ui('profiles_back_to', { name: label }), go: () => {
              openRoute(page);
              focusOn(name);
            } } }),
          }))));
        }
        refill(choices, drawn);
      }

      const modelRow = (route, text, detail, disabled = false) => {
        const check = h('span', { class: 'go' }, icon('check'));
        const button = h('button', { type: 'button', disabled, onclick: () => set(rules.setModel(edit.draft.config, keys, route, levels)) },
          h('span', { class: 'ol' }, h('b', {}, text), detail ? h('span', { class: 'd mono' }, detail) : null), check);
        const mark = () => {
          const on = (now().model ?? null) === route;
          button.className = `opt compact${on ? ' on' : ''}`;
          button.setAttribute('aria-pressed', String(on));
          check.hidden = !on;
        };
        mark();
        marks.push(mark);
        return { text: [text, detail].filter(Boolean).join(' '), node: h('li', {}, button) };
      };
      const catalog = (models || []).map((model) => ({ ...model, route: `${model.provider}/${model.id}` })).filter((model) => rules.isRoute(model.route));
      const offered = catalog.filter(({ route }) => rules.canTake(keys, route));
      const used = [...new Set(Object.values(edit.draft.config).map((entry) => entry?.model).filter(Boolean))];
      const here = used.filter((route) => rules.canTake(keys, route));
      // Those that none of these agents can have: shown, but not to be chosen.
      const barred = [...new Set([...catalog.map(({ route }) => route), ...used])].filter((route) => !rules.canTake(keys, route));
      const reviewsKeep = keys.some(rules.isReview) && [...offered.map(({ route }) => route), ...here].some((route) => !rules.canReview(route));
      const nameOf = (route) => catalog.find((model) => model.route === route)?.name || rules.shortModel(route);
      const groups = [
        { rows: [modelRow(null, all ? ui('profiles_inherit') : inheritedModel(agent))] },
        { label: ui('profiles_models_here'), rows: here.map((route) => modelRow(route, nameOf(route), withNames(route))) },
        ...[...new Set(offered.map((model) => model.provider))].map((provider) => ({
          label: providerName(provider),
          rows: offered.filter((model) => model.provider === provider && !here.includes(model.route)).map((model) => modelRow(model.route, model.name || model.id, withNames(model.route))),
        })),
        { label: barred[0] && providerName(barred[0].split('/')[0]), note: ui('profiles_reviews_own'), rows: barred.map((route) => modelRow(route, nameOf(route), withNames(route), true)) },
      ].filter((group) => group.rows.length);
      drawChoices();
      redraw = drawRoute;
      sheet.turn(label, [
        h('p', { class: 'line' }, hint),
        choices,
        h('h3', { class: 'eyebrow' }, ui('profiles_model')),
        models ? null : h('p', { class: 'line warn' }, ui('profiles_models_failed', place)),
        reviewsKeep ? h('p', { class: 'hint' }, ui('profiles_reviews_own')) : null,
        searchable({
          search: ui('profiles_search_models'), headline: ui('profiles_no_model'), every: ui('profiles_every_model'), groups, more: loadingMore(), kept,
          say: {
            clear: ui('profiles_search_clear'),
            asked: (text) => ui('profiles_no_model_asked', { text }),
            count: (n, total, text) => ui(text ? 'profiles_models_matches' : 'profiles_models_count', { n, total, text }),
          },
        }),
      ], { back: from });
    }

    // -- the profile

    const main = h('div', { class: 'part' });
    const foot = h('div', { class: 'foot' });
    const showProfile = (from) => {
      reroute = null;
      redraw = (outcome) => {
        draw();
        if (outcome) sheet.body.scrollTop = 0;
      };
      draw();
      sheet.turn(name, main, { back, footer: foot });
      if (from) {
        sheet.body.scrollTop = under;
        focusOn(from);
      }
    };
    let under = 0; // how far down the profile was when a job opened
    const openJob = (page) => {
      under = sheet.body.scrollTop;
      openRoute({ ...page, back: { label: ui('profiles_back_to', { name }), go: () => showProfile(page.id) } });
    };

    function draw() {
      const { config, orchestratorMode: mode, controlledEngineering: controlled } = edit.draft;
      const note = noteOf(edit);
      if (note) note.read = true;
      const uses = [name === view.using && ui('profiles_used_session'), name === view.store.active && ui('profiles_used_default')].filter(Boolean);
      const modes = { organic: 'organic', 'full-delegation': 'full' };
      refill(main, [
        h('p', { class: 'line' }, [ui('profiles_place', place), ...(uses.length ? uses : [ui('profiles_unused')])].join(' · ')),
        h('div', { class: 'part told', role: 'status', hidden: !note }, note?.lines.map(({ text, tone }) => h('p', { class: `line ${tone}`.trim() }, text)),
          note?.again ? h('button', { class: 'btn sec small', type: 'button', disabled: edit.reading, onclick: () => readAgain(edit) }, ui('profiles_read_again')) : null),
        editable ? null : h('p', { class: 'line warn' }, ui('profiles_update', place)),
        reported ? null : h('p', { class: 'line warn' }, ui('profiles_agents_failed', place)),
        h('ul', { class: 'opts' }, routeRow({ id: 'all', name: ui('profiles_all_agents'), value: allText(),
          go: () => openJob({ id: 'all', name: ui('profiles_all_agents'), hint: ui('profiles_all_agents_hint'), keys: everyone, all: true }) })),
        h('h3', { class: 'eyebrow' }, ui('profiles_by_job')),
        h('ul', { class: 'opts' }, agents.map(([job, keys]) => {
          const { entry, differ } = rules.jobRoute(config, keys);
          const label = ui(`profiles_job_${job}`);
          return routeRow({ id: job, name: label, many: keys.length > 1 ? ui('profiles_agents', { n: keys.length }) : null, value: routeText(entry, keys.length > 1 ? null : keys[0]),
            note: differ ? ui(differ === 1 ? 'profiles_differ_one' : 'profiles_differ', { n: differ }) : null, trouble: troubleOf(keys),
            go: () => openJob({ id: job, name: label, hint: ui(`profiles_job_${job}_hint`), keys }) });
        })),
        h('h3', { class: 'eyebrow' }, ui('profiles_mode')),
        editable ? h('div', { class: 'levels', role: 'group', 'aria-label': ui('profiles_mode') }, Object.entries(modes).map(([value, text]) => h('button', {
          type: 'button', 'aria-pressed': String(value === mode), 'data-key': value, onclick: () => {
            change({ orchestratorMode: value });
            draw();
          },
        }, ui(`profiles_mode_${text}`)))) : h('p', { class: 'line' }, ui(`profiles_mode_${modes[mode]}`)),
        h('p', { class: 'hint' }, ui(`profiles_mode_${modes[mode]}_hint`)),
        editable ? switchRow('check', ui('profiles_controlled'), ui('profiles_controlled_hint'), controlled, () => {
          change({ controlledEngineering: !controlled });
          draw();
        }) : h('p', { class: 'line' }, ui(controlled ? 'profiles_controlled_on' : 'profiles_controlled_off')),
      ]);
      const changes = rules.changeCount(edit.base, edit.draft);
      const applying = edit.applying.has(session);
      const waits = edit.saving || edit.reading; // what is saved is about to be known
      const button = (id, kind, text, disabled, onclick) => h('button', { class: `btn ${kind}`, type: 'button', 'data-key': `do ${id}`, disabled, onclick }, text);
      refill(foot, h('div', { class: 'acts' }, changes || edit.saving ? [
        button('discard', 'sec', ui('profiles_discard'), waits, () => {
          change(edit.base);
          draw();
          sheet.hold();
        }),
        button('save', 'primary', ui(edit.saving ? 'profiles_saving' : changes === 1 ? 'profiles_save_one' : 'profiles_save', { n: changes }), waits, () => save(edit)),
      ] : button('apply', name === view.using ? 'sec' : 'primary', ui(applying ? 'profiles_applying' : name === view.using ? 'profiles_use_again' : 'profiles_use'), applying || waits, () => apply(edit))));
    }

    showProfile();
  }

  // -- saving and applying: once each time it is asked for, whatever comes back

  async function save(edit) {
    const { profile, base, draft } = edit;
    edit.saving = true;
    edit.note = null;
    tell();
    let result = null;
    let error = null;
    try {
      result = await ask('save_profile', { profile, draft, base });
    } catch (failure) {
      error = failure;
    }
    edit.saving = false;
    const notes = (result?.notes || []).map(({ text }) => text).join(' ');
    if (result?.status === 'saved') {
      edit.base = draft; // what was edited meanwhile is still to be saved
      landed += 1;
      showing()?.store?.put(profile, draft);
      const more = notes.replace(`Saved "${profile}".`, '').trim();
      // Refreshing the global routing asks for an approval only the computer gives.
      edit.note = result.confirmation ? told(ui('profiles_saved_default', { ...place, profile }), 'warn') : told([ui('profiles_saved', { profile }), more].filter(Boolean).join(' '));
    } else if (result?.status === 'stale') {
      await readAgain(edit, { left: 'profiles_stale', unread: 'profiles_stale_unread' });
    } else if (result?.status === 'not_saved') {
      edit.note = told(ui('profiles_not_saved', { profile, why: sentence(notes || ui('profiles_no_reason')) }), 'bad');
    } else if (error?.code === 'profile_apply_busy') {
      edit.note = told(ui('profiles_busy_save'), 'bad');
    } else if (error && wasAnswered(error)) {
      edit.note = told(ui('profiles_not_saved', { profile, why: sentence(error.message) }), 'bad');
    } else {
      edit.note = { ...told(ui('profiles_lost_save', { profile }), 'bad'), again: true };
    }
    tell(edit);
  }

  // Read what is saved now and put the edits on top; `left` says what to tell
  // when some remain, `unread` when it can't be read.
  async function readAgain(edit, { left = 'profiles_read_left', unread = null } = {}) {
    const { profile } = edit;
    edit.reading = true;
    tell();
    try {
      const store = await latest(readStore);
      const open = showing();
      if (open?.store) open.store = store;
      const saved = store.saved(profile);
      if (!saved) return; // the list says so
      edit.draft = rules.rebase(edit.base, edit.draft, saved);
      edit.base = saved;
      edit.note = isEdited(edit) ? told(ui(left, { profile }), 'warn') : told(ui('profiles_read_same', { profile }));
    } catch (error) {
      edit.note = { lines: [unread && { text: ui(unread, { profile }), tone: 'bad' }, { text: ui('profiles_read_failed', { error: error.message }), tone: 'bad' }].filter(Boolean), again: true };
    } finally {
      edit.reading = false;
      tell(edit);
    }
  }

  async function apply(edit) {
    const { profile } = edit;
    // The session's profile, wherever it shows now.
    const uses = (name) => {
      const open = showing();
      if (open?.session === session) open.using = name;
    };
    edit.applying.add(session);
    edit.note = null;
    tell();
    let note;
    try {
      const result = await ask('apply_profile', { profile, mode: 'session' });
      const notes = (result?.notes || []).map(({ level, text }) => ({ text: withNames(text), tone: NOTE_TONES[level] || '' }));
      if (result?.status === 'applied') {
        landed += 1;
        uses(profile);
        applied(profile);
        note = { lines: [{ text: ui('profiles_using', { ...place, profile }), tone: '' }, ...notes] };
      } else if (result?.status === 'not_applied') {
        note = { lines: [{ text: ui('profiles_not_applied', { profile }), tone: 'bad' }, ...notes] };
      } else if (result?.status === 'confirmation_required') {
        // The host takes no confirmation from the phone.
        const { title: asks, message } = result.confirmation || {};
        note = { lines: [{ text: ui('profiles_confirm_apply', { ...place, profile }), tone: 'bad' },
          ...[asks, message].filter(Boolean).flatMap((text) => text.split('\n')).filter((text) => text.trim()).map((text) => ({ text, tone: '' }))] };
      } else {
        throw new Error();
      }
    } catch (error) {
      if (error.code === 'profile_apply_busy') note = told(ui('profiles_busy_apply'), 'bad');
      else if (error.code === 'unknown_profile') note = told(ui('profiles_gone_apply', { ...place, profile }), 'bad');
      else if (wasAnswered(error)) note = told(ui('profiles_not_applied_why', { profile, error: error.message }), 'bad');
      else {
        note = told(ui('profiles_lost_apply', { profile }), 'bad');
        uses(await readProfile());
      }
    }
    edit.applying.delete(session);
    edit.note = { ...note, session };
    tell(edit);
  }

  load();
}

// ---------------------------------------------------------------------------
// Router

let view = null; // the current screen: {machines?, revive?, streamDown?, leave?}, and a conversation's {machine, session, usesProfile, readProfile, drawBar}
let firstRoute = true;
// Back is the browser's own, so its button, its gesture and the arrow of a
// screen lead to the same place. Each entry of its history carries an `id`,
// and `from`, the address it was opened from. `here` is the one on screen.
let here = null; // {id, href}
let entryId = Date.now(); // never one from before a reload
const kept = new Map(); // what each entry's screen was left with, by its id

// The screen above the one at `parts`, for one opened directly: none for the
// Command center and Spaces, which have no way back.
function above(parts) {
  if (workspaceRoute(parts)) return '#/spaces';
  if (parts[0] === 'bots' && parts.length === 3) return '#/all-bots';
  return parts[0] === 's' || ['machines', 'bots', 'all-bots', 'settings', 'stats'].includes(parts[0]) ? '#/' : null;
}

// Mark the entry on screen the first time it is. One opened directly (a
// notification, a link) gets the screen above it behind.
function markEntry(parts) {
  if (!history.state?.id) {
    let from = here?.href;
    if (!from && above(parts)) {
      const href = location.hash;
      from = above(parts);
      history.replaceState({ id: ++entryId }, '', from);
      history.pushState(null, '', href);
    }
    history.replaceState({ ...history.state, id: ++entryId, from }, '', location.hash);
  }
  here = { id: history.state.id, href: location.hash || '#/' };
}

// Give the entry on screen another address: it is still the same one.
function moveEntry(href) {
  history.replaceState(history.state, '', href);
  if (here) here.href = href;
}

// The hash's path segments; a malformed escape leads to the Command center.
export function routeParts(hash) {
  try {
    return String(hash).replace(/^#\/?/, '').split('/').filter(Boolean).map(decodeURIComponent);
  } catch {
    return [];
  }
}

const workspaceRoute = (parts) => parts[0] === 'spaces' && ['saved', 'folder'].includes(parts[1]) &&
  (parts.length === 4 || parts.length === 5) && parts[3].startsWith('@');

function route(acknowledgedWorkspace) {
  if (workspaceReturnAgent && location.hash !== workspaceReturnAgent.backHref &&
    location.hash !== sessionHref(workspaceReturnAgent.machine, workspaceReturnAgent.session.id)) workspaceReturnAgent = null;
  const parts = routeParts(location.hash);
  if (view && here) kept.set(here.id, { ...view.keep?.(), scroll: screen.querySelector('.scroll')?.scrollTop });
  markEntry(parts);
  const was = kept.get(here.id);
  const workspace = workspaceRoute(parts);
  const workspacePath = workspace && workspaceHref(parts[1], parts[2], parts[3].slice(1));
  if (workspace && view?.workspacePath?.() === workspacePath) {
    view.restore(parts[4]);
    showBanner();
    return;
  }
  view?.leave?.();
  view = null;
  let lang = parts[0] === 'bots' || parts[0] === 'all-bots' ? botLang : 'en';
  if (workspace) {
    view = workspaceDetail(parts[1], parts[2], parts[3].slice(1), parts[4], acknowledgedWorkspace);
    lang = botLang;
  } else if (parts[0] === 's' && parts.length === 3) {
    view = conversation(parts[1], parts[2]);
  } else if (parts[0] === 'machines') view = machinesScreen();
  else if (parts[0] === 'bots' && parts.length === 3 && botTexts) {
    view = botsScreen(screen, botTexts, { machine: parts[1], bot: parts[2] });
    view.machines(state.machines);
  } else if ((parts[0] === 'all-bots' || parts[0] === 'bots') && botTexts) {
    view = botsOverview(screen, botTexts);
    view.machines(state.machines);
  } else if (parts[0] === 'settings') view = settingsScreen();
  else if (parts[0] === 'stats') view = statsScreen();
  else {
    // Any other address, `#/inbox` and `#/center` too: the Command center.
    view = parts[0] === 'spaces' && parts.length === 1 ? spacesScreen(was) : center(was);
    lang = botLang;
  }
  screen.setAttribute('lang', lang);
  showBanner();
  if (!view.focusReturn?.() && !firstRoute) screen.querySelector('h1')?.focus();
  firstRoute = false;
  const scroll = was?.scroll && screen.querySelector('.scroll');
  if (scroll) scroll.scrollTop = was.scroll;
}

// Where Back leads from the screen on `location`, and what it is called.
function origin(at = routeParts(globalThis.location?.hash)) {
  const href = globalThis.history?.state?.from || above(at) || '#/';
  const parts = routeParts(href);
  const name = { machines: ui('nav_machines'), stats: ui('nav_stats'), settings: ui('nav_settings') }[parts[0]];
  const label = workspaceRoute(parts) ? ui('workspace_back') : parts[0] === 'spaces' ? ui('back_to_spaces')
    : parts[0] === 's' ? ui('center_back_to', { name: sessionName(parts[1], parts[2]) })
      : ['bots', 'all-bots'].includes(parts[0]) ? (words || botTexts)?.['phone.bots.back'] : name ? ui('profiles_back_to', { name }) : ui('back_to_center');
  return { href, label };
}
const sessionName = (machine, id) => {
  const { session } = findSession(machine, id);
  return session ? sessionTitle(session) : ui('this_session');
};

// The session just closed from its conversation, by its `key`, until the next
// Command center: its card isn't opened again there. Its machine may still list it.
let justClosed = null;

// Leave this screen for the one it was opened from.
function goBack() {
  if (history.state?.from) history.back();
  else location.hash = origin().href;
}

function backLink({ href, label } = origin(), ...text) {
  return h('a', { class: text.length ? 'btn' : 'back', href, 'aria-label': text.length ? null : label, onclick: (event) => {
    if (event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey || !globalThis.history?.state?.from) return;
    event.preventDefault();
    history.back();
  } }, icon('back'), text);
}

function navbar(title) {
  return h('header', { class: 'navbar' }, backLink(), h('h1', { tabindex: '-1' }, title), h('span', { class: 'pad' }));
}

// Replace a region's children, keeping focus on the element with the same
// data-key when it is still there.
function refill(region, children) {
  const focused = document.activeElement?.closest?.('[data-key]');
  const keep = focused && region.contains(focused) ? focused.dataset.key : null;
  region.replaceChildren();
  append(region, children);
  if (keep) [...region.querySelectorAll('[data-key]')].find((el) => el.dataset.key === keep)?.focus();
}

// The arrows in a radiogroup of `.opt` buttons: move to the next one and choose it.
function radioKeys(event) {
  const radios = [...event.currentTarget.querySelectorAll('[role=radio]:not(:disabled)')];
  const at = radios.indexOf(document.activeElement);
  if (at < 0) return;
  const step = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[event.key];
  if (!step) return;
  event.preventDefault();
  const next = radios[(at + step + radios.length) % radios.length];
  next.focus();
  next.click();
}

function every(ms, fn) {
  const id = setInterval(fn, ms);
  return () => clearInterval(id);
}

// ---------------------------------------------------------------------------
// 1 · Spaces by machine and folder

// The group of a session state; idle and any other is open, ready for a message.
const GROUPS = new Map([['waiting', 'need'], ['error', 'error'], ['working', 'working']]);
export const groupOf = (sessionState) => GROUPS.get(sessionState) || 'open';

const sinceOf = (session) => (validTime(session.since) ? session.since : 0);
const sessionGroup = ({ machine, session }) => machine.status === 'unreachable' ? 'offline' : groupOf(session.state);
const sessionTitle = (session) => session.title?.trim() || basename(session.cwd) || ui('untitled_session');
const sessionCount = (n) => ui(n === 1 ? 'session_count_one' : 'session_count_many', { n });

// A state as one pill, always a word as well as a mark. A group with no word
// of its own (a bot's resting assignment) draws no pill.
const TAGS = { need: 'tag_need', error: 'tag_error', working: 'tag_working', offline: 'tag_offline', open: 'tag_open' };
export function stateTag(group) {
  if (!TAGS[group]) return null;
  return h('span', { class: `st ${group}` }, h('span', { 'aria-hidden': 'true', class: 'mk' }, stateMark(group)), ui(TAGS[group]));
}

// An uncertain write is not safe to repeat. Keep that outcome even across navigation.
let workspaceCreation = null;

export function spacesScreen(was) {
  const sections = sessionMenu('#/spaces');
  const sub = h('p', { class: 'session-summary', role: 'status' });
  const catalogNote = h('p', { class: 'session-summary', role: 'status', hidden: true });
  let catalog = null;
  let left = false;
  let creation;
  const createNote = h('p', { class: 'session-summary', id: 'spaces-create-status', role: 'status' });
  const createLabel = ui('workspace_create');
  const create = h('button', { class: 'iconbtn spaces-create', type: 'button', 'aria-haspopup': 'dialog',
    'aria-label': createLabel, title: createLabel, 'aria-describedby': 'spaces-create-status', onclick: () => {
      if (!workspaceCreationHost || workspaceCreation || creation?.body.isConnected) return;
      const from = location.hash;
      creation = workspaceCreationSheet(() => catalog, (result) => {
        if (result && !left && location.hash === from) {
          history.pushState(null, '', workspaceHref('saved', result.name, result.root));
          route(result);
        } else if (!left) {
          syncCreation();
        } else {
          view?.workspaceCreationChanged?.();
        }
      });
    },
  }, icon('plus'));
  function syncCreation() {
    create.disabled = !workspaceCreationHost || Boolean(workspaceCreation);
    const message = workspaceCreation || (!workspaceCreationHost ? 'workspace_create_offline' : null);
    const text = message ? ui(message) : '';
    if (createNote.textContent !== text) createNote.textContent = text;
    creation?.refresh();
  }
  const searchLabel = ui('search_spaces');
  const search = h('input', { type: 'search', 'aria-label': searchLabel, placeholder: searchLabel, autocomplete: 'off' });
  search.value = was?.search || '';
  const filters = h('div', { class: 'flt', role: 'group', 'aria-label': ui('filter_label'), hidden: true });
  const list = h('div', {});
  const heading = h('h1', { tabindex: '-1' }, ui('nav_spaces'));
  screen.replaceChildren(h('main', { class: 'session-page' },
    h('header', { class: 'topbar' },
      h('span', { class: 'session-brand' }, icon('mark'), 'Gentle Shell'),
      h('a', { class: 'pri', href: '#/machines', 'aria-label': ui('new_session') }, h('span', {}, icon('plus', 'm'), ui('new_session')))),
    h('div', { class: 'scroll session-scroll' },
      h('div', { class: 'session-hero' },
        h('p', { class: 'eyebrow' }, ui('spaces_kicker')),
        h('div', { class: 'spaces-heading' }, heading, create),
        sub, catalogNote, createNote),
      h('label', { class: 'session-search' }, magnifier(), search), filters, list),
    sections.nav));

  function draw() {
    sections.updateBadge();
    const listed = state.machines || [];
    const selected = listed.find((m) => m.id === state.filter);
    if (!selected) state.filter = null;
    const machines = selected ? [selected] : listed;
    const everything = listed.flatMap((machine) => (machine.sessions || []).map((session) => ({ machine, session })));
    const all = selected ? everything.filter((x) => x.machine === selected) : everything;

    filters.hidden = listed.length < 2;
    refill(filters, filterRow(listed, draw));
    const stale = isStale();
    all.sort((a, b) => sinceOf(b.session) - sinceOf(a.session));
    syncCreation();
    const query = search.value?.trim().toLowerCase() || '';
    const showCatalog = !selected || selected.host === true;
    const saved = showCatalog ? catalog?.workspaces || [] : [];
    const catalogStatus = showCatalog && (catalog ? catalog.notice : 'loading_spaces');
    const projects = spaceGroups(machines, all, saved, query);
    const n = projects.reduce((total, { folders }) => total + folders.length, 0);
    // Saved labels can share a root. Count each session once per machine, including filtered results.
    const sessions = projects.reduce((total, { folders }) =>
      total + new Set(folders.flatMap((folder) => folder.items.map(({ session }) => session.id))).size, 0);
    const unknown = !state.machines || machines.some((machine) => !sessionsKnown(machine, stale)) || (saved.length && !machines.some((machine) => machine.host === true));
    const text = [n || !catalogStatus ? ui(n === 1 ? 'space_count_one' : 'space_count_many', { n }) : null,
      sessions || !unknown ? sessionCount(sessions) : null].filter(Boolean).join(' · ');
    if (sub.textContent !== text) sub.textContent = text;
    const note = catalogStatus ? ui(catalogStatus) : '';
    catalogNote.hidden = !note;
    if (catalogNote.textContent !== note) catalogNote.textContent = note;

    refill(list, projects.length ? projects.map(({ machine, folders }) => {
      const labels = new Map();
      for (const { name } of folders) labels.set(name, (labels.get(name) || 0) + 1);
      return h('section', { class: 'space-machine' },
        h('h2', {}, icon(osIcon(machine?.os)), machine?.name || ui('host_spaces')),
        folders.map((folder) => spaceFolder(machine, folder, stale, labels.get(folder.name) > 1)));
    }) : !state.machines ? h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), ui('loading_sessions'))
      : catalogStatus ? null : !listed.length ? noMachines()
      : h('p', { class: 'session-empty' }, ui(query ? 'no_matching_spaces' : 'no_spaces')));
  }
  search.addEventListener('input', draw);
  draw();
  readWorkspaces().then((result) => {
    if (left) return;
    catalog = result;
    draw();
  });
  const stopTick = every(30000, draw);
  return { machines: draw, workspaceCreationChanged: syncCreation, keep: () => ({ search: search.value }),
    leave() { left = true; creation?.close(); stopTick(); } };
}

function workspaceCreationSheet(catalog, changed) {
  // Without the desktop app there is no focused folder for a name alone.
  const folderOnly = () => catalog()?.owner === 'server';
  const inputLabel = ui('workspace_create_name');
  const input = h('input', { type: 'text', autocomplete: 'off', 'aria-label': inputLabel,
    'aria-describedby': 'workspace-create-context', oninput: () => { failure.textContent = ''; refresh(); } });
  const submit = h('button', { class: 'btn primary', type: 'submit' }, ui('workspace_create_submit'));
  const browseButton = h('button', { class: 'btn sec', type: 'button', onclick: () => browse('') }, icon('folder'), ui('workspace_create_browse'));
  const form = h('form', { class: 'gform', onsubmit: (event) => {
    event.preventDefault();
    const problem = nameProblem();
    if (problem) return showFailure(problem);
    return create({ name: input.value.trim() });
  } }, h('label', { class: 'field' }, h('span', { class: 'flabel' }, inputLabel), input),
    h('p', { class: 'session-summary', id: 'workspace-create-context' }, ui('workspace_create_context')), submit, browseButton);

  const heading = h('h3', { class: 'eyebrow', tabindex: '-1' });
  const folderPath = h('bdi', { class: 'workspace-browser-path' });
  const folderStatus = h('p', { class: 'session-summary', role: 'status' });
  const folders = h('ul', { class: 'opts', 'aria-label': ui('workspace_create_browse') });
  const up = h('button', { class: 'btn sec small', type: 'button', onclick: () => {
    const parent = parentPath(listing?.path);
    if (parent) return browse(parent);
  } }, icon('up'), ui('workspace_folder_up'));
  const retry = h('button', { class: 'btn sec small', type: 'button', onclick: () => browse(target) }, ui('workspace_folder_retry'));
  const useFolder = h('button', { class: 'btn primary', type: 'button', onclick: () => {
    if (listing && source === workspaceCreationHost?.id) return create({ root: listing.path });
  } }, ui('workspace_folder_use'));
  const nameBack = h('button', { class: 'btn sec small', type: 'button', onclick: () => {
    ++browseId;
    source = listing = null;
    reading = false;
    failure.textContent = '';
    pane.replaceChildren(form);
    refresh();
    input.focus();
  } }, icon('back'), ui('workspace_folder_back'));
  const browser = h('div', { class: 'workspace-browser' }, nameBack, heading,
    h('p', { class: 'session-summary' }, ui('workspace_folder_context')),
    h('div', { class: 'workspace-browser-location' }, folderPath, up),
    folderStatus, folders, retry);
  const pane = h('div', {}, form);
  const failure = h('p', { class: 'err', role: 'alert' });
  const status = h('p', { class: 'session-summary', role: 'status', hidden: true });
  const footer = h('div', { class: 'foot', hidden: true }, failure, status, useFolder);
  const sheet = openSheet(ui('workspace_create'), pane, { footer, closeLabel: ui('workspace_dismiss') });
  let source = null;
  let target = '';
  let listing = null;
  let browseId = 0;
  let reading = false;
  let readFailed = false;
  refresh();
  if (!pane.contains(browser)) input.focus();

  function nameProblem() {
    const name = input.value.trim();
    if (!name || /\p{Cc}/u.test(name)) return 'workspace_create_invalid_name';
    // Match Desktop's eq_ignore_ascii_case, rather than folding Unicode names.
    const fold = (value) => value.replace(/[A-Z]/g, (letter) => letter.toLowerCase());
    return (catalog()?.workspaces || []).some((row) => fold(row.name) === fold(name)) ? 'workspace_create_duplicate' : null;
  }

  function showFailure(message) {
    const text = ui(message);
    if (failure.textContent !== text) failure.textContent = text;
    footer.hidden = false;
  }

  function refresh() {
    if (!sheet.body.isConnected) return;
    const host = workspaceCreationHost;
    const locked = Boolean(workspaceCreation);
    nameBack.hidden = folderOnly();
    if (folderOnly() && host && !locked && !pane.contains(browser)) {
      browse('');
      return;
    }
    if (source && source !== host?.id) {
      // Don't offer a folder from before a disconnect or host change.
      ++browseId;
      source = listing = null;
      reading = readFailed = false;
      folders.replaceChildren();
    }
    const browsing = pane.contains(browser);
    input.disabled = nameBack.disabled = locked;
    const problem = nameProblem();
    submit.disabled = !host || locked || Boolean(problem);
    browseButton.disabled = !host || locked;
    for (const row of folders.querySelectorAll('button')) row.disabled = !host || locked;
    up.disabled = !host || locked || !parentPath(listing?.path);
    retry.hidden = !readFailed && Boolean(source);
    retry.disabled = !host || locked;
    useFolder.hidden = !browsing;
    useFolder.disabled = !host || locked || !listing;
    folderPath.textContent = listing?.path || target;
    const message = reading ? ui('workspace_folder_loading') : readFailed ? ui('workspace_folder_failed')
      : listing && !folders.children.length ? ui('workspace_folder_empty') : '';
    if (folderStatus.textContent !== message) folderStatus.textContent = message;
    const note = workspaceCreation === 'workspace_creating' ? workspaceCreation : !host ? 'workspace_create_offline' : null;
    const text = note ? ui(note) : '';
    if (status.textContent !== text) status.textContent = text;
    status.hidden = !text;
    footer.hidden = !browsing && !text && !failure.textContent;
    if (problem === 'workspace_create_duplicate' && !locked && !browsing) showFailure(problem);
  }

  async function browse(path) {
    const host = workspaceCreationHost;
    if (!host || workspaceCreation || !sheet.body.isConnected) return;
    const id = ++browseId;
    source = host.id;
    target = path;
    listing = null;
    reading = true;
    readFailed = false;
    failure.textContent = '';
    if (!pane.contains(browser)) pane.replaceChildren(browser);
    heading.textContent = ui('workspace_folder_host', { machine: host.name });
    heading.focus();
    folders.replaceChildren();
    refresh();
    try {
      const data = await request(`api/browse?machine=${encodeURIComponent(host.id)}&path=${encodeURIComponent(path)}`);
      if (id !== browseId || !sheet.body.isConnected) return;
      if (typeof data?.path !== 'string' || !data.path.trim() || !Array.isArray(data.entries)) throw new Error();
      listing = data;
      const dirs = data.entries.filter((entry) => entry?.dir === true && typeof entry.name === 'string' && entry.name)
        .sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: 'base' }));
      append(folders, dirs.map(({ name }) => h('li', {}, h('button', { class: 'opt compact', type: 'button',
        onclick: () => browse(joinPath(data.path, name)),
      }, h('span', { class: 'oi' }, icon('folder')), h('span', { class: 'ol' }, h('b', {}, name)), icon('chev', 'go')))));
    } catch {
      if (id !== browseId || !sheet.body.isConnected) return;
      readFailed = true;
    }
    reading = false;
    refresh();
  }

  async function create(body) {
    if (!sheet.body.isConnected || !workspaceCreationHost || workspaceCreation) return;
    workspaceCreation = 'workspace_creating';
    failure.textContent = '';
    changed();
    let result;
    try {
      const data = await request('api/workspaces/create', body);
      if (typeof data?.name !== 'string' || !data.name.trim() || typeof data.root !== 'string' || !data.root.trim()) throw new Error();
      result = { name: data.name, root: data.root };
    } catch (error) {
      const message = [400, 422].includes(error.status) ? folderOnly() ? 'workspace_folder_invalid' : 'workspace_create_invalid'
        : error.status === 409 ? 'workspace_create_conflict'
          : ownCatalogFailed(error) ? 'workspace_save_failed'
            : [401, 403, 404, 405, 501, 503].includes(error.status) ? 'workspace_create_unavailable' : 'workspace_create_unknown';
      workspaceCreation = message === 'workspace_create_unknown' ? message : null;
      showFailure(message);
      changed();
      return;
    }
    workspaceCreation = null;
    sheet.close();
    changed(result);
  }

  return { ...sheet, refresh };
}

const SPACE_COLORS = new Set(['accent', 'info', 'teal', 'success', 'champagne', 'warning', 'danger', 'purple']);
// The folder sessions of a saved workspace report: its root may be a symlink.
const workspaceCwd = (row) => typeof row?.cwd === 'string' ? row.cwd : row?.root;
// Keep in sync with `OWN_UNAVAILABLE` in `src/web/workspaces.rs`.
const OWN_CATALOG_FAILED = 'the server keeps the workspaces here and could not read or save them';
// The host's own workspaces failed: it has no Desktop to check.
const ownCatalogFailed = (error) => error.status === 503 && error.message === OWN_CATALOG_FAILED;
async function readWorkspaces() {
  const data = await request('api/workspaces').catch((error) => (ownCatalogFailed(error) ? { owner: 'server' } : null));
  if (!Array.isArray(data?.workspaces)) return { workspaces: [], notice: 'spaces_unavailable', owner: data?.owner };
  const workspaces = data.workspaces.filter((row) => typeof row?.root === 'string' && row.root.trim() &&
    typeof row.name === 'string' && row.name.trim() && SPACE_COLORS.has(row.color));
  const notice = workspaces.length === data.workspaces.length ? null : workspaces.length ? 'spaces_partial' : 'spaces_unavailable';
  return { workspaces, notice, owner: data.owner };
}

// A connected machine can have an empty placeholder before its first list.
// Older servers don't mark readiness, but a nonempty live list is evidence.
const sessionsKnown = (machine, stale) => !stale && machine?.status === 'connected' && Array.isArray(machine.sessions) &&
  (machine.sessionsKnown === true || (machine.sessionsKnown === undefined && machine.sessions.length > 0));

function spaceGroups(machines, sessions, saved, query) {
  const host = machines.find((machine) => machine.host === true) || null;
  const perMachine = new Map(machines.map((machine) => [machine, new Map()]));
  if (saved.length && !host) perMachine.set(null, new Map());
  const savedPerRoot = new Map();
  for (const row of saved) savedPerRoot.set(workspaceCwd(row), (savedPerRoot.get(workspaceCwd(row)) || 0) + 1);
  // Only exact working directories belong to a saved row. Descendants can
  // already be workspaces of their own, and another machine can share a path.
  for (const item of sessions) {
    const folders = perMachine.get(item.machine);
    const root = item.session.cwd || '';
    if (!folders.has(root)) folders.set(root, { root, name: basename(root) || ui('no_session_folder'), items: [] });
    folders.get(root).items.push(item);
  }
  const matches = (text) => text?.toLowerCase().includes(query);
  return [...perMachine].flatMap(([machine, byRoot]) => {
    const folders = machine === host ? saved.map((row) => ({
      root: row.root, name: row.name, color: row.color, items: byRoot.get(workspaceCwd(row))?.items || [],
      shared: savedPerRoot.get(workspaceCwd(row)) > 1,
    })) : [];
    for (const folder of byRoot.values()) {
      if (machine !== host || !savedPerRoot.has(folder.root)) folders.push(folder);
    }
    const visible = folders.flatMap((folder) => {
      if (!query || matches(folder.name) || matches(folder.root)) return [folder];
      const items = folder.items.filter(({ session }) => matches(sessionTitle(session)));
      return items.length ? [{ ...folder, items }] : [];
    });
    return visible.length ? [{ machine, folders: visible }] : [];
  });
}

// The root marker keeps even a session without a reported cwd addressable.
function workspaceHref(kind, id, root, session) {
  return `#/spaces/${kind}/${encodeURIComponent(id)}/@${encodeURIComponent(root)}${session ? `/${encodeURIComponent(session)}` : ''}`;
}

function spaceFolder(machine, { root, name, color, items, shared }, stale, duplicate) {
  const n = items.length;
  const known = n > 0 || sessionsKnown(machine, stale);
  const label = !known ? ui('space_sessions_unknown') : shared
    ? ui(n === 1 ? 'folder_session_count_one' : 'folder_session_count_many', { n }) : sessionCount(n);
  const href = color ? workspaceHref('saved', name, root) : workspaceHref('folder', machine.id, root);
  return h('a', { class: 'space-row', href, 'data-key': href },
    h('span', { class: 'project-icon', 'data-color': color, 'aria-hidden': 'true' },
      name.match(/[\p{L}\p{N}]/u)?.[0].toUpperCase() || '·'),
    h('span', { class: 'session-copy' }, h('strong', { title: root || null }, name),
      (shared || duplicate) && root && h('small', { class: 'space-path' }, root)),
    h('span', { class: 'space-count', role: 'img', 'aria-label': label, title: label }, known ? n : '—'),
    icon('chev', 'm'));
}

// Open acknowledgements can arrive before the machine feed. Keep them across
// a trip to the conversation, but let the feed take over as soon as it knows one.
const pendingWorkspaceAgents = new Map();
// Every session the feed has listed, even if it is gone by now: an id is never reused.
const listedAgents = new Set();
const workspaceAgentKey = (machine, session) => JSON.stringify([machine, session]);

// Keep the last row opened in a conversation for restorative Back. A complete
// feed can invalidate it even while the workspace is unmounted.
let workspaceReturnAgent = null;
const workspaceAgentSummary = ({ id, title, cwd, state, since }) => ({ id, title, cwd, state, since });

function refreshWorkspaceReturnAgent() {
  const agent = workspaceReturnAgent;
  if (!agent) return;
  const { machine, session } = findSession(agent.machine, agent.session.id);
  if (session && (session.cwd || '') === (agent.session.cwd || '')) agent.session = workspaceAgentSummary(session);
  else if (session || sessionsKnown(machine, false)) workspaceReturnAgent = null;
}

// Keep the existing local labels across the workspace UI change.
const workspaceLabelKey = (machine, session) => `gentle-shell-tab:${workspaceAgentKey(machine, session)}`;

function workspaceAgentLabel(machine, session) {
  try {
    return globalThis.localStorage?.getItem(workspaceLabelKey(machine, session)) || '';
  } catch {
    return '';
  }
}

function workspaceDetail(kind, id, root, requested, acknowledgedWorkspace) {
  const saved = kind === 'saved';
  const href = (session) => workspaceHref(kind, id, root, session);
  const folderName = basename(root) || ui('no_session_folder');
  const findMachine = () => state.machines?.find((m) => saved ? m.host === true : m.id === id);
  let catalog = null;
  let left = false;
  let seenFolder = false;
  let opening = false;
  let renaming = false;
  let renameUnknown = false;
  let renderedRows = new Map();
  let statusSignature = '';
  let focusRequested = requested;
  let rememberedMachine;
  const remembered = new Map();
  let agents = new Map();
  let menu = null;
  let closing = null;
  const stopRequested = new Set();
  const sections = sessionMenu('#/spaces');
  const title = h('h1', { tabindex: '-1' });
  const note = h('p', { class: 'session-summary workspace-notice', role: 'status', hidden: true });
  const error = h('p', { class: 'err workspace-notice', role: 'alert' });
  const status = h('p', { class: 'session-summary workspace-status', role: 'status', hidden: true });
  const list = h('ul', { class: 'workspace-agents', role: 'list', 'aria-label': ui('workspace_agents') });
  const add = menuButton('workspace_add_agent', 'plus', showPicker, 'workspace-add', true);
  const groupSurface = h('div', { class: 'workspace-agent-group' }, list, add);
  const options = menuButton('workspace_options', 'more', (opener) => showMenu(opener, canRename, [
    { text: ui('workspace_rename'), action: renameForm },
  ]));
  const detail = h('main', { class: 'workspace-detail' },
    h('header', { class: 'navbar' }, backLink(), title, options),
    note, error, h('div', { class: 'scroll workspace-body' }, status, groupSurface), sections.nav);
  screen.replaceChildren(detail);

  const savedRow = () => saved && catalog?.workspaces.find((row) => row.root === root && row.name === id);
  const cwd = () => workspaceCwd(savedRow()) ?? root;
  // Only the just-created view can use the acknowledgement while it lacks a complete catalog.
  const confirmedRow = () => saved && acknowledgedWorkspace?.name === id && acknowledgedWorkspace.root === root ? acknowledgedWorkspace : null;
  const online = (m) => !isStale() && m?.status === 'connected';
  const canRename = () => online(findMachine()) && savedRow() && !renaming && !renameUnknown;
  const canAdd = (m) => root && online(m) && (saved ? savedRow() || confirmedRow()
    : seenFolder || (m.host === true && catalog?.workspaces.filter((row) => row.root === root).length > 1));
  const label = (machine, session) => workspaceAgentLabel(machine, session.id) || sessionTitle(session);

  function sameTarget(target) {
    if (left || findMachine()?.id !== target.machine || !agents.has(target.session.id)) return false;
    const parts = routeParts(location.hash);
    return workspaceRoute(parts) && href(requested) === workspaceHref(parts[1], parts[2], parts[3].slice(1), parts[4]);
  }

  function canStop(target) {
    const { machine, session } = findSession(target.machine, target.session.id);
    return sameTarget(target) && online(machine) && session && (session.cwd || '') === cwd();
  }

  function focusReturn() {
    if (!focusRequested) return false;
    const link = [...list.querySelectorAll('.workspace-agent')].find((row) => row.getAttribute('aria-current') === 'true');
    if (!link) return false;
    focusRequested = null;
    link.focus();
    return true;
  }

  function draw(restoreFocus = true) {
    sections.updateBadge();
    const stale = isStale();
    const machine = findMachine();
    const row = savedRow();
    const confirmed = row || confirmedRow();
    const available = Boolean(machine && (!saved || confirmed));
    const known = sessionsKnown(machine, stale);
    const reported = available ? machine.sessions || [] : [];

    // An incomplete feed cannot establish removal, but a reported change of
    // directory can. Only the same machine's observed rows can be remembered.
    if (known || rememberedMachine !== machine?.id) remembered.clear();
    rememberedMachine = machine?.id;
    for (const session of reported) {
      if ((session.cwd || '') === cwd()) remembered.set(session.id, session);
      else remembered.delete(session.id);
    }
    if (!saved && remembered.size) seenFolder = true;
    if (available && workspaceReturnAgent?.backHref === href(requested)) {
      const agent = workspaceReturnAgent;
      workspaceReturnAgent = null;
      if (agent.machine === machine.id && !known && !reported.some((session) => session.id === requested)) {
        remembered.set(agent.session.id, agent.session);
      }
    }
    agents = new Map(available ? remembered : []);
    if (available) {
      for (const agent of pendingWorkspaceAgents.values()) {
        if (agent.machine === machine.id && agent.root === root) agents.set(agent.session.id, agent.session);
      }
      if (requested && !agents.has(requested) && (known || reported.some((session) => session.id === requested))) {
        if (location.hash === href(requested)) moveEntry(href());
        requested = focusRequested = null;
      }
    }

    const name = saved ? row?.name || id : folderName;
    if (title.textContent !== name) title.textContent = name;
    title.title = root ? `${name} · ${root}` : name;
    document.title = `${name} · Gentle Shell`;
    options.hidden = !row || machine?.host !== true;
    options.disabled = !canRename();
    add.hidden = !available || !root;
    add.disabled = opening || !canAdd(machine);

    const notice = saved || machine?.host === true ? catalog?.notice : null;
    note.hidden = !notice || !available;
    if (notice && note.textContent !== ui(notice)) note.textContent = ui(notice);
    const loadingCatalog = saved && !confirmed && !catalog;
    const loading = loadingCatalog || (!state.machines && !stale);
    const message = loading ? (loadingCatalog ? 'loading_spaces' : 'loading_sessions')
      : !available ? 'workspace_unavailable'
        : !known ? (agents.size ? 'workspace_agents_partial' : 'workspace_agents_unavailable')
          : !agents.size ? 'workspace_empty' : null;
    status.hidden = !message;
    const statusText = message ? ui(message) : '';
    const statusDetail = !available && !loading && notice ? ui(notice) : '';
    const statusKey = JSON.stringify([statusText, statusDetail, loading]);
    if (statusSignature !== statusKey) {
      statusSignature = statusKey;
      status.className = loading ? 'loading workspace-status' : 'session-summary workspace-status';
      status.replaceChildren();
      append(status, [loading && icon('spin', 'spin'), statusText, statusDetail && h('small', {}, statusDetail)]);
    }

    const rows = new Map();
    for (const session of [...agents.values()].sort((a, b) => sinceOf(b) - sinceOf(a))) {
      const key = workspaceAgentKey(machine.id, session.id);
      const group = stale ? 'offline' : sessionGroup({ machine, session });
      const row = { name: label(machine.id, session), group, pending: pendingWorkspaceAgents.has(key), stopping: stopRequested.has(key) };
      const signature = JSON.stringify([requested === session.id, row]);
      const previous = renderedRows.get(key);
      rows.set(key, previous?.signature === signature ? previous : { signature, node: agentRow(machine.id, { session, ...row }) });
    }

    // Menus and sheets hold the actual opener, so unrelated updates must not detach it.
    const focused = document.activeElement;
    const focusKey = list.contains(focused) && focused.getAttribute('data-key');
    for (const [key, previous] of renderedRows) {
      if (rows.get(key) !== previous) previous.node.remove();
    }
    let index = 0;
    for (const { node } of rows.values()) {
      const before = list.children[index++] || null;
      if (node !== before) list.insertBefore(node, before);
    }
    list.hidden = !rows.size;
    groupSurface.hidden = list.hidden && add.hidden;
    renderedRows = rows;
    if (focusKey && (document.activeElement !== focused || !focused.isConnected)) {
      [...list.querySelectorAll('[data-key]')].find((el) => el.getAttribute('data-key') === focusKey)?.focus();
    }
    if (restoreFocus) focusReturn();
    if (menu && (!menu.opener.isConnected || menu.opener.hidden || !menu.valid())) menu.close();
    if (closing && (!closing.sheet.body.isConnected || !canStop(closing.target))) {
      if (closing.sheet.body.isConnected) closing.sheet.close();
      closing = null;
    }
  }

  function agentRow(machine, { session, name, group, pending, stopping }) {
    const target = { machine, session };
    const conversationUrl = sessionHref(machine, session.id);
    const descriptionId = `agent-status-${encodeURIComponent(session.id)}`;
    return h('li', { class: 'workspace-agent-row' },
      h('a', { class: 'workspace-agent', href: conversationUrl, 'data-key': `open:${session.id}`,
        'aria-current': requested === session.id ? 'true' : null, 'aria-label': ui('workspace_open_agent', { name }),
        'aria-describedby': descriptionId,
        onclick: (event) => {
          if (event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey || !event.currentTarget.isConnected || !sameTarget(target)) return;
          event.preventDefault();
          const backHref = href(session.id);
          workspaceReturnAgent = { backHref, machine, session: workspaceAgentSummary(agents.get(session.id)) };
          moveEntry(backHref);
          history.pushState(null, '', conversationUrl);
          route();
        },
      }, h('span', { class: 'agent-tile', 'aria-hidden': 'true' }, icon('bot')),
      h('span', { class: 'session-copy' }, h('strong', { class: 'agent-name' }, name),
        h('span', { class: 'agent-status', id: descriptionId },
          pending ? h('small', {}, ui('workspace_agent_pending')) : stateTag(group),
          stopping && h('small', { role: 'status' }, ui('workspace_stop_requested')))),
      icon('chev', 'm agent-open')),
      menuButton('workspace_agent_actions', 'more', (opener) => showAgentMenu(opener, target), 'iconbtn', false, { name, key: session.id }));
  }

  function menuButton(name, glyph, show, className = 'iconbtn', text = false, vars) {
    const label = ui(name, vars);
    const control = h('button', { class: className, type: 'button', 'aria-label': label, title: label,
      'data-key': vars ? `${name}:${vars.key}` : name, 'aria-haspopup': 'menu', 'aria-expanded': 'false',
      onclick: () => show(control),
      onkeydown: (event) => {
        if (event.key !== 'ArrowDown') return;
        event.preventDefault();
        if (menu?.opener !== control) show(control);
      },
    }, icon(glyph), text && label);
    return control;
  }

  function showMenu(opener, valid, choices) {
    if (menu?.opener === opener) {
      menu.close();
      return;
    }
    menu?.close(false);
    if (!opener.isConnected || opener.disabled || !valid()) return;
    const popup = h('div', { id: 'workspace-menu', class: 'workspace-menu', role: 'menu', 'aria-label': opener.getAttribute('aria-label') });
    const rows = choices.map(({ text, action, note, danger, glyph }) => h('button', {
      type: 'button', role: 'menuitem', tabindex: '-1', 'aria-disabled': !action ? 'true' : null,
      class: glyph ? 'workspace-picker-item' : danger ? 'workspace-danger' : null, onclick: () => {
        if (!action || !popup.isConnected || !valid()) return;
        close();
        return action();
      },
    }, glyph && icon(glyph), h('span', {}, text, note && h('small', {}, note))));
    const place = () => {
      const anchor = opener.getBoundingClientRect();
      const bounds = detail.getBoundingClientRect();
      const gap = 6;
      const left = bounds.left + gap;
      const right = bounds.right - gap;
      const top = bounds.top + gap;
      const bottom = bounds.bottom - gap;
      popup.style.maxWidth = `${Math.max(0, right - left)}px`;
      popup.style.maxHeight = '';
      const rect = popup.getBoundingClientRect();
      const below = bottom - anchor.bottom - gap;
      const above = anchor.top - top - gap;
      const flip = rect.height > below && above > below;
      popup.style.maxHeight = `${Math.max(0, flip ? above : below)}px`;
      popup.style.left = `${Math.max(left, Math.min(anchor.left, right - rect.width))}px`;
      popup.style.top = flip ? '' : `${anchor.bottom + gap}px`;
      popup.style.bottom = flip ? `${window.innerHeight - anchor.top + gap}px` : '';
    };
    const outside = (event) => {
      if (!popup.contains(event.target) && !opener.contains(event.target)) close(event.type !== 'focusin');
    };
    const scrolled = (event) => {
      if (!popup.contains(event.target)) close(false);
    };
    function close(restore = true) {
      popup.remove();
      menu = null;
      opener.setAttribute('aria-expanded', 'false');
      opener.removeAttribute('aria-controls');
      document.removeEventListener('pointerdown', outside);
      document.removeEventListener('focusin', outside);
      document.removeEventListener('scroll', scrolled, true);
      window.removeEventListener('resize', place);
      if (restore && opener.isConnected && !opener.disabled && !opener.hidden) opener.focus({ preventScroll: true });
    }
    popup.addEventListener('keydown', (event) => {
      if (event.key === 'Escape' || event.key === 'Tab') {
        if (event.key === 'Escape') event.preventDefault();
        close();
        return;
      }
      const at = rows.indexOf(document.activeElement);
      const next = { ArrowDown: (at + 1) % rows.length, ArrowUp: (at + rows.length - 1) % rows.length,
        Home: 0, End: rows.length - 1 }[event.key];
      if (typeof next !== 'number') return;
      event.preventDefault();
      rows[next].focus();
    });
    menu = { opener, valid, close };
    append(popup, rows);
    detail.append(popup);
    opener.setAttribute('aria-expanded', 'true');
    opener.setAttribute('aria-controls', popup.getAttribute('id'));
    document.addEventListener('pointerdown', outside);
    document.addEventListener('focusin', outside);
    document.addEventListener('scroll', scrolled, true);
    window.addEventListener('resize', place);
    place();
    rows[0].focus();
  }

  function showPicker(opener) {
    showMenu(opener, () => !opening && canAdd(findMachine()), [
      { text: ui('workspace_picker_agent'), glyph: 'bot', action: addAgent },
      { text: ui('workspace_picker_terminal'), glyph: 'square-terminal', note: ui('workspace_terminal_unavailable') },
    ]);
  }

  async function addAgent() {
    const machine = findMachine();
    if (left || opening || !canAdd(machine)) return;
    opening = true;
    error.textContent = '';
    draw();
    try {
      const data = await request('api/open', { machine: machine.id, cwd: root });
      if (typeof data?.session !== 'string' || !data.session) throw new Error();
      // The feed can beat this response too; don't shadow its row, nor bring back one it removed.
      const agent = workspaceAgentKey(machine.id, data.session);
      if (!listedAgents.has(agent)) pendingWorkspaceAgents.set(agent,
        { machine: machine.id, root, session: { id: data.session, title: ui('workspace_new_agent'), cwd: root } });
      if (left || findMachine()?.id !== machine.id) return;
      history.pushState(null, '', href(data.session));
      route();
    } catch {
      if (!left) error.textContent = ui('workspace_add_failed');
    } finally {
      opening = false;
      if (!left) draw();
    }
  }

  function showAgentMenu(opener, target) {
    const identifiable = Boolean(canStop(target));
    const canAsk = () => canStop(target) && !stopRequested.has(workspaceAgentKey(target.machine, target.session.id));
    showMenu(opener, () => sameTarget(target) && identifiable === Boolean(canStop(target)), [
      { text: ui('workspace_rename_agent'), action: () => renameAgent(target) },
      { text: ui('workspace_stop_agent'), danger: true, action: canAsk() ? () => stopAgent(target, canAsk) : null },
    ]);
  }

  function renameAgent(target) {
    const inputLabel = ui('workspace_agent_label');
    const input = h('input', { type: 'text', autocomplete: 'off', 'aria-label': inputLabel });
    input.value = label(target.machine, target.session);
    const save = h('button', { class: 'btn primary', type: 'submit' }, ui('workspace_save'));
    const failure = h('p', { class: 'err', role: 'alert' });
    const sheet = openSheet(ui('workspace_rename_agent'), h('form', { class: 'gform', onsubmit: submit },
      h('p', { class: 'session-summary' }, ui('workspace_agent_label_scope')),
      h('label', { class: 'field' }, h('span', { class: 'flabel' }, inputLabel), input), failure, save),
      { closeLabel: ui('workspace_dismiss') });
    input.focus();

    function submit(event) {
      event.preventDefault();
      if (!sheet.body.isConnected || !sameTarget(target)) return;
      const name = input.value.trim();
      const storageKey = workspaceLabelKey(target.machine, target.session.id);
      try {
        if (name) globalThis.localStorage.setItem(storageKey, name);
        else globalThis.localStorage.removeItem(storageKey);
      } catch {
        failure.textContent = ui('workspace_agent_label_failed');
        return;
      }
      sheet.close();
      draw();
    }
  }

  function stopAgent(target, canAsk) {
    if (!canAsk()) return;
    const { machine, session } = findSession(target.machine, target.session.id);
    const agentKey = workspaceAgentKey(target.machine, target.session.id);
    const sheet = confirmSessionClose(machine, label(target.machine, session), async () => {
      if (!canAsk()) return;
      stopRequested.add(agentKey);
      try {
        const response = await request('api/close', { machine: target.machine, session: target.session.id });
        if (response?.ok !== true) throw new Error();
      } catch {
        stopRequested.delete(agentKey);
        throw new Error(ui('workspace_stop_failed'));
      }
      sheet.close();
      if (!left) draw();
    }, ui('workspace_dismiss'));
    closing = { sheet, target };
  }

  function renameForm() {
    if (!canRename()) return;
    const inputLabel = ui('workspace_new_name');
    const input = h('input', { type: 'text', autocomplete: 'off', 'aria-label': inputLabel });
    input.value = id;
    const save = h('button', { class: 'btn primary', type: 'submit' }, ui('workspace_save'));
    const failure = h('p', { class: 'err', role: 'alert' });
    const sheet = openSheet(ui('workspace_rename'), h('form', { class: 'gform', onsubmit: submit },
      h('label', { class: 'field' }, h('span', { class: 'flabel' }, inputLabel), input), failure, save), { closeLabel: ui('workspace_dismiss') });
    input.focus();

    async function submit(event) {
      event.preventDefault();
      if (left || renaming || renameUnknown || !sheet.body.isConnected) return;
      const row = savedRow();
      const newName = input.value.trim();
      if (!newName) {
        failure.textContent = ui('workspace_rename_invalid');
        return;
      }
      if (!row || !online(findMachine())) {
        failure.textContent = ui('workspace_rename_unavailable');
        return;
      }
      if (newName === row.name) {
        sheet.close();
        return;
      }
      renaming = save.disabled = input.disabled = true;
      failure.textContent = '';
      error.textContent = '';
      options.disabled = true;
      try {
        const answer = await request('api/workspaces/rename', { name: row.name, root: row.root, newName });
        if (answer?.ok !== true) throw new Error();
        if (left) return;
        const refreshed = await readWorkspaces();
        if (left) return;
        // The rename was confirmed; a failed read must not discard its row or deep link.
        catalog = refreshed.notice === 'spaces_unavailable' ? {
          ...refreshed, owner: catalog.owner,
          workspaces: catalog.workspaces.map((known) => known === row ? { ...row, name: newName } : known),
        } : refreshed;
        id = newName;
        moveEntry(href(requested));
        if (sheet.body.isConnected) sheet.close();
      } catch (err) {
        if (left) return;
        const status = err.status;
        const message = [400, 422].includes(status) ? 'workspace_rename_invalid'
          : status === 409 ? 'workspace_rename_conflict'
            : ownCatalogFailed(err) ? 'workspace_save_failed'
              : [404, 405, 501, 503].includes(status) ? 'workspace_rename_unavailable' : 'workspace_rename_unknown';
        renameUnknown = message === 'workspace_rename_unknown';
        failure.textContent = ui(message);
        if (!sheet.body.isConnected || renameUnknown) error.textContent = ui(message);
      } finally {
        renaming = false;
        save.disabled = input.disabled = renameUnknown;
        if (!left) draw();
      }
    }
  }

  draw(false);
  // An inferred remote folder has no entries in the host's catalog.
  const machine = findMachine();
  if (saved || !machine || machine.host === true) readWorkspaces().then((result) => {
    if (left) return;
    catalog = result;
    if (!result.notice || savedRow()) acknowledgedWorkspace = null;
    draw();
  });
  return {
    workspacePath: () => href(),
    focusReturn,
    restore(session) {
      if (requested === session) return;
      menu?.close(false);
      if (closing?.sheet.body.isConnected) closing.sheet.close();
      closing = null;
      requested = focusRequested = session;
      draw();
    },
    machines: () => draw(),
    leave() {
      left = true;
      menu?.close(false);
      sheetOpen?.();
      document.title = 'Gentle Shell';
    },
  };
}

const noMachines = () => h('div', { class: 'empty' }, h('span', { class: 'tile' }, icon('server')),
  h('h2', {}, ui('no_machines_yet')), h('p', {}, ui('add_machines_hint')));

// The machine filter of the session views: all, and each machine.
const filterRow = (listed, draw) => [
  filterButton(null, ui('filter_all'), null, draw),
  ...listed.map((m) => filterButton(m.id, m.status === 'unreachable' ? `${m.name} · ${ui('group_offline')}` : m.name, m.status === 'unreachable' ? 'off' : 'on', draw)),
];

// One machine of the filter, or all (`id` null).
function filterButton(id, label, link, draw) {
  return h('button', {
    class: 'fb', type: 'button', 'aria-pressed': String(state.filter === id), 'data-key': `filter-${id ?? 'all'}`,
    onclick: () => {
      state.filter = id;
      draw();
    },
  }, h('span', { class: link === 'off' ? 'off' : '' }, link === 'on' ? h('i', { class: 'dot' }) : link === 'off' ? icon('off', 'm') : null, label));
}

function sectionLink(href, glyph, label, attrs, badge) {
  return h('a', { class: 'tab', href, ...attrs }, h('span', { class: 'tab-icon' }, icon(glyph), badge),
    h('span', { class: 'tab-label' }, label));
}

// The sections, the one at `current` marked; the Command center counts who
// needs you.
function sessionMenu(current) {
  const badge = h('span', { class: 'ct', 'aria-hidden': 'true', hidden: true });
  const label = ui('center_title');
  const command = sectionLink('#/', 'grid', ui('nav_center'), { 'aria-label': label, 'aria-current': current === '#/' ? 'page' : null }, badge);
  const nav = h('nav', { class: 'seg session-menu', 'aria-label': ui('sections') }, command,
    sectionLink('#/spaces', 'folder', ui('nav_spaces'), { 'aria-current': current === '#/spaces' ? 'page' : null }), sectionLinks(botTexts));
  return { nav, updateBadge() {
    const need = (state.machines || []).reduce((n, machine) => n + (machine.sessions || []).filter((session) => session.center?.state === 'needs_you').length, 0);
    badge.hidden = need === 0;
    badge.textContent = String(need);
    command.setAttribute('aria-label', need ? `${label}, ${ui(need === 1 ? 'need_one' : 'need_many', { n: need })}` : label);
  } };
}

// The sections after Spaces; Bots needs the catalog's text.
export function sectionLinks(texts) {
  return [
    texts && sectionLink('#/all-bots', 'agents', texts['bots.title']),
    sectionLink('#/machines', 'server', ui('nav_machines'), { 'aria-label': ui('machines_label') }),
    sectionLink('#/stats', 'chart', ui('nav_stats'), { 'aria-label': ui('stats_label') }),
    sectionLink('#/settings', 'gear', ui('nav_settings')),
  ].filter(Boolean);
}

function stateMark(group, off) {
  if (off || group === 'offline') return icon('off', 'off', 'Not reachable');
  if (group === 'need') return h('span', { class: 'dot need', role: 'img', 'aria-label': 'Needs you' });
  if (group === 'error') return icon('error', 'error', 'Error');
  if (group === 'working') return icon('spin', 'spin', 'Working');
  return h('span', { class: 'dot open', role: 'img', 'aria-label': 'Open' });
}

function actionLine(machine, session) {
  if (session.state === 'error' && session.error) return firstLine(session.error, 160);
  if (session.state === 'idle' && session.interrupted) return ui('session_interrupted');
  const latest = state.latest.get(key(machine.id, session.id));
  if (latest) return [plainLine(latest.lead), latest.lead && latest.code ? ' ' : '', latest.code ? h('code', {}, latest.code) : ''];
  if (session.state === 'idle' && session.restored) return ui('session_restored');
  if (session.state === 'error' && machine.status === 'unreachable') return ui('ended_error');
  return '';
}

// ---------------------------------------------------------------------------
// The Command center: who needs you, answered there, and every machine's
// sessions under one input. The host says each session's state, number and
// names, and each machine's cards and folds (`center` in the machines' list);
// this only draws them.

// The group whose colour and mark a state wears, and its word.
const CENTER_STATES = {
  needs_you: ['need', 'tag_need'],
  failed: ['error', 'center_failed'],
  working: ['working', 'tag_working'],
  idle: ['open', 'center_idle'],
  asleep: ['asleep', 'tag_asleep'],
  unknown: ['offline', 'center_unknown'],
};
// The colour of a subagent's state.
const SUBAGENT_STATES = { running: 'working', waiting: 'info', finished: 'ok', failed: 'error', stopped: '' };
// Presses closer than this are one series: only its first can answer.
const SERIES = 500;
// The subagents of a long list the panel shows at first, as the app's does.
const CREW_MOST = 5;
// A to-do past this many tasks has one continuous bar, and opens around the
// task under way.
const TODO_PARTS = 12;
// A text longer than this shows its first lines, as in the app.
const LONG_LETTERS = 600;
const LONG_LINES = 12;
// A message's light, as in the app: how long it goes, how long who gets it
// shines and how long what it says stays from when it leaves; how many go at
// once, and how long one waits for its turn.
const TRAVEL = 420;
const ARRIVAL = 220;
const SHOWN = 2700;
const AT_ONCE = 4;
const WAITS = 2000;
// How long after the page comes back what arrives may be from before.
const BACK = 1000;
// The latest pairs of sessions whose rows say who wrote to whom.
const PAIRS = 4;
// What is written to each session, and to a new one (''), until the page closes.
const centerDrafts = new Map();
const centerImages = new Map(); // and the images that go with it
let centerScreen = null; // the one on screen: what is under way ends there, whichever began it
let centerSending = false; // a text on its way, so it goes once however often the screen is left
let centerPlace = null; // where the user chose to start sessions: {machine, root}

// What goes between the sessions, their subagents and you, over the rows and
// out of a finger's way: a light by the line that joins a session and its
// subagent, then on who gets it a shine and a note with who it is from and what
// it says. `row(party, seen)` finds a party's row, `seen` only when it is on
// screen, and `says(message)` is the note.
function centerAir(row, says) {
  const el = h('div', { class: 'center-air', 'aria-hidden': 'true' });
  const id = ({ machine, session, agent }) => [machine, session, agent].join('\n');
  const notes = new Map(); // who gets it -> {message, on, note, words, timer}
  let lights = []; // {line, message, light, timer}: one keeps its line until who gets it shone
  let waiting = []; // {line, message, timer}
  const calm = () => globalThis.matchMedia?.('(prefers-reduced-motion: reduce)')?.matches === true;

  // The session and the subagent whose line `message` goes by, both on screen.
  function ends({ from, to }) {
    const child = to.agent ? to : from;
    const parent = child === to ? from : to;
    if (!child.agent || !parent.session || parent.agent) return null;
    const [card, one] = [row(parent, true), row(child, true)];
    return card && one ? { card, one, line: id(child), back: child === from } : null;
  }

  // `node` over the box `at`.
  function over(node, at) {
    const origin = el.getBoundingClientRect();
    node.style.transform = `translate(${at.left - origin.left}px, ${at.top - origin.top}px)`;
    node.style.width = `${at.right - at.left}px`;
    node.style.height = `${at.bottom - at.top}px`;
  }

  function put({ message, on, note, words }) {
    const to = row(message.to);
    if (!to) return false;
    const box = to.getBoundingClientRect();
    over(on, box);
    // Under its name, which stays; over all but its icon without room for two
    // lines, as one hardly says more than whom it is from.
    const copy = to.querySelector('.session-copy')?.getBoundingClientRect() ?? box;
    const name = to.querySelector('strong')?.getBoundingClientRect().bottom ?? box.top;
    const at = box.bottom - name < 40 ? { left: copy.left, right: box.right - 8, top: box.top + 6, bottom: box.bottom - 6 }
      : { left: copy.left, right: copy.right, top: name, bottom: box.bottom - 3 };
    over(note, at);
    words.style.webkitLineClamp = String(Math.max(1, Math.floor((at.bottom - at.top) / 18)));
    return true;
  }

  function forget(k) {
    const { on, note, timer } = notes.get(k);
    clearTimeout(timer);
    on.remove();
    note.remove();
    notes.delete(k);
  }

  function arrive(message, stays = SHOWN) {
    const k = id(message.to);
    if (notes.has(k)) forget(k); // the last one is read
    if (!row(message.to, true)) return;
    const words = h('span', {}, says(message));
    const said = { message, words, on: h('div', { class: `air-shine ${message.said}` }), note: h('div', { class: `air-note ${message.said}` }, words) };
    put(said);
    el.append(said.on, said.note);
    said.timer = setTimeout(() => forget(k), stays);
    notes.set(k, said);
  }

  function leave({ line, message }) {
    const way = ends(message);
    if (!way) return arrive(message);
    const origin = el.getBoundingClientRect();
    const [card, one] = [way.card.getBoundingClientRect(), way.one.getBoundingClientRect()];
    // By the line of `.subagents`: down from its session, then to the subagent.
    const stem = one.left - rem() * 1.1;
    const style = `--x0: ${stem - origin.left}px; --y0: ${card.bottom - origin.top}px; --x1: ${one.left - origin.left}px; --y1: ${(one.top + one.bottom) / 2 - origin.top}px`;
    const light = h('i', { class: `air-light ${message.said}${way.back ? ' homeward' : ''}`, style });
    el.append(light);
    const going = { line, message, light };
    going.timer = setTimeout(() => {
      light.remove();
      arrive(message, SHOWN - TRAVEL);
      going.timer = setTimeout(() => {
        lights = lights.filter((other) => other !== going);
        step();
      }, ARRIVAL);
    }, TRAVEL);
    lights.push(going);
  }

  // The ones whose turn came leave: one on a line, four in all.
  function step() {
    const still = [];
    for (const one of waiting) {
      if (lights.length < AT_ONCE && ![...lights, ...still].some(({ line }) => line === one.line)) {
        clearTimeout(one.timer);
        leave(one);
      } else still.push(one);
    }
    waiting = still;
  }

  return { el,
    tell(message) {
      const way = calm() ? null : ends(message);
      if (!way) {
        arrive(message);
        return;
      }
      // What waits on a line gives its turn to what comes after, the same way.
      const last = waiting.findLast(({ line }) => line === way.line);
      const one = last && id(last.message.to) === id(message.to) ? last : { line: way.line };
      clearTimeout(one.timer);
      one.message = message;
      one.timer = setTimeout(() => {
        waiting = waiting.filter((other) => other !== one);
        arrive(one.message);
      }, WAITS);
      if (one !== last) waiting.push(one);
      step();
    },
    // The rows were drawn again: over where they are now.
    follow() {
      for (const [k, said] of notes) if (!put(said)) forget(k);
    },
    clear() {
      for (const { timer, light } of [...lights, ...waiting]) {
        clearTimeout(timer);
        light?.remove();
      }
      lights = [];
      waiting = [];
      for (const k of [...notes.keys()]) forget(k);
    } };
}
const rem = () => Number.parseFloat(globalThis.getComputedStyle?.(document.documentElement).fontSize) || 16;

export function center(was) {
  let chosen = null; // {machine, session, agent?}, whom the input writes to, `agent` a subagent's id; null for a new session
  let person = null; // the chosen subagent, as last told
  let left = false;
  let own = null; // words for the field that the list they answer opens: {to, list, text, sent}
  const lists = new Map(); // by session, a list that takes several on its way, one round for each mark (sendList)
  let answered = null; // {id, k}: the question just answered, until the list moves on
  let press = null; // what was on screen when the press under way began
  let pressedAt = -Infinity;
  let before = was?.before ?? 0; // where the page was when a session was chosen
  // The cards open one over another, a session's and its subagent's: each is
  // an entry of the browser's history, so Back closes the last one.
  let cards = [];
  let going = false; // on the way back to an entry, which is asynchronous
  let picker = null;
  const questions = new Map(); // each question's sending and answered state
  let details = null; // {wanted, k, asked, of, says, over, failed, data}: what was read of the chosen one beyond the list, `asked` its question's id, `of` which to-do and subagents
  let wholeTodo = was?.wholeTodo ?? false; // a long to-do shows every task
  let wholeCrew = was?.wholeCrew ?? false; // a long list of subagents shows every one
  const wholeText = new Set(was?.wholeText); // the long texts shown whole
  let latest = null; // the last message told
  let held = null; // the one written when a press on it began
  let wrote = []; // the last message of each two sessions, the latest pairs
  let quiet = 0; // until when what arrives may be from before the page came back

  const sections = sessionMenu('#/');
  const to = h('div', { class: 'center-to' });
  const input = h('textarea', { rows: '2', 'aria-describedby': 'center-note', oninput: () => {
    centerDrafts.set(draftKey(), input.value);
    pressedAt = -Infinity; // a tap after writing is no second tap
    drawInput();
  }, onpaste: (event) => {
    const pasted = pastedFiles(event).filter(({ type }) => IMAGE_TYPES.has(type));
    if (!pasted.length || purpose() === 'answer') return;
    if (!event.clipboardData.getData('text/plain')) event.preventDefault();
    takeImages(pasted).catch((error) => say(error.message, true));
  } });
  const thumbs = h('ul', { class: 'thumbs', 'aria-label': ui('attachments'), hidden: true });
  const pasteImage = pasteButton(takeImages, (why) => say(why, true), () => draftKey());
  const submit = h('button', { class: 'btn primary small', type: 'button', onclick: () => fresh() && send() });
  const note = h('p', { class: 'center-note', id: 'center-note', role: 'status' });
  const panel = h('section', { class: 'center-panel', hidden: true });
  const forYou = h('section', { class: 'center-you' });
  const failed = h('section', { class: 'center-you' });
  const searchLabel = ui('search_sessions');
  const search = h('input', { type: 'search', 'aria-label': searchLabel, placeholder: searchLabel, autocomplete: 'off', oninput: () => drawBoxes() });
  search.value = was?.search || '';
  const filters = h('div', { class: 'flt', role: 'group', 'aria-label': ui('filter_label') });
  const count = h('p', { class: 'session-summary', role: 'status' });
  const finding = h('section', { class: 'center-find', hidden: true }, h('label', { class: 'session-search' }, magnifier(), search), filters, count);
  const boxes = h('div', {});
  const air = centerAir(rowOf, ({ from, text }) => ui(from.you ? 'center_from_you' : 'center_from', { name: partyName(from), text }));
  const last = h('button', { class: 'center-last', type: 'button', hidden: true, onpointerdown: () => { held = latest; }, onpointercancel: () => { held = null; }, onkeydown: () => { held = null; }, onclick: () => {
    const { to: got } = held || latest;
    held = null;
    if (!findSession(got.machine, got.session).session) return;
    const target = { machine: got.machine, session: got.session };
    if (got.agent) choose({ ...target, agent: got.agent }, { agent: agentOf(got) || { id: got.agent, name: partyName(got), agent: partyName(got) } });
    else choose(target);
  } });
  const scroll = h('div', { class: 'scroll session-scroll' },
    h('h1', { class: 'center-title', tabindex: '-1' }, ui('center_title')),
    h('div', { class: 'box center-box-input' }, thumbs, input, h('div', { class: 'ft' }, to, pasteImage, submit)), note, panel, forYou, failed, finding, boxes, air.el);
  const main = h('main', { class: 'session-page' },
    h('header', { class: 'topbar' }, h('span', { class: 'session-brand' }, icon('mark'), 'Gentle Shell')), scroll, last, sections.nav);
  screen.replaceChildren(main);

  const keyOf = (target) => (target ? key(target.machine, target.session) + (target.agent ? `\n${target.agent}` : '') : '');
  const draftKey = () => keyOf(chosen);
  const stateOf = (session) => {
    const said = session?.center?.state || 'unknown';
    // Neither working nor asleep is current on a list that stopped.
    return isStale() && ['working', 'asleep'].includes(said) ? 'unknown' : said;
  };
  const project = (session) => session?.center?.project || basename(session?.cwd);
  const machineName = (machine) => machine?.center?.name || machine?.name || '';
  const online = (machine) => machine?.status === 'connected' && !isStale();
  const everyone = () => (state.machines || []).flatMap((machine) => (machine.sessions || []).map((session) => ({ machine, session })));
  const needing = () => everyone().filter(({ session }) => stateOf(session) === 'needs_you')
    .sort((a, b) => a.session.center.number - b.session.center.number);

  function questionOf(target) {
    const { session } = findSession(target?.machine, target?.session);
    const listed = session?.question;
    // Nothing written to a subagent, or tapped there, answers its session's.
    if (!listed || target.agent || stateOf(session) !== 'needs_you') return null;
    const k = `${keyOf(target)}\n${listed.id}`;
    if (!questions.has(k)) questions.set(k, { busy: false, done: false, error: '' });
    // One the list has no room for is read whole with what it leaves out.
    const whole = !listed.here && details?.k === keyOf(target) && details.data?.dialog;
    return Object.assign(questions.get(k), { req: whole?.id === listed.id ? { ...listed, ...whole } : listed });
  }

  // Whether `q` may still come whole.
  const unread = (q) => !q.req.here && !(details?.over && details.asked === q.req.id);

  // Which options of a list that takes several are marked: by the user, or
  // else as it came.
  const marked = (q) => q.marks || q.req.marks.map((mark) => mark?.on === true);

  // -- what the list leaves out, read for the chosen session alone

  // Its to-do, while what it says of its work still holds.
  const todoOf = (session) => (['needs_you', 'working'].includes(stateOf(session)) && session.todo) || null;
  const known = (q) => (q && details?.data?.question?.id === q.req.id ? details.data.question : null);

  // Its subagents, while what it says of them still holds.
  const crewOf = (session) => (!isStale() && !['unknown', 'asleep'].includes(stateOf(session)) && session.subagents) || null;

  // Read again once it starts, stops or does something new. `news`: the list
  // came again. A read that failed is tried again once it says something new of
  // the session, never on a timer, and one of a subagent too, as what it does
  // isn't in the list.
  function readDetails(news) {
    const { machine, session } = findSession(chosen?.machine, chosen?.session);
    const q = questionOf(chosen);
    const crew = session && crewOf(session);
    const of = { todo: JSON.stringify((session && todoOf(session)) || null), crew: JSON.stringify(crew || null) };
    if (!session || !online(machine)) {
      details = null;
      return;
    }
    const k = draftKey();
    const wanted = JSON.stringify([k, of, q?.req.id, session.state, session.since]);
    const says = JSON.stringify(session);
    const last = details;
    if (last?.wanted === wanted && !(news && (last.failed || chosen.agent) && last.says !== says)) return;
    const before = last?.k === k ? last : null;
    const reading = { wanted, k, asked: q?.req.id, of: before?.of, says, over: false, failed: false, data: before?.data ?? null };
    details = reading;
    const got = (data) => {
      if (left || details !== reading) return;
      reading.over = true;
      reading.data = data;
      draw();
    };
    // An older server doesn't say: then neither does this. What was read
    // before stays while it is of the same to-do or the same subagents, the
    // ones it was read with; a question's names it.
    const agent = chosen.agent ? `&subagent=${encodeURIComponent(chosen.agent)}` : '';
    request(`api/session-details?machine=${encodeURIComponent(chosen.machine)}&session=${encodeURIComponent(chosen.session)}${agent}`)
      .then((data) => {
        reading.of = of;
        got(data);
      }, () => {
        reading.failed = true;
        const kept = before?.data;
        const same = before?.of?.crew === of.crew;
        got(kept ? { ...kept, todo: before.of?.todo === of.todo ? kept.todo : null,
          subagents: same ? kept.subagents : null, subagent: same ? kept.subagent : null } : null);
      });
  }

  // -- a press does only what was on screen when it began: it answers that
  // question, laid out as it was, or starts a session in that place

  const shown = () => {
    const q = questionOf(chosen);
    const at = chosen ? null : place();
    return [draftKey(), q?.req.id, q?.req.here, Boolean(known(q)), at?.machine.id, at?.root].join('\n');
  };
  main.addEventListener('pointerdown', (event) => {
    press = { on: shown(), series: event.timeStamp - pressedAt < SERIES };
    pressedAt = event.timeStamp;
  }, true);
  main.addEventListener('keydown', (event) => {
    press = { on: event.repeat ? null : shown() }; // a held key goes on pressing
  }, true);
  function fresh() {
    const began = press;
    press = null;
    if (!began || (!began.series && began.on === shown())) return true;
    const at = chosen || began.series ? null : place();
    if (at) say(ui('center_place_changed', { folder: basename(at.root), machine: machineName(at.machine) }), true);
    return false;
  }

  // -- what they tell each other, as it happens

  const agentOf = ({ machine, session, agent }) => findSession(machine, session).session?.subagents?.shown.find(({ id }) => id === agent);
  // What one is called now, or was then; another session may not be here.
  function partyName(party) {
    if (party.you) return ui('center_you');
    const { session } = findSession(party.machine, party.session);
    return party.agent ? agentOf(party)?.name || party.name || ui('center_a_subagent') : session ? sessionTitle(session) : party.name || ui('center_another_session');
  }

  // The row of `party`, or what counts it with the rest: in its box first.
  function rowOf(party, seen = false) {
    if (!party.session) return null;
    const k = key(party.machine, party.session);
    const keys = party.agent ? [`agent-${k}\n${party.agent}`, `agents-${k}`] : [`row-${k}`, `ask-${k}`, `failed-${k}`];
    const all = [boxes, forYou, failed].flatMap((region) => ['.session-row', '.subagent', '.ghost'].flatMap((kind) => [...region.querySelectorAll(kind)]));
    const view = scroll.getBoundingClientRect();
    const here = (el) => {
      const { top, bottom } = el.getBoundingClientRect();
      return top >= view.top && bottom <= view.bottom && bottom > top;
    };
    const found = keys.flatMap((name) => all.filter((el) => el.getAttribute('data-key') === name));
    return found.find(here) ?? (seen ? null : found[0]) ?? null;
  }

  // Whom a session last wrote to, or who wrote to it.
  function wroteOf(machine, session) {
    const is = (party) => party.machine === machine.id && party.session === session.id;
    const found = wrote.findLast(({ from, to: got }) => is(from) || is(got));
    if (!found) return '';
    return is(found.from) ? ui('center_wrote_to', { name: partyName(found.to) }) : ui('center_wrote_here', { name: partyName(found.from) });
  }

  function heard(messages) {
    if (document.visibilityState !== 'visible' || Date.now() < quiet) return;
    for (const message of messages) {
      const { from, to: got } = message;
      latest = message;
      if (!from.you && !from.agent && !got.agent) {
        const pair = ({ from: one, to: other }) => [one, other].map((party) => (party.session ? key(party.machine, party.session) : party.name)).sort().join('\n\n');
        wrote = [...wrote.filter((before) => pair(before) !== pair(message)), message].slice(-PAIRS);
      }
    }
    draw();
    for (const message of messages) air.tell(message);
  }

  // Nothing goes on a page nobody sees, and nothing old waits for its return.
  function seen() {
    if (document.visibilityState === 'visible') {
      quiet = Date.now() + BACK;
      return;
    }
    air.clear();
    latest = null;
    wrote = [];
    draw();
  }

  function drawLast() {
    last.hidden = !latest;
    if (!latest) return;
    const { from, to: got, text } = latest;
    show(last, [latest, partyName(from), partyName(got)], () => [h('i', { class: `air-dot ${latest.said}`, 'aria-hidden': 'true' }),
      h('span', {}, ui('center_told', { from: partyName(from), to: partyName(got), text }))]);
  }

  // -- whom the input writes to

  // Have the browser's history say that `next` are the cards open: one more is
  // an entry of its own, another in its place takes over the one there is, and
  // the ones closed are gone back over.
  function openCards(next) {
    const past = cards.length;
    cards = next;
    if (going || !globalThis.history) return;
    if (next.length > past) history.pushState({ id: ++entryId, cards }, '', location.hash);
    else if (next.length === past) {
      if (past) history.replaceState({ ...history.state, cards }, '', location.hash);
    } else {
      going = true;
      history.go(next.length - past);
    }
    if (here) here.id = history.state.id;
  }

  // The browser went to another entry of this screen.
  function back() {
    const there = history.state.cards || [];
    if (going) {
      going = false;
      const next = cards;
      cards = there;
      if (JSON.stringify(next) !== JSON.stringify(there)) openCards(next);
      return;
    }
    cards = there;
    showCard(cards.at(-1));
  }

  // Put on screen the card on top, or the list.
  function showCard(card) {
    const top = card && (({ machine, session, agent }) => ({ machine, session, ...(agent && { agent }) }))(card);
    choose(top || null, { agent: card?.one || null, opens: false });
  }

  function choose(target, { byItself = false, agent = null, opens = true } = {}) {
    if (opens) {
      const card = target && { ...target, ...(target.agent && { one: agent }) };
      // A subagent chosen in its session's card opens over it.
      const over = target?.agent && cards[0] && !cards[0].agent && keyOf(cards[0]) === key(target.machine, target.session);
      openCards(!card ? [] : over ? [cards[0], card] : [card]);
    }
    own = null; // its words are still in its draft
    answered = null;
    if (!chosen) before = scroll.scrollTop;
    // Back from one of its subagents, their list is as it was.
    if (target?.machine !== chosen?.machine || target?.session !== chosen?.session) wholeCrew = false;
    chosen = target;
    person = agent;
    wholeTodo = false;
    wholeText.clear();
    input.value = centerDrafts.get(draftKey()) || '';
    if (!byItself) say('');
    draw();
    if (byItself) return;
    scroll.scrollTop = target ? 0 : before;
    if (target) panel.querySelector('h2')?.focus();
  }

  const toggle = ({ machine, session }) => {
    const target = { machine: machine.id, session: session.id };
    choose(keyOf(target) === draftKey() ? null : target);
  };

  const toggleAgent = (x, one) => {
    const target = { machine: x.machine.id, session: x.session.id, agent: one.id };
    if (keyOf(target) === draftKey()) choose(null);
    else choose(target, { agent: one });
  };

  function place() {
    const machine = (id) => (state.machines || []).find((m) => m.id === id && online(m));
    if (centerPlace) return machine(centerPlace.machine) ? { machine: machine(centerPlace.machine), root: centerPlace.root } : null;
    const [last] = everyone().filter((x) => online(x.machine) && x.session.cwd).sort((a, b) => Number(b.machine.host === true) - Number(a.machine.host === true) || sinceOf(b.session) - sinceOf(a.session));
    return last ? { machine: last.machine, root: last.session.cwd } : null;
  }

  async function pickPlace() {
    const list = h('div', { class: 'workspace-browser' }, h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), ui('loading_spaces')));
    const sheet = openSheet(ui('center_where'), list, { closeLabel: ui('center_close'), lang: botLang });
    picker = sheet;
    const catalog = await readWorkspaces();
    if (left || picker !== sheet) return;
    const machines = (state.machines || []).filter(online);
    const groups = spaceGroups(machines, everyone().filter((x) => machines.includes(x.machine) && x.session.cwd), catalog.workspaces, '');
    refill(list, [
      groups.filter(({ machine }) => machine).map(({ machine, folders }) => [
        h('h3', { class: 'label eyebrow' }, machineName(machine)),
        h('ul', { class: 'opts' }, folders.map(({ root, name }) => h('li', {}, h('button', { class: 'opt compact', type: 'button', onclick: () => {
          centerPlace = { machine: machine.id, root };
          sheet.close();
          draw();
        } }, h('span', { class: 'oi' }, icon('folder')), h('span', { class: 'ol' }, h('b', {}, name), pathView(root, false)), icon('chev', 'go'))))),
      ]),
      h('a', { class: 'btn sec', href: '#/machines', onclick: (event) => {
        event.preventDefault();
        sheet.close();
        history.pushState({ carries: true }, '', '#/machines');
        route();
      } }, icon('folder', 'm'), ui('center_other_folder')),
    ]);
  }

  // -- sending

  // What the text would do: start a session, message one, or answer its
  // question; null when it can do nothing there.
  function purpose() {
    if (!chosen) return isStale() || !state.machines ? null : 'start';
    const { machine, session } = findSession(chosen.machine, chosen.session);
    if (!session || !online(machine)) return null;
    if (chosen.agent) return 'message';
    if (stateOf(session) !== 'needs_you') return 'message';
    const q = questionOf(chosen);
    return q?.req.here && !q.busy && !q.done && !lists.has(draftKey()) && (q.req.own || q.req.method === 'input') ? 'answer' : null;
  }

  const refusal = (error) => (wasAnswered(error) ? error.message : ui('center_unconfirmed'));
  function say(text, bad = false) {
    note.textContent = text;
    note.className = `center-note${bad ? ' err' : ''}`;
  }
  const imagesFor = (k) => centerImages.get(k) || [];
  function setImages(k, images) {
    if (images.length) centerImages.set(k, images);
    else centerImages.delete(k);
  }
  // `files`, pasted for the draft `k`.
  async function takeImages(files, k = draftKey()) {
    const read = await Promise.all(files.map(readImage));
    setImages(k, [...imagesFor(k), ...read]);
    centerScreen?.sent();
  }

  // `text` and `images` went to `target`: its draft goes, unless more was
  // written since.
  function went(target, text, images = []) {
    const k = keyOf(target);
    setImages(k, imagesFor(k).filter((image) => !images.includes(image)));
    centerScreen?.sent();
    if ((centerDrafts.get(k) || '').trim() !== text) return;
    centerDrafts.delete(k);
    centerScreen?.sent(k);
  }

  // Whether the session of the subagent `target` no longer lists it.
  // One it only counts may be there, and so may any of a machine out of reach.
  function isGone(target) {
    const { machine, session } = findSession(target.machine, target.session);
    const crew = session && crewOf(session);
    const listed = crew && (crew.more > 0 || crew.shown.some(({ id }) => id === target.agent));
    return online(machine) && !listed;
  }

  async function send() {
    const text = input.value.trim();
    const what = purpose();
    const images = what === 'answer' ? [] : imagesFor(draftKey());
    if (!(text || images.length) || !what || centerSending || own) return;
    if (what === 'answer') {
      const q = questionOf(chosen);
      return q.req.marks ? sendList(chosen, q, q.req.own, text) : answerWritten(chosen, q, text);
    }
    const at = place();
    if (what === 'start' && !at) return pickPlace();
    let target = chosen;
    // Subagents listen only to their session: it is told which one it is about.
    const about = chosen?.agent ? person : null;
    const message = about ? ui(about.task ? 'center_subagent_about_task' : 'center_subagent_about', { ...about, text }) : text;
    const title = about && sessionTitle(findSession(chosen.machine, chosen.session).session);
    let from = draftKey();
    const whom = about?.name || (chosen ? sessionTitle(findSession(chosen.machine, chosen.session).session) : ui('new_session'));
    centerSending = true;
    say('');
    draw();
    // Said on the screen there is by then, which may be another one, or write
    // to another one: then with whom it was for.
    let outcome;
    try {
      if (what === 'start') {
        const data = await request('api/open', { machine: at.machine.id, cwd: at.root });
        if (!data?.session) throw new Error(ui('center_unconfirmed'));
        // From here the text is that session's: sent again, it starts no other.
        target = { machine: at.machine.id, session: data.session };
        centerDrafts.set(keyOf(target), text);
        setImages(keyOf(target), images);
        went(null, text, images);
      }
      await request('api/command', { machine: target.machine, session: target.session, command: { type: 'prompt', message, streamingBehavior: 'steer', ...(images.length && { images: sentImages(images) }) } });
      went(target, text, images);
      outcome = [about ? ui('center_subagent_sent', { session: title, name: about.name }) : ui(what === 'start' ? 'center_started' : 'center_sent')];
    } catch (error) {
      let why = refusal(error);
      if (!chosen && target && !left) {
        const gone = about && isGone(target);
        if (gone) {
          // Its words go to its session, after any already written to it.
          const words = centerDrafts.get(keyOf(target)) || text;
          centerDrafts.delete(keyOf(target));
          const pictures = imagesFor(keyOf(target));
          setImages(keyOf(target), []);
          target = { machine: target.machine, session: target.session };
          setImages(keyOf(target), [...imagesFor(keyOf(target)), ...pictures]);
          centerDrafts.set(keyOf(target), [centerDrafts.get(keyOf(target)), words].filter(Boolean).join('\n'));
          why += ` ${ui('center_subagent_back', { name: about.name, session: title })}`;
        }
        choose(target, { byItself: true, agent: gone ? null : about });
        from = draftKey();
      }
      outcome = [why, true];
    }
    centerSending = false;
    centerScreen?.ended(from, whom, ...outcome);
  }

  async function give(target, q, payload) {
    Object.assign(q, { busy: true, error: '' });
    draw();
    try {
      await request('api/answer', { ...target, id: q.req.id, ...payload });
      q.done = true;
    } catch (error) {
      q.error = refusal(error);
    }
    q.busy = false;
    return q.done;
  }

  // An answer that ends its question: the next one opens once the list moves on.
  async function finish(target, q, payload, text) {
    if (await give(target, q, payload)) {
      if (text) went(target, text);
      if (keyOf(target) === draftKey()) answered = { k: keyOf(target), id: q.req.id };
    }
    if (!left) draw();
  }

  async function answerWritten(target, q, text) {
    if (!q.req.own) return finish(target, q, { value: text }, text);
    // The words wait for the field that this choice opens.
    const words = { to: target, list: q.req, text, sent: false };
    own = words;
    const sent = await give(target, q, { value: q.req.own });
    if (own === words) {
      words.sent = sent;
      if (!sent) own = null;
    }
    if (!left) draw();
  }

  // A list that takes several is asked again after each mark, with another
  // id: what the user marked goes one round at a time, then the option that
  // `end`s it, with their own words (`text`) when it asks for them.
  function sendList(to, q, end, text = '') {
    lists.set(keyOf(to), { to, end, text, says: listSays(q), on: q.req.marks.map((mark) => mark?.on === true), want: marked(q) });
    return sendRound(to, q);
  }
  const listSays = ({ req }) => JSON.stringify([req.title, req.options.map((option, n) => req.marks?.[n]?.label ?? option)]);

  async function sendRound(to, q) {
    const k = keyOf(to);
    const list = lists.get(k);
    const { on, want, end, text } = list;
    // Unmarked first: Gentle Shell takes a list with all of it marked as sent.
    const off = on.findIndex((marked, n) => marked && !want[n]);
    const next = off < 0 ? want.findIndex((marked, n) => marked && !on[n]) : off;
    if (next < 0) {
      lists.delete(k);
      return text ? answerWritten(to, q, text) : finish(to, q, { value: end });
    }
    Object.assign(list, { id: q.req.id, busy: true });
    on[next] = !on[next];
    const all = on.every((marked, n) => marked || !q.req.marks[n]);
    await (all ? finish : give)(to, q, { value: q.req.options[next] });
    list.busy = false;
    if (!q.done || (all && text)) lists.delete(k);
    if (q.done && all && text) say(ui('center_words_kept'), true);
    if (!left) draw();
  }

  // The next round of each list on its way: only of the same one, marked as
  // it was left, and never while the question may be an old one.
  function passLists() {
    if (isStale()) return;
    for (const [k, list] of lists) {
      const { machine, session } = findSession(list.to.machine, list.to.session);
      const q = questionOf(list.to);
      if (list.busy || (session && !online(machine)) || (q ? q.req.id === list.id || unread(q) : stateOf(session) === 'working')) continue;
      const same = q?.req.marks && listSays(q) === list.says && q.req.marks.every((mark, n) => (mark?.on === true) === list.on[n]);
      // Its own words wait in its draft, as any others, once another is chosen.
      if (same && (!list.text || k === draftKey())) {
        q.marks = list.want;
        sendRound(list.to, q);
      } else lists.delete(k);
    }
  }

  // Anything but that field, or the end of its run, and they stay written.
  function passWords() {
    if (!own?.sent || isStale()) return;
    const { to: target, list, text } = own;
    const { session } = findSession(target.machine, target.session);
    const q = questionOf(target);
    if (q ? q.req.id === list.id || unread(q) : stateOf(session) === 'working') return;
    own = null;
    if (q?.req.method === 'input' && q.req.title === list.title) finish(target, q, { value: text }, text);
    else say(ui('center_words_kept'), true);
  }

  // Once what was answered is over: the next who needs you, unless this one
  // asks again or something is being written to it.
  function moveOn() {
    if (!answered || answered.k !== draftKey()) return;
    const q = questionOf(chosen);
    if (q?.req.id === answered.id) return;
    answered = null;
    if (q || input.value.trim()) return;
    const [next] = needing();
    chosen = next ? { machine: next.machine.id, session: next.session.id } : null;
    openCards(chosen ? [chosen] : []);
    wholeTodo = false;
    wholeText.clear();
    input.value = centerDrafts.get(draftKey()) || '';
    say(ui('center_answered'));
  }

  // -- drawing: a region is redrawn only when what it says changed, so a tap
  // under way and the focus keep their button

  const drawn = new Map();
  function show(region, says, make) {
    const now = JSON.stringify(says);
    if (drawn.get(region) === now) return;
    drawn.set(region, now);
    refill(region, make());
  }

  function drawInput() {
    const what = purpose();
    const { session } = findSession(chosen?.machine, chosen?.session);
    const at = chosen ? null : place();
    const name = !session ? ui('center_gone') : chosen.agent ? `${person.name} · ${sessionTitle(session)}` : sessionTitle(session);
    const waits = session && !chosen.agent && stateOf(session) === 'needs_you' ? (questionOf(chosen)?.req.here ? 'center_pick_below' : 'center_in_session') : 'center_not_here';
    const hint = { start: 'center_write_new', message: 'center_write_message', answer: 'center_write_answer' }[what] || waits;
    input.placeholder = ui(what === 'message' && chosen.agent ? 'center_subagent_write' : hint);
    input.setAttribute('aria-label', chosen ? ui('center_to', { name }) : ui('new_session'));
    submit.textContent = ui(centerSending || own || lists.has(draftKey()) ? 'ask_sending' : what === 'answer' ? 'ask_answer' : 'ask_send');
    const images = imagesFor(draftKey());
    // An answer takes none: they wait for the next message.
    submit.disabled = !(input.value.trim() || (what !== 'answer' && images.length)) || !what || centerSending || Boolean(own);
    if (pasteImage) pasteImage.hidden = what === 'answer';
    if (drawn.get(thumbs) !== images) {
      drawn.set(thumbs, images);
      refill(thumbs, images.map((image, at) => imageThumb(image, at + 1, () => {
        setImages(draftKey(), images.filter((other) => other !== image));
        drawInput();
      })));
      thumbs.hidden = !images.length;
    }
    show(to, [chosen, name, at?.root, machineName(at?.machine)], () => (chosen
      ? [h('span', { class: 'center-name' }, name),
        h('button', { class: 'iconbtn', type: 'button', 'data-key': 'close', 'aria-label': ui('center_close'), onclick: () => choose(null) }, icon('x'))]
      : [h('button', { class: 'ghost center-pick', type: 'button', 'data-key': 'pick', 'aria-haspopup': 'dialog', onclick: pickPlace },
        icon('plus', 'm'), h('span', {}, at ? ui('center_new_in', { folder: basename(at.root), machine: machineName(at.machine) }) : ui('center_pick')), icon('down', 'm'))]));
  }

  const reason = (session) => session.failed || (session.error ? firstLine(session.error, 200) : '');

  function todoBar({ done, doing, blocked, total }) {
    const parts = total > TODO_PARTS ? [h('i', { class: 'done', style: `flex: 0 0 ${(100 * done) / total}%` })]
      : Array.from({ length: total }, (_, n) => h('i', { class: n < done ? 'done' : n < done + doing ? 'doing' : n < done + doing + blocked ? 'blocked' : '' }));
    return h('span', { class: 'todo-bar', 'aria-hidden': 'true' }, parts);
  }
  const todoCount = ({ done, total }) => ui('center_todo_count', { done, total });

  function todoList(tasks) {
    const doing = tasks.findIndex(({ status }) => status === 'in_progress');
    const now = doing < 0 ? Math.max(0, tasks.findIndex(({ status }) => status !== 'done')) : doing;
    const from = wholeTodo || tasks.length <= TODO_PARTS ? 0 : Math.min(Math.max(0, now - 3), tasks.length - TODO_PARTS);
    const lines = wholeTodo ? tasks : tasks.slice(from, from + TODO_PARTS);
    return [planList(lines), lines.length < tasks.length && h('button', { class: 'ghost', type: 'button', 'data-key': 'todo-more', onclick: () => {
      wholeTodo = true;
      draw();
    } }, ui('center_todo_more', { n: tasks.length - lines.length }))];
  }

  const agentState = (state) => h('span', { class: `center-state ${SUBAGENT_STATES[state]}` }, ui(`center_subagent_${state}`));

  const crewRow = (x, one) => {
    const k = keyOf({ machine: x.machine.id, session: x.session.id, agent: one.id });
    return h('li', {}, h('button', { class: 'subagent', type: 'button', 'aria-pressed': String(k === draftKey()), 'data-key': `agent-${k}`, onclick: () => toggleAgent(x, one) },
      h('span', { class: `state-tile ${SUBAGENT_STATES[one.state]}`, 'aria-hidden': 'true' }, icon('bot')),
      h('span', { class: 'session-copy' }, h('strong', {}, one.name), one.task && h('span', { class: 'subagent-task' }, one.task)), agentState(one.state)));
  };
  const crewMore = (more) => ui(more === 1 ? 'center_subagents_more_one' : 'center_subagents_more', { n: more });

  // A session's subagents, each an agent of its own; `more` aren't here.
  const crewList = (x, crew, more = 0) => h('ul', { class: 'subagents', 'aria-label': ui('center_subagents') }, crew.map((one) => crewRow(x, one)),
    more > 0 && h('li', {}, h('button', { class: 'ghost', type: 'button', 'data-key': `agents-${key(x.machine.id, x.session.id)}`,
      onclick: () => choose({ machine: x.machine.id, session: x.session.id }) }, crewMore(more))));

  // `total` of them in the panel, `all` that were read, the last launched first:
  // a few of a long list, the ones at work before, and the rest when asked.
  function crewPanel(x, all, total) {
    if (all.length <= CREW_MOST) return crewList(x, all, total - all.length);
    const active = ({ state }) => ['running', 'waiting'].includes(state);
    const listed = [...all].sort((a, b) => active(b) - active(a)).map((one) => crewRow(x, one));
    return h('ul', { class: 'subagents', 'aria-label': ui('center_subagents') }, listed.slice(0, CREW_MOST),
      h('li', {}, h('button', { class: 'ghost center-fold', type: 'button', 'aria-expanded': String(wholeCrew), 'data-key': 'agents-more', onclick: () => {
        wholeCrew = !wholeCrew;
        draw();
      } }, crewMore(total - CREW_MOST), icon('chev', 'tw'))),
      wholeCrew && listed.slice(CREW_MOST));
  }

  // A part of a card under its title.
  const part = (title, ...body) => h('div', { class: 'subagent-part' }, h('h3', {}, title), body);
  const words = (text) => h('p', { class: 'center-line' }, text);

  // A text of any length, `name`d in its card: its first lines, or all of it.
  function longText(name, text, node) {
    if (text.length <= LONG_LETTERS && text.split('\n').length <= LONG_LINES) return node;
    const whole = wholeText.has(name);
    if (!whole) node.className += ' clamped';
    return [node, h('button', { class: 'ghost', type: 'button', 'data-key': `more-${name}`, 'aria-expanded': String(whole), onclick: () => {
      if (!wholeText.delete(name)) wholeText.add(name);
      draw();
    } }, ui(whole ? 'center_said_less' : 'center_said_more'))];
  }
  const askedText = (text) => longText('asked', text, h('p', { class: 'center-line said' }, text));
  const saidText = (text) => longText('said', text, h('div', { class: 'md' }, markdown(text)));
  const stepList = (steps) => h('ul', { class: 'subagent-steps' }, steps.map(({ text, state }) => h('li', { class: state }, h('span', {}, text.split(' ').map((word, n) => [n > 0 && ' ', h('span', { class: 'word' }, word)])),
    state !== 'done' && h('span', {}, ui(`center_step_${state}`)))));

  // What it runs on and spent: only what is known of it.
  function figures(rows) {
    const said = rows.filter(([, value]) => value != null && value !== '');
    return said.length > 0 && h('div', { class: 'kvs' }, said.map(([name, value]) => h('div', { class: 'kv' }, h('span', {}, ui(`details_${name}`)), h('b', {}, value))));
  }
  function contextText({ tokens, window }) {
    return window ? `${number(tokens)} / ${number(window)} · ${percentText((100 * tokens) / window)}` : number(tokens);
  }

  // The way back from a card, on top of it: to its session's, or to the list.
  function cardBack(name) {
    return h('button', { class: 'ghost center-back', type: 'button', 'data-key': 'back', onclick: () => choose(cards.length > 1 ? cards[0] : null) },
      icon('back', 'm'), name ? ui('center_back_to', { name }) : ui('back_to_center'));
  }

  // The chosen subagent: what it needs, what it was asked, what it did and
  // what came of it, and where goes what is written about it.
  function agentPanel(session, one, about) {
    const name = sessionTitle(session);
    let body;
    if (about) {
      const nothing = { running: 'works', waiting: 'works', finished: 'ended', failed: 'broke', stopped: 'cancelled' }[about.state];
      const needs = { answer: about.question ? 'asks' : 'waits', turn: 'queued', nothing }[about.needs];
      body = [
        part(ui('center_subagent_needs'), words(ui(`center_subagent_${needs}`, { name })), about.question && h('blockquote', {}, about.question)),
        part(ui('center_subagent_asked', { name }), about.asked ? askedText(about.asked) : words(ui('center_subagent_asked_unknown'))),
        part(ui('center_subagent_did'), !about.steps ? words(ui('center_subagent_did_unknown')) : !about.steps.length ? words(ui('center_subagent_did_nothing'))
          : [about.cut && words(ui('center_subagent_latest')), stepList(about.steps)]),
        about.failure && part(ui('center_subagent_failure'), h('p', { class: 'center-why' }, about.failure)),
        about.said && part(ui(about.state === 'finished' ? 'center_subagent_result' : 'center_subagent_said'), saidText(about.said)),
        figures([['model', about.model], ['tokens', number(about.tokens)], ['cost', money(about.cost)], ['time', about.elapsed != null && elapsed(about.elapsed)],
          ['turns', number(about.turns)], ['tools', number(about.toolCalls)]].map(([k, v]) => [k, v || null])),
      ];
    } else if (details) {
      body = words(ui(details.failed ? 'center_subagent_unread' : details.data ? 'center_subagent_unlisted' : 'center_subagent_reading', { name }));
    }
    return [
      cardBack(cards.length > 1 && name),
      h('h2', { tabindex: '-1' }, person.name),
      person.task && h('p', { class: 'subagent-task' }, person.task),
      h('p', { class: 'center-facts' }, one ? [agentState(one.state), ' · '] : '', ui('center_subagent_of', { name })),
      body,
      words(ui('center_subagent_goes', { name })),
      stateOf(session) === 'needs_you' && words(ui('center_subagent_not_answer', { name })),
      h('button', { class: 'btn sec', type: 'button', 'data-key': 'see', onclick: () => choose({ machine: chosen.machine, session: chosen.session }) }, ui('center_subagent_see', { name })),
    ];
  }

  const countOf = (tasks) => {
    const n = (state) => tasks.filter(({ status }) => status === state).length;
    return { done: n('done'), doing: n('in_progress'), blocked: n('blocked'), total: tasks.length };
  };
  const todoPanel = (todo, tasks) => h('div', { class: 'center-plan' }, h('h3', {}, ui('center_todo'), h('span', {}, todoCount(todo))), todoBar(todo), tasks && todoList(tasks));

  // The question `q` of the chosen session, to answer it there, or why not.
  function questionPanel(q, about, { machine, session }) {
    if (!q?.req.here) {
      const reading = q && online(machine) && unread(q);
      const told = q && details?.data?.dialog?.id === q.req.id;
      return h('div', { class: 'ask' }, about?.of > 1 && h('p', { class: 'qh' }, ui('center_question_of', about)), h('p', { class: 'q' }, q ? shownCard(q.req).title : ui('center_unsaid')), aboutQuestion(about), about?.descriptions && h('ul', { class: 'ask-options' }, Object.entries(about.descriptions).map(([label, text]) => h('li', {}, h('b', {}, label), text && ` ${text}`))),
        q && h('p', { class: 'msg', role: 'status' }, reading ? ui('center_subagent_reading') : [online(machine) && !told && `${ui('center_subagent_unread')} `, ui('center_in_session')]));
    }
    const target = chosen;
    const free = () => fresh() && !q.busy && !q.done && !lists.has(keyOf(target));
    const { marks, own: words } = q.req;
    return [askCard(q, { machine, session, about, field: q.req.method === 'editor', off: !online(machine), sending: lists.has(keyOf(target)),
      marks: marks && marked(q), mark: (at) => {
        if (!free()) return;
        pressedAt = -Infinity; // a mark sends nothing: a tap after it is no second tap
        q.marks = marked(q).map((on, n) => (n === at ? !on : on));
        draw();
      },
      answer: (payload) => {
        if (!free() || !online(findSession(target.machine, target.session).machine)) return;
        if (marks && payload.value) sendList(target, q, payload.value);
        else finish(target, q, payload);
      } }),
    (words || q.req.method === 'input') && h('p', { class: 'session-summary' }, ui('center_or_write'))];
  }

  // The chosen session: what the phone knows of it, its question, and the way
  // into its conversation.
  function drawPanel() {
    const { machine, session } = findSession(chosen?.machine, chosen?.session);
    const held = panel.contains(document.activeElement);
    panel.hidden = !chosen;
    const said = session && stateOf(session);
    const q = questionOf(chosen);
    const age = session?.question?.asked ? ago(session.question.asked) : null;
    const line = session && (said === 'failed' ? reason(session) : actionLine(machine, session));
    const todo = session && todoOf(session);
    // What was read holds only of the to-do the list says now, or of a session
    // at rest, whose card has the one it left, as on the desktop.
    const tasks = !isStale() && details?.of?.todo === JSON.stringify(todo || null) && details.data?.todo;
    const about = known(q);
    const crew = session && crewOf(session);
    // What was read of them holds under the list it was read with: another one
    // says that they changed, or that their session rests or works again.
    const same = crew && details?.of?.crew === JSON.stringify(crew);
    // They are read as launched, and the list says the last ones first.
    const crewRead = details?.data?.subagents && [...details.data.subagents].reverse();
    const all = (same && crewRead?.length && crewRead) || crew?.shown;
    // The list says its state; of one it only counts, what was read does.
    const rests = session && !crew && details?.of?.crew === 'null' && ['idle', 'asleep', 'failed'].includes(said);
    const ended = rests && crewRead;
    const told = (crew || rests) && chosen.agent ? details?.data?.subagent : null;
    const entry = crew?.shown.find(({ id }) => id === chosen.agent);
    // One it only counts keeps what was read until it is read again, unless it
    // was at work and its session no longer is.
    const counted = rests || crew?.more > 0 && (['needs_you', 'working'].includes(said) || !['running', 'waiting'].includes(told?.state));
    const read = told && (same || (entry ? entry.state === told.state : counted)) ? told : null;
    const one = entry || read;
    if (one) person = one;
    const href = chosen && sessionHref(chosen.machine, chosen.session);
    const card = !chosen?.agent && !isStale() && details?.data;
    const nothing = card && details.over && !card.asked && !card.said && !card.steps;
    show(panel, [cards, card, nothing, tasks, ended, [...wholeText], chosen, said, session?.title, session?.cwd, project(session), session?.error, machineName(machine), machine?.status, isStale(), age,
      state.latest.get(draftKey()), q && { ...q, draft: null }, q && unread(q), lists.has(draftKey()), wholeCrew, line, todo, tasks, about, wholeTodo, crew, all, one, read, person, details && [details.failed, Boolean(details.data)]], () => (!chosen ? [] : !session ? h('h2', { tabindex: '-1' }, ui('center_gone')) : chosen.agent ? agentPanel(session, one, read) : [
      cardBack(),
      h('h2', { tabindex: '-1' }, sessionTitle(session)),
      h('p', { class: 'center-facts' }, h('span', { class: `center-state ${CENTER_STATES[said][0]}` }, ui(CENTER_STATES[said][1])),
        ` · ${[project(session), machineName(machine), age && age !== 'now' ? ui('center_waits', { time: age }) : said !== 'needs_you' && sinceText({ machine, session })].filter(Boolean).join(' · ')}`),
      session.cwd && pathView(session.cwd),
      line && (['failed', 'working'].includes(said) || !card?.said) && h('p', { class: 'center-line' }, line),
      said === 'needs_you' && questionPanel(q, about, { machine, session }),
      h('a', { class: 'btn sec', href, 'data-key': 'open' }, ui('center_open')),
      card?.asked && part(ui('center_asked'), askedText(card.asked)),
      card?.steps && part(ui('center_subagent_did'), stepList(card.steps)),
      card?.said && part(ui('center_subagent_said'), saidText(card.said)),
      nothing && words(details.failed ? ui('center_subagent_unread') : card.card ? ui('center_subagent_did_unknown') : ui('center_card_old', { machine: machineName(machine) })),
      details && !details.over && !details.data && !q && h('p', { class: 'center-line', role: 'status' }, ui('center_subagent_reading')),
      (todo || tasks?.length > 0) && todoPanel(todo || countOf(tasks), tasks),
      (crew || ended?.length > 0) && h('div', { class: 'center-plan' }, h('h3', {}, ui('center_subagents')),
        crew ? crewPanel({ machine, session }, all, all === crew.shown || all.length > CREW_MOST ? crew.shown.length + crew.more : all.length) : crewPanel({ machine, session }, ended, ended.length)),
      card && figures([['model', [card.model, card.effort].filter(Boolean).join(' · ')], ['context', card.context && contextText(card.context)]]),
    ]));
    if (held && !panel.contains(document.activeElement)) panel.querySelector('h2')?.focus();
  }

  function sessionButton(x, { question = false, why = false } = {}) {
    const { machine, session } = x;
    const [group, word] = CENTER_STATES[stateOf(session)];
    const { asked } = session.question || {};
    const { title } = shownCard(session.question || {});
    const k = key(machine.id, session.id);
    const kind = question ? 'ask' : why ? 'failed' : 'row';
    const todo = kind === 'row' && todoOf(session);
    // What it did last, or how it stopped, unless its reason is said above.
    const line = kind === 'row' && !todo && stateOf(session) !== 'failed' && actionLine(machine, session);
    const facts = [project(session), kind !== 'row' && machineName(machine)].filter(Boolean).join(' · ');
    // On the line of the facts, so no row grows for it.
    const words = kind === 'row' && wroteOf(machine, session);
    return h('button', { class: `card session-row center-${kind}`, type: 'button', 'aria-pressed': String(k === draftKey()),
      'data-key': `${kind}-${k}`, onclick: () => toggle(x) },
    h('span', { class: `state-tile ${group}`, 'aria-hidden': 'true' }, icon('bot')),
    h('span', { class: 'session-copy' },
      question ? [h('strong', { class: 'ct' }, title || ui(session.question ? 'ask_allow' : 'center_unsaid')), h('span', {}, sessionTitle(session))]
        : h('strong', { class: 'ct' }, sessionTitle(session)),
      why && h('span', { class: 'center-why' }, reason(session)),
      h('small', { title: session.cwd, class: words ? 'center-wrote' : '' }, words && [h('b', {}, words), ' · '], facts, kind !== 'ask' && sinceText(x) && [facts && ' · ', h('time', { datetime: new Date(session.since).toISOString() }, sinceText(x))]),
      line && h('span', { class: 'ca' }, line),
      todo && h('span', { class: 'center-todo' }, todoBar(todo), h('span', {}, todo.now), h('span', {}, todoCount(todo)))),
    question ? asked && h('span', { class: 'time' }, agoText(asked)) : h('span', { class: `center-state ${group}` }, ui(word)));
  }
  // How long it has been as it is; an unreachable machine's can't be known.
  const sinceText = ({ machine, session }) => {
    if (!validTime(session.since) || !session.since || machine.status === 'unreachable') return '';
    return agoText(session.since);
  };
  const rows = (items, options) => h('ul', { class: 'cards session-rows' }, items.map((x) => {
    const crew = !options && crewOf(x.session);
    return h('li', {}, sessionButton(x, options), crew && crewList(x, crew.shown, crew.more));
  }));
  const rowSays = ({ machine, session }) => [machine.id, session.id, stateOf(session), sessionTitle(session), project(session), session.cwd, sinceText({ machine, session }),
    todoOf(session), crewOf(session), wroteOf(machine, session), session.error, session.restored, session.interrupted, state.latest.get(key(machine.id, session.id))];

  function drawForYou() {
    const need = needing();
    const known = !isStale() && (state.machines || []).every((m) => m.sessionsKnown !== false);
    show(forYou, [need.map((x) => [rowSays(x), machineName(x.machine), x.session.question?.title, x.session.question?.asked && ago(x.session.question.asked)]),
      draftKey(), known, state.machines?.length], () => (!state.machines ? h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), ui('loading_sessions')) : !state.machines.length ? noMachines()
      : need.length ? [h('h2', { class: 'shead need' }, h('i', { class: 'session-dot', 'aria-hidden': 'true' }), ui('center_for_you', { n: need.length })), rows(need, { question: true })]
        : h('p', { class: 'session-empty' }, ui(known ? 'center_nobody' : 'center_nobody_known'))));
  }

  function drawFailed() {
    const items = everyone().filter(({ session }) => stateOf(session) === 'failed');
    show(failed, [items.map((x) => [rowSays(x), machineName(x.machine), reason(x.session)]), draftKey()], () => (items.length
      ? [h('h2', { class: 'shead error' }, h('i', { class: 'session-dot', 'aria-hidden': 'true' }), ui('center_failed_n', { n: items.length })), rows(items, { why: true })] : []));
  }

  function foldSays(quiet) {
    const counts = new Map();
    for (const { session } of quiet) counts.set(stateOf(session), (counts.get(stateOf(session)) || 0) + 1);
    return [...counts].map(([said, n]) => ui(`center_fold_${said}`, { n })).join(' · ');
  }

  // Every session, by machine: all of them, or the ones the search and the
  // filter ask for.
  function drawBoxes() {
    const listed = [...(state.machines || [])].sort((a, b) => (a.center?.place ?? 0) - (b.center?.place ?? 0));
    const selected = listed.find((machine) => machine.id === state.filter);
    if (!selected) state.filter = null;
    const query = search.value?.trim().toLocaleLowerCase() || '';
    const wanted = (session) => !query || [sessionTitle(session), session.cwd].some((text) => text?.toLocaleLowerCase().includes(query));
    const machines = (selected ? [selected] : listed).map((machine) => ({ machine, sessions: (machine.sessions || []).filter(wanted) }))
      .filter(({ sessions }) => !query || sessions.length);
    const n = machines.reduce((sum, { sessions }) => sum + sessions.length, 0);
    finding.hidden = !listed.length;
    filters.hidden = listed.length < 2;
    show(filters, [state.filter, listed.map((m) => [m.id, m.name, m.status])], () => filterRow(listed, drawBoxes));
    const text = [sessionCount(n), selected ? selected.name : listed.length === 1 ? listed[0].name : ui('all_machines')].join(' · ');
    if (count.textContent !== text) count.textContent = text;
    show(boxes, [draftKey(), isStale(), query, [...state.unfolded], listed.length, machines.map(({ machine: m, sessions }) => [m.id, m.status, m.os, m.lastSeen && lastSeen(m), m.center, sessions.map((session) => rowSays({ machine: m, session }))])],
      () => (query && !n ? h('p', { class: 'session-empty' }, ui('no_matching_sessions')) : machines.map(({ machine, sessions }) => {
        const status = machine.status === 'connected' ? null : machine.status === 'connecting' ? ui('center_connecting') : unreachableText(machine);
        const pick = (ids) => ids.map((id) => ({ machine, session: sessions.find((x) => x.id === id) })).filter((x) => x.session);
        const folded = machine.center?.folded || [];
        const rest = folded.flatMap(({ sessions: ids }) => pick(ids));
        // A search shows what it finds, folded or not, in one list.
        const cards = [...pick(machine.center?.cards || []), ...(query ? rest : [])];
        const quiet = query ? [] : rest;
        const open = state.unfolded.has(machine.id);
        return h('section', { class: 'center-box' },
          h('h2', {}, icon(osIcon(machine.os)), machineName(machine), status && h('small', {}, ` ${status}`)),
          cards.length > 0 && rows(cards),
          quiet.length > 0 && h('button', { class: 'ghost center-fold', type: 'button', 'aria-expanded': String(open), 'data-key': `fold-${machine.id}`, onclick: () => {
            if (!state.unfolded.delete(machine.id)) state.unfolded.add(machine.id);
            draw();
          } }, foldSays(quiet), icon('chev', 'tw')),
          open && quiet.length > 0 && rows(quiet),
          !cards.length && !folded.length && !status && h('p', { class: 'session-summary' }, ui('center_no_sessions')));
      })));
  }

  function draw(news = false) {
    passWords();
    passLists();
    moveOn();
    readDetails(news === true);
    sections.updateBadge();
    drawInput();
    drawPanel();
    drawForYou();
    drawFailed();
    drawBoxes();
    drawLast();
    air.follow();
  }
  document.addEventListener('visibilitychange', seen);
  centerScreen = {
    sent(k) {
      if (k === draftKey()) input.value = '';
      drawInput();
    },
    ended(k, whom, text, bad) {
      say(k === draftKey() ? text : `“${whom}”: ${text}`, bad);
      input.value = centerDrafts.get(draftKey()) || '';
      draw();
    },
  };
  const screenOf = centerScreen;
  cards = globalThis.history?.state?.cards || [];
  if (cards.length && key(cards[0].machine, cards[0].session) === justClosed) openCards([]);
  justClosed = null;
  if (cards.length) {
    // Back from a conversation opened in it: the card as it was.
    const { machine, session, agent, one } = cards.at(-1);
    chosen = { machine, session, ...(agent && { agent }) };
    person = one || null;
    details = was?.details || null;
  }
  input.value = centerDrafts.get(draftKey()) || '';
  draw();
  const stopTick = every(30000, () => {
    // What the chosen one does goes on without the list saying so.
    const works = chosen && ['needs_you', 'working'].includes(stateOf(findSession(chosen.machine, chosen.session).session));
    if (document.visibilityState === 'visible' && details && (chosen.agent ? ['running', 'waiting'].includes(details.data?.subagent?.state) : works)) details.wanted = null;
    draw();
  });
  return { machines: () => draw(true), messages: heard, back,
    keep: () => ({ before, wholeTodo, wholeCrew, wholeText: [...wholeText], search: search.value, details: details && { ...details, wanted: null } }),
    focusReturn() {
      if (!cards.length) return false;
      panel.querySelector('h2')?.focus();
      return true;
    },
    leave() {
      left = true;
      if (centerScreen === screenOf) centerScreen = null;
      picker?.close();
      stopTick();
      air.clear();
      document.removeEventListener('visibilitychange', seen);
    } };
}

// What the agent said so that a question can be answered away from its
// conversation: only the parts that came.
function aboutQuestion(about) {
  const parts = ['happening', 'done', 'risk', 'recommendation', 'ifUnanswered'].filter((part) => about?.context?.[part]);
  return parts.length ? h('dl', { class: 'ask-about' }, parts.map((part) => [h('dt', {}, ui(`about_${part}`)), h('dd', {}, about.context[part])])) : null;
}

// A to-do's tasks, each with its state in a mark and a word.
function planList(tasks) {
  const mark = { done: '✓', in_progress: '◐', blocked: '!', dropped: '–', pending: '' };
  return h('ol', { class: 'plan' }, tasks.map((x) => h('li', { class: x.status },
    h('span', { class: 'ck' }, mark[x.status] || ''),
    h('span', { class: 'pt' }, x.title, x.note ? h('span', { class: 'pn' }, x.note) : null),
    h('span', { class: 'ps' }, ui(`plan_${x.status}`)))));
}

const splitOnce = (text, by) => {
  const at = text.indexOf(by);
  return at < 0 ? [] : [text.slice(0, at), text.slice(at + by.length)];
};

// A question as the reader sees it: the permission and trust cards of the
// Claude and Antigravity agents, which ask in English, in the phone's language;
// any other as it came. The app's own rule (`select_labels`,
// session/view/dialogs.rs) over the same catalog. Only to show: an answer
// carries the option as it came.
function shownCard({ title, options }) {
  const card = Array.isArray(options) && title && (trustCard(title, options) || permissionCard(title, options));
  return card || { title, options };
}
const wireText = (name) => english?.[`session.${name}`] ?? '';
const cardText = (name, vars = {}) => fill((words || botTexts)?.[`session.${name}`] || wireText(name), vars);

function permissionCard(title, options) {
  const [before, after] = splitOnce(wireText('permission.ask'), '{tool}');
  if (!before || !after) return null; // an older page, without these texts
  const [role, rest] = splitOnce(title, before);
  const [tool, subject] = splitOnce(rest ?? '', after);
  // A role's name can come before it.
  if (!tool || tool.includes('\n') || (role && !role.endsWith(': ')) || (subject && !subject.startsWith(' '))) return null;
  const names = options.length === 2 ? ['once', 'deny']
    : options.length === 3 ? ['once', options[1] === wireText('permission.edits') ? 'edits' : 'session', 'deny'] : [];
  const found = options.map((option) => names.find((name) => wireText(`permission.${name}`) === option));
  if (!names.length || !names.every((name) => found.includes(name))) return null;
  return { title: `${role}${cardText('permission.ask', { tool })}${subject}`, options: found.map((name) => cardText(`permission.${name}`)) };
}

function trustCard(title, options) {
  const names = [['yes', 'no'], ['open', 'do_not_open']]
    .find((pair) => options.length === 2 && pair.every((name, i) => wireText(`trust.${name}`) === options[i]));
  const [before, after] = splitOnce(wireText('trust.asks'), '{agent}');
  const [heading, folder] = splitOnce(title, '\n');
  if (!names || !before || !after || folder == null) return null;
  const [role, rest] = splitOnce(heading, before);
  const [agent, more] = splitOnce(rest ?? '', after);
  if (agent == null || (more && more !== ` ${fill(wireText('trust.only'), { agent })}`)) return null;
  const says = [cardText('trust.asks', { agent }), more && cardText('trust.only', { agent })].filter(Boolean).join(' ');
  return { title: `${role}${says}\n${folder}`, options: names.map((name) => cardText(`trust.${name}`)) };
}

// A question the agent waits on: `answer` gets what is chosen. With `field`
// false the words are written elsewhere, beside what says whose question it is.
// `about` is what the agent said of it, when it came (api/session-details).
// With `marks`, which options of a list that takes several are marked, `mark`
// changes one and only what ends the list answers. `off`: nothing can be sent
// now; `sending`: what was marked is on its way.
function askCard(q, { machine, session, answer, field: written = true, about = null, marks = null, mark, off = false, sending = false }) {
  const r = q.req;
  const id = `ask-${r.id}`;
  const disabled = q.busy || q.done || off || sending;
  const shown = shownCard(r);
  let body;
  if (r.method === 'confirm') {
    body = [
      r.message ? h('div', { class: 'cmd' }, r.message) : null,
      h('div', { class: 'acts' },
        h('button', { class: 'btn sec', type: 'button', disabled, 'data-key': `${id}-deny`, onclick: () => answer({ confirmed: false }) }, ui('ask_deny')),
        h('button', { class: 'btn primary', type: 'button', disabled, 'data-key': `${id}-ok`, onclick: () => answer({ confirmed: true }) }, ui('ask_approve'))),
    ];
  } else if (r.method === 'select') {
    body = [
      r.message ? h('p', { class: 'msg' }, r.message) : null,
      marks && h('div', { class: 'choices', role: 'group', 'aria-labelledby': `${id}-q` }, r.marks.map((one, i) => one
        && h('button', { class: 'btn sec', type: 'button', role: 'checkbox', 'aria-checked': String(marks[i]), disabled, 'data-key': `${id}-${i}`, onclick: () => mark(i) },
          h('span', { class: `ck ${marks[i] ? 'done' : ''}`, 'aria-hidden': 'true' }, marks[i] && icon('check', 'm')),
          about?.descriptions?.[one.label] ? h('span', { class: 'described' }, one.label, h('small', {}, about.descriptions[one.label])) : one.label))),
      marks ? h('div', { class: 'acts' }, r.options.filter((option, i) => !r.marks[i] && option !== r.own).map((option, i) => h('button', { class: 'btn primary', type: 'button', disabled, 'data-key': `${id}-end-${i}`, onclick: () => answer({ value: option }) }, option)))
      : h('div', { class: 'choices' }, (r.options || []).filter((option) => option !== r.own).map((option, i) => {
        const label = typeof option === 'string' ? option : option?.label ?? String(option);
        const read = shown.options === r.options ? label : shown.options[i];
        return h('button', { class: 'btn sec', type: 'button', disabled, 'data-key': `${id}-${i}`, onclick: () => answer({ value: label }) },
        about?.descriptions?.[label] ? h('span', { class: 'described' }, read, h('small', {}, about.descriptions[label])) : read, icon('chev', 'go'));
      })),
      h('button', { class: 'ghost dismiss', type: 'button', disabled, 'data-key': `${id}-x`, onclick: () => answer({ cancelled: true }) }, ui('ask_dismiss')),
    ];
  } else if (!written) {
    body = h('button', { class: 'ghost dismiss', type: 'button', disabled, 'data-key': `${id}-x`, onclick: () => answer({ cancelled: true }) }, ui('ask_dismiss'));
  } else {
    const field = r.method === 'editor'
      ? h('textarea', { id: `${id}-v`, disabled }, r.prefill || '')
      : h('input', { id: `${id}-v`, type: 'text', placeholder: r.placeholder || '', disabled, autocomplete: 'off' });
    field.dataset.key = `${id}-v`;
    if (q.draft != null) field.value = q.draft;
    field.addEventListener('input', () => { q.draft = field.value; });
    body = h('form', { class: 'choices', onsubmit: (e) => {
      e.preventDefault();
      answer({ value: field.value });
    } },
    h('label', { class: 'sr', for: `${id}-v` }, r.title || ui('ask_answer')),
    field,
    h('div', { class: 'acts' },
      h('button', { class: 'btn sec', type: 'button', disabled, 'data-key': `${id}-x`, onclick: () => answer({ cancelled: true }) }, ui('ask_cancel')),
      h('button', { class: 'btn primary', type: 'submit', disabled, 'data-key': `${id}-ok` }, ui('ask_send'))));
  }
  return h('article', { class: 'ask', 'aria-labelledby': `${id}-q` },
    h('p', { class: 'qh' }, icon('error', 'm'), [about?.of > 1 ? ui('center_question_of', about) : ui('question'), ...(written ? [basename(session?.cwd), machine?.name] : [])].filter(Boolean).join(' · ')),
    h('h2', { class: 'q', id: `${id}-q` }, shown.title || ui(r.method === 'confirm' ? 'ask_allow' : 'ask_untitled')),
    aboutQuestion(about),
    body,
    h('p', { class: 'outcome', role: 'status' }, q.busy || sending ? ui('ask_sending') : q.done ? ui('ask_answered') : ''),
    h('p', { class: 'err', role: 'alert' }, q.error));
}

// ---------------------------------------------------------------------------
// 3 · Conversation

const TOOL_TITLES = { bash: 'Bash', edit: 'Edit', write: 'Write', read: 'Read', grep: 'Grep', find: 'Find', ls: 'List', todo: 'Todo' };
const TOOL_VERBS = { bash: 'Running', edit: 'Editing', write: 'Writing', read: 'Reading', grep: 'Searching', find: 'Finding', ls: 'Listing' };
const DIALOGS = new Set(['confirm', 'select', 'input', 'editor']);
const AGENT_WAKE = '[System-generated Gentle Agents notification, not written by the user]';
const PATH_TOOLS = new Set(['edit', 'write', 'read', 'ls']);
const OUTPUT_LINES = 400;
const GONE_AFTER = 3; // refused session streams before asking whether it still exists
const LOST_TRIES = 5; // times a lost session is asked for again while its machine says it is connected

function toolTitle(name) {
  if (TOOL_TITLES[name]) return TOOL_TITLES[name];
  const words = String(name || 'tool').replace(/_/g, ' ');
  return words.charAt(0).toUpperCase() + words.slice(1);
}

function toolSubject(name, args) {
  const a = args || {};
  const pick = (...keys) => keys.map((k) => a[k]).find((v) => typeof v === 'string' && v) || '';
  switch (name) {
    case 'bash': return firstLine(pick('command'));
    case 'edit': case 'write': case 'read': case 'ls': return pick('path');
    case 'grep': case 'find': return pick('pattern');
    case 'todo': return pick('action');
    default: return firstLine(pick('path', 'command', 'query', 'url', 'pattern', 'prompt', 'task'));
  }
}

// A tool call's one quiet line, like the desktop app's collapsed tool rows:
// the file name of a path, a command's or prompt's first line, a subagent's
// label.
export function toolLine(item) {
  const result = toolResult(item);
  if (item.kind === 'shell') return { name: 'Shell', subject: firstLine(item.command), result };
  const a = item.args || {};
  if (item.name === 'gentle_ui') {
    const kind = item.details?.kind || a.kind;
    const verb = { show: 'Shown', update: 'Updated', close: 'Closed' }[a.action];
    return {
      name: kindName(kind),
      subject: firstLine(item.details?.title || a.title || a.id || ''),
      result: item.status === 'done' && verb ? { text: verb } : result,
    };
  }
  const line = (v) => (typeof v === 'string' ? firstLine(v) : '');
  const subject = PATH_TOOLS.has(item.name) ? basename(toolSubject(item.name, a))
    : item.name === 'subagent_run' ? line(a.label) || line(a.prompt) || line(a.task) || line(shownAgent(a.agent))
      : toolSubject(item.name, a);
  return { name: toolTitle(item.name), subject, result };
}

function argsText(item) {
  if (item.kind === 'shell') return item.command;
  return Object.entries(item.args || {}).map(([k, v]) => {
    const text = typeof v === 'string' ? v : JSON.stringify(v, null, 2);
    return text.includes('\n') ? `${k}:\n${text}` : `${k}: ${text}`;
  }).join('\n');
}

function textOf(content) {
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  return content.filter((b) => b?.type === 'text').map((b) => b.text || '').join('\n');
}

// A message's or tool result's images, as the desktop shows them: a PNG,
// JPEG, WebP or GIF with its base64 data, or with the reference the server
// sent a large one by instead (fetched when shown); any other kind is left out.
function imagesOf(content) {
  const present = (v) => typeof v === 'string' && v;
  return (Array.isArray(content) ? content : [])
    .filter((b) => b?.type === 'image' && IMAGE_TYPES.has(b.mimeType) && (present(b.data) || present(b.ref)))
    .map((b) => (present(b.data) ? { mimeType: b.mimeType, data: b.data } : { mimeType: b.mimeType, ref: b.ref }));
}

export function blocksOf(content) {
  if (typeof content === 'string') return [{ type: 'text', text: content }];
  return (Array.isArray(content) ? content : []).map((b) => (b?.type === 'thinking' ? thoughtOf(b.thinking) : { type: b?.type, text: b?.text || '' }));
}

// The most characters of one thought the phone keeps.
const THOUGHT_LIMIT = 16_000;

// `done` once it is written whole, though its message goes on; `cut` once it
// passed the limit.
function thoughtOf(text, done = false) {
  const whole = String(text || '');
  // Never half of a character that takes two places.
  const cut = whole.length > THOUGHT_LIMIT;
  return { type: 'thinking', done, cut, text: cut ? `${whole.slice(0, THOUGHT_LIMIT).replace(/[\uD800-\uDBFF]$/, '')}…` : whole };
}

function diffCounts(diff) {
  let added = 0;
  let removed = 0;
  for (const line of diff.split('\n')) {
    if (line.startsWith('+')) added++;
    else if (line.startsWith('-')) removed++;
  }
  return [added, removed];
}

// `cargo test` (summed over crates), `node --test`, or a line like
// `Tests: 1 failed, 40 passed` / `=== 20 passed in 1.2s ===`.
export function testSummary(output) {
  const cargo = [...output.matchAll(/test result: \w+\. (\d+) passed; (\d+) failed/g)];
  if (cargo.length) {
    const sum = (i) => cargo.reduce((n, m) => n + Number(m[i]), 0);
    return { passed: sum(1), failed: sum(2) };
  }
  const nodePass = /^# pass (\d+)/m.exec(output);
  const nodeFail = /^# fail (\d+)/m.exec(output);
  if (nodePass) return { passed: Number(nodePass[1]), failed: Number(nodeFail?.[1] || 0) };
  const line = output.split('\n').reverse().find((l) => /\b\d+ passed\b/i.test(l));
  if (!line) return null;
  return {
    passed: Number(/(\d+) passed/i.exec(line)[1]),
    failed: Number(/(\d+) failed/i.exec(line)?.[1] || 0),
  };
}

export function toolResult(tool) {
  if (tool.status === 'running') return { text: 'Running…' };
  const output = tool.output || '';
  const lines = output.split('\n').map((l) => l.trimEnd()).filter(Boolean);
  const failed = tool.status === 'failed';
  if (tool.name === 'bash' || tool.kind === 'shell') {
    const tests = testSummary(output);
    const code = tool.kind === 'shell'
      ? tool.exitCode
      : /(?:exited with code|exit code|exit status)\s*:?\s*(-?\d+)/i.exec(output)?.[1];
    const testText = tests ? `${tests.passed.toLocaleString()} passed · ${tests.failed.toLocaleString()} failed` : '';
    if (failed || (code != null && Number(code) !== 0)) {
      return { text: [code != null ? `Exit code ${code}` : 'Failed', testText].filter(Boolean).join(' · '), tone: 'bad' };
    }
    if (tests) return { text: testText, tone: tests.failed ? 'bad' : 'ok' };
    return { text: lines.length ? clip(lines.at(-1), 160) : 'Done' };
  }
  if (failed) return { text: clip(lines[0] || 'Failed', 160), tone: 'bad' };
  if (tool.name === 'edit' && typeof tool.details?.diff === 'string') {
    const [added, removed] = diffCounts(tool.details.diff);
    return { text: `Added ${plural(added, 'line')}, removed ${removed.toLocaleString()}` };
  }
  if (tool.name === 'write' && typeof tool.args?.content === 'string') {
    return { text: `Wrote ${plural(tool.args.content.split('\n').length, 'line')}` };
  }
  if (tool.name === 'read') return { text: `Read ${plural(output.split('\n').length, 'line')}` };
  return { text: clip(lines[0] || 'Done', 160) };
}

// Pi's edit diff: `+12 text`, `-3 text`, ` 4 context`, and `   ...` gaps.
export function diffRows(diff) {
  return diff.split('\n').filter((l) => l.length).map((line) => {
    const m = /^([+\- ])\s*(\d+)?\s?(.*)$/.exec(line);
    if (!m) return { kind: 'ctx', sign: ' ', num: '', text: line };
    const kind = m[1] === '+' ? 'add' : m[1] === '-' ? 'del' : m[2] ? 'ctx' : 'gap';
    return { kind, sign: m[1] === '-' ? '−' : m[1] === '+' ? '+' : ' ', num: m[2] || '', text: m[3] };
  });
}

// A git unified diff as rows: hunk heads, added, removed and context lines.
// Only the lines before the first hunk are the file's header: a removed
// line that reads `-- comment` stays.
export function unifiedRows(text) {
  const lines = String(text).split('\n');
  if (lines.at(-1) === '') lines.pop();
  const first = lines.findIndex((l) => l.startsWith('@@'));
  return (first < 0 ? lines : lines.slice(first)).map((l) => (l.startsWith('@@')
    ? { kind: 'gap', text: l }
    : { kind: l[0] === '+' ? 'add' : l[0] === '-' ? 'del' : 'ctx', text: l.slice(1) }));
}

// A changed file's diff as the sheet shows it: the diff, and a note when the
// computer cut it short. Never an empty node: `replaceChildren` would print it.
export function diffNodes(data) {
  return [unifiedDiff(data?.diff || ''), data?.truncated ? h('p', { class: 'line' }, 'The diff was cut short; see the rest on the computer.') : null].filter(Boolean);
}

function unifiedDiff(text) {
  const rows = unifiedRows(text);
  if (!rows.length) return h('p', { class: 'line' }, 'No difference.');
  return diffBlock(rows.slice(0, 3000));
}

function diffList(rows, label) {
  return h('ul', { class: 'diff', 'aria-label': label },
    rows.map((r) => h('li', { class: r.kind }, h('span', { class: 'ln' }, r.num), h('span', { class: 'sg' }, r.sign), h('span', {}, r.text))));
}

function outputBlock(output) {
  if (!output || !output.trim()) return null;
  let lines = output.replace(/\n+$/, '').split('\n');
  const total = lines.length;
  let note = null;
  if (total > OUTPUT_LINES) {
    lines = lines.slice(-OUTPUT_LINES);
    note = h('p', { class: 'line' }, `Showing the last ${OUTPUT_LINES} of ${total.toLocaleString()} lines`);
  }
  return [note, h('pre', { 'aria-label': 'Output' }, lines.join('\n'))];
}

// The full arguments and output of an expanded tool call.
function toolDetail(item) {
  const diff = item.name === 'edit' && typeof item.details?.diff === 'string' ? diffRows(item.details.diff) : null;
  const input = argsText(item);
  return [
    input ? h('pre', { class: 'in', 'aria-label': 'Arguments' }, input) : null,
    diff ? diffList(diff, 'Diff') : outputBlock(item.output),
  ].flat().filter(Boolean);
}

// Collapsed to one line; a tap shows the arguments and output until tapped
// again. `expanded` holds the open calls' ids, so re-renders keep them open.
function toolRow(item, expanded, reveal, fetchImage) {
  const { name, subject, result } = toolLine(item);
  const key = item.id;
  const detail = h('div', { class: 'tool-detail', id: `tool-${key}` });
  const button = h('button', {
    class: 'tool-line', type: 'button', 'aria-expanded': 'false', 'aria-controls': `tool-${key}`,
    onclick: () => {
      const open = !expanded.has(key);
      show(open);
      if (open) reveal?.(detail);
    },
  },
  h('span', { class: 'b', 'aria-hidden': 'true' }, '●'),
  h('span', { class: 'name' }, name),
  subject ? h('span', { class: 'arg' }, subject) : null,
  h('span', { class: `res ${result.tone || ''}`.trim() }, result.text),
  h('span', { class: 'sr' }, `, ${item.status}`),
  icon('chev', 'tw'));
  function show(open) {
    if (open) expanded.add(key);
    else expanded.delete(key);
    button.setAttribute('aria-expanded', String(open));
    detail.hidden = !open;
    detail.replaceChildren(...(open ? toolDetail(item) : []));
  }
  const row = h('div', { class: `tool ${item.status}` }, button, imageStrip(item.images, fetchImage, item.held), detail);
  show(expanded.has(key));
  return row;
}

// Whether conversations show the thoughts: chosen in Settings, for this phone
// alone. Kept only when they are hidden; without storage, until the page goes.
const THOUGHTS_KEY = 'gentle-shell.thoughts';
let thoughtsHidden = null; // null: not read yet

function thoughtsShown() {
  if (thoughtsHidden == null) {
    try {
      thoughtsHidden = globalThis.localStorage?.getItem(THOUGHTS_KEY) === 'hidden';
    } catch {
      thoughtsHidden = false;
    }
  }
  return !thoughtsHidden;
}

export function showThoughts(shown) {
  thoughtsHidden = !shown;
  try {
    if (shown) globalThis.localStorage?.removeItem(THOUGHTS_KEY);
    else globalThis.localStorage?.setItem(THOUGHTS_KEY, 'hidden');
  } catch {
    // Storage refused: it lasts until the page is loaded again.
  }
}

// What the agent thinks, or says between its tools (providers send both as a
// thought): whole while it is being written (`live`), then its first lines,
// and a tap shows the rest.
function thoughtRow(text, key, live, expanded, reveal) {
  const button = h('button', {
    class: 'thought', type: 'button', 'data-key': `thought-${key}`,
    onclick: () => {
      if (live) return;
      const open = !expanded.delete(key);
      if (open) expanded.add(key);
      show(open);
      if (open) reveal?.(button);
    },
  },
  h('span', { class: 'eyebrow' }, ui(live ? 'thinking' : 'thought')),
  h('span', { class: 'thought-text' }, text));
  const show = (open) => button.setAttribute('aria-expanded', String(open));
  show(live || expanded.has(key));
  return button;
}

// A thought keeps the keyboard's focus when its message is drawn again: which
// one has it in `region`, and back to it there.
function focusedThought(region) {
  const focused = document.activeElement;
  return focused && region.contains(focused) ? focused.getAttribute('data-key') : null;
}

function focusThought(region, key) {
  if (key) [...region.querySelectorAll('.thought')].find((el) => el.getAttribute('data-key') === key)?.focus({ preventScroll: true });
}

// Thumbnails of a message's or a tool's images; a tap shows one full size.
// One sent by reference is fetched with `fetchImage` once (every draw waits
// on the same fetch) and kept on the image.
// `held` ones take the same room before they load as after: above the reader,
// growing would move what they read.
function imageStrip(images, fetchImage, held = false) {
  if (!images?.length) return null;
  return h('ul', { class: held ? 'shots held' : 'shots', 'aria-label': 'Images' }, images.map((img, i) => {
    const name = `Image ${i + 1}`;
    const thumb = h('img', { alt: name });
    const show = () => thumb.setAttribute('src', `data:${img.mimeType};base64,${img.data}`);
    if (img.data) show();
    else if (img.ref && fetchImage) {
      img.fetching ??= fetchImage(img.ref).then((got) => {
        if (typeof got?.data === 'string') img.data = got.data;
      }, () => {});
      img.fetching.then(() => { if (img.data) show(); });
    }
    // Opened while it is still fetched, the full-size image fills in once
    // it arrives.
    const open = () => {
      const full = h('img', { class: 'shot-full', src: thumb.getAttribute('src') || '', alt: name });
      if (!img.data && img.fetching) {
        img.fetching.then(() => { if (img.data) full.setAttribute('src', `data:${img.mimeType};base64,${img.data}`); });
      }
      openSheet(name, full, { full: true });
    };
    return h('li', {}, h('button', {
      class: 'shot', type: 'button', 'aria-label': `Open image ${i + 1}`, onclick: open,
    }, thumb));
  }));
}

// The name of a sent file, without the ` (on machine)` the desktop marks one it
// copied to another machine with: those paths are absolute.
const sentName = (path) => basename(/^([\\/]|.:\\)/.test(path) ? path.replace(/ \(on (?:(?! \(on ).)*\)$/, '') : path);

// The names of the files a message was sent with; a tap shows one's whole path.
function sentFiles(paths) {
  return paths.length ? h('ul', { class: 'sent-files', 'aria-label': ui('sent_files') }, paths.map((path) => h('li', {},
    h('button', { class: 'sent-file', type: 'button', title: path, onclick: () => openSheet(sentName(path), h('p', { class: 'file-path' }, path)) },
      icon('file'), h('span', {}, sentName(path)))))) : null;
}

// How the desktop shows an extension's message (`customType`, `details`):
// its title, a badge with its tone, and whether its text is markdown, read
// from the top, or read from the end (a job's output).
/** An agent as people read it: Gentle Shell's own by its job (`Verify` for `gentle-ai-verify`). */
export function shownAgent(agent) {
  const job = typeof agent === 'string' && agent.startsWith('gentle-ai-') ? agent.slice('gentle-ai-'.length) : '';
  return job ? job[0].toUpperCase() + job.slice(1) : agent;
}

export function customLook(kind, details) {
  const d = details && typeof details === 'object' ? details : {};
  switch (kind) {
    case 'gentle-agents.result': {
      const a = d.gentleAgents || {};
      const status = typeof a.status === 'string' ? a.status : '';
      return { title: shownAgent(a.agent) || 'Agent answer', badge: status.replace(/_/g, ' '), tone: !status || status === 'completed' ? 'ok' : 'bad', body: 'markdown' };
    }
    case 'gentle-agents.message':
    case 'gentle-agents.orchestrator-message': {
      const agent = d.gentleAgents?.agent;
      return { title: agent ? `Message from ${shownAgent(agent)}` : 'Message', badge: '', tone: 'info', body: 'head' };
    }
    case 'gentle-jobs.notice': {
      const j = d.gentleJobs || {};
      const title = j.label || j.command || (j.kind === 'monitor' ? 'Monitor' : 'Background job');
      let tone = '';
      let badge = '';
      if (j.event !== 'events') {
        if (j.status === 'exited' && j.exitCode === 0) [tone, badge] = ['ok', 'Exit code 0'];
        else if (typeof j.exitCode === 'number') [tone, badge] = ['bad', `Exit code ${j.exitCode}`];
        else if (typeof j.status === 'string') [tone, badge] = ['bad', j.status.replace(/_/g, ' ')];
      }
      return { title, badge, tone, body: 'tail' };
    }
    case 'gentle-ui.event': return { title: 'Your edit', badge: '', tone: 'info', body: 'head' };
    case 'gentle-pi.review-preflight': return { title: 'Review preflight', badge: '', tone: 'info', body: 'head' };
    case 'gentle-pi.exploration-budget': return { title: 'Exploration budget', badge: '', tone: 'info', body: 'head' };
    case 'gentle-pi.verifier-settle-reminder': return { title: 'Verification reminder', badge: '', tone: 'warn', body: 'head' };
    default: return { title: kind || 'Note', badge: '', tone: '', body: 'head' };
  }
}

// An extension's message, folded like a tool call: its title, badge and
// first line; a tap shows all of it.
function customRow(item, expanded, reveal) {
  const look = customLook(item.customType, item.details);
  const key = item.id;
  const detail = h('div', { class: 'tool-detail', id: `tool-${key}` });
  const button = h('button', {
    class: 'tool-line', type: 'button', 'aria-expanded': 'false', 'aria-controls': `tool-${key}`,
    onclick: () => {
      const open = !expanded.has(key);
      show(open);
      if (open) reveal?.(detail);
    },
  },
  h('span', { class: `b ${look.tone}`, 'aria-hidden': 'true' }, '●'),
  h('span', { class: 'name' }, look.title),
  h('span', { class: 'arg' }, firstLine(item.text, 160)),
  look.badge ? h('span', { class: `res ${look.tone}` }, look.badge) : null,
  icon('chev', 'tw'));
  function show(open) {
    if (open) expanded.add(key);
    else expanded.delete(key);
    button.setAttribute('aria-expanded', String(open));
    detail.hidden = !open;
    if (!open) return detail.replaceChildren();
    if (look.body === 'markdown') return detail.replaceChildren(h('div', { class: 'md' }, markdown(item.text)));
    const lines = String(item.text).replace(/\n+$/, '').split('\n');
    const shown = look.body === 'tail' ? lines.slice(-OUTPUT_LINES) : lines.slice(0, OUTPUT_LINES);
    detail.replaceChildren(
      lines.length > OUTPUT_LINES ? h('p', { class: 'line' }, `${look.body === 'tail' ? 'The last' : 'The first'} ${OUTPUT_LINES} of ${lines.length.toLocaleString()} lines`) : null,
      h('pre', {}, shown.join('\n')));
  }
  const row = h('div', { class: 'tool custom' }, button, detail);
  show(expanded.has(key));
  return row;
}

// A `todo` call's plan: its tasks ({title, status, note}), or null.
export function todoTasks(tool) {
  const tasks = tool?.name === 'todo' ? tool.details?.gentleTodo?.tasks : null;
  if (!Array.isArray(tasks)) return null;
  return tasks.filter((x) => x && typeof x.title === 'string').map((x) => ({
    title: x.title,
    status: ['pending', 'in_progress', 'done', 'blocked', 'dropped'].includes(x.status) ? x.status : 'pending',
    note: typeof x.note === 'string' ? x.note : '',
  }));
}

// How far a plan is: done of the open ones, and the task in hand (the one in
// progress, else the first still to do).
export function todoProgress(tasks) {
  const counted = tasks.filter((x) => x.status !== 'dropped');
  const done = counted.filter((x) => x.status === 'done').length;
  const current = counted.find((x) => x.status === 'in_progress') || counted.find((x) => x.status === 'pending' || x.status === 'blocked') || null;
  return { done, total: counted.length, current };
}

// `ctx.surfaces` holds the surfaces by id, the latest version of each, and
// `ctx.surfaceCtx(snap)` what a surface sends the reader's edits with.
export function renderItem(item, expanded = new Set(), ctx = {}) {
  switch (item.kind) {
    case 'user': {
      const { text, files } = splitFiles(item.text, item.images?.length);
      return h('div', { class: 'prompt' }, h('div', { class: 'prompt-body' }, h('span', {}, text), sentFiles(files), imageStrip(item.images, ctx.fetchImage, item.held)));
    }
    case 'assistant': {
      // Thoughts and text in the order they were written, the text between two
      // thoughts as one.
      const parts = [];
      let texts = [];
      const say = (error) => {
        const text = texts.join('\n\n').trim();
        texts = [];
        if (text || error) parts.push(h('div', { class: 'md' }, text ? markdown(text) : null, error ? h('p', { class: 'fail' }, error) : null));
      };
      const shown = thoughtsShown();
      item.blocks.forEach((b, i) => {
        if (b.type === 'text') texts.push(b.text);
        if (b.type !== 'thinking' || !shown || !b.text.trim()) return;
        say();
        parts.push(thoughtRow(b.text.trim(), `${item.id}-${i}`, item.streaming && !b.done && i === item.blocks.length - 1, expanded, ctx.reveal));
      });
      say(item.error);
      return parts.length ? h('div', { class: 'say' }, parts) : h('span', { hidden: true });
    }
    case 'tool':
      if (item.surface && ctx.surfaces?.get(item.surface)) {
        const { snap } = ctx.surfaces.get(item.surface);
        return h('div', { class: 'genui' }, surface(snap, ctx.surfaceCtx?.(snap) || {}));
      }
      return toolRow(item, expanded, ctx.reveal, ctx.fetchImage);
    case 'shell':
      return toolRow(item, expanded, ctx.reveal, ctx.fetchImage);
    case 'custom':
      return customRow(item, expanded, ctx.reveal);
    case 'notice':
      return h('p', { class: `line ${item.tone || ''}` }, item.text);
    case 'worked':
      return h('p', { class: 'worked' }, `Worked for ${elapsed(item.ms)}`);
    case 'trail':
      // What was decided, left where it was asked: "Approved · 11:06 npm publish".
      return h('div', { class: `trail${item.verb === 'denied' ? ' bad' : ''}`, role: 'status' },
        icon(item.verb === 'approved' || item.verb === 'answered' ? 'check' : 'x', 'm'),
        `${ui(item.verb)} · `,
        validTime(item.at) ? h('time', { class: 'time', datetime: new Date(item.at).toISOString() }, clock(item.at)) : null,
        item.subject ? [' ', h('code', {}, item.subject)] : null);
    default:
      return h('span', { hidden: true });
  }
}

// What only this page shows: no snapshot has it.
const PAGE_ONLY = new Set(['notice', 'trail', 'worked']);

// A session transcript, built from its snapshot and live records. The
// conversation screen renders `items` (re-rendering those in `dirty`, or all
// of them after `reset`); `session()` is its entry in the list and `onLatest(latest)`
// gets the latest action for its row in the Command center.
export function transcriptModel({ session = () => null, onLatest = () => {} } = {}) {
  const c = {
    items: [],
    tools: new Map(),
    streamIx: null,
    loadedAnswer: null, // the `timestamp` of the snapshot's newest answer, until another one comes
    questions: new Map(), // id -> {req, busy, error, done, draft}
    working: false,
    interrupted: false, // its server's stop cut the last turn, and it hasn't run since
    startedAt: null,
    loaded: false,
    start: '', // the snapshot's conversation, and where it starts (`historyBefore`)
    ended: null,
    model: null,
    queue: [],
    dirty: new Set(),
    reset: true,
    surfaces: new Map(), // id -> {snap, owner}: the latest of each surface, drawn at its first call
    todo: null, // the agent's plan, its latest `todo` call
    state: null, // what the snapshot said of the agent: model, thinking level
    before: null, // where to read what was said before the first item; null when nothing was
    page: null, // the page of it asked for: {error}, set once it failed
    older: [], // the items of pages that came, not drawn yet
    prepended: 0, // how many of `items` came in pages
    results: new Map(), // tool results whose call is in an earlier page, by call
  };

  function push(item) {
    c.items.push(item);
    c.dirty.add(item);
    return item;
  }
  function touch(item) {
    c.dirty.add(item);
  }

  function closeStream() {
    const item = c.items[c.streamIx];
    if (item) {
      item.streaming = false;
      touch(item);
    }
    c.streamIx = null;
  }

  // An answer being written, `blocks` so far: the records that follow go to it.
  function startAnswer(blocks, sent) {
    push({ kind: 'assistant', sent, id: sayId(), blocks, streaming: true, error: null });
    c.streamIx = c.items.length - 1;
    c.loadedAnswer = null;
  }

  function settleTools() {
    for (const tool of c.tools.values()) {
      if (tool.status === 'running') {
        tool.status = 'failed';
        touch(tool);
      }
    }
  }

  function remember(latest) {
    if (latest) onLatest(latest);
  }

  // What a call changes beyond its own line: a surface drawn or updated, also
  // while it waits for the user's decisions, and the plan once it is done.
  function noteTool(tool) {
    if (tool.status === 'failed') return;
    if (tool.name === 'gentle_ui') {
      const snap = snapshotOf(tool.details);
      if (snap) {
        const known = c.surfaces.get(snap.id);
        if (!known) {
          c.surfaces.set(snap.id, { snap, owner: tool });
          tool.surface = snap.id;
        } else if (snap.version >= known.snap.version) {
          known.snap = snap;
          if (known.owner !== tool) touch(known.owner);
        }
      }
    }
    const tasks = tool.status === 'done' && todoTasks(tool);
    if (tasks) c.todo = tasks;
  }

  function toolLatest(name, args) {
    const verb = TOOL_VERBS[name];
    const subject = toolSubject(name, args);
    return verb ? { lead: verb, code: subject } : { lead: toolTitle(name), code: subject };
  }

  // Its place in the history names it, the same in every snapshot, counted
  // from the snapshot's first item: those of earlier pages are below 0.
  function customItem(m) {
    return { kind: 'custom', sent: m.timestamp, id: `custom-${c.items.length - c.prepended}`, customType: m.customType || '', details: m.details || null, text: textOf(m.content) };
  }

  // The agent's messages are named too, for the thoughts the reader opens in
  // them: by the snapshot's conversation and where it starts, so another one
  // gives other names, and their place among themselves, which a notice only this
  // page shows doesn't move. Those of earlier pages are below 0.
  const says = (items) => items.filter((item) => item.kind === 'assistant').length;
  const sayId = (n = says(c.items.slice(c.prepended))) => `say-${c.start}-${n}`;

  function userText(message) {
    const text = textOf(message.content);
    return text.startsWith(AGENT_WAKE) ? null : text;
  }

  function assistantError(message) {
    if (message.stopReason === 'error') return message.errorMessage || 'The provider returned an error';
    if (message.stopReason === 'aborted') return 'Aborted';
    return null;
  }

  // `kept` holds the questions from before a new snapshot: one still asked
  // keeps its sending/answered state and draft.
  function addQuestion(req, kept) {
    if (!req?.id || !DIALOGS.has(req.method) || c.questions.has(req.id)) return;
    const q = kept?.get(req.id);
    if (q) q.req = req;
    c.questions.set(req.id, q || { req, busy: false, error: '', done: false });
  }

  // The items `messages` make, the first of them at place `at` of the
  // history. A result whose call isn't here waits in `c.results` for the page
  // that has it. A call with no result yet is running if `streaming`.
  function itemsOf(messages, streaming, at) {
    const items = [];
    const results = new Map(c.results);
    for (const m of messages) if (m?.role === 'toolResult') results.set(m.toolCallId, m);
    const shown = new Set();
    for (const m of messages) {
      switch (m?.role) {
        case 'user': {
          const text = userText(m);
          if (text != null) items.push({ kind: 'user', sent: m.timestamp, text, images: imagesOf(m.content) });
          break;
        }
        case 'assistant': {
          items.push({ kind: 'assistant', sent: m.timestamp, blocks: blocksOf(m.content), streaming: false, error: assistantError(m) });
          for (const block of Array.isArray(m.content) ? m.content : []) {
            if (block?.type !== 'toolCall') continue;
            const result = results.get(block.id);
            shown.add(block.id);
            items.push({
              kind: 'tool', id: block.id, name: block.name, args: block.arguments || {},
              status: result ? (result.isError ? 'failed' : 'done') : streaming ? 'running' : 'failed',
              output: result ? textOf(result.content) : '',
              images: result ? imagesOf(result.content) : [],
              details: result?.details || null,
            });
          }
          break;
        }
        case 'bashExecution':
          items.push({ kind: 'shell', sent: m.timestamp, command: m.command || '', output: m.output || '', exitCode: m.exitCode ?? null, status: m.exitCode ? 'failed' : 'done' });
          break;
        case 'custom':
          if (m.display !== false && textOf(m.content).trim()) items.push(customItem(m));
          break;
        default:
          break;
      }
    }
    for (const id of shown) results.delete(id);
    c.results = results;
    const first = at ?? -items.length - c.prepended;
    items.forEach((item, i) => {
      if (item.kind === 'shell' || item.kind === 'custom') item.id = `${item.kind}-${first + i}`;
    });
    let say = at ?? -says(items) - says(c.items.slice(0, c.prepended));
    for (const item of items) if (item.kind === 'assistant') item.id = sayId(say++);
    return items;
  }

  // Put `page` ({messages, historyBefore}), what was said right before the
  // first item, ahead of it. What the session has now stays: the plan, each
  // surface's latest state and where it is drawn, the latest action.
  function prepend(page) {
    const items = itemsOf(Array.isArray(page?.messages) ? page.messages : [], false);
    const { surfaces, todo } = c;
    c.surfaces = new Map();
    for (const item of items) {
      item.held = true;
      if (item.kind !== 'tool') continue;
      if (!c.tools.has(item.id)) c.tools.set(item.id, item);
      noteTool(item);
    }
    for (const [id, known] of surfaces) {
      delete c.surfaces.get(id)?.owner.surface;
      c.surfaces.set(id, known);
    }
    c.todo = todo;
    c.items.unshift(...items);
    c.older.unshift(...items);
    c.prepended += items.length;
    if (c.streamIx != null) c.streamIx += items.length;
    c.before = page?.historyBefore || null;
    c.page = null;
  }

  // What names a message or a call in every snapshot; null when nothing does.
  const placeOf = (item) => (item.kind === 'tool' ? item.id : item.sent ? `${item.kind}-${item.sent}` : null);

  // The lines only this page shows, by the item each one follows, '' for those
  // before the first. The session tells the profile's again itself.
  function pageLines() {
    const lines = new Map();
    let after = '';
    for (const item of c.items) {
      if (!PAGE_ONLY.has(item.kind)) after = placeOf(item);
      else if (after != null && !item.retold) lines.set(after, [...lines.get(after) || [], item]);
    }
    return lines;
  }

  function loadSnapshot(snap) {
    const file = snap?.state?.sessionFile;
    const lines = file && file === c.state?.sessionFile ? pageLines() : new Map();
    const { start } = c;
    c.items = [];
    c.start = `${file || ''}-${snap?.historyBefore || ''}`;
    c.before = snap?.historyBefore || null;
    c.page = null;
    c.older = [];
    c.prepended = 0;
    c.results = new Map();
    c.tools.clear();
    c.streamIx = null;
    c.reset = true;
    c.dirty.clear();
    c.surfaces = new Map();
    c.todo = null;
    const messages = Array.isArray(snap?.messages) ? snap.messages : [];
    // A call with no result yet is still running while the agent streams.
    const streaming = Boolean(snap?.state?.isStreaming);
    if (c.start === start) lines.get('')?.forEach(push);
    c.loadedAnswer = messages.findLast((m) => m?.role === 'assistant')?.timestamp ?? null;
    for (const item of itemsOf(messages, streaming, 0)) {
      push(item);
      if (item.kind === 'tool') {
        c.tools.set(item.id, item);
        noteTool(item);
      }
      lines.get(placeOf(item))?.forEach(push);
    }
    c.interrupted = Boolean(snap?.interrupted);
    c.working = streaming;
    // The host says how many wait, not which: none left is all it can tell.
    if (snap?.state?.pendingMessageCount === 0) {
      c.queue = [];
      c.queuedPhotos = false;
    }
    const entry = session();
    c.startedAt = c.working ? (entry?.state === 'working' && validTime(entry.since) && entry.since) || Date.now() : null;
    c.model = snap?.state?.model?.id || null;
    c.state = snap?.state || null;
    const kept = c.questions;
    c.questions = new Map();
    for (const q of Array.isArray(snap?.questions) ? snap.questions : []) addQuestion(q, kept);
    c.loaded = true;
    c.ended = null;
    // The latest action, for its row in the Command center.
    for (let i = c.items.length - 1; i >= 0; i--) {
      const item = c.items[i];
      if (item.kind === 'tool') {
        remember(toolLatest(item.name, item.args));
        break;
      }
      if (item.kind === 'assistant') {
        const text = item.blocks.filter((b) => b.type === 'text').map((b) => b.text).join(' ').trim();
        if (text) {
          remember({ lead: firstLine(text, 140) });
          break;
        }
      }
    }
    const open = [...c.questions.values()].at(-1);
    if (open) remember({ lead: shownCard(open.req).title || open.req.message || 'Asks a question' });
  }

  // A question the reader answered leaves its decision in the transcript:
  // approved, denied, dismissed or answered, with the time.
  function answered(q, payload, at = Date.now()) {
    const r = q.req;
    const verb = payload?.cancelled ? 'dismissed' : r.method === 'confirm' ? (payload?.confirmed ? 'approved' : 'denied') : 'answered';
    const picked = r.options?.indexOf(payload?.value) ?? -1;
    const subject = r.method === 'confirm' ? r.message || r.title : picked < 0 ? payload?.value : shownCard(r).options[picked];
    return push({ kind: 'trail', verb, at, subject: subject ? firstLine(subject, 80) : '' });
  }

  function applyRecord(r) {
    switch (r?.type) {
      case 'agent_start':
        c.interrupted = false;
        c.working = true;
        if (c.startedAt == null) c.startedAt = Date.now();
        break;
      case 'agent_end':
        c.working = false;
        break;
      case 'agent_settled':
        c.working = false;
        closeStream();
        settleTools();
        if (c.startedAt != null) push({ kind: 'worked', ms: Date.now() - c.startedAt });
        c.startedAt = null;
        break;
      case 'message_start': {
        const m = r.message || {};
        if (m.role === 'user') {
          const text = userText(m);
          if (text != null) push({ kind: 'user', sent: m.timestamp, text, images: imagesOf(m.content) });
        } else if (m.role === 'assistant') {
          closeStream();
          startAnswer(blocksOf(m.content), m.timestamp);
        }
        break;
      }
      case 'message_update': {
        const update = r.assistantMessageEvent || {};
        // Attached mid-message: the snapshot didn't hold it yet.
        if (c.streamIx == null) startAnswer([]);
        const item = c.items[c.streamIx];
        const at = Number(update.contentIndex) || 0;
        // Blocks before this one that the stream hasn't described yet.
        while (item.blocks.length <= at) item.blocks.push({ type: 'pending', text: '' });
        const block = item.blocks[at];
        switch (update.type) {
          case 'text_start': item.blocks[at] = { type: 'text', text: '' }; break;
          case 'text_delta':
            if (block.type === 'text') block.text += update.delta || '';
            else item.blocks[at] = { type: 'text', text: update.delta || '' };
            break;
          case 'text_end': item.blocks[at] = { type: 'text', text: update.content || block.text || '' }; break;
          case 'thinking_start': item.blocks[at] = thoughtOf(''); break;
          case 'thinking_delta':
            if (block.type !== 'thinking') item.blocks[at] = thoughtOf(update.delta);
            else if (!block.cut) item.blocks[at] = thoughtOf(block.text + (update.delta || ''));
            break;
          case 'thinking_end': item.blocks[at] = thoughtOf(update.content || (block.type === 'thinking' ? block.text : ''), true); break;
          default: break;
        }
        touch(item);
        break;
      }
      case 'message_end': {
        const m = r.message || {};
        if (m.role === 'custom') {
          if (m.display !== false && textOf(m.content).trim()) push(customItem(m));
        } else if (m.role === 'assistant') {
          // Pi adds the finished answer to its messages before it writes this
          // record: a snapshot taken in between already holds it.
          const loaded = c.loadedAnswer;
          c.loadedAnswer = null;
          if (loaded != null && loaded === m.timestamp) break;
          if (c.streamIx == null) startAnswer([]);
          const item = c.items[c.streamIx];
          item.sent = m.timestamp;
          item.blocks = blocksOf(m.content);
          item.streaming = false;
          item.error = assistantError(m);
          touch(item);
          c.streamIx = null;
          const text = item.blocks.filter((b) => b.type === 'text').map((b) => b.text).join(' ').trim();
          if (text) remember({ lead: firstLine(text, 140) });
        }
        break;
      }
      case 'tool_execution_start': {
        // The snapshot may already hold this call, still running.
        const known = c.tools.get(r.toolCallId);
        if (known) {
          known.status = 'running';
          touch(known);
        } else {
          c.tools.set(r.toolCallId, push({ kind: 'tool', id: r.toolCallId, name: r.toolName, args: r.args || {}, status: 'running', output: '', images: [], details: null }));
        }
        remember(toolLatest(r.toolName, r.args));
        break;
      }
      case 'tool_execution_update': {
        const tool = c.tools.get(r.toolCallId);
        if (tool) {
          tool.output = textOf(r.partialResult?.content);
          tool.details = r.partialResult?.details || null;
          touch(tool);
          noteTool(tool);
        }
        break;
      }
      case 'tool_execution_end': {
        const tool = c.tools.get(r.toolCallId);
        if (tool) {
          tool.status = r.isError ? 'failed' : 'done';
          tool.output = textOf(r.result?.content);
          tool.images = imagesOf(r.result?.content);
          tool.details = r.result?.details || null;
          touch(tool);
          noteTool(tool);
          if (r.isError) remember({ lead: `${toolTitle(tool.name)} failed`, code: toolSubject(tool.name, tool.args) });
        } else if (c.before) {
          // Its call is in an earlier page.
          c.results.set(r.toolCallId, { ...r.result, isError: r.isError });
        }
        break;
      }
      case 'extension_ui_request':
        if (DIALOGS.has(r.method)) {
          addQuestion(r);
          remember({ lead: shownCard(r).title || r.message || 'Asks a question' });
        } else if (r.method === 'notify' && r.message) {
          push({ kind: 'notice', retold: r.id === 'profile', text: r.id === 'profile' ? withNames(r.message) : r.message, tone: r.notifyType === 'error' ? 'bad' : r.notifyType === 'warning' ? 'warn' : '' });
        }
        break;
      case 'queue_update':
        c.queue = queueOf(r);
        if (!c.queue.length) c.queuedPhotos = false;
        break;
      case 'auto_retry_start':
        push({ kind: 'notice', tone: 'warn', text: `Retrying (${r.attempt || 0}/${r.maxAttempts || 0}): ${r.errorMessage || 'provider error'}` });
        break;
      case 'auto_retry_end':
        if (r.success === false) push({ kind: 'notice', tone: 'bad', text: r.finalError || 'Retries exhausted' });
        break;
      case 'compaction_start':
        push({ kind: 'notice', text: 'Compacting context…' });
        break;
      case 'extension_error':
        push({ kind: 'notice', tone: 'bad', text: `Extension error (${r.event || '?'}): ${r.error || ''}` });
        break;
      default:
        break;
    }
  }

  return { c, loadSnapshot, applyRecord, answered, prepend };
}

// The messages waiting behind a turn, as Pi's `queue_update` and `clear_queue`
// list them, in delivery order; `type` is the command that queues each again.
const queueOf = (r) => [['steer', r?.steering], ['follow_up', r?.followUp]]
  .flatMap(([type, texts]) => (Array.isArray(texts) ? texts : []).map((text) => ({ type, text: String(text) })));

// Where message `at` of the queue `shown` is in what `clear_queue` `returned`,
// or -1 once delivered. The desktop's rule (gentle-core, message_queue.rs): Pi
// delivers from the front of each queue and adds at its end, so what returns is
// the shown one less its first ones; an equal text left behind isn't taken for it.
function findQueued(returned, shown, at) {
  const same = (list) => list.map((_, i) => i).filter((i) => list[i].type === shown[at].type);
  const was = same(shown);
  const now = same(returned);
  let gone = 0;
  while (!was.slice(gone).every((i, n) => returned[now[n]]?.text === shown[i].text)) gone += 1;
  return now[was.indexOf(at) - gone] ?? -1;
}

export function conversation(machineId, sessionId) {
  const mount = screen;
  let left = false;
  const meta = () => findSession(machineId, sessionId);
  const { c, loadSnapshot, applyRecord, answered, prepend } = transcriptModel({
    session: () => meta().session,
    onLatest: (latest) => state.latest.set(key(machineId, sessionId), latest),
  });
  Object.assign(c, {
    linked: true,
    sending: false,
    reloading: false, // `/reload` is restarting its agent
    switching: false, // `/resume` asked for another conversation
    lost: false, // why its server stopped sending it: `seek` looks for it
    seeking: 0, // the timer of its next look
    tries: 0, // looks since its machine was last away, or it last came
    replaced: null, // and the one on screen may not be the session's any more: 'waiting' for its snapshot, or 'loaded' and not drawn yet
    refusals: 0, // the host refused the stream this many times in a row
    gone: false, // and lists no such session
    asked: null, // the questions as last drawn
    queueDrawn: null, // and the queue
    editing: false, // an edit took the queue out and is putting the rest back
    stopping: false, // Stop or Send now is on its way
    queuedPhotos: false, // a photo sent from here may be in the queue
    stick: true, // the transcript follows its end until the reader scrolls up
  });
  const expanded = new Set(); // the tool calls and thoughts the reader opened, by id
  const collapsedTools = new Set(); // the runs of calls the reader folded, by their first
  // The composer bar: what the agent runs with, and what the session's
  // extension reports (null: not asked yet).
  const bar = { model: null, thinking: null, percent: null, stats: null, agents: null, jobs: null, changes: null, profile: null, mode: null };
  const images = []; // {type, mimeType, data, url} waiting to be sent
  const files = []; // {name, size, blob, path} waiting too; `path` once the session's machine has it
  let sending = []; // those of them on their way
  const rctx = {
    get surfaces() { return c.surfaces; },
    reveal,
    fetchImage: async (ref) => (await command({ type: 'get_image', ref }))?.data,
    surfaceCtx: (snap) => ({
      ui,
      send: async (changes, summary, spec) => {
        // The surface on screen may be another conversation's by now.
        if (c.switching || c.replaced) throw new Error(ui('switching'));
        return command({ type: 'prompt', message: eventMessage(snap, changes, summary, spec) });
      },
      expand: (title, build) => openSheet(title, build(), { full: true }),
    }),
  };
  // The commands this session said it doesn't know: their controls go.
  const unknown = new Set();
  const command = async (cmd) => {
    try {
      return await request('api/command', { machine: machineId, session: sessionId, command: cmd });
    } catch (error) {
      if (/^Unknown command\b/i.test(error.message)) {
        unknown.add(cmd.type);
        drawBar();
      }
      throw error;
    }
  };
  // What its agent announces (`announcedBy`): `methods` once it said so. Asked
  // again when that fails, and of the agent a new snapshot is of.
  let methods = null;
  let announcing = null;
  function announced() {
    if (!announcing) {
      const now = announcing = announcedBy(machineId, sessionId);
      now.then((said) => {
        if (announcing !== now) return;
        methods = said;
        drawBar();
      }, () => { if (announcing === now) announcing = null; });
    }
    return announcing;
  }
  // Until it says so its controls stay, as they were.
  const offers = (method) => !methods || methods.has(method);
  const ask = async (method, params) => {
    if (!(await announced()).has(method)) throw new Error(`${method} is not offered by this session`);
    return desktop(machineId, sessionId, method, params);
  };

  const title = h('h1', { tabindex: '-1' });
  const machineChip = h('span', { class: 'chip mac' });
  const tx = h('div', { class: 'tx', role: 'log', 'aria-label': 'Transcript' });
  // Above the first item while the host has earlier ones: that they load, or
  // why they didn't.
  const earlier = h('div', { class: 'earlier' });
  earlier.dataset.mark = '';
  const ended = h('section', { class: 'ended', role: 'status', hidden: true });
  const cut = h('p', { class: 'cut line warn', role: 'status', hidden: true });
  const asks = h('section', { class: 'asks', 'aria-label': 'Questions from the agent' });
  // The working strip: only its words are a live region; the clock ticks outside it.
  const stripIcon = h('span', { 'aria-hidden': 'true' });
  const stripLabel = h('span', { role: 'status' });
  const elapsedText = h('span', { class: 'el' });
  const stripNow = h('span', { class: 'now' });
  const strip = h('div', { class: 'strip', hidden: true }, stripIcon, stripLabel, elapsedText, stripNow);
  const stopError = h('p', { class: 'err', role: 'alert' });
  const queued = h('section', { class: 'queued', 'aria-label': ui('queue_label') });
  const input = h('textarea', { id: 'composer', rows: '1', placeholder: 'Message the agent…', autocomplete: 'off', oninput: () => {
    grow();
    drawAct();
  }, onpaste: paste, onkeydown: (e) => {
    if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
      e.preventDefault();
      send();
    }
  } });
  const picker = h('input', { type: 'file', multiple: true, hidden: true, onchange: (e) => {
    attach([...e.target.files]);
    e.target.value = '';
  } });
  const attachButton = h('button', { class: 'attach', type: 'button', 'aria-label': ui('attach_files'), onclick: () => picker.click() }, icon('clip'));
  const thumbs = h('ul', { class: 'thumbs', 'aria-label': ui('attachments') });
  const chips = h('div', { class: 'cbar', role: 'toolbar', 'aria-label': ui('bar_label'), onscroll: edge });
  const more = h('span', { class: 'more', 'aria-hidden': 'true' });
  const todoBar = h('button', { class: 'todo-pill', type: 'button', hidden: true, onclick: showTodo });
  // One action: Send, or Stop while the agent works and nothing is typed.
  const act = h('button', { class: 'act', type: 'submit', 'aria-label': 'Send', onclick: (e) => {
    if (act.dataset.mode === 'stop') {
      e.preventDefault();
      return stop();
    }
  } }, icon('up'));
  const sendError = h('p', { class: 'err', role: 'alert' });
  const form = h('form', { class: 'composer', onsubmit: (e) => {
    e.preventDefault();
    send();
  } }, thumbs, h('div', { class: 'box' }, h('label', { class: 'sr', for: 'composer' }, 'Message to the agent'), input,
    h('div', { class: 'ft' }, attachButton, pasteButton(attach, (why) => { sendError.textContent = why; }), chips, more, act)), sendError, picker);

  const detailsButton = h('button', { class: 'iconbtn', type: 'button', 'aria-label': ui('details_label'), onclick: showDetails }, icon('more'));
  mount.replaceChildren(
    h('header', { class: 'convhead' }, backLink(), h('div', { class: 'tw' }, title, machineChip), detailsButton),
    strip,
    h('main', {},
      tx, cut, ended, asks, todoBar, h('div', { class: 'stopwrap' }, stopError), queued, form),
  );
  // At the transcript's end while its conversation is on its way: the first
  // one, or the one `/resume` chose.
  const loading = h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), 'Loading the conversation…');
  tx.append(loading);
  // Where the reader left the transcript: at its end (c.stick) or `gap` px
  // above it, measured while it was `height` px tall and `width` px wide.
  // That px distance holds while only the box's height changes (the
  // keyboard, the composer growing). A new width (turning the phone) wraps
  // the text again, so the same distance is another line: then `anchor`
  // keeps the place instead, the child the box's bottom edge cut (the lowest
  // one starting above it), `into` px into its `size` px, plus `below` px
  // when the edge fell in the space after it.
  let gap = 0;
  let height = 0;
  let width = 0;
  let anchor = null; // { el, into, size, below }
  let seen = 0; // its content's height when gap was last measured
  let pending = false; // gap was kept while the box was too tall to show it
  let resizedAt = -Infinity; // when the transcript's box last changed size
  let touched = true; // the reader put a finger, wheel or key on it, or lifted it, since that resize
  let dragging = false; // a finger or pointer is on it right now
  let scrolledAt = -Infinity; // when it last scrolled
  const fromEnd = () => tx.scrollHeight - tx.scrollTop - tx.clientHeight;
  // scrollHeight is never below the box, so it is the content's height only
  // while the content is taller. While it all fits, there is no position to
  // measure: keep the last one.
  const scrolls = () => tx.scrollHeight > tx.clientHeight;
  const boxed = () => tx.clientHeight === height && tx.clientWidth === width;
  const place = () => {
    pending = !scrolls();
    if (pending) return;
    gap = fromEnd();
    seen = tx.scrollHeight;
  };
  // Where the box's top edge is on screen: children's boxes are measured from it.
  const origin = () => tx.getBoundingClientRect().top + (tx.clientTop || 0);
  // A child's box on screen, or null while it takes no room (hidden, folded).
  const boxOf = (el) => {
    const r = el.getBoundingClientRect();
    return r.bottom > r.top ? r : null;
  };
  // The child the bottom edge cuts: a binary search by position, so a scroll
  // reads a few boxes, not all. A child that takes no room is skipped for the
  // next one that does.
  const cutAt = () => {
    const kids = tx.children;
    const edge = origin() + tx.clientHeight;
    let lo = 0;
    let hi = kids.length - 1;
    let found = null;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      let i = mid;
      let r = boxOf(kids[i]);
      while (!r && i < hi) r = boxOf(kids[++i]);
      if (!r) hi = mid - 1;
      else if (r.top < edge) {
        found = { el: kids[i], into: Math.min(edge, r.bottom) - r.top, size: r.bottom - r.top, below: Math.max(0, edge - r.bottom) };
        lo = i + 1;
      } else hi = mid - 1;
    }
    return found;
  };
  const measure = () => {
    width = tx.clientWidth;
    place();
    if (!pending) anchor = cutAt();
  };
  // After a new width: the anchor cut at the same share of its new height,
  // plus the same px below it. False when it is gone or takes no room.
  const restore = () => {
    if (anchor?.el.parentNode !== tx) return false;
    const r = boxOf(anchor.el);
    if (!r) return false;
    const top = r.top - origin() + tx.scrollTop;
    const size = r.bottom - r.top;
    tx.scrollTop = Math.round(top + (anchor.into * size) / anchor.size + anchor.below - tx.clientHeight);
    place();
    return true;
  };
  // What was appended since the content was last measured went below the
  // reader: lines that arrived while it all fitted were not seen.
  const grown = () => {
    gap += Math.max(0, tx.scrollHeight - seen);
    seen = tx.scrollHeight;
    // Still kept while the box is too tall to scroll back to it.
    pending = gap > tx.scrollHeight - tx.clientHeight;
  };
  // New lines below the reader. If the box changed size in the same frame, or
  // the place was kept while it all fitted, fromEnd() is not where the reader
  // is: add what was appended instead.
  const follow = () => {
    if (c.stick) tx.scrollTop = tx.scrollHeight;
    else if (scrolls() && (pending || !boxed())) grown();
    else if (boxed()) measure();
    else pending = true;
  };
  // Back where the reader was after the box changed size: at the end, as far
  // above it as before, or, after a new width, on the same line of the anchor.
  // That puts no new anchor down, so turning back returns to the first place.
  const hold = () => {
    const turned = tx.clientWidth !== width;
    height = tx.clientHeight;
    width = tx.clientWidth;
    if (!scrolls()) pending = true;
    else if (c.stick) seen = tx.scrollHeight;
    else if (turned && restore()) return;
    else grown();
    tx.scrollTop = c.stick ? tx.scrollHeight : tx.scrollHeight - tx.clientHeight - gap;
  };
  // Change what is above the reader without moving what they read: it stays
  // as far from the end. If it all fitted, it stays at the end.
  const keepPlace = (change) => {
    const fitted = !scrolls();
    const was = tx.scrollHeight;
    const end = was - tx.scrollTop;
    change();
    const grew = tx.scrollHeight - was;
    // Set only when it must move: iOS ends a fling whose scroll is set.
    if (!grew) return;
    tx.scrollTop = tx.scrollHeight - end;
    if (fitted) measure();
    else seen += grew;
  };
  function reveal(first, last = first) {
    const viewport = tx.getBoundingClientRect();
    const top = first.getBoundingClientRect().top;
    const bottom = last.getBoundingClientRect().bottom;
    const delta = top < viewport.top || bottom - top > viewport.bottom - viewport.top
      ? top - viewport.top : Math.max(0, bottom - viewport.bottom);
    if (!delta) return;
    tx.scrollTop += delta;
    measure();
    c.stick = gap < 80;
  }
  // A scroll the reader made moves the stick; one the resize made does not:
  // while the keyboard slides, iOS clamps and resets the transcript's scroll
  // (to its very start, #1338), and reading that as the reader scrolling up
  // would stop it following its end. Such a scroll puts the transcript back.
  // A drag that began before the resize is still the reader's, and so is the
  // momentum after the finger lifts (the lift counts as touching it). Which
  // came last is told by their order: both can share a millisecond. A finger's
  // drag lasts from touchstart to touchend: the browser cancels its pointer
  // (pointercancel) as soon as the native pan takes over, with the finger still
  // down, so pointer events only track a mouse or a pen.
  // A mouse can leave the transcript before release. Listen in capture phase
  // rather than capturing the pointer, which would retarget clicks on links.
  let dragPointer = null;
  const release = (e) => {
    if (dragPointer === null || e.pointerId !== dragPointer) return;
    dragPointer = null;
    dragging = false;
    touched = true;
  };
  document.addEventListener('pointerup', release, true);
  document.addEventListener('pointercancel', release, true);
  for (const name of ['touchstart', 'wheel', 'pointerdown', 'keydown', 'touchend', 'touchcancel']) {
    const down = name === 'touchstart' || name === 'pointerdown';
    const up = name.endsWith('end') || name.endsWith('up') || name.endsWith('cancel');
    const pointer = name.startsWith('pointer');
    tx.addEventListener(name, (e) => {
      touched = true;
      if (pointer && e?.pointerType === 'touch') return;
      if (down) {
        dragging = true;
        dragPointer = pointer ? e.pointerId : null;
      } else if (up) dragging = false;
    }, { passive: true });
  }
  // Wait for a completed tap, not touchstart: a pan or long press is not
  // a request to dismiss the keyboard. Leave controls and selections alone.
  tx.addEventListener('click', (e) => {
    if (document.activeElement !== input || e.defaultPrevented) return;
    if (e.target.closest('a, button, input, textarea, select, label, summary, [role="button"], [contenteditable], [tabindex]')) return;
    if (document.getSelection()?.isCollapsed === false) return;
    input.blur();
  });
  tx.addEventListener('scroll', () => {
    scrolledAt = Date.now();
    const noInput = !dragging && !touched;
    const settling = Date.now() - resizedAt < 500 && noInput;
    if (!boxed() || settling) return hold();
    // A late event at the clamped top is not a new reader position.
    if (pending && tx.scrollTop === 0 && noInput) return;
    height = tx.clientHeight;
    measure();
    c.stick = gap < 80;
    nearTop();
  });
  // An image that loads makes its message taller, with no scroll to say so.
  tx.addEventListener('load', () => {
    if (!c.stick && !pending && boxed()) measure();
  }, true);
  // A question card, the keyboard or the composer growing resizes the transcript.
  const resized = new ResizeObserver(() => {
    resizedAt = Date.now();
    touched = false;
    hold();
    edge();
    nearTop();
  });
  resized.observe(tx);

  function grow() {
    input.style.height = 'auto';
    input.style.height = `${input.scrollHeight}px`;
  }

  // How many options of the bar are out of sight, and the fade that says so.
  function edge() {
    const right = chips.scrollLeft + chips.clientWidth;
    const hidden = [...chips.children].filter((el) => el.offsetLeft + el.offsetWidth > right + 1).length;
    chips.classList?.toggle('end', hidden === 0);
    more.textContent = hidden ? `+${hidden}` : '';
  }

  // -- model

  const isWorking = () => (c.loaded ? c.working : meta().session?.state === 'working');

  // -- earlier messages

  // Within a screen of the first item, read the page before it. Nothing is
  // read before that, nor again by itself once it failed.
  function nearTop() {
    if (c.before && !c.page && c.loaded && tx.scrollTop <= tx.clientHeight) loadEarlier();
  }

  async function loadEarlier() {
    if (left || c.ended || c.gone || c.switching || c.replaced) return;
    // A new snapshot forgets it, and what it brings then is dropped.
    const page = { error: null };
    c.page = page;
    schedule();
    try {
      placeEarlier(page, (await command({ type: 'get_earlier_history', before: c.before }))?.data);
    } catch (error) {
      page.error = error.message;
      schedule();
    }
  }

  // iOS drops or replays a fling whose scroll is set under it, so the page
  // goes in once the reader's finger and its momentum rest.
  function placeEarlier(page, data) {
    if (left || c.page !== page) return;
    if (dragging || (!c.stick && Date.now() - scrolledAt < 150)) {
      setTimeout(() => placeEarlier(page, data), 150);
      return;
    }
    prepend(data);
    schedule();
  }

  // What it says, '' when it isn't there.
  function earlierMark() {
    if (!c.before || c.ended || c.gone) return '';
    return c.page?.error ? `failed: ${c.page.error}` : c.page ? 'loading' : 'more';
  }

  function drawEarlier() {
    const mark = earlierMark();
    if (!mark) earlier.remove();
    else if (tx.children[0] !== earlier) tx.insertBefore(earlier, tx.children[0] ?? null);
    if (earlier.dataset.mark === mark) return;
    earlier.dataset.mark = mark;
    earlier.replaceChildren();
    if (c.page?.error) {
      append(earlier, [h('p', { class: 'err', role: 'alert' }, ui('history_failed', { error: c.page.error })),
        h('button', { class: 'btn sec small', type: 'button', onclick: loadEarlier }, ui('history_retry'))]);
    } else if (c.page) {
      append(earlier, h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), ui('history_loading')));
    }
  }

  // -- view

  let frame = 0;
  let drawnFile = null; // the conversation on screen
  function schedule() {
    if (!left && !frame) frame = requestAnimationFrame(flush);
  }

  // Consecutive tool calls are one tight group: their position says where its
  // card starts and ends, and a line above counts them.
  function groupTools() {
    for (const el of [...tx.children]) if (el.className === 'steps') el.remove();
    const has = (el, name) => String(el.className).split(' ').includes(name);
    const rows = [...tx.children].filter((el) => !el.hidden);
    for (let i = 0; i < rows.length; i++) {
      if (!has(rows[i], 'tool')) continue;
      let end = i;
      while (end + 1 < rows.length && has(rows[end + 1], 'tool')) end++;
      const run = rows.slice(i, end + 1);
      run.forEach((el, n) => el.setAttribute('data-pos', run.length === 1 ? 'only' : n === 0 ? 'first' : n === run.length - 1 ? 'last' : 'mid'));
      if (run.length > 1) {
        const running = run.filter((el) => has(el, 'running')).length;
        const done = run.filter((el) => has(el, 'done')).length;
        // A page can put earlier calls ahead of the one it was folded by.
        const ids = (collapsedTools.size ? run : [run[0]]).map((el) => el.querySelector('.tool-detail')?.id || '');
        const shut = ids.some((id) => collapsedTools.has(id));
        for (const el of run) el.classList.toggle('collapsed', shut);
        run[0].before(h('button', {
          class: 'steps', type: 'button', 'aria-expanded': String(!shut),
          onclick: () => {
            if (shut) for (const id of ids) collapsedTools.delete(id);
            else collapsedTools.add(ids[0]);
            groupTools();
            if (shut) reveal(run[0], run.at(-1));
          },
        }, h('span', { class: 'lbl' }, ui('steps', { n: run.length }), ' ',
        h('span', { class: 'm' }, `· ${ui('steps_done', { n: done })}${running ? ` · ${ui('steps_running', { n: running })}` : ''}`)),
        icon('chev', 'tw m')));
      }
      i = end;
    }
  }

  // Said until there is a message: a notice isn't one.
  function drawFirst() {
    const empty = c.loaded && !c.ended && !c.before && c.items.every((item) => PAGE_ONLY.has(item.kind));
    const line = tx.querySelector(':scope > .line.first');
    if (!empty) line?.remove();
    else if (!line) tx.insertBefore(h('p', { class: 'line first' }, 'No messages yet. Write the first one below.'), tx.children[0] ?? null);
  }

  function flush() {
    frame = 0;
    if (c.gone) return; // what says so stays
    if (c.reset) {
      const file = c.state?.sessionFile;
      if (!file || file !== drawnFile) c.stick = true;
      drawnFile = file;
      const end = tx.scrollHeight - tx.scrollTop;
      const focused = focusedThought(tx);
      tx.replaceChildren();
      for (const item of c.items) tx.append((item.el = renderItem(item, expanded, rctx)));
      focusThought(tx, focused);
      drawFirst();
      c.reset = false;
      drawEarlier();
      if (!c.stick) {
        tx.scrollTop = tx.scrollHeight - end;
        seen = tx.scrollHeight;
      }
    } else {
      if (c.older.length || earlier.dataset.mark !== earlierMark()) {
        keepPlace(() => {
          const first = tx.children[0] === earlier ? tx.children[1] : tx.children[0];
          for (const item of c.older) tx.insertBefore((item.el = renderItem(item, expanded, rctx)), first ?? null);
          drawEarlier();
          groupTools();
        });
      }
      drawFirst();
      for (const item of c.dirty) {
        const node = renderItem(item, expanded, rctx);
        if (item.el?.isConnected) {
          const focused = focusedThought(item.el);
          item.el.replaceWith(node);
          focusThought(node, focused);
        } else {
          tx.append(node);
        }
        item.el = node;
      }
    }
    c.dirty.clear();
    c.older = [];
    if (c.replaced === 'loaded') c.replaced = null;
    if (!c.replaced) loading.remove();
    else if (tx.children[tx.children.length - 1] !== loading) tx.insertBefore(loading, null);
    groupTools();
    drawChrome();
    nearTop();
  }

  function drawHeader() {
    const { machine, session } = meta();
    const name = session?.title?.trim() || basename(session?.cwd) || 'Session';
    title.textContent = name;
    title.title = name;
    document.title = `${name} · Gentle Shell`;
    machineChip.hidden = !machine;
    machineChip.replaceChildren(icon(osIcon(machine?.os), 'm'), machine?.name || '');
  }

  // The reader's way out of a session that is over: a new one in its folder.
  async function startAgain(button, error) {
    const { machine, session } = meta();
    if (!machine || !session?.cwd) return;
    button.disabled = true;
    error.textContent = '';
    try {
      const data = await request('api/open', { machine: machine.id, cwd: session.cwd });
      if (!data?.session) throw new Error(`${machine.name} didn't say which session it started.`);
      location.hash = sessionHref(machine.id, data.session);
    } catch (err) {
      error.textContent = `Couldn't start a session: ${err.message}`;
      button.disabled = false;
    }
  }

  // What the card above the composer says: the session is over, or its
  // machine is out of reach. Rebuilt only when what it says changes.
  function drawEnded() {
    const { machine, session } = meta();
    const off = machine?.status === 'unreachable';
    const failed = session?.state === 'error';
    const reason = typeof c.ended === 'string' ? c.ended.charAt(0).toUpperCase() + c.ended.slice(1) : '';
    const signature = JSON.stringify([c.ended, c.gone, off, failed, machine?.name, machine?.status, session?.cwd, machine?.lastSeen]);
    ended.hidden = !(c.ended || off) || c.gone;
    if (signature === c.endedSignature) return;
    c.endedSignature = signature;
    ended.className = `ended${c.ended && failed ? ' error' : ''}`;
    if (c.ended) {
      const error = h('p', { class: 'err', role: 'alert' });
      const again = session?.cwd && machine?.status === 'connected'
        ? h('button', { class: 'btn primary', type: 'button', onclick: (e) => startAgain(e.currentTarget, error) },
          icon('plus', 'm'), ui('ended_new', { folder: basename(session.cwd) }))
        : null;
      ended.replaceChildren();
      append(ended, [h('h2', {}, failed ? icon('error') : null, ui(failed ? 'ended_error' : 'ended_title')),
        reason ? h('p', {}, reason) : null, again, error]);
    } else if (off) {
      ended.replaceChildren(
        h('h2', {}, icon('off'), ui('unreachable_title', { machine: machine.name })),
        h('p', {}, `${unreachableText(machine)}. ${ui('unreachable_body')}`));
    }
  }

  function drawChrome() {
    if (left) return;
    const says = c.interrupted && !c.gone ? ui('turn_interrupted') : '';
    cut.hidden = !says;
    if (cut.textContent !== says) cut.textContent = says;
    drawHeader();
    const { machine } = meta();
    const off = machine?.status === 'unreachable';
    const over = Boolean(c.ended) || c.gone;
    const working = isWorking() && !over;
    const waits = [...c.questions.values()].some((q) => !q.done);
    // Working, as the Command center says it too (a subagent or a background process
    // the agent waits on, with no turn running), or a question waiting: the
    // screen says what it is about to do. Not once the session is over: the
    // card above the composer says why. Nor once the host goes quiet or the
    // machine is out of reach: the Command center no longer says Working then.
    const busy = working || (meta().session?.state === 'working' && !over && !off && !isStale());
    strip.hidden = !busy && !(waits && !over);
    strip.classList.toggle('waits', waits);
    const mark = waits ? 'needs' : 'working';
    if (stripIcon.dataset.mark !== mark) {
      stripIcon.dataset.mark = mark;
      stripIcon.replaceChildren(waits ? icon('error', 'm') : icon('spin', 'spin m'));
    }
    const label = ui(waits ? 'strip_needs' : 'strip_working');
    if (stripLabel.textContent !== label) stripLabel.textContent = label;
    const running = [...c.tools.values()].reverse().find((t) => t.status === 'running');
    stripNow.textContent = waits ? ui('strip_waiting_answer') : running ? toolLine(running).subject : '';
    tick();
    tx.setAttribute('aria-busy', String(working));

    drawEnded();

    // Redraw the questions only when one changed, so typing an answer keeps
    // its field while records stream in.
    const asked = JSON.stringify([...c.questions.values()].map((q) => [q.req.id, q.busy, q.done, q.error]));
    if (asked !== c.asked) {
      c.asked = asked;
      refill(asks, [...c.questions.values()].map((q) => askCard(q, { ...meta(), answer: (payload) => sendAnswer(q, payload) })));
    }
    drawQueue(working && !off);
    drawTodo();
    drawBar();

    input.disabled = over || off;
    form.hidden = over;
    if (over) todoBar.hidden = true;
    attachButton.disabled = over || off;
    input.placeholder = waits ? ui('composer_waits') : working ? 'Steer the agent…' : 'Message the agent…';
    drawAct();
    follow();
  }

  // Redrawn only when it changes: a tap isn't lost while records stream in.
  function drawQueue(live) {
    const can = live && !c.stopping && !c.editing && !c.sending;
    const drawn = JSON.stringify([c.queue, can, c.queuedPhotos]);
    if (drawn === c.queueDrawn) return;
    c.queueDrawn = drawn;
    const shown = c.queue; // what a tap edits, though records move the queue before the next draw
    const n = shown.length;
    refill(queued, n ? [
      h('div', { class: 'qhead' }, h('span', {}, ui('queue_count', { n })),
        can ? h('button', { class: 'ghost', type: 'button', 'data-key': 'queue-send', onclick: () => stop(true) }, icon('up'), ui('queue_send_now')) : null),
      can && c.queuedPhotos ? h('p', { class: 'hint' }, ui('queue_photos')) : null,
      h('ul', {}, shown.map(({ text }, at) => {
        const sent = splitFiles(text);
        const says = firstLine(sent.text || sent.files.map(sentName).join(', '), 120);
        const line = h('span', { class: 'qt' }, says);
        return h('li', {}, can
          ? h('button', { type: 'button', 'data-key': `queue-${at}`, 'aria-label': ui('queue_edit_label', { text: says }), onclick: () => editQueued(shown, at) }, line, h('span', { class: 'qe' }, ui('queue_edit')))
          : line);
      })),
    ] : []);
  }

  function drawAct() {
    const { machine } = meta();
    const blocked = Boolean(c.ended) || c.gone || machine?.status === 'unreachable';
    const empty = !input.value.trim() && !images.length && !files.length;
    const working = isWorking() && !blocked;
    // Approve and Deny are the screen's one primary while a question waits.
    const waits = [...c.questions.values()].some((q) => !q.done);
    const mode = working && empty && !waits ? 'stop' : 'send';
    if (act.dataset.mode !== mode) {
      act.dataset.mode = mode;
      act.replaceChildren(...(mode === 'stop' ? [icon('stop', 'fill')] : [icon('up')]));
    }
    act.disabled = mode === 'send' ? blocked || c.sending || c.switching || Boolean(c.replaced) || c.editing || c.stopping : c.stopping || c.editing;
    act.classList.toggle('idle', mode === 'send' && empty);
    act.setAttribute('aria-label', mode === 'stop' ? 'Stop the agent' : working ? 'Send to the running agent' : 'Send');
  }

  function tick() {
    takeUnsent();
    elapsedText.textContent = isWorking() && c.startedAt ? elapsed(Date.now() - c.startedAt) : '';
  }

  // -- actions

  async function sendAnswer(q, payload) {
    q.busy = true;
    q.error = '';
    drawChrome();
    try {
      await request('api/answer', { machine: machineId, session: sessionId, id: q.req.id, ...payload });
      q.done = true;
      answered(q, payload);
      schedule();
    } catch (error) {
      q.error = `${error.message} Your answer wasn't recorded; you can try again.`;
    }
    q.busy = false;
    drawChrome();
  }

  async function send() {
    const text = input.value.trim();
    const attached = images.length > 0 || files.length > 0;
    if ((!text && !attached) || c.sending || c.switching || c.replaced || c.editing || c.stopping || input.disabled) return;
    // Alone, as on the desktop; with anything more it is a message.
    if (!attached && text === '/resume' && offers('list_sessions')) return showResume();
    if (!attached && text === '/reload') return reload();
    // Those of a send that failed and those added meanwhile.
    if (tooMuch(files)) {
      sendError.textContent = ui('files_limit', { name: files.at(-1).name });
      return;
    }
    c.sending = true;
    c.sendingText = text;
    sendError.textContent = '';
    drawChrome();
    const sent = images.slice();
    sending = files.slice();
    drawThumbs();
    try {
      for (const file of sending) {
        if (!files.includes(file)) continue;
        try {
          file.path ??= await saveFile(file);
        } catch (error) {
          if (files.includes(file)) throw error; // removed meanwhile, it isn't missed
        }
      }
      sending = sending.filter((file) => files.includes(file)); // one may have been removed meanwhile
      if (text || sent.length || sending.length) {
        // Asked once they are saved: the turn may have ended, or begun, while
        // they were.
        const steer = !left && isWorking();
        const cmd = { type: steer ? 'steer' : 'prompt', message: sending.length ? withFiles(text, sending.map(({ path }) => path)) : text };
        // Nobody tells a page that left whether a turn runs: Pi decides.
        if (left) cmd.streamingBehavior = 'steer';
        if (sent.length) cmd.images = sentImages(sent);
        await command(cmd);
        if (steer && sent.length) c.queuedPhotos = true;
      }
      if (input.value.trim() === text) input.value = '';
      images.splice(0, images.length, ...images.filter((x) => !sent.includes(x)));
      files.splice(0, files.length, ...files.filter((x) => !sending.includes(x)));
      grow();
    } catch (error) {
      sendError.textContent = error.message;
      if (left) keepUnsent(text, sending.filter((file) => files.includes(file)));
    }
    sending = [];
    drawThumbs();
    c.sending = false;
    c.sendingText = null;
    drawChrome();
  }

  // Keep `file` on the session's machine for its agent: its path there.
  async function saveFile({ name, size, blob }) {
    const url = size ? await dataUrl(blob, ui('file_unreadable', { name })) : ''; // an empty one has no data to cut out
    try {
      return (await command({ type: 'save_file', name, data: url.slice(url.indexOf(',') + 1) })).data.path;
    } catch (error) {
      // A server from before it hands the command to the agent.
      if (/^unknown command\b/i.test(error.message)) throw new Error(ui('files_unsupported', { machine: meta().machine?.name || ui('its_machine') }));
      throw error;
    }
  }

  // Put `texts` in the composer ahead of the draft, a blank line apart. With
  // the screen left, they wait for the session's next one.
  function putAhead(texts) {
    if (left) {
      const id = key(machineId, sessionId);
      if (texts.length) state.unsent.set(id, [...(state.unsent.get(id) || []), ...texts]);
      return;
    }
    input.value = joined([...texts, input.value]);
    grow();
  }

  // Keep `text` for the session's next screen, with those of its `attached`
  // files its machine has already.
  function keepUnsent(text, attached) {
    const paths = attached.filter(({ path }) => path).map(({ path }) => path);
    if (text.trim() || paths.length) putAhead([paths.length ? withFiles(text, paths) : text]);
  }

  // What this session's last screen was left with, unsent. It may still arrive
  // while this one is open: Pi refuses a text after the other was left.
  function takeUnsent() {
    const id = key(machineId, sessionId);
    const texts = state.unsent.get(id) || [];
    const pasted = state.unsentImages.get(id) || [];
    if (left || !(texts.length || pasted.length) || c.sending) return; // the text on its way is still in the composer
    state.unsent.delete(id);
    state.unsentImages.delete(id);
    putAhead(texts);
    images.push(...pasted);
    drawThumbs();
    drawAct();
  }

  // Take every queued message out: Pi can't take one, and gives texts only.
  const clearQueue = async () => queueOf((await command({ type: 'clear_queue' }))?.data);

  // Queue `messages` again in their order; the texts refused are returned.
  async function requeue(messages) {
    const refused = [];
    for (const { type, text } of messages) {
      try {
        await command({ type, message: text });
      } catch (error) {
        refused.push(text);
        stopError.textContent = error.message;
      }
    }
    return refused;
  }

  // Edit message `at` of the queue `shown` without stopping the turn, as the desktop
  // does: it goes to the composer and the others are queued again. Once the
  // turn is over nothing is sent unasked, so they all wait in the composer.
  async function editQueued(shown, at) {
    if (c.editing || c.stopping || c.sending || c.switching || c.replaced) return;
    const before = c.queue;
    c.editing = true;
    c.queue = [];
    stopError.textContent = '';
    drawChrome();
    try {
      const returned = await clearQueue();
      const found = findQueued(returned, shown, at);
      const others = returned.filter((_, i) => i !== found);
      if (left) {
        putAhead(await requeue(returned)); // no composer left to edit it in
        return;
      }
      if (found < 0) stopError.textContent = ui('queue_gone');
      const edited = found < 0 ? [] : [returned[found].text];
      if (isWorking()) {
        putAhead(edited);
        putAhead(await requeue(others));
      } else putAhead([...edited, ...others.map(({ text }) => text)]);
      if (edited.length) input.focus();
    } catch (error) {
      if (!c.queue.length && isWorking()) c.queue = before;
      stopError.textContent = error.message;
    }
    c.editing = false;
    drawChrome();
  }

  // Stop the turn. What was queued for it comes out first, or Pi would go on
  // with it, and waits in the composer; `sendQueued` (Send now) sends it as a
  // new prompt instead, once the turn has stopped.
  async function stop(sendQueued = false) {
    if (c.stopping || c.editing || c.sending) return;
    c.stopping = true;
    stopError.textContent = '';
    drawChrome();
    // A queue that can't be taken out stays: Pi goes on with it, nothing is lost.
    const messages = await clearQueue().catch((error) => {
      if (sendQueued) stopError.textContent = error.message;
      return [];
    });
    const texts = messages.map(({ text }) => text);
    let kept = texts;
    let stopped = false;
    try {
      await command({ type: 'abort' });
      stopped = true;
      if (sendQueued && texts.length) {
        await command({ type: 'prompt', message: joined(texts) });
        kept = [];
      }
    } catch (error) {
      stopError.textContent = stopped ? error.message : `Couldn't stop it: ${error.message}`;
    }
    putAhead(left && kept.length ? await requeue(messages) : kept);
    c.stopping = false;
    drawChrome();
  }

  // Clear the composer of the command it ran, unless it was edited since.
  function ran(name) {
    if (input.value.trim() === name) input.value = '';
    grow();
  }

  // `/reload`: the session's agent starts again as it was. Its old stream ends
  // on the way, which is not the session's end.
  async function reload() {
    sendError.textContent = '';
    if (isWorking()) {
      sendError.textContent = ui('busy');
      return;
    }
    c.sending = true;
    c.sendingText = '/reload';
    c.reloading = true;
    drawChrome();
    try {
      await request('api/restart', { machine: machineId, session: sessionId });
      ran('/reload');
      live.reopen();
    } catch (error) {
      sendError.textContent = ui('reload_failed', { error: error.message });
    }
    c.sending = false;
    c.sendingText = null;
    c.reloading = false;
    drawChrome();
  }

  // `/resume`: the past conversations of the session's folder, newest first,
  // as its Gentle Shell lists them; the one chosen replaces this one.
  async function showResume() {
    sendError.textContent = '';
    const sheet = openSheet(ui('resume_title'), []);
    const list = h('ul', { class: 'opts' });
    const note = h('p', { class: 'loading', role: 'status' });
    const problem = h('p', { class: 'err', role: 'alert' });
    const older = h('button', { class: 'btn sec', type: 'button', hidden: true, onclick: () => load() }, ui('resume_older'));
    append(sheet.body, [problem, list, note, older]);
    // Above the list, and in view however far down the reader is.
    const fail = (text) => {
      problem.textContent = text;
      problem.scrollIntoView?.({ block: 'nearest' });
    };
    let cursor = null;
    const entries = [];
    // Only a fresh snapshot shows the conversation the session has now, and
    // nothing is sent to it before it is drawn.
    const replaced = () => {
      if (c.ended) return; // its stream is closed: no snapshot will come
      c.replaced = 'waiting';
      c.stick = true;
      schedule();
      live.reopen();
    };

    async function choose(entry, button) {
      if (c.switching) return;
      problem.textContent = '';
      if (!entry.current) {
        if (isWorking()) {
          fail(ui('busy'));
          return;
        }
        c.switching = true;
        const spin = icon('spin', 'spin');
        button.append(spin);
        button.setAttribute('aria-busy', 'true');
        drawChrome();
        try {
          const result = await ask('switch_session', { scope: 'project', id: entry.id });
          if (result?.cancelled) {
            fail(ui('resume_cancelled'));
            return;
          }
          if (result?.changed) {
            expanded.clear();
            replaced();
          }
        } catch (error) {
          fail(ui('resume_failed', { error: error.message }));
          // Not refused but unanswered: it may have switched all the same, so
          // none of them is known to be the current one.
          if (error.status !== 200) {
            expanded.clear();
            replaced();
            for (const known of entries) known.current = false;
            list.replaceChildren(...entries.map(row));
          }
          return;
        } finally {
          c.switching = false;
          spin.remove();
          button.removeAttribute('aria-busy');
          drawChrome();
        }
      }
      ran('/resume');
      drawChrome();
      sheet.close();
    }

    const row = (entry) => h('li', {}, h('button', {
      class: `opt compact${entry.current ? ' on' : ''}`, type: 'button', 'aria-current': entry.current ? 'true' : null,
      onclick: (e) => choose(entry, e.currentTarget),
    }, h('span', { class: 'ol' }, h('b', {}, entry.name || entry.firstMessage),
      h('span', { class: 'd' }, [entry.current ? ui('resume_current') : '', ago(entry.modified),
        entry.messageCount != null ? ui('resume_messages', { n: entry.messageCount }) : ''].filter(Boolean).join(' · '))),
    entry.current ? icon('check', 'go') : null));

    async function load() {
      older.hidden = true;
      problem.textContent = '';
      note.hidden = false;
      note.replaceChildren(icon('spin', 'spin'), ui('resume_loading'));
      try {
        const page = await ask('list_sessions', cursor ? { scope: 'project', cursor } : { scope: 'project' });
        cursor = page?.nextCursor || null;
        const found = page?.sessions || [];
        entries.push(...found);
        list.append(...found.map(row));
        note.hidden = list.childNodes.length > 0;
        note.replaceChildren(ui('resume_empty'));
      } catch (error) {
        note.hidden = true;
        fail(ui('resume_list_failed', { error: error.message }));
      }
      older.hidden = !cursor;
    }
    await load();
  }

  // -- closing

  function askClose() {
    const { machine, session } = meta();
    const name = session?.title?.trim() || basename(session?.cwd) || ui('this_session');
    const sheet = confirmSessionClose(machine, name, async () => {
      await request('api/close', { machine: machineId, session: sessionId });
      if (left) return;
      sheet.close();
      justClosed = key(machineId, sessionId);
      goBack();
    });
  }

  // The header's one quiet button: where this session is, and the way to close it.
  function showDetails() {
    const { machine, session } = meta();
    const model = bar.model || c.state?.model;
    const row = (label, value) => (value ? h('div', { class: 'kv' }, h('span', {}, label), h('b', {}, value)) : null);
    const sheet = openSheet(ui('details_title'), [
      h('div', { class: 'kvs' },
        row(ui('details_machine'), machine?.name),
        row(ui('details_folder'), session?.cwd ? pathView(session.cwd) : ''),
        row(ui('details_model'), model ? modelName(model) : ''),
        row(ui('details_next'), session?.nextModel ? listedName(session.nextModel) || withNames(session.nextModel) : ''),
        row(ui('details_permissions'), bar.mode && modeText(bar.mode))),
      c.ended || c.gone ? null
        : h('button', { class: 'btn sec warn', type: 'button', onclick: () => {
          sheet.close();
          askClose();
        } }, ui('close_session')),
    ]);
  }

  // -- images and files

  // An image travels in the message; any other file is saved on Send.
  async function attach(picked) {
    sendError.textContent = '';
    const problems = [];
    for (const blob of picked) {
      if (!IMAGE_TYPES.has(blob.type)) {
        const file = { name: blob.name || 'file', size: blob.size, blob };
        if (tooMuch([...files.filter((x) => !sending.includes(x)), file])) problems.push(ui('files_limit', { name: file.name }));
        else files.push(file);
        continue;
      }
      try {
        images.push(await readImage(blob));
      } catch (error) {
        problems.push(error.message);
      }
    }
    if (problems.length) sendError.textContent = problems.join(' ');
    drawThumbs();
  }

  function paste(e) {
    const pasted = pastedFiles(e);
    if (!pasted.length) return;
    // Text copied with an image (a page, a sheet) still pastes as text.
    if (!e.clipboardData.getData('text/plain')) e.preventDefault();
    attach(pasted);
  }

  function drawThumbs() {
    refill(thumbs, [...images.map((img, i) => imageThumb(img, i + 1, () => {
      images.splice(i, 1);
      drawThumbs();
    })), ...files.map((file) => h('li', { class: 'doc' },
      icon('file'),
      h('span', { class: 'dn' }, h('b', { title: file.name }, file.name), h('span', {}, sending.includes(file) ? ui('file_sending') : sizeText(file.size))),
      h('button', { class: 'x', type: 'button', 'aria-label': ui('file_remove', { name: file.name }), onclick: () => {
        files.splice(files.indexOf(file), 1);
        drawThumbs();
      } }, icon('x'))))]);
    thumbs.hidden = !images.length && !files.length;
    // A photo or a file is something to send: Send, not Stop, while the agent works.
    drawAct();
  }

  // -- plan

  function drawTodo() {
    if (!c.todo?.length) {
      todoBar.hidden = true;
      return;
    }
    const { done, total, current } = todoProgress(c.todo);
    todoBar.hidden = false;
    todoBar.replaceChildren(icon('list'), h('span', { class: 'n' }, `${done}/${total}`), h('span', { class: 't' }, current ? current.title : 'All done'), icon('chev', 'go'));
    todoBar.setAttribute('aria-label', `Plan: ${done} of ${total} done${current ? `, now: ${current.title}` : ''}. Show the plan`);
  }

  function showTodo() {
    openSheet('Plan', planList(c.todo || []));
  }

  // -- the composer bar

  function chip(iconName, text, label, onclick, tone = '') {
    return h('button', { class: `chip-btn ${tone}`.trim(), type: 'button', 'aria-label': label, onclick },
      h('span', { class: 'pill' }, icon(iconName), h('span', {}, text)));
  }

  // The agents of `run_agent`: Gentle Shell doesn't list them, their widget
  // does (`pi_rpc::extensions`).
  let runAgents = [];
  let agentsChanged = null; // draws the open list of agents again
  function hearRunAgents(r) {
    const states = (list) => list.map((a) => `${a.id} ${a.status}`).join();
    const before = states(runAgents);
    try {
      runAgents = r.widgetLines ? JSON.parse(r.widgetLines[1]).data.agents : [];
    } catch {
      return; // not understood: the last ones stand
    }
    if (states(runAgents) === before) return;
    drawBar();
    agentsChanged?.();
  }

  // What the session's extension tells by itself: its profile or its
  // permission mode changed, from here or anywhere.
  function hearDesktop(r) {
    let said;
    try {
      said = JSON.parse(r.widgetLines[0]);
    } catch {
      return;
    }
    if (said?.event === 'profile_binding_changed') readProfile();
    else if (said?.event === 'profile_applied') refreshAgent();
    else if (said?.event === 'permission_mode_changed') {
      bar.mode = said.data?.mode || null;
      bar.modeSaid = said;
      drawBar();
    }
  }

  let profileChip = null;
  function drawBar() {
    const model = bar.model || c.state?.model;
    const thinking = bar.thinking ?? c.state?.thinkingLevel;
    const items = [];
    if (model && !unknown.has('get_available_models') && !unknown.has('set_model')) {
      const name = modelName(model);
      const { nextModel } = meta().session || {};
      // The list says it a moment more once it arrived.
      const next = nextModel && nextModel !== `${model.provider}/${model.id}` && nameOf(nextModel);
      if (next && !models.length) naming ??= readModels().then(drawBar, () => {});
      items.push(next ? chip('brain', `${name} → ${next}`, ui('model_next', { model: name, next }), showModels, 'next') : chip('brain', name, `Model: ${name}. Change it`, showModels));
    }
    if (thinking && !unknown.has('set_thinking_level')) items.push(chip('gauge', thinking, `Effort: ${thinking}. Change it`, showLevels));
    if (bar.mode && offers('set_permission_mode')) items.push(chip('shield', modeText(bar.mode), ui('mode_chip', { mode: modeText(bar.mode) }), showModes, bar.mode === 'super-yolo' ? 'warn' : ''));
    if (!unknown.has('get_session_stats')) items.push(chip('gauge', percentText(bar.percent), `Context used: ${percentText(bar.percent)}. Session stats`, showStats, bar.percent >= 80 ? 'warn' : ''));
    profileChip = null;
    if (offers('get_config')) {
      const unsaved = unsavedProfiles(machineId).length > 0;
      profileChip = chip('profile', bar.profile || ui('profiles_chip'), ui(unsaved ? 'profiles_chip_unsaved' : 'profiles_title'), showProfiles, unsaved ? 'warn' : '');
      items.push(profileChip);
    }
    if (offers('list_subagents')) {
      const agents = [...bar.agents || [], ...runAgents];
      const running = agents.filter(isLiveAgent).length;
      items.push(chip('agents', bar.agents ? `${running || agents.length}` : '…', `Subagents: ${bar.agents ? agents.length : 'loading'}`, showAgents, running ? 'live' : ''));
    }
    if (offers('list_jobs')) {
      const jobsRunning = (bar.jobs || []).filter(isLiveJob).length;
      items.push(chip('jobs', bar.jobs ? `${jobsRunning || bar.jobs.length}` : '…', `Background processes: ${bar.jobs ? bar.jobs.length : 'loading'}`, showJobs, jobsRunning ? 'live' : ''));
    }
    if (offers('get_changes')) {
      const files = bar.changes?.files || [];
      const added = files.reduce((a, f) => a + (Number(f.added) || 0), 0);
      const deleted = files.reduce((a, f) => a + (Number(f.deleted) || 0), 0);
      items.push(chip('diff', bar.changes ? (files.length ? `${files.length} · +${added} −${deleted}` : '0') : '…', `Changes: ${files.length} files`, showChanges));
    }
    const focused = document.activeElement?.closest?.('.cbar') ? [...chips.children].indexOf(document.activeElement) : -1;
    chips.replaceChildren(...items);
    if (focused >= 0) chips.children[focused]?.focus();
    edge();
  }

  async function refreshAgent() {
    try {
      const st = (await command({ type: 'get_state' }))?.data;
      if (st) {
        bar.model = st.model || bar.model;
        bar.thinking = st.thinkingLevel || bar.thinking;
      }
    } catch { /* the snapshot's state stands */ }
    try {
      const stats = (await command({ type: 'get_session_stats' }))?.data;
      bar.stats = stats || null;
      bar.percent = stats?.contextUsage?.percent ?? bar.percent;
    } catch { /* no stats */ }
    drawBar();
  }

  // A read that fails keeps what was last read: the chip stays, and its
  // sheet says why when opened.
  let desktopBusy = false;
  let desktopAgain = false; // asked for while it was being read
  async function refreshDesktop() {
    if (c.ended || c.gone) return;
    if (desktopBusy) {
      desktopAgain = true;
      return;
    }
    desktopBusy = true;
    const read = (method, params) => ask(method, params).catch(() => undefined);
    const agents = await read('list_subagents');
    if (agents !== undefined) bar.agents = Array.isArray(agents?.agents) ? agents.agents : [];
    const jobs = await read('list_jobs');
    if (jobs !== undefined) bar.jobs = Array.isArray(jobs?.jobs) ? jobs.jobs : [];
    const changes = await read('get_changes');
    if (changes !== undefined) bar.changes = changes || { files: [], roots: [] };
    const permissions = await read('get_permission_mode');
    if (permissions !== undefined) bar.mode = permissions?.mode || null;
    await readProfile(); // it draws the bar
    desktopBusy = false;
    if (!desktopAgain) return;
    desktopAgain = false;
    await refreshDesktop();
  }

  // The profile this session uses, never the default for new ones. One that
  // can't be read keeps the last known.
  async function readProfile() {
    const binding = await latest(() => ask('get_profile_binding').catch(() => null));
    if (binding) bar.profile = binding.profile || null;
    drawBar();
    return bar.profile;
  }

  function refreshAll() {
    refreshAgent();
    refreshDesktop();
  }

  // -- the model: one of another provider can wait for the session's work

  let models = []; // as last read
  let missing = []; // the providers it has none of, {provider, why, command}; none from an older server
  let loadingMore = false; // its server still asks other agents for theirs; an older one doesn't say it
  let naming = null; // the read for the name of one that waits, only once
  const readModels = async () => {
    const data = (await command({ type: 'get_available_models' }))?.data;
    missing = data?.unavailable || [];
    loadingMore = data?.loading === true;
    return (models = data?.models || []);
  };
  const listedName = (route) => models.find((m) => `${m.provider}/${m.id}` === route)?.name;
  const nameOf = (route) => listedName(route) || rules.shortModel(route);
  // An agent that starts says only the id.
  const modelName = (m) => listedName(`${m.provider}/${m.id}`) || m.name || m.id;
  let modelsChanged = null; // draws the open list of models again
  let choosing = null; // the model asked for, and its sheet: {route, sheet}

  // The server's word for a choice whose place another one took: the bar says
  // that one.
  const REPLACED = 'Another model was chosen instead';
  function modelFailed(why) {
    if (why !== REPLACED) sendError.textContent = ui('model_failed', { error: withNames(why) });
  }

  async function chooseModel(m, sheet) {
    choosing = { route: `${m.provider}/${m.id}`, sheet };
    try {
      const answer = await command({ type: 'set_model', provider: m.provider, modelId: m.id });
      if (!answer?.data?.waits) bar.model = m;
      sheet.close();
      refreshAgent();
    } catch (error) {
      if (sheet.body.isConnected) refill(sheet.body, h('p', { class: 'err' }, withNames(error.message)));
      // A lost answer isn't a failure: the bar and the records say what came of it.
      else if (wasAnswered(error)) modelFailed(error.message);
    }
  }

  async function showModels() {
    const kept = { text: '' };
    const sheet = openSheet('Model', h('p', { class: 'loading' }, icon('spin', 'spin'), 'Loading models…'), { onClose: () => { modelsChanged = null; } });
    const draw = async () => {
      await readModels();
      if (!sheet.body.isConnected) return;
      const current = bar.model || c.state?.model;
      const providers = [...new Set(models.map((m) => m.provider))];
      const row = (m) => {
        const on = current?.id === m.id && current?.provider === m.provider;
        return {
          // The search reads all: what it is called, its id and its provider.
          text: [m.name, m.id, m.provider, providerName(m.provider)].filter(Boolean).join(' '),
          node: h('li', {}, h('button', {
            class: `opt compact${on ? ' on' : ''}`, type: 'button',
            onclick: async (e) => {
              e.currentTarget.disabled = true;
              await chooseModel(m, sheet);
            },
          }, h('span', { class: 'ol' }, h('b', {}, m.name || m.id), h('span', { class: 'd' }, [m.contextWindow ? `${Math.round(m.contextWindow / 1000)}k context` : '', m.reasoning ? 'reasoning' : '', Array.isArray(m.input) && m.input.includes('image') ? 'images' : ''].filter(Boolean).join(' · '))),
          on ? icon('check', 'go') : null)),
        };
      };
      const { scrollTop } = sheet.body;
      // An older server only gives the command that signs in.
      const why = (gone) => h('p', { class: 'hint' }, gone.signIn || gone.command
        ? ui('model_sign_in', { machine: meta().machine?.name || '' })
        : ui('model_not_listed', { why: gone.why }));
      refill(sheet.body, models.length || missing.length || loadingMore ? searchable({
        search: 'Search models', noun: 'models', headline: 'No model matches', every: 'Show every model', more: loadingMore, kept,
        groups: [...providers.map((provider) => ({
          label: PROVIDER_NAMES[provider] ? providerName(provider) : models.find((m) => m.provider === provider)?.providerName || provider,
          rows: models.filter((m) => m.provider === provider).map(row),
        })), ...missing.map((gone) => ({
          label: providerName(gone.provider),
          rows: [],
          about: { text: `${gone.provider} ${providerName(gone.provider)}`, node: why(gone) },
        }))],
      }) : []);
      sheet.body.scrollTop = scrollTop;
    };
    // A read that fails later leaves the list there is.
    modelsChanged = () => draw().catch(() => {});
    try {
      await draw();
    } catch (error) {
      refill(sheet.body, h('p', { class: 'err' }, error.message));
    }
  }

  async function showLevels() {
    let levels;
    try {
      levels = (await command({ type: 'get_available_thinking_levels' }))?.data?.levels;
    } catch { /* the defaults */ }
    if (!Array.isArray(levels) || !levels.length) {
      const model = bar.model || c.state?.model;
      const theirs = rules.SUBSCRIPTIONS.includes(model?.provider);
      levels = theirs ? rules.supportedLevels([model], `${model.provider}/${model.id}`) : ['off', 'minimal', 'low', 'medium', 'high'];
    }
    const current = bar.thinking ?? c.state?.thinkingLevel;
    const sheet = openSheet('Effort', h('div', { class: 'levels', role: 'group', 'aria-label': 'Effort' }, levels.map((level) => h('button', {
      type: 'button', 'aria-pressed': String(level === current),
      onclick: async () => {
        try {
          await command({ type: 'set_thinking_level', level });
          bar.thinking = level;
          sheet.close();
          drawBar();
        } catch (error) {
          sheet.body.append(h('p', { class: 'err' }, error.message));
        }
      },
    }, level))));
  }

  function showModes() {
    const sheet = openSheet(ui('details_permissions'), [
      h('div', { class: 'opts', role: 'radiogroup', 'aria-label': ui('details_permissions') }, MODES.map((mode) => h('button', {
        class: 'opt compact', type: 'button', role: 'radio', 'aria-checked': String(mode === bar.mode),
        onclick: async () => {
          try {
            const said = bar.modeSaid;
            await ask('set_permission_mode', { mode });
            if (bar.modeSaid === said) bar.mode = mode; // else it was told, or a newer one
            sheet.close();
            drawBar();
          } catch (error) {
            sheet.body.append(h('p', { class: 'err' }, withNames(error.message)));
          }
        },
        }, h('span', { class: 'ol' }, h('b', {}, modeText(mode)), h('span', { class: 'd' }, modeText(mode, '_description'))),
        mode === bar.mode ? icon('check', 'go') : null))),
      h('p', { class: 'hint' }, ui('mode_hint')),
    ]);
  }

  async function showStats() {
    await refreshAgent();
    const st = bar.stats || {};
    const tokens = st.tokens || {};
    const usage = st.contextUsage || {};
    const row = (k, v) => (v === '' || v == null ? null : h('div', { class: 'kv' }, h('span', {}, k), h('b', {}, v)));
    const sheet = openSheet('Session', [
      h('div', { class: 'meter', role: 'meter', 'aria-valuenow': String(Math.round(usage.percent || 0)), 'aria-valuemin': '0', 'aria-valuemax': '100', 'aria-label': 'Context used' },
        h('span', { style: `width:${Math.min(100, usage.percent || 0)}%` })),
      h('div', { class: 'kvs' },
        row('Context', usage.tokens != null ? `${count(usage.tokens)} of ${count(usage.contextWindow)} tokens · ${percentText(usage.percent)}` : percentText(usage.percent)),
        row('Input', count(tokens.input)), row('Output', count(tokens.output)),
        row('Cache read', count(tokens.cacheRead)), row('Cache write', count(tokens.cacheWrite)),
        row('Cost', money(st.cost)),
        row('Messages', st.totalMessages != null ? count(st.totalMessages) : ''),
        row('Tool calls', st.toolCalls != null ? count(st.toolCalls) : '')),
      unknown.has('compact') ? null : h('button', { class: 'btn sec', type: 'button', onclick: async (e) => {
        e.currentTarget.disabled = true;
        e.currentTarget.textContent = 'Compacting…';
        try {
          await command({ type: 'compact' });
          sheet.close();
          refreshAgent();
        } catch (error) {
          sheet.body.append(h('p', { class: 'err' }, error.message));
        }
      } }, 'Compact the context now'),
    ]);
  }

  function usesProfile(name) {
    bar.profile = name;
    refreshAgent();
  }

  function showProfiles() {
    // This session may have been left meanwhile, and entered again; its unsaved
    // edits show in every session of the machine.
    const onScreen = (its) => (its ? view : { usesProfile, readProfile, drawBar });
    const again = () => onScreen(view?.session === key(machineId, sessionId));
    profilesSheet({
      machine: meta().machine || { id: machineId },
      session: sessionId,
      ask,
      readModels,
      loadingMore: () => loadingMore,
      readProfile: () => again().readProfile(),
      applied: (name) => again().usesProfile(name),
      edited: () => onScreen(view?.machine === machineId).drawBar(),
      // The bar drew its chips again meanwhile.
      closed: () => profileChip?.focus(),
    });
  }

  async function showAgents() {
    const sheet = openSheet('Subagents', h('p', { class: 'loading' }, icon('spin', 'spin'), 'Loading…'));
    const draw = async () => {
      try {
        // Their tasks come from its server, as in the Command center; an older
        // one doesn't say them.
        const details = request(`api/session-details?machine=${encodeURIComponent(machineId)}&session=${encodeURIComponent(sessionId)}`).catch(() => null);
        bar.agents = (await ask('list_subagents'))?.agents || [];
        const agents = [...bar.agents, ...runAgents];
        drawBar();
        const does = new Map(); // by id, the line under each one's task
        refill(sheet.body, agents.length ? h('ul', { class: 'runs' }, agents.map((a) => {
          const live = isLiveAgent(a);
          does.set(a.id, h('p', { class: 'd' }, [a.lastStep?.label || a.lastStep?.text || a.label, a.activeTool ? `running ${a.activeTool}` : ''].filter(Boolean).join(' · ')));
          return h('li', { class: live ? 'live' : '' },
            h('div', { class: 'rh' }, h('b', {}, shownAgent(a.agent) || a.id), h('span', { class: `st ${live ? 'working' : a.status === 'failed' ? 'error' : 'on'}` }, a.status)),
            does.get(a.id),
            h('p', { class: 'meta' }, [a.model && withNames(a.model), a.thinking, a.turns != null ? `${a.turns} turns` : '', a.toolCalls != null ? `${a.toolCalls} tools` : '',
              // 0 while it works is one not known yet, as in the app.
              live && !a.usage?.cost ? '' : money(a.usage?.cost)].filter(Boolean).join(' · ')),
            live && offers('cancel_subagent') ? h('button', { class: 'btn sec small warn', type: 'button', onclick: async (e) => {
              e.currentTarget.disabled = true;
              try {
                if (runAgents.some(({ id }) => id === a.id)) {
                  // Its widget says when it stopped.
                  await command({ type: 'prompt', message: `${STOP_RUN_AGENT} ${a.id}` });
                  return;
                }
                await ask('cancel_subagent', { id: a.id });
              } catch (error) {
                sheet.body.append(h('p', { class: 'err' }, error.message));
              }
              draw();
            } }, 'Cancel') : null);
        })) : h('p', { class: 'hint' }, 'No subagents in this session.'));
        for (const { id, task } of (await details)?.subagents || []) if (task) does.get(id)?.before(h('p', { class: 'run-task' }, task));
      } catch (error) {
        refill(sheet.body, h('p', { class: 'err' }, error.message));
      }
    };
    agentsChanged = () => (sheet.body.isConnected ? draw() : null);
    draw();
  }

  async function showJobs() {
    const sheet = openSheet('Background processes', h('p', { class: 'loading' }, icon('spin', 'spin'), 'Loading…'));
    const draw = async () => {
      try {
        const jobs = (await ask('list_jobs'))?.jobs || [];
        bar.jobs = jobs;
        drawBar();
        refill(sheet.body, jobs.length ? h('ul', { class: 'runs' }, jobs.map((j) => {
          const live = isLiveJob(j);
          const out = h('div', { class: 'tool-detail', hidden: true });
          return h('li', { class: live ? 'live' : '' },
            h('div', { class: 'rh' }, h('b', {}, j.label || j.id), h('span', { class: `st ${live ? 'working' : j.exitCode && j.exitCode !== 0 ? 'error' : 'on'}` }, j.exitCode != null && !live ? `${j.status} · ${typeof j.exitCode === 'object' ? JSON.stringify(j.exitCode) : j.exitCode}` : j.status)),
            h('p', { class: 'meta' }, [validTime(j.startedAt) ? `started ${ago(j.startedAt)} ago` : '', validTime(j.endedAt) ? `ended ${ago(j.endedAt)} ago` : ''].filter(Boolean).join(' · ')),
            h('div', { class: 'acts' },
              offers('get_job_output') ? h('button', { class: 'btn sec small', type: 'button', onclick: async () => {
                out.hidden = !out.hidden;
                if (out.hidden) return;
                out.replaceChildren(h('p', { class: 'loading' }, icon('spin', 'spin'), 'Loading output…'));
                try {
                  const data = await ask('get_job_output', { id: j.id });
                  out.replaceChildren(h('pre', {}, String(data?.output ?? data?.text ?? '').split('\n').slice(-OUTPUT_LINES).join('\n') || '(no output)'));
                } catch (error) {
                  out.replaceChildren(h('p', { class: 'err' }, error.message));
                }
              } }, 'Output') : null,
              live && offers('cancel_job') ? h('button', { class: 'btn sec small warn', type: 'button', onclick: async (e) => {
                e.currentTarget.disabled = true;
                try {
                  await ask('cancel_job', { id: j.id });
                } catch (error) {
                  sheet.body.append(h('p', { class: 'err' }, error.message));
                }
                draw();
              } }, 'Stop') : null),
            out);
        })) : h('p', { class: 'hint' }, 'No background processes in this session.'));
      } catch (error) {
        refill(sheet.body, h('p', { class: 'err' }, error.message));
      }
    };
    draw();
  }

  async function showChanges() {
    const sheet = openSheet('Changes', h('p', { class: 'loading' }, icon('spin', 'spin'), 'Loading changes…'));
    try {
      const changes = (await ask('get_changes')) || { roots: [], files: [] };
      bar.changes = changes;
      drawBar();
      const roots = new Map((changes.roots || []).map((r) => [r.id, r.label]));
      const files = changes.files || [];
      if (!files.length) {
        refill(sheet.body, h('p', { class: 'hint' }, 'No uncommitted changes.'));
        return;
      }
      refill(sheet.body, [
        [...new Set(files.map((f) => f.root))].map((root) => [
          roots.size > 1 ? h('h3', { class: 'eyebrow' }, roots.get(root) || root) : null,
          h('ul', { class: 'changes' }, files.filter((f) => f.root === root).map((f) => {
            const diff = h('div', { class: 'tool-detail', hidden: true });
            const button = h('button', { class: 'tool-line', type: 'button', 'aria-expanded': 'false', onclick: async () => {
              const open = diff.hidden;
              diff.hidden = !open;
              button.setAttribute('aria-expanded', String(open));
              if (!open || diff.childNodes.length) return;
              diff.append(h('p', { class: 'loading' }, icon('spin', 'spin'), 'Loading the diff…'));
              try {
                const data = await ask('get_change_diff', { root: f.root, path: f.path });
                diff.replaceChildren(...diffNodes(data));
              } catch (error) {
                diff.replaceChildren(h('p', { class: 'err' }, error.message));
              }
            } },
            h('span', { class: `cst ${f.status}` }, (f.status || 'modified')[0].toUpperCase()),
            h('span', { class: 'name' }, basename(f.path)),
            h('span', { class: 'arg' }, f.path.includes('/') ? f.path.slice(0, f.path.lastIndexOf('/')) : ''),
            h('span', { class: 'res' }, h('span', { class: 'ok' }, `+${f.added || 0}`), ' ', h('span', { class: 'bad' }, `−${f.deleted || 0}`)),
            icon('chev', 'tw'));
            return h('li', { class: 'tool' }, button, diff);
          })),
        ]),
        changes.truncated ? h('p', { class: 'line' }, `Showing the first ${files.length} changed files.`) : null,
      ]);
    } catch (error) {
      refill(sheet.body, h('p', { class: 'err' }, error.message));
    }
  }

  // -- live stream

  const live = stream(
    `api/session?machine=${encodeURIComponent(machineId)}&session=${encodeURIComponent(sessionId)}`,
    {
      snapshot(snap) {
        if (c.replaced) c.replaced = 'loaded';
        found();
        c.tries = 0;
        loadSnapshot(snap);
        schedule();
        // Another agent may answer now, with its own model and permissions.
        announcing = null;
        bar.model = null;
        bar.thinking = null;
        bar.mode = null;
        unknown.clear();
        runAgents = []; // told again right after, when there are
        refreshAll();
      },
      record(r) {
        // These are no part of the transcript.
        if (r?.type === 'available_models_changed') {
          modelsChanged?.();
          if (library?.session === sessionId) library.modelsChanged();
          return;
        }
        if (r?.type === 'response') {
          if (r.success === false) modelFailed(r.error);
          refreshAgent();
          return;
        }
        if (!c.loaded) return;
        applyRecord(r);
        schedule();
        if (r?.widgetKey === 'gentle-run-agents') hearRunAgents(r);
        if (r?.widgetKey === 'gentle-desktop-rpc') hearDesktop(r);
        if (r?.type === 'agent_settled' || r?.type === 'compaction_end') refreshAll();
        else if (r?.type === 'tool_execution_end' && /^(subagent|job|bash)/.test(c.tools.get(r.toolCallId)?.name || '')) refreshDesktop();
      },
      resolved(data) {
        c.questions.delete(data?.id);
        drawChrome();
      },
      ended(data) {
        // The browser reconnects by itself if the restart then fails.
        if (c.reloading) return;
        found();
        c.working = false;
        if (data?.lost) {
          // Its server stopped, and brings the session back when it returns.
          c.lost = data.reason || true;
          c.linked = false;
          live.pause();
          seek(true);
        } else {
          c.ended = withMode(data?.reason) || true;
          c.replaced = null;
          live.close();
          c.linked = true;
        }
        showBanner();
        // The host may end a stream before any conversation came: nothing is
        // loading any more, the card above the composer says why.
        if (c.ended && !c.loaded) {
          c.loaded = true;
          c.reset = true;
        }
        schedule();
        drawChrome();
      },
    },
    (up, refusals) => {
      c.linked = up;
      c.refusals = refusals;
      showBanner();
      checkGone();
    },
  );

  // Not looking for a lost session any more.
  function found() {
    c.lost = false;
    clearTimeout(c.seeking);
    c.seeking = 0;
  }

  // What becomes of a lost session. The list and its stream come in any order,
  // so each time either speaks it is decided from what both say now:
  // - its machine isn't connected, or the list is old: wait for the list. The
  //   tries start over, also while one is under way, and one said to be over
  //   for having none left is looked for again;
  // - it is, and lists the session: follow it, later if it was `just` lost, as
  //   the list may not have noticed the stop yet; with no tries left, over;
  // - it is, and has listed all it has without it: over (`checkGone`).
  function seek(just = false) {
    const { machine, session } = meta();
    if (!state.linked || machine?.status !== 'connected') {
      clearTimeout(c.seeking);
      c.seeking = 0;
      c.tries = 0;
      if (c.lost && c.ended) {
        c.ended = null;
        c.linked = false;
        showBanner();
      }
    } else if (c.lost && !c.ended && session && !c.seeking) {
      const again = () => {
        found();
        c.tries++;
        live.reopen();
      };
      if (c.tries >= LOST_TRIES) {
        c.ended = c.lost;
        c.replaced = null;
        c.linked = true;
      } else if (just) c.seeking = setTimeout(again, 1000 * 2 ** c.tries);
      else again();
    }
    checkGone();
  }

  // Its machine, connected, doesn't list this session, which was lost or whose
  // stream the host keeps refusing: say so instead of loading forever.
  function checkGone() {
    if (c.gone || c.ended || !(c.lost || c.refusals >= GONE_AFTER) || !state.linked || !state.machines) return;
    const { machine, session } = meta();
    if (session || (machine && machine.status !== 'connected')) return;
    if (c.lost && machine && !sessionsKnown(machine, false)) return;
    found();
    live.close();
    c.linked = true;
    c.replaced = null;
    showBanner();
    if (c.loaded) {
      c.ended = true;
      schedule();
    } else {
      c.gone = true;
      tx.replaceChildren(h('div', { class: 'empty' },
        h('span', { class: 'tile' }, icon('inbox')),
        h('h2', {}, 'This session isn’t there'),
        h('p', {}, `It ended, or it was closed on ${machine?.name || 'its machine'}.`),
        backLink(origin(), origin().label)));
    }
    drawChrome();
  }

  drawChrome();
  drawThumbs();
  takeUnsent();
  const stopTick = every(1000, tick);
  // While the agent works, its subagents and processes change on their own.
  const stopPoll = every(20000, () => {
    if (isWorking() && document.visibilityState === 'visible') refreshDesktop();
  });
  return {
    machines() {
      // It waits for the session's work: the bar says so.
      if (choosing && meta().session?.nextModel === choosing.route) {
        choosing.sheet.close();
        choosing = null;
      }
      seek();
      drawChrome();
      checkGone();
    },
    revive: () => live.revive(),
    streamDown: () => !c.linked,
    machine: machineId,
    session: key(machineId, sessionId),
    usesProfile,
    readProfile,
    drawBar,
    leave() {
      left = true;
      // Not the text on its way: it comes back only if it is refused.
      keepUnsent(input.value.trim() === c.sendingText ? '' : input.value, files.filter((file) => !sending.includes(file)));
      found();
      live.close();
      stopTick();
      stopPoll();
      sheetOpen?.();
      resized.disconnect();
      document.removeEventListener('pointerup', release, true);
      document.removeEventListener('pointercancel', release, true);
      cancelAnimationFrame(frame);
      document.title = 'Gentle Shell';
    },
  };
}

// ---------------------------------------------------------------------------
// 4 · Machines and a new session

// The folder above `path` (POSIX or Windows), or null at a root.
export function parentPath(path) {
  const trimmed = String(path || '').replace(/[\\/]+$/, '');
  if (!trimmed || /^[A-Za-z]:$/.test(trimmed)) return null;
  const at = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  if (at < 0) return null;
  const parent = trimmed.slice(0, at);
  const sep = trimmed[at];
  if (!parent) return sep; // `/a` -> `/`
  return /^[A-Za-z]:$/.test(parent) ? parent + sep : parent; // `C:\a` -> `C:\`
}

// `name` inside `path`, with the separator `path` already uses.
export function joinPath(path, name) {
  const base = String(path || '');
  if (/[\\/]$/.test(base)) return base + name;
  const sep = base.match(/[\\/]/g)?.at(-1) || '/';
  return `${base}${sep}${name}`;
}

function machineStatus(machine) {
  if (machine.status === 'connected') return { text: 'Online', tone: 'on', icon: 'check' };
  if (machine.status === 'connecting') return { text: 'Connecting…', tone: 'wait', icon: 'spin' };
  return { text: unreachableText(machine), tone: 'off', icon: 'off' };
}

function sessionCounts(machine) {
  const sessions = machine.sessions || [];
  const working = sessions.filter((s) => s.state === 'working').length;
  const need = sessions.filter((s) => s.state === 'waiting').length;
  const parts = [];
  if (working) parts.push(`${working} working`);
  if (need) parts.push(`${need} ${need === 1 ? 'needs' : 'need'} you`);
  if (!parts.length) parts.push(plural(sessions.length, 'session'));
  return parts.join(', ');
}

function machinesScreen() {
  const pick = { machine: null, path: null, entries: null, loading: false, error: '', opening: false, openError: '', seq: 0 };
  let left = false; // the screen was left: ignore what still comes back
  const machineList = h('div', {});
  const folders = h('div', {});
  const startButton = h('button', { class: 'btn primary', type: 'button', onclick: start });
  const openError = h('p', { class: 'err', role: 'alert' });
  screen.replaceChildren(
    navbar('Machines'),
    h('main', {}, h('div', { class: 'scroll split' }, machineList, folders), h('div', { class: 'foot' }, openError, startButton)),
  );

  const selected = () => (state.machines || []).find((m) => m.id === pick.machine) || null;

  function choose(machine) {
    if (machine.status !== 'connected' || machine.id === pick.machine) return;
    pick.machine = machine.id;
    pick.path = null;
    pick.entries = null;
    browse('');
    draw();
  }

  async function browse(path) {
    const seq = ++pick.seq;
    pick.loading = true;
    pick.error = '';
    drawFolders();
    drawFoot();
    try {
      const data = await request(`api/browse?machine=${encodeURIComponent(pick.machine)}&path=${encodeURIComponent(path)}`);
      if (seq !== pick.seq) return;
      pick.path = data.path;
      pick.entries = Array.isArray(data.entries) ? data.entries : [];
    } catch (error) {
      if (seq !== pick.seq) return;
      pick.error = error.message;
    }
    pick.loading = false;
    drawFolders();
    drawFoot();
  }

  async function start() {
    const machine = selected();
    if (!machine || !pick.path || pick.loading || pick.opening) return;
    pick.opening = true;
    openError.textContent = '';
    drawFoot();
    try {
      const data = await request('api/open', { machine: machine.id, cwd: pick.path });
      if (left) return;
      if (!data?.session) throw new Error(`${machine.name} didn't say which session it started.`);
      // Opened to choose a folder for what the Command center has written: it
      // waits in that session's composer, unsent.
      if (history.state?.carries) {
        const text = centerDrafts.get('');
        const pasted = centerImages.get('');
        if (text?.trim()) state.unsent.set(key(machine.id, data.session), [text]);
        if (pasted) state.unsentImages.set(key(machine.id, data.session), pasted);
        centerDrafts.delete('');
        centerImages.delete('');
      }
      location.hash = sessionHref(machine.id, data.session);
      return;
    } catch (error) {
      if (left) return;
      openError.textContent = `Couldn't start a session: ${error.message}`;
    }
    pick.opening = false;
    drawFoot();
  }

  function drawMachines() {
    if (!state.machines) {
      refill(machineList, h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), 'Loading machines…'));
      return;
    }
    if (!pick.machine || selected()?.status !== 'connected') {
      const first = [...state.machines].sort((a, b) => Number(b.host) - Number(a.host)).find((m) => m.status === 'connected');
      if (first && first.id !== pick.machine) {
        pick.machine = first.id;
        pick.path = null;
        pick.entries = null;
        browse('');
      }
    }
    const items = state.machines.map((machine) => {
      const status = machineStatus(machine);
      const descId = `m-${machine.id}-d`;
      const checked = machine.id === pick.machine;
      const selectable = machine.status === 'connected';
      return h('li', {}, h('button', {
        class: 'opt', type: 'button', role: 'radio', 'aria-checked': String(checked), disabled: !selectable,
        tabindex: checked || (!pick.machine && selectable) ? '0' : '-1', 'aria-describedby': descId, 'data-key': `m-${machine.id}`,
        onclick: () => choose(machine),
      },
      h('span', { class: 'oi' }, icon(machine.status === 'unreachable' ? 'off' : osIcon(machine.os))),
      h('span', { class: 'ol' },
        h('b', {}, machine.name, machine.host ? h('span', { class: 'tag' }, 'Host') : null),
        h('span', { id: descId }, [osName(machine.os), status.text, machine.status === 'connected' ? sessionCounts(machine) : null].filter(Boolean).join(' · '))),
      h('span', { class: 'radio' })));
    });
    refill(machineList, [
      h('h2', { class: 'label eyebrow', id: 'start-on' }, 'Start a session on'),
      state.machines.length
        ? h('ul', { class: 'opts', role: 'radiogroup', 'aria-labelledby': 'start-on', onkeydown: radioKeys }, items)
        : h('p', { class: 'hint' }, 'No machines yet. Add them in Gentle Shell on a computer: Settings › Remote access.'),
      state.machines.length && !state.machines.some((m) => m.status === 'connected')
        ? h('p', { class: 'hint' }, 'No machine is connected right now. Sessions can start once one is back.')
        : null,
    ]);
  }

  function drawFolders() {
    const machine = selected();
    if (!machine) {
      refill(folders, []);
      return;
    }
    const parent = parentPath(pick.path);
    const dirs = (pick.entries || [])
      .filter((e) => e?.dir && e.name && !e.name.startsWith('.'))
      .sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: 'base' }));
    // A recent folder that the list below already shows is not shown twice.
    const inList = new Set(dirs.map((e) => joinPath(pick.path || '', e.name)));
    const recent = [...new Set((machine.sessions || []).map((s) => s.cwd).filter(Boolean))].filter((cwd) => !inList.has(cwd)).slice(0, 5);
    const children = [
      h('h2', { class: 'label eyebrow', id: 'folder-on' }, `Folder on ${machine.name}`),
      h('div', { class: 'where-row' },
        pick.path ? pathView(pick.path) : h('span', { class: 'path' }, '~'),
        h('button', { class: 'btn sec small', type: 'button', disabled: !parent || pick.loading, 'data-key': 'up', onclick: () => browse(parent) }, icon('up'), 'Up')),
    ];
    if (recent.length) {
      children.push(h('h2', { class: 'label eyebrow' }, ui('recent')),
        h('ul', { class: 'opts', 'aria-label': 'Recent folders' }, recent.map((cwd) => h('li', {}, h('button', {
          class: 'opt compact', type: 'button', 'data-key': `r-${cwd}`, onclick: () => browse(cwd),
        }, h('span', { class: 'oi' }, icon('folder')), h('span', { class: 'ol' }, h('b', {}, basename(cwd)), pathView(cwd, false)), icon('chev', 'go'))))));
    }
    if (pick.loading) {
      children.push(h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), 'Reading the folder…'));
    } else if (pick.error) {
      children.push(h('p', { class: 'err', role: 'alert' }, `Couldn't read the folder: ${pick.error}`),
        h('button', { class: 'btn sec small', type: 'button', onclick: () => browse(pick.path || '') }, 'Try again'));
    } else if (pick.entries) {
      children.push(h('h2', { class: 'label eyebrow' }, ui('in_folder', { folder: basename(pick.path) })), dirs.length
        ? h('ul', { class: 'opts', 'aria-label': `Folders in ${basename(pick.path)}` }, dirs.map((entry) => h('li', {}, h('button', {
          class: 'opt compact', type: 'button', 'data-key': `f-${entry.name}`, onclick: () => browse(joinPath(pick.path, entry.name)),
        }, h('span', { class: 'oi' }, icon('folder')), h('span', { class: 'ol' }, h('b', {}, entry.name, entry.repo ? h('span', { class: 'tag' }, 'Repo') : null)), icon('chev', 'go')))))
        : h('p', { class: 'hint' }, 'No folders inside this one.'));
    }
    refill(folders, children);
  }

  function drawFoot() {
    const machine = selected();
    const ready = machine?.status === 'connected' && pick.path && !pick.loading;
    startButton.disabled = !ready || pick.opening;
    startButton.textContent = pick.opening
      ? 'Starting…'
      : ready ? `Start in ${basename(pick.path)}` : 'Start a session';
  }

  function draw() {
    drawMachines();
    drawFolders();
    drawFoot();
  }
  draw();
  return {
    machines: draw,
    leave() {
      left = true;
      pick.seq++;
    },
  };
}

// ---------------------------------------------------------------------------
// Private bots: one bot's assignments on its owning machine, as session cards.

// The language the catalog answers in; screens in it say so (`lang`), so a
// screen reader pronounces them right.
let botLang = 'en';
const botTexts = (() => {
  const source = globalThis.document?.getElementById('bot-text');
  // An installed app may still have the older shell cached during an update.
  if (!source) return null;
  const catalogs = JSON.parse(source.textContent);
  const language = navigator.language.toLowerCase().split('-')[0];
  if (catalogs[language]) botLang = language;
  english = catalogs.en;
  return { ...catalogs.en, ...catalogs[language] };
})();

// The code block's copy action, in the page's own words.
setCopyLabels({ copy: ui('copy_code'), copied: ui('copied') });

// Deliberately page-memory only: private text never goes in browser storage.
const pendingBots = new Map(); // key(machine, bot) -> the submission not yet confirmed
const startingBots = new Map(); // [machine, bot, assignment] -> its start in flight
const newSubmissionId = () => Array.from(crypto.getRandomValues(new Uint8Array(16)), (n) => n.toString(16).padStart(2, '0')).join('');
const queuedFor = (item, bot) => item?.botId === bot && item.state === 'queued' &&
  typeof item.id === 'string' && typeof item.submissionId === 'string' && typeof item.text === 'string';
const RUN_STATES = new Set(['queued', 'notDelivered', 'unconfirmed', 'delivered']);
// A run as the server reports it: a start's answer, or a list row's summary.
const validRun = (run) => RUN_STATES.has(run?.state) && typeof run.sessionAvailable === 'boolean' &&
  (run.sessionId === null ? !run.sessionAvailable : typeof run.sessionId === 'string' && /^[0-9a-f]{16}$/.test(run.sessionId));
// A row's one short label: a delivered run says what its live session does
// now; idle only says it rests, never that the work succeeded.
const runLabel = (run) => run.state !== 'delivered'
  ? { queued: 'queued', notDelivered: 'not_delivered', unconfirmed: 'unconfirmed' }[run.state]
  : !run.sessionAvailable ? 'session_unavailable'
    : ['working', 'waiting', 'idle'].includes(run.activity) ? run.activity : 'delivered';
// That label as a row shows it; the catalog can be older than the script.
const assignmentLabel = (texts, run) => (validRun(run) && texts[`bots.status.${runLabel(run)}`]) ||
  texts['phone.bots.assignment_recorded'] || texts['phone.bots.queued'];

// An assignment as a card shows it: its group on the bot screen, the session
// mark (`need`, `working`, `error`, `open`, or `off`) and one status line.
// Its session in the machines stream wins over the list's activity, so the
// card follows the session without reading the list again.
function assignmentState(texts, run, live) {
  if (!validRun(run)) return { group: 'rest', mark: 'open', line: assignmentLabel(texts, run) };
  const activity = ['working', 'waiting', 'idle'].includes(live?.state) ? live.state : run.activity;
  const label = runLabel({ ...run, activity });
  const line = [texts[`bots.status.${label}`] || assignmentLabel(texts, run), run.reason, !run.sessionAvailable && run.unavailableReason]
    .filter((text) => typeof text === 'string' && text).join(' · ');
  if (label === 'waiting') return { group: 'need', mark: 'need', line };
  if (label === 'working') return { group: 'working', mark: 'working', line };
  if (run.state === 'queued') return { group: 'waiting', mark: 'open', line };
  if (run.state === 'notDelivered') return { group: 'waiting', mark: 'error', line };
  return { group: 'rest', mark: label === 'session_unavailable' ? 'off' : 'open', line };
}

// Only queued work, or work that failed before a session was reserved.
const startable = (run) => validRun(run) && (run.state === 'queued' || (run.state === 'notDelivered' && run.sessionId === null));

// One start per assignment at a time, whichever screen asked: its failure as
// {key, detail}, or null once the server confirmed it.
function startBot(target) {
  const id = JSON.stringify([target.machine, target.botId, target.assignmentId]);
  if (!startingBots.has(id)) {
    startingBots.set(id, (async () => {
      try {
        const data = await request('api/bot-assignment-run', target);
        if (data?.machine !== target.machine || data.botId !== target.botId || data.assignmentId !== target.assignmentId ||
            !validRun(data)) throw new Error();
        return null;
      } catch (error) {
        const key = error.status === 501 ? 'run_unsupported'
          : error.refused || [400, 403, 404, 415].includes(error.status) ? 'start_refused' : 'start_unconfirmed';
        return { key, detail: error.refused ? error.message : '' };
      } finally {
        startingBots.delete(id);
      }
    })());
  }
  return startingBots.get(id);
}

// Weekdays as the server numbers them (0 is Sunday), shown Monday first.
const WEEK = [1, 2, 3, 4, 5, 6, 0];
const isTime = (time) => typeof time === 'string' && /^([01]\d|2[0-3]):[0-5]\d$/.test(time);

// `days` in words: every day, or Monday-first names with runs of three or more as ranges.
function daysText(days, t) {
  if (!days || days.length === 7) return t('daily_every_day');
  const runs = [];
  for (const day of WEEK.filter((day) => days.includes(day))) {
    const last = runs.at(-1);
    if (last && WEEK.indexOf(day) === WEEK.indexOf(last.at(-1)) + 1) last.push(day);
    else runs.push([day]);
  }
  const name = (day) => t(`day_${day}`);
  return runs.flatMap((run) => run.length >= 3 ? [`${name(run[0])}–${name(run.at(-1))}`] : run.map(name)).join(', ');
}

// The bot's one scheduled rule. Its work key stays internal: a new rule uses
// `daily`, an edit keeps the key read so the server keeps its schedule. A
// server that reports its `clock` takes a time and weekdays on that clock;
// a rule without them runs at 00:00 UTC and keeps doing so until either changes.
// A bot's daily rule as the server reports it: nothing, or a work key and text
// with an optional machine time and ascending weekdays.
const validDays = (days) => Array.isArray(days) && days.length > 0 &&
  days.every((day, i) => Number.isInteger(day) && day >= 0 && day < 7 && (i === 0 || days[i - 1] < day));
function validDaily(daily) {
  return daily === null || (typeof daily?.workKey === 'string' && typeof daily.text === 'string' &&
    Object.keys(daily).every((name) => ['workKey', 'text', 'time', 'days'].includes(name)) &&
    (daily.time === undefined || isTime(daily.time)) && (daily.days === undefined || (daily.time !== undefined && validDays(daily.days))));
}

function botDailyPanel(root, target, t, field) {
  const path = 'api/bot-daily';
  const valid = validDaily;
  const validClock = (clock) => clock === undefined ||
    (isTime(clock?.time) && Number.isInteger(clock.utcOffsetMinutes) && Object.keys(clock).length === 2);
  let active = true;
  let busy = false;
  let rule;
  let clock;
  let chosen = new Set();
  const input = h('textarea', { rows: 3, maxlength: 8192, oninput: draw });
  const time = h('input', { type: 'time', oninput: draw });
  const dayButtons = WEEK.map((day) => h('button', { type: 'button', class: 'chip-btn', 'aria-pressed': 'false', onclick: () => {
    if (!chosen.delete(day)) chosen.add(day);
    draw();
  } }, h('span', { class: 'pill' }, t(`day_${day}`))));
  const now = h('p', { class: 'hint' });
  const schedule = h('div', { class: 'bot-history' }, field(t('daily_time'), time),
    h('div', { class: 'bot-days', role: 'group', 'aria-label': t('daily_days') }, dayButtons), now);
  const save = h('button', { type: 'button', class: 'btn primary', onclick: () => send(false) }, t('daily_save'));
  const off = h('button', { type: 'button', class: 'btn sec small', onclick: () => send(true) }, t('daily_turn_off'));
  const note = h('div', { class: 'hint bot-work', role: 'status' });
  const when = h('p', { class: 'hint' }, t('daily_hint'));
  root.replaceChildren(when, note, field(t('daily_text'), input), schedule, save, off);
  schedule.hidden = true;

  function draw() {
    input.disabled = time.disabled = busy || rule === undefined;
    save.disabled = busy || rule === undefined || !input.value.trim() || (!!clock && (!isTime(time.value) || !chosen.size));
    off.hidden = !rule;
    off.disabled = busy;
    schedule.hidden = !clock;
    WEEK.forEach((day, i) => {
      dayButtons[i].setAttribute('aria-pressed', String(chosen.has(day)));
      dayButtons[i].className = chosen.has(day) ? 'chip-btn live' : 'chip-btn';
      dayButtons[i].disabled = busy || rule === undefined;
    });
  }

  function show(data) {
    if (data?.machine !== target.machine || data.botId !== target.botId || !valid(data.daily) || !validClock(data.clock)) throw new Error();
    rule = data.daily;
    clock = data.clock ?? clock;
    input.value = rule?.text ?? '';
    time.value = rule?.time ?? (rule ? '00:00' : '09:00');
    chosen = new Set(rule?.days ?? WEEK);
    note.textContent = t(rule ? 'daily_on' : 'daily_off');
    when.textContent = !clock || (rule && !rule.time) ? t('daily_hint')
      : rule ? t('daily_when').replace('{days}', daysText(rule.days, t)).replace('{time}', rule.time) : '';
    when.hidden = !when.textContent;
    if (clock) {
      const minutes = Math.abs(clock.utcOffsetMinutes);
      const pad = (n) => String(n).padStart(2, '0');
      const offset = `${clock.utcOffsetMinutes < 0 ? '-' : '+'}${pad(Math.floor(minutes / 60))}:${pad(minutes % 60)}`;
      now.textContent = t('daily_clock').replace('{time}', clock.time).replace('{offset}', offset);
    }
  }

  function failed(error) {
    note.replaceChildren(h('p', {}, t(error.status === 501 ? 'daily_unavailable' : error.refused ? 'daily_refused' : 'daily_failed')),
      ...(error.refused ? [h('p', {}, error.message)] : []));
  }

  async function load() {
    busy = true;
    note.textContent = t('daily_loading');
    draw();
    try {
      const data = await request(`${path}?${new URLSearchParams(target)}`);
      if (active) show(data);
    } catch (error) {
      if (active) failed(error);
    }
    busy = false;
    if (active) draw();
  }

  async function send(turnOff) {
    const text = input.value;
    if (!active || busy || (!turnOff && save.disabled)) return;
    if (!turnOff && (text.includes('\0') || new TextEncoder().encode(text).length > 8192)) {
      note.textContent = t('text_limit');
      return;
    }
    const daily = { workKey: rule?.workKey ?? 'daily', text };
    // A rule at 00:00 UTC stays one until its time or days change.
    const unchanged = rule && !rule.time && time.value === '00:00' && chosen.size === 7;
    if (clock && !unchanged) Object.assign(daily, { time: time.value, days: [...chosen].sort((a, b) => a - b) });
    busy = true;
    note.textContent = t('submitting');
    draw();
    try {
      const data = await request(path, { ...target, daily: turnOff ? null : daily });
      if (active) show(data);
    } catch (error) {
      if (active) failed(error);
    }
    busy = false;
    if (active) draw();
  }

  return { load, close() { active = false; root.replaceChildren(); } };
}

// Deleting the selected bot: one button, then a confirmation in place. The
// server removes the bot's own records and never a session's conversation;
// it says why when it refuses. `target()` is the selected {machine, botId}.
export function botDeleteControl(t, target, deleted) {
  const root = h('div', { class: 'bot-history' });
  let at = '';
  const show = (...nodes) => root.replaceChildren(...nodes);
  const idle = (...before) => show(...before, h('button', { type: 'button', class: 'btn sec warn', onclick: () => ask() }, t('delete')));
  const ask = () => show(h('p', { class: 'hint' }, t('delete_warning')),
    h('button', { type: 'button', class: 'btn danger small', onclick: remove }, t('delete_confirm')),
    h('button', { type: 'button', class: 'btn sec small', onclick: () => idle() }, t('delete_cancel')));

  async function remove() {
    const { machine, botId } = target();
    const key = `${machine} ${botId}`;
    show(h('p', { class: 'hint', role: 'status' }, t('deleting')));
    try {
      const data = await request('api/bot-delete', { machine, botId });
      if (data?.machine !== machine || data.botId !== botId || data.deleted !== true) throw new Error();
    } catch (error) {
      if (at !== key) return;
      const why = error.status === 501 ? t('delete_unavailable') : error.refused ? error.message : t('delete_failed');
      idle(h('p', { class: 'err', role: 'alert' }, why));
      return;
    }
    // The server confirmed: it is deleted, whatever the follow-up does.
    if (at !== key) return;
    show(h('p', { class: 'hint', role: 'status' }, t('deleted')));
    try {
      await deleted();
    } catch {
      // A failed reload does not undo the deletion; the Bots tab reads again.
    }
  }

  return {
    el: root,
    sync() {
      const { machine, botId } = target();
      const key = botId ? `${machine} ${botId}` : '';
      if (key === at) return;
      at = key;
      root.hidden = !key;
      if (key) idle();
      else show();
    },
  };
}

// The Bots tab's own form: a folder as the reader knows it, and the sheet
// that makes a private bot.

// A folder as the reader knows it: `~` for the machine's home, the rest after
// it; anything else stays whole.
function fromHome(path, home) {
  const base = String(home || '').replace(/[\\/]+$/, '');
  const full = String(path || '');
  if (!base || !full.startsWith(base)) return full;
  const rest = full.slice(base.length);
  if (!rest) return '~';
  return /^[\\/]/.test(rest) ? `~${rest}` : full;
}

// The form that makes a private bot, from the Bots tab: the machine it lives
// on, a folder picked from that machine's own list, its name and what it is
// for. The machine's own rule decides what a valid bot is (`BotSpec::parse`),
// so all four are required and Create waits until they are there. A refusal
// says why above the buttons and keeps everything the reader typed.
function newBotSheet(texts, machines) {
  const t = (name) => texts[`phone.bots.${name}`] ?? name;
  const bytes = (text) => new TextEncoder().encode(text).length;
  const connected = (machines || []).filter((machine) => machine.status === 'connected');
  const pick = {
    machine: (connected.find((machine) => machine.host) || connected[0])?.id ?? null, // the host if it is here
    home: '', // where an empty browse lands: that machine's home
    folder: '',
    path: null,
    entries: null,
    browsing: false,
    loading: false,
    folderError: '',
    name: '',
    instructions: '',
    sending: false,
    error: '',
    seq: 0, // the last browse asked for: an older answer is dropped
  };
  const selected = () => connected.find((machine) => machine.id === pick.machine) || null;
  // The machine's rules: words and bytes under its limits, no control
  // characters in a name and no NUL in instructions.
  const nameOk = () => pick.name.trim() !== '' && bytes(pick.name) <= 128 && !/[\u0000-\u001f\u007f]/.test(pick.name);
  const instructionsOk = () => pick.instructions.trim() !== '' &&
    bytes(pick.instructions) <= 8192 && !pick.instructions.includes('\0');
  const ready = () => !!selected() && !!pick.folder && nameOk() && instructionsOk();

  const machineList = h('div', {});
  const folderText = h('bdi', {}); // `bdi`: the path keeps its own reading order inside a cut-at-the-start span
  const folderPath = h('span', { class: 'path' }, folderText);
  const changeFolder = h('button', { class: 'btn sec small', type: 'button', onclick: () => browse('') }, t('new_folder_change'));
  const nameInput = h('input', { type: 'text', autocomplete: 'off', oninput: () => {
    pick.name = nameInput.value;
    drawFoot();
  } });
  const instructionsInput = h('textarea', { rows: '4', oninput: () => {
    pick.instructions = instructionsInput.value;
    drawFoot();
  } });
  const form = h('div', { class: 'gform' },
    h('div', { class: 'field' }, h('span', { class: 'eyebrow', id: 'new-bot-machine' }, t('new_machine')), machineList),
    h('div', { class: 'field' }, h('span', { class: 'flabel' }, t('folder')),
      h('span', { class: 'folderrow' }, icon('folder'), folderPath, changeFolder)),
    h('label', { class: 'field' }, h('span', { class: 'flabel' }, t('new_name')), nameInput),
    h('label', { class: 'field' }, h('span', { class: 'flabel' }, t('new_instructions')), instructionsInput),
    h('p', { class: 'hint' }, t('new_hint')));
  const browseView = h('div', { class: 'gform' });
  const content = h('div', {});

  const errorLine = h('p', { class: 'err', role: 'alert' });
  const createLabel = h('span', {}, t('new_create'));
  const createButton = h('button', { class: 'btn primary', type: 'button', onclick: create }, icon('check'), createLabel);
  const footer = h('div', { class: 'foot' }, errorLine, createButton,
    h('button', { class: 'btn sec', type: 'button', onclick: () => shut() }, t('new_cancel')));
  const { close: shut } = openSheet(t('new_title'), content, { full: true, footer });

  function drawMachines() {
    const rows = (machines || []).map((machine) => {
      const status = machineStatus(machine);
      const checked = machine.id === pick.machine;
      const selectable = machine.status === 'connected';
      return h('li', {}, h('button', {
        class: 'opt', type: 'button', role: 'radio', 'aria-checked': String(checked), disabled: !selectable,
        onclick: () => choose(machine),
      },
      h('span', { class: 'oi' }, icon(machine.status === 'unreachable' ? 'off' : osIcon(machine.os))),
      h('span', { class: 'ol' },
        h('b', {}, machine.name, machine.host ? h('span', { class: 'tag' }, 'Host') : null),
        h('span', {}, [osName(machine.os), status.text, machine.status === 'connected' ? sessionCounts(machine) : null].filter(Boolean).join(' · '))),
      h('span', { class: 'radio' })));
    });
    refill(machineList, machines?.length
      ? h('ul', { class: 'opts', role: 'radiogroup', 'aria-labelledby': 'new-bot-machine' }, rows)
      : h('p', { class: 'hint' }, t('new_no_machines')));
  }

  function drawFolder() {
    folderText.textContent = pick.folder ? fromHome(pick.folder, pick.home) : t('new_no_folder');
    changeFolder.disabled = !selected();
  }

  // The same folder browser the Machines screen uses: the machine's folders,
  // the parent above them, and the folder the reader is in as the choice.
  function drawBrowse() {
    const machine = selected();
    const parent = parentPath(pick.path);
    const dirs = (pick.entries || [])
      .filter((entry) => entry?.dir && entry.name && !entry.name.startsWith('.'))
      .sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: 'base' }));
    const on = t('new_folder_on').replace('{machine}', machine?.name || '');
    const children = [
      h('h2', { class: 'label eyebrow' }, on),
      h('div', { class: 'where-row' },
        h('span', { class: 'path' }, h('bdi', {}, pick.path ? fromHome(pick.path, pick.home) : '~')),
        h('button', { class: 'btn sec small', type: 'button', disabled: !parent || pick.loading, onclick: () => browse(parent) },
          icon('up'), t('new_folder_up'))),
    ];
    if (pick.loading) {
      children.push(h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), t('new_folder_loading')));
    } else if (pick.folderError) {
      children.push(h('p', { class: 'err', role: 'alert' }, [t('new_folder_failed'), pick.folderError].filter(Boolean).join(' ')),
        h('button', { class: 'btn sec small', type: 'button', onclick: () => browse(pick.path || '') }, t('new_folder_retry')));
    } else if (pick.entries) {
      children.push(dirs.length
        ? h('ul', { class: 'opts', 'aria-label': on }, dirs.map((entry) => h('li', {}, h('button', {
          class: 'opt compact', type: 'button', onclick: () => browse(joinPath(pick.path || '', entry.name)),
        }, h('span', { class: 'oi' }, icon('folder')),
        h('span', { class: 'ol' }, h('b', {}, entry.name, entry.repo ? h('span', { class: 'tag' }, 'Repo') : null)), icon('chev', 'go')))))
        : h('p', { class: 'hint' }, t('new_folder_empty')));
    }
    children.push(h('button', {
      class: 'btn primary', type: 'button', disabled: pick.loading || !pick.folder,
      onclick: () => {
        pick.browsing = false;
        draw();
      },
    }, t('new_folder_use')));
    refill(browseView, children);
  }

  function drawFoot() {
    createButton.disabled = pick.sending || !ready();
    createLabel.textContent = pick.sending ? t('new_creating') : t('new_create');
    errorLine.textContent = pick.error;
  }

  function draw() {
    footer.hidden = pick.browsing;
    if (pick.browsing) {
      refill(content, browseView);
      drawBrowse();
    } else {
      refill(content, form);
      drawMachines();
      drawFolder();
    }
    drawFoot();
  }

  function choose(machine) {
    if (machine.status !== 'connected' || machine.id === pick.machine) return;
    pick.machine = machine.id;
    // A folder is on one machine: another machine starts without one.
    pick.folder = '';
    pick.home = '';
    pick.path = null;
    pick.entries = null;
    pick.folderError = '';
    pick.seq++;
    drawMachines();
    drawFolder();
    drawFoot();
  }

  async function browse(path) {
    if (!pick.machine) return;
    const seq = ++pick.seq;
    pick.browsing = true;
    pick.loading = true;
    pick.folderError = '';
    draw();
    try {
      const data = await request(`api/browse?machine=${encodeURIComponent(pick.machine)}&path=${encodeURIComponent(path)}`);
      if (seq !== pick.seq) return;
      if (typeof data?.path !== 'string') throw new Error();
      pick.path = data.path;
      // Browsing picks the folder, as on the Machines screen; an empty path
      // asks for the home, which is what the form shows as `~`.
      if (!path) pick.home = data.path;
      pick.folder = data.path;
      pick.entries = Array.isArray(data.entries) ? data.entries : [];
    } catch (error) {
      if (seq !== pick.seq) return;
      pick.folderError = error.message;
    }
    pick.loading = false;
    draw();
  }

  async function create() {
    const machine = selected();
    if (!machine || !ready() || pick.sending) return;
    pick.sending = true;
    pick.error = '';
    drawFoot();
    let bot;
    try {
      const data = await request('api/bot-create', { machine: machine.id, name: pick.name, cwd: pick.folder, instructions: pick.instructions });
      if (data?.machine !== machine.id || typeof data.bot?.id !== 'string' || !/^[0-9a-f]{16}$/.test(data.bot.id)) throw new Error();
      bot = data.bot;
    } catch (error) {
      pick.error = error.refused || [400, 404, 501].includes(error.status) ? error.message : t('new_failed');
      pick.sending = false;
      drawFoot();
      return;
    }
    shut();
    location.hash = `#/bots/${encodeURIComponent(machine.id)}/${bot.id}`;
  }

  draw();
}

// The Bots tab: each connected machine's bots and what their latest
// assignment is doing, as session cards. It only reads; a card opens that
// bot's screen, and its one action makes a new one.
export function botsOverview(root, texts) {
  const t = (name) => texts[`phone.bots.${name}`];
  const asked = new Map(); // connected machine id -> {bots: null while reading, failed}
  let machines = null;
  let left = false;
  const body = h('div', { class: 'scroll' });
  const newBot = h('button', { class: 'btn primary', type: 'button', onclick: () => newBotSheet(texts, machines) },
    icon('plus'), t('new_title') || 'New bot');
  root.replaceChildren(navbar(texts['bots.title']), h('main', {}, body), h('div', { class: 'foot' }, newBot));

  async function read(machine) {
    const entry = { bots: null, failed: false };
    asked.set(machine.id, entry);
    const id = encodeURIComponent(machine.id);
    const current = () => !left && asked.get(machine.id) === entry;
    try {
      const data = await request(`api/bots?machine=${id}`);
      if (!current()) return;
      if (data?.machine !== machine.id || !Array.isArray(data.bots) ||
          !data.bots.every((bot) => typeof bot?.id === 'string' && typeof bot.name === 'string')) throw new Error();
      entry.bots = await Promise.all(data.bots.map(async (bot) => {
        try {
          const list = await request(`api/bot-assignments?machine=${id}&botId=${encodeURIComponent(bot.id)}`);
          if (list?.machine !== machine.id || list.botId !== bot.id || !Array.isArray(list.assignments) ||
              !list.assignments.every((item) => queuedFor(item, bot.id))) throw new Error();
          const last = list.assignments.at(-1);
          return { ...bot, last, run: last && list.runs?.[last.id] };
        } catch {
          return { ...bot, failed: true };
        }
      }));
    } catch (error) {
      // Without private bots (501) or gone (404), a machine is left out.
      entry.bots = [];
      entry.failed = error.status !== 501 && error.status !== 404;
    }
    if (current()) draw();
  }

  function botCard(machine, bot) {
    const live = machine.sessions?.find((s) => s.id === bot.run?.sessionId);
    const { mark, line } = bot.failed ? { mark: 'off', line: t('history_failed') }
      : !bot.last ? { mark: 'open', line: t('history_empty') } : assignmentState(texts, bot.run, live);
    return h('a', {
      class: `card ${mark}`, href: `#/bots/${encodeURIComponent(machine.id)}/${encodeURIComponent(bot.id)}`, 'data-key': key(machine.id, bot.id),
    }, h('span', { class: 'ct' }, bot.name), h('span', { class: 'ca' }, line),
    h('span', { class: 'chips' }, h('span', { class: 'chip mac' }, icon(osIcon(machine.os)), machine.name), mark === 'open' ? null : stateTag(mark === 'off' ? 'offline' : mark)));
  }

  function draw() {
    newBot.disabled = !machines;
    if (!machines) {
      refill(body, h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), texts['bots.loading']));
      return;
    }
    const groups = machines.flatMap((machine) => {
      const entry = asked.get(machine.id);
      if (!entry?.failed && !entry?.bots?.length) return [];
      return [h('h2', { class: 'shead' }, h('span', { class: 'eyebrow' }, machine.name),
        entry.failed ? null : h('span', { class: 'count' }, String(entry.bots.length))), entry.failed
        ? h('p', { class: 'hint' }, texts['bots.list_failed'])
        : h('ul', { class: 'cards' }, entry.bots.map((bot) => h('li', {}, botCard(machine, bot))))];
    });
    if ([...asked.values()].some((entry) => !entry.bots)) {
      groups.push(h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), texts['bots.loading']));
    } else if (!groups.length) {
      groups.push(h('div', { class: 'empty' }, h('span', { class: 'tile' }, icon('agents')), h('h2', {}, t('overview_empty')), h('p', {}, t('overview_create'))));
    }
    refill(body, groups);
  }

  return {
    machines(list) {
      machines = list;
      const connected = (list || []).filter((machine) => machine.status === 'connected');
      for (const id of asked.keys()) if (!connected.some((machine) => machine.id === id)) asked.delete(id);
      for (const machine of connected) if (!asked.has(machine.id)) read(machine);
      draw();
    },
    leave() {
      left = true;
    },
  };
}

// The bot screen's groups, in the order of what needs you: what needs the owner first.
const BOT_GROUPS = ['need', 'working', 'waiting', 'rest'];
const BOT_MARKS = { need: 'error', working: 'mark', waiting: 'clock', rest: 'check' };

// One bot of one machine (`target` {machine, bot}, from `#/bots/<machine>/<bot>`):
// its assignments as session cards grouped by state, newest first, and a
// composer that queues new work and starts it. The list reads itself again
// when that machine's sessions change, when the app comes back, and after
// every action; never twice at once. The gear opens what is not daily use.
export function botsScreen(root, texts, target) {
  const t = (name) => texts[`phone.bots.${name}`];
  const field = (label, input) => h('label', { class: 'field' }, h('span', { class: 'flabel' }, label), input);
  const machineId = target.machine;
  const botId = target.bot;
  const scope = key(machineId, botId);
  let machine = null; // as the machines stream last listed it
  let listed = false; // the stream listed the machines at least once
  let seen; // that machine's status and sessions as last seen
  let bot = null; // {id, name} once its machine lists it
  let botState = 'idle'; // loading, ready, gone, missing, unsupported or failed
  let items = null; // the assignments as last read, oldest first
  let runs = {};
  let listError = '';
  let daily = { state: 'idle', rule: null }; // what it does every day, for the row on top
  let doneShown = false; // the Done group, folded until asked
  let reading = false;
  let again = false;
  let left = false;
  let settings = null; // the open settings' daily panel
  let followedSubmission = null;
  const notes = new Map(); // assignment id -> why its start did not go through
  const expanded = new Set(); // cards whose whole text the reader opened
  const followed = new Set(); // starts this screen waits for

  const reachable = () => machine?.status === 'connected';
  const ready = () => reachable() && botState === 'ready';

  const title = h('h1', { tabindex: '-1' });
  const chips = h('span', { class: 'chips' });
  const gear = h('button', { class: 'iconbtn', type: 'button', 'aria-label': t('settings'), onclick: openSettings }, icon('gear'));
  const header = h('header', { class: 'convhead' },
    backLink(origin(['bots', target.machine, target.bot])),
    h('div', { class: 'tw' }, title, chips), gear);
  const notice = h('div', {});
  const list = h('div', { class: 'scroll col bot-list' });
  const input = h('textarea', { id: 'bot-composer', rows: '1', autocomplete: 'off', maxlength: 8192, oninput: () => {
    input.style.height = 'auto';
    input.style.height = `${input.scrollHeight}px`;
    drawComposer();
  }, onkeydown: (e) => {
    if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
      e.preventDefault();
      send();
    }
  } });
  const sendButton = h('button', { class: 'act', type: 'submit', 'aria-label': t('send') }, icon('up'));
  const sendNote = h('p', { class: 'err', role: 'alert' });
  const form = h('form', { class: 'composer bot', onsubmit: (e) => {
    e.preventDefault();
    return send();
  } }, h('div', { class: 'box' }, h('label', { class: 'sr', for: 'bot-composer' }, t('compose_label')), input, sendButton), sendNote);
  const main = h('main', {}, notice, list, form);
  root.replaceChildren(header, main);

  // An unconfirmed submission of this bot, from before the screen was left.
  const waiting = pendingBots.get(scope);
  if (waiting) {
    input.value = waiting.text;
    if (waiting.sending) followSubmission(waiting);
    else sendNote.textContent = t('unconfirmed');
  }

  async function loadBot() {
    botState = 'loading';
    draw();
    try {
      const data = await request(`api/bots?machine=${encodeURIComponent(machineId)}`);
      if (left) return;
      if (data?.machine !== machineId || !Array.isArray(data.bots) ||
          !data.bots.every((entry) => typeof entry?.id === 'string' && typeof entry.name === 'string')) throw new Error();
      bot = data.bots.find((entry) => entry.id === botId) || null;
      botState = bot ? 'ready' : 'gone';
    } catch (error) {
      if (left) return;
      // 404: the hub no longer knows the machine.
      botState = error.status === 501 ? 'unsupported' : error.status === 404 ? 'missing' : 'failed';
    }
    draw();
    reload();
  }

  // One read at a time; whatever asks meanwhile gets one more read after it.
  function reload() {
    if (left || !ready()) return;
    if (reading) {
      again = true;
      return;
    }
    reading = true;
    readList().finally(() => {
      reading = false;
      if (again) {
        again = false;
        reload();
      }
    });
  }

  async function readList() {
    try {
      const data = await request(`api/bot-assignments?machine=${encodeURIComponent(machineId)}&botId=${encodeURIComponent(botId)}`);
      if (left) return;
      if (data?.machine !== machineId || data.botId !== botId || !Array.isArray(data.assignments) ||
          !data.assignments.every((item) => queuedFor(item, botId))) throw new Error();
      items = data.assignments;
      runs = data.runs && typeof data.runs === 'object' ? data.runs : {};
      listError = '';
      // The list confirms a submission whose answer was lost.
      const attempt = pendingBots.get(scope);
      if (attempt && !attempt.sending && items.some((item) => item.submissionId === attempt.submissionId)) {
        pendingBots.delete(scope);
        if (input.value === attempt.text) input.value = '';
        sendNote.textContent = '';
      }
    } catch (error) {
      if (left) return;
      listError = error.status === 501 ? texts['bots.unavailable'] : error.status === 404 ? t('machine_unavailable') : t('history_failed');
    }
    draw();
  }

  function start(assignmentId) {
    if (startingBots.has(JSON.stringify([machineId, botId, assignmentId]))) return;
    notes.delete(assignmentId);
    const started = startBot({ machine: machineId, botId, assignmentId });
    draw();
    return follow(assignmentId, started);
  }

  // Once a start settles, its card says why it failed, and the list is read again.
  function follow(assignmentId, started) {
    if (followed.has(assignmentId)) return started;
    followed.add(assignmentId);
    return started.then((failure) => {
      followed.delete(assignmentId);
      if (left) return;
      if (failure) notes.set(assignmentId, [t(failure.key), failure.detail].filter(Boolean).join(' '));
      reload();
    });
  }

  function card(item) {
    const run = runs[item.id];
    const live = validRun(run) ? machine?.sessions?.find((s) => s.id === run.sessionId) : null;
    const { mark, line } = assignmentState(texts, run, live);
    const queued = run?.state === 'queued';
    const href = validRun(run) && run.sessionAvailable ? sessionHref(machineId, run.sessionId) : null;
    const open = expanded.has(item.id);
    const text = href ? h('span', { class: 'ct clamp' }, item.text)
      : h('button', { class: open ? 'ct' : 'ct clamp', type: 'button', 'aria-expanded': String(open), 'data-key': `text-${item.id}`, onclick: () => {
        const now = !expanded.delete(item.id);
        if (now) expanded.add(item.id);
        text.className = now ? 'ct' : 'ct clamp';
        text.setAttribute('aria-expanded', String(now));
      } }, item.text);
    const starting = startingBots.get(JSON.stringify([machineId, botId, item.id]));
    if (starting) follow(item.id, starting);
    const note = notes.get(item.id);
    // The state as one word: queued work says so with a clock, in the info tone,
    // instead of repeating it in the line below.
    const tag = queued ? h('span', { class: 'st info' }, icon('clock', 'm'), texts['bots.status.queued'])
      : mark === 'open' ? null : stateTag(mark === 'off' ? 'offline' : mark);
    const time = validTime(live?.since)
      ? h('time', { class: 'tm time', datetime: new Date(live.since).toISOString() }, ago(live.since))
      : null;
    let action = null;
    if (startable(run) && !href) {
      action = h('button', { class: 'btn sec small start', type: 'button', 'data-key': `start-${item.id}`, onclick: () => start(item.id) },
        starting ? t('starting') : t('start'));
      action.disabled = !!starting || !reachable();
    } else if (href && mark === 'need') {
      // The card is the link, so Reply is a mark of where the press goes, not a
      // second control: a button inside a link would be unreachable by keyboard.
      action = h('span', { class: 'btn sec small reply', 'aria-hidden': 'true' }, t('reply'));
    }
    // Beside a time the tag waits in the meta row; on its own it sits top-right.
    const meta = [time ? tag : null, action].filter(Boolean);
    return h(href ? 'a' : 'div', { class: `card ${mark}`, href, 'data-key': href ? item.id : null },
      text,
      time || tag,
      queued && !note ? null : h('span', { class: 'ca' }, note ? `${line} · ${note}` : line),
      meta.length ? h('span', { class: 'chips' }, meta) : null);
  }

  // The bot's scheduled work, read once for its summary row: the row opens the
  // settings that can change it.
  async function readDaily() {
    if (daily.state !== 'idle') return;
    daily = { state: 'loading', rule: null };
    try {
      const data = await request(`api/bot-daily?${new URLSearchParams({ machine: machineId, botId })}`);
      if (left) return;
      if (data?.machine !== machineId || data.botId !== botId || !validDaily(data.daily)) throw new Error();
      daily = { state: 'ready', rule: data.daily };
    } catch {
      if (left) return;
      daily = { state: 'failed', rule: null };
    }
    draw();
  }

  function dailyRow() {
    if (!ready() || daily.state !== 'ready') return null;
    const rule = daily.rule;
    const when = !rule ? t('daily_none')
      : rule.time ? t('daily_at').replace('{days}', daysText(rule.days, t)).replace('{time}', rule.time)
        : t('daily_every_day');
    return h('button', { class: 'daily', type: 'button', 'data-key': 'daily', onclick: openSettings },
      h('span', { class: 'rb' }, h('span', { class: 'ct' }, t('daily')), h('span', { class: 'ca' }, when)),
      icon('chev', 'tw'));
  }

  function draw() {
    title.textContent = bot?.name || texts['bots.title'];
    refill(chips, [h('span', { class: 'chip mac' }, icon(osIcon(machine?.os)), machine?.name || machineId)]);
    gear.disabled = !bot;
    const problem = (listed && !reachable()) || botState === 'missing' ? t('machine_unavailable')
      : botState === 'unsupported' ? texts['bots.unavailable']
        : botState === 'gone' ? t('gone')
          : botState === 'failed' ? texts['bots.list_failed'] : '';
    refill(notice, problem ? h('p', { class: 'notice', role: 'status' }, icon('off'), h('span', {}, problem)) : null);
    const top = dailyRow();
    if (!items) {
      const loading = !listed || (reachable() && (botState === 'loading' || (botState === 'ready' && !listError)));
      refill(list, [top, loading ? h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), t('history_loading'))
        : listError ? h('p', { class: 'hint', role: 'status' }, listError) : null]);
    } else if (!items.length) {
      refill(list, [top, h('div', { class: 'empty' }, h('p', {}, t('empty')))]);
    } else {
      const shown = items.map((item) => ({ item, group: assignmentState(texts, runs[item.id], machine?.sessions?.find((s) => s.id === runs[item.id]?.sessionId)).group }));
      refill(list, [top, listError ? h('p', { class: 'hint', role: 'status' }, listError) : null, ...BOT_GROUPS.flatMap((group) => {
        const rows = shown.filter((x) => x.group === group).reverse();
        if (!rows.length) return [];
        const id = `bot-group-${group}`;
        const cards = h('ul', { class: 'cards', id }, rows.map(({ item }) => h('li', {}, card(item))));
        const label = h('span', { class: `eyebrow ${group}` }, t(`group_${group}`));
        const count = h('span', { class: 'count' }, String(rows.length));
        if (group !== 'rest') return [h('h2', { class: `shead ${group}` }, icon(BOT_MARKS[group], 'm'), label, count), cards];
        // Done work is folded into a row of its own, as the Command center folds the quiet ones.
        cards.hidden = !doneShown;
        return [h('h2', {}, h('button', {
          class: 'shead rest', type: 'button', 'aria-expanded': String(doneShown), 'aria-controls': id, 'data-key': id,
          onclick: () => {
            doneShown = !doneShown;
            draw();
          },
        }, icon(BOT_MARKS[group], 'm'), label, count, icon('chev', 'tw'))), cards];
      })]);
    }
    if (ready() && daily.state === 'idle') readDaily();
    drawComposer();
  }

  function drawComposer() {
    const attempt = pendingBots.get(scope);
    input.disabled = !ready();
    input.readOnly = !!attempt?.sending;
    input.setAttribute('placeholder', bot ? t('compose').replace('{}', bot.name) : '');
    sendButton.disabled = !ready() || !!attempt?.sending || !input.value?.trim();
    sendButton.setAttribute('aria-label', attempt?.sending ? t('submitting') : t('send'));
  }

  // Queue the text, then start it. A submission the server didn't confirm
  // keeps its id: sending the same text again retries it, so the server
  // records it once; other text is new work.
  async function send() {
    if (sendButton.disabled) return;
    const text = input.value;
    if (text.includes('\0') || new TextEncoder().encode(text).length > 8192) {
      sendNote.textContent = t('text_limit');
      return;
    }
    const previous = pendingBots.get(scope);
    const retry = previous?.text === text ? previous : null;
    const attempt = retry ?? { text, submissionId: newSubmissionId() };
    attempt.sending = true;
    pendingBots.set(scope, attempt);
    followSubmission(attempt);
    sendNote.textContent = '';
    drawComposer();
    let status;
    let assignment;
    try {
      const data = await request('api/bot-assignments', { machine: machineId, botId, submissionId: attempt.submissionId, text });
      if (data?.machine !== machineId || !queuedFor(data.assignment, botId) || data.assignment.submissionId !== attempt.submissionId) throw new Error();
      assignment = data.assignment;
      pendingBots.delete(scope);
    } catch (error) {
      if (!retry && (error.refused || [400, 403, 413, 415, 501].includes(error.status))) {
        status = error.status === 501 ? 'unavailable' : 'refused';
        pendingBots.delete(scope);
      } else {
        status = 'unconfirmed';
      }
    }
    attempt.sending = false;
    // Queued work starts right away, also when its screen was left meanwhile.
    const started = assignment && startBot({ machine: machineId, botId, assignmentId: assignment.id });
    attempt.settled?.(status, assignment, started);
    await started;
  }

  // A submission can outlive its screen. Only the screen currently showing
  // that bot gets its outcome.
  function followSubmission(attempt) {
    if (followedSubmission?.settled === finishSubmission) delete followedSubmission.settled;
    followedSubmission = attempt;
    if (attempt) attempt.settled = finishSubmission;
  }

  function finishSubmission(status, assignment, started) {
    followSubmission(null);
    if (assignment) {
      input.value = '';
      sendNote.textContent = '';
      reload();
      follow(assignment.id, started);
    } else {
      sendNote.textContent = status === 'unavailable' ? texts['bots.unavailable'] : t(status);
    }
    drawComposer();
  }

  // Settings: what is not daily use, in its own view over the bot's.
  function openSettings() {
    if (!bot || settings) return;
    const daily = h('div', { class: 'gform' });
    const heading = h('h1', { tabindex: '-1' }, t('settings_title'));
    // Once deleted, the Bots tab reads the machine again; nothing here depends on that read.
    // Its page replaces this bot's in the history: Back never reopens a bot the machine no longer lists.
    const removal = t('delete') && botDeleteControl(t, () => ({ machine: machineId, botId }), () => {
      here = null; // nor does the way back lead to a bot that is gone
      location.replace('#/all-bots');
    });
    root.replaceChildren(
      h('header', { class: 'navbar' }, h('button', { class: 'back', type: 'button', 'aria-label': bot.name, onclick: closeSettings }, icon('back')), heading, h('span', { class: 'pad' })),
      h('main', {}, h('div', { class: 'scroll bot-scroll' }, h('section', { class: 'bot-history' },
        ...[['folder', bot.cwd], ['instructions', bot.instructions]].flatMap(([name, value]) => typeof value === 'string' && value
          ? [h('h2', { class: 'label eyebrow' }, t(name)), h('p', { class: 'bot-readonly' }, value)] : []),
        h('h2', { class: 'label eyebrow' }, t('daily')), daily, removal?.el))));
    removal?.sync();
    heading.focus();
    settings = botDailyPanel(daily, { machine: machineId, botId }, t, field);
    return settings.load();
  }

  function closeSettings() {
    settings?.close();
    settings = null;
    daily = { state: 'idle', rule: null }; // it may have changed there
    root.replaceChildren(header, main);
    draw();
    title.focus();
  }

  draw();
  return {
    machines(machines) {
      if (left) return;
      listed = !!machines;
      machine = (machines || []).find((m) => m.id === machineId) || null;
      const now = JSON.stringify([machine?.status, (machine?.sessions || []).map((s) => [s.id, s.state, s.since])]);
      const changed = now !== seen;
      seen = now;
      if (reachable()) {
        if (botState === 'idle' || (changed && botState === 'failed')) loadBot();
        else if (changed) reload();
      }
      draw();
    },
    revive() {
      if (!reachable()) return;
      if (botState === 'failed') loadBot();
      else reload();
    },
    leave() {
      left = true;
      followSubmission(null);
      settings?.close();
    },
  };
}

// ---------------------------------------------------------------------------
// Stats: what each machine's subscriptions have left, and its recent usage

// When a usage window starts over: unix seconds or ms.
function resetText(at) {
  if (typeof at !== 'number' || !Number.isFinite(at)) return '';
  const ms = at < 1e12 ? at * 1000 : at;
  const s = Math.round((ms - Date.now()) / 1000);
  if (s <= 0) return 'resets now';
  const d = Math.floor(s / 86400);
  const hours = Math.floor((s % 86400) / 3600);
  const m = Math.floor((s % 3600) / 60);
  return `resets in ${d ? `${d}d ${hours}h` : hours ? `${hours}h ${m}m` : `${m}m`}`;
}

export function usageRows(data) {
  return (Array.isArray(data?.providers) ? data.providers : []).map((p) => ({
    provider: String(p.provider || ''),
    plan: typeof p.plan === 'string' ? p.plan : '',
    status: String(p.status || ''),
    fetchedAt: p.fetchedAt,
    limits: (Array.isArray(p.limits) ? p.limits : []).map((l) => ({
      name: String(l.name || ''),
      reached: l.limitReached === true,
      windows: (Array.isArray(l.windows) ? l.windows : []).map((w) => ({
        label: String(w.label || ''),
        percent: Math.max(0, Math.min(100, Number(w.usedPercent) || 0)),
        reset: resetText(w.resetAt),
      })),
    })),
  }));
}

// The command that stops an agent of run_agent, which its extension has.
const STOP_RUN_AGENT = '/gentle-run-agents:stop';

function statsScreen() {
  const body = h('div', { class: 'scroll grid2' });
  const asked = new Map(); // machine id -> {loading, error, usage, stats, session}
  let left = false;
  screen.replaceChildren(navbar('Stats'), h('main', {}, body));

  async function load(machine, refresh = false) {
    const working = (machine.sessions || []).find((x) => x.state === 'working');
    const sessions = [...new Set([working, ...(machine.sessions || [])])].filter(Boolean);
    if (!sessions.length) return;
    const entry = { loading: true, error: '', usage: asked.get(machine.id)?.usage || null, stats: asked.get(machine.id)?.stats || null, session: null };
    asked.set(machine.id, entry);
    draw();
    // The first whose agent says it.
    let failed = null;
    let without = false;
    for (const { id } of sessions) {
      try {
        const offered = await announcedBy(machine.id, id);
        if (!offered.has('get_subscription_usage')) {
          without = true;
          continue;
        }
        entry.session = id;
        const read = (method) => desktop(machine.id, id, method, {});
        if (refresh && offered.has('refresh_subscription_usage')) await read('refresh_subscription_usage');
        entry.usage = usageRows(await read('get_subscription_usage'));
        entry.stats = offered.has('get_usage_stats') ? await read('get_usage_stats').catch(() => null) : null;
        entry.loading = false;
        break;
      } catch (error) {
        failed ??= error;
      }
    }
    // None gave it. One that has it and fails isn't one without it.
    if (entry.loading) {
      if (failed && (entry.session || !without)) entry.error = failed.message;
      else [entry.usage, entry.stats] = [[], null];
    }
    entry.loading = false;
    if (!left) draw();
  }

  function usageCard(p) {
    return h('section', { class: 'usage' },
      h('h3', {}, providerName(p.provider), p.plan ? h('span', { class: 'tag' }, p.plan) : null),
      p.status && !/^(ok|ready|fresh)$/i.test(p.status) ? h('p', { class: 'line warn' }, p.status) : null,
      p.limits.map((l) => h('div', { class: 'limit' },
        (l.name && l.name !== providerName(p.provider)) || l.reached
          ? h('p', { class: 'lname' }, l.name, l.reached ? h('span', { class: 'tag bad' }, 'Limit reached') : null) : null,
        l.windows.map((w) => h('div', { class: 'win' },
          h('div', { class: 'wl' }, h('span', {}, w.label), h('b', {}, `${Math.round(w.percent)}% used`)),
          h('div', { class: `meter${w.percent >= 90 ? ' bad' : w.percent >= 70 ? ' warn' : ''}`, role: 'meter', 'aria-valuenow': String(Math.round(w.percent)), 'aria-valuemin': '0', 'aria-valuemax': '100', 'aria-label': `${w.label} used` }, h('span', { style: `width:${w.percent}%` })),
          w.reset ? h('p', { class: 'meta' }, `${Math.round(100 - w.percent)}% left · ${w.reset}`) : null)))));
  }

  function statsCard(stats, project) {
    const totals = stats?.totals;
    if (!totals || typeof totals !== 'object') return null;
    const row = (k, v) => h('div', { class: 'kv' }, h('span', {}, k), h('b', {}, v));
    const days = Array.isArray(stats.byDay) ? stats.byDay.slice(-14) : [];
    const most = Math.max(1, ...days.map((d) => Number(d.tokens) || 0));
    const models = Array.isArray(stats.byModel) ? stats.byModel.slice(0, 6) : [];
    return h('section', { class: 'usage' },
      h('h3', {}, ui('stats_project', { project: project || ui('this_project'), range: stats.range === 'all' ? ui('range_all') : ui('range_last', { range: stats.range || '7d' }) })),
      h('div', { class: 'kvs' },
        row('Cost', money(Number(totals.cost)) || '$0'),
        row('Tokens', count(totals.totalTokens)),
        row('Input · output', `${count(totals.inputTokens)} · ${count(totals.outputTokens)}`),
        row('Cache read · write', `${count(totals.cacheReadTokens)} · ${count(totals.cacheWriteTokens)}`),
        row('Sessions · messages', `${count(totals.sessions)} · ${count(totals.messages)}`)),
      days.length ? [h('div', { class: 'days', role: 'img', 'aria-label': 'Tokens by day' }, days.map((d, i) => h('span', { class: `day${i === days.length - 1 ? ' today' : ''}`, title: `${d.day}: ${count(d.tokens)} tokens`, style: `height:${Math.max(4, ((Number(d.tokens) || 0) / most) * 100)}%` }))),
        h('div', { class: 'axis-days', 'aria-hidden': 'true' }, h('span', {}, String(days[0].day || '').slice(5)), h('span', {}, ui('today')))] : null,
      models.length ? h('ul', { class: 'models' }, models.map((m) => h('li', {}, h('span', {}, m.model), h('b', {}, `${Math.round((Number(m.share) || 0) > 1 ? Number(m.share) : (Number(m.share) || 0) * 100)}% · ${money(Number(m.cost)) || count(m.tokens)}`)))) : null);
  }

  function draw() {
    if (!state.machines) {
      refill(body, h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), 'Loading…'));
      return;
    }
    refill(body, state.machines.map((machine) => {
      const entry = asked.get(machine.id);
      const sessions = machine.sessions || [];
      let content;
      if (machine.status !== 'connected') content = h('p', { class: 'hint' }, unreachableText(machine));
      else if (!sessions.length) content = h('p', { class: 'hint' }, 'Open a session on it to read its subscriptions.');
      else if (!entry || (entry.loading && !entry.usage)) content = h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), 'Reading its subscriptions…');
      else if (entry.error && !entry.usage) content = [h('p', { class: 'err' }, entry.error), h('button', { class: 'btn sec small', type: 'button', onclick: () => load(machine) }, 'Try again')];
      else {
        content = [
          entry.usage.length ? entry.usage.map(usageCard) : h('p', { class: 'hint' }, 'No subscription usage reported.'),
          statsCard(entry.stats, basename(sessions.find((x) => x.id === entry.session)?.cwd)),
          h('button', { class: 'btn sec small', type: 'button', disabled: entry.loading, onclick: () => load(machine, true) }, entry.loading ? 'Refreshing…' : 'Refresh'),
        ];
      }
      return h('section', {}, h('h2', { class: 'label eyebrow mhead' }, icon(osIcon(machine.os)), machine.name), h('div', { class: 'sgroup stats' }, content));
    }));
    for (const machine of state.machines) {
      if (machine.status === 'connected' && machine.sessions?.length && !asked.has(machine.id)) load(machine);
    }
  }
  draw();
  return { machines: draw, leave() { left = true; } };
}

// ---------------------------------------------------------------------------
// Settings: the host and its machines, this phone's theme and notifications

// The sheet that makes or edits this phone's one custom theme, shown live on
// the page. Whatever closes it, the page goes back to the theme applied.
function themeEditor(onClose) {
  const look = globalThis.gentleTheme;
  const existing = look.custom();
  const shown = getComputedStyle(document.documentElement);
  const vars = existing ? { ...existing.vars }
    : Object.fromEntries(look.roles.map((role) => [role, shown.getPropertyValue(`--${role}`).trim().toLowerCase()]));
  const name = h('input', { type: 'text', autocomplete: 'off' });
  name.value = existing?.name ?? '';
  // Light as gentle-core tells it (`luminance`, crates/core/src/theme.rs).
  const light = () => {
    const [r, g, b] = [1, 3, 5].map((at) => parseInt(vars.bg.slice(at, at + 2), 16) / 255);
    return 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.5;
  };
  const theme = () => ({ name: name.value.trim() || ui('theme_unnamed'), light: light(), vars: { ...vars } });
  const color = (role) => {
    const input = h('input', { type: 'color', oninput: () => {
      vars[role] = input.value;
      look.preview(theme());
    } });
    input.value = vars[role];
    return h('label', { class: 'field' }, h('span', { class: 'flabel' }, ui(`theme_color_${role}`)), input);
  };
  function save() {
    const made = theme();
    look.setCustom(made);
    look.choose('custom', made);
    sheet.close();
  }
  function remove() {
    look.setCustom(null);
    if (look.choice()?.kind === 'custom') look.choose(null);
    sheet.close();
  }
  const sheet = openSheet(ui(existing ? 'theme_edit' : 'theme_make'), h('div', { class: 'gform' },
    h('label', { class: 'field' }, h('span', { class: 'flabel' }, ui('theme_name')), name),
    h('div', { class: 'theme-colors' }, look.roles.map(color)),
    existing ? h('button', { class: 'btn warn', type: 'button', onclick: remove }, ui('theme_delete')) : null), {
    footer: h('div', { class: 'foot' }, h('div', { class: 'acts' },
      h('button', { class: 'btn sec', type: 'button', onclick: () => sheet.close() }, ui('theme_cancel')),
      h('button', { class: 'btn primary', type: 'button', onclick: save }, ui('theme_save')))),
    onClose() {
      look.preview(null);
      onClose();
    },
  });
  look.preview(theme());
  return sheet;
}

export function settingsScreen() {
  const body = h('div', { class: 'scroll split' });
  screen.replaceChildren(navbar('Settings'), h('main', {}, body));
  const draw = () => {
    if (!state.machines) {
      refill(body, [h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), 'Loading…'), lookSection()]);
      return;
    }
    const row = (machine) => {
      const status = machineStatus(machine);
      return h('div', { class: 'srow' },
        h('span', { class: 'ci' }, icon(osIcon(machine.os))),
        h('b', {}, machine.name, machine.host ? h('span', { class: 'tag' }, 'Host') : null),
        h('span', { class: 'd' }, [osName(machine.os), sessionCounts(machine)].filter(Boolean).join(' · ')),
        h('span', { class: `st ${status.tone}` }, icon(status.icon, status.tone === 'wait' ? 'spin' : ''), status.tone === 'off' ? ui('not_reachable') : status.text));
    };
    refill(body, [
      h('div', {},
        h('h2', { class: 'label eyebrow' }, 'Machines'),
        h('div', { class: 'sgroup' }, state.machines.length
          ? state.machines.map(row)
          : h('p', { class: 'hint' }, 'No machines yet. Add them in Gentle Shell on a computer: Settings › Remote access.')),
        hostMachine() ? h('p', { class: 'hint' }, ui('host_note', { host: hostMachine().name })) : null),
      lookSection(),
      h('div', {}, h('h2', { class: 'label eyebrow' }, ui('conversation')), h('div', { class: 'sgroup' }, thoughts)),
      h('div', {}, h('h2', { class: 'label eyebrow' }, 'Notifications'), notes),
    ]);
  };
  // The thoughts, shown or hidden in this phone's conversations.
  const shownMark = h('span', { 'aria-hidden': 'true' });
  const thoughts = h('button', { class: 'srow', type: 'button', role: 'switch', onclick: () => {
    showThoughts(!thoughtsShown());
    drawThoughts();
  } },
  h('span', { class: 'ci' }, icon('brain')),
  h('b', {}, ui('thoughts')),
  h('span', { class: 'd' }, ui('thoughts_note')),
  shownMark);
  const drawThoughts = () => {
    thoughts.setAttribute('aria-checked', String(thoughtsShown()));
    shownMark.setAttribute('class', `toggle${thoughtsShown() ? ' on' : ''}`);
  };
  drawThoughts();
  // This phone's theme: the host's, another machine's, one of the presets the
  // host answers, or the reader's own. An older shell still cached has no `gentleTheme`.
  const look = globalThis.gentleTheme;
  const looks = h('div', { class: 'looks' });
  const lookSection = () => (look ? h('div', {}, h('h2', { class: 'label eyebrow', id: 'theme-of' }, ui('theme')), looks) : null);
  const presets = { list: null, animated: [], error: '' };
  const worn = { list: null, error: '' }; // each machine's `{id, name, theme}`
  let editor = null;
  async function readPresets() {
    try {
      const { themes, animated = [] } = await request('api/themes');
      [presets.list, presets.animated] = [themes, animated].map((list) => list.map(look.clean).filter(Boolean));
    } catch (error) {
      presets.error = error.message;
    }
    drawLooks();
  }
  let asking = 0; // the last request; an answer to any other comes too late
  async function readWorn() {
    const asked = ++asking;
    try {
      const { machines } = await request('api/machine-themes');
      if (asked !== asking) return;
      worn.list = machines.map(({ id, name, theme }) => ({ id, name, theme: look.clean(theme) })).filter((m) => m.theme);
      worn.error = '';
      // The one followed, as it is now.
      const followed = worn.list.find((m) => m.id === look.choice()?.id);
      if (followed) look.choose('machine', followed.theme, followed);
    } catch (error) {
      if (asked !== asking) return;
      worn.error = error.message;
    }
    drawLooks();
  }
  const connected = () => new Set((state.machines || []).filter((m) => m.status === 'connected').map((m) => m.id));
  let answering = connected();
  function machineRows(choice, row) {
    const away = (id) => (state.machines && state.machines.find((m) => m.id === id)?.status !== 'connected')
      || Boolean(worn.list && !worn.list.some((m) => m.id === id));
    const followed = choice?.kind === 'machine' ? { id: choice.id, name: choice.machine, theme: choice } : null;
    const list = (worn.list || []).filter((m) => m.id === followed?.id || !away(m.id)).map((m) => (m.id === followed?.id ? followed : m));
    // The one followed stays listed while it can't be asked.
    if (followed && !list.includes(followed)) list.push(followed);
    return list.map((m) => row('machine', m.theme, ui('theme_machine', { machine: m.name }),
      ui(away(m.id) ? 'theme_machine_away' : 'theme_host_named', { theme: m.theme.name }), m));
  }
  function drawLooks() {
    // The editor gives the focus back to its button here, and draws on closing.
    if (editor) return;
    const choice = look.choice();
    const host = look.host();
    const custom = look.custom();
    const list = [...(presets.list || [])];
    const animated = [...presets.animated];
    // The one applied stays listed when the host can't be read.
    if (choice?.kind === 'preset' && ![...list, ...animated].some((theme) => theme.name === choice.name)) (choice.scene ? animated : list).push(choice);
    const row = (kind, theme, name, note, machine) => {
      const checked = kind === (choice?.kind ?? null) && (kind !== 'preset' || theme.name === choice.name) && machine?.id === choice?.id;
      return h('li', {}, h('button', {
        class: 'opt', type: 'button', role: 'radio', 'aria-checked': String(checked), tabindex: checked ? '0' : '-1', 'data-key': `theme-${kind}-${machine?.id ?? (kind === 'preset' ? name : '')}`,
        onclick: () => {
          look.choose(kind, theme, machine);
          drawLooks();
        },
      },
      theme
        ? h('span', { class: 'oi swatch', 'aria-hidden': 'true', style: `background:${theme.vars.bg}` },
          h('span', { style: `background:${theme.vars.petal}` }), h('span', { style: `background:${theme.vars.fg}` }))
        : h('span', { class: 'oi' }, icon('desk')),
      h('span', { class: 'ol' }, h('b', {}, name), note ? h('span', {}, note) : null),
      h('span', { class: 'radio' })));
    };
    const hostNote = !host ? ui('theme_host_hint') : ui(host.app === false ? 'theme_host_no_app' : 'theme_host_named', { theme: host.name });
    const failed = presets.error || worn.error;
    refill(looks, [
      h('ul', { class: 'opts', role: 'radiogroup', 'aria-labelledby': 'theme-of', onkeydown: radioKeys },
        row(null, host, ui('theme_host'), hostNote),
        machineRows(choice, row),
        list.map((theme) => row('preset', theme, theme.name)),
        custom ? row('custom', custom, custom.name, ui('theme_custom_hint')) : null,
        animated.length ? h('li', { role: 'group', 'aria-labelledby': 'theme-animated' },
          h('h3', { class: 'label eyebrow', id: 'theme-animated' }, ui('theme_animated')),
          h('ul', { class: 'opts' }, animated.map((theme) => row('preset', theme, theme.name)))) : null),
      failed ? h('p', { class: 'err', role: 'alert' }, ui('theme_failed', { error: failed }))
        : presets.list && worn.list ? null : h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), ui('theme_loading')),
      h('button', { class: 'btn sec small', type: 'button', 'data-key': 'theme-edit', onclick: () => {
        editor = themeEditor(() => {
          editor = null;
          drawLooks();
        });
      } }, ui(custom ? 'theme_edit' : 'theme_make')),
      h('p', { class: 'hint' }, ui('theme_note')),
    ]);
  }
  // Notifications on this phone: the host pushes a session's title and
  // state when it needs you, stops with an error or finishes.
  const notes = h('div', { class: 'sgroup' });
  const push = { status: null, busy: false, error: '', note: '' };
  async function readPush() {
    try {
      push.status = await pushStatus();
    } catch (error) {
      push.status = { supported: true, error: error.message };
    }
    drawNotes();
  }
  async function act(fn) {
    push.busy = true;
    push.error = '';
    push.note = '';
    drawNotes();
    try {
      push.note = (await fn()) || '';
    } catch (error) {
      push.error = error.message;
    }
    push.busy = false;
    await readPush();
  }
  function drawNotes() {
    const st = push.status;
    if (!st) {
      refill(notes, h('p', { class: 'loading', role: 'status' }, icon('spin', 'spin'), 'Checking this phone…'));
      return;
    }
    if (!st.supported) {
      refill(notes, h('div', { class: 'unsupported' }, icon('bell'), h('b', {}, ui('push_unsupported_title')),
        h('p', {}, 'This browser can’t receive notifications here. On Android use Chrome; on an iPhone, add this page to the Home Screen first.')));
      return;
    }
    const on = Boolean(st.subscribed);
    refill(notes, [
      h('button', { class: 'srow', type: 'button', role: 'switch', 'aria-checked': String(on), disabled: push.busy, 'data-key': 'push',
        onclick: () => act(on ? pushOff : pushOn) },
      h('span', { class: 'ci' }, icon('bell')),
      h('b', {}, 'Notify this phone'),
      h('span', { class: 'd' }, st.permission === 'denied' ? 'Blocked in the browser’s site settings' : 'When a session needs you, stops with an error or finishes. Only its title and state; Approve or Deny right from the notification.'),
      h('span', { class: `toggle${on ? ' on' : ''}`, 'aria-hidden': 'true' })),
      on ? h('button', { class: 'btn sec small', type: 'button', disabled: push.busy, onclick: () => act(pushTest) }, 'Send a test') : null,
      push.note ? h('p', { class: 'hint', role: 'status' }, push.note) : null,
      push.error || st.error ? h('p', { class: 'err', role: 'alert' }, push.error || st.error) : null,
    ]);
  }
  draw();
  readPush();
  if (look) {
    drawLooks();
    readPresets();
    readWorn();
    look.refreshed = drawLooks;
  }
  return {
    machines() {
      draw();
      if (!look) return;
      drawLooks();
      // One that connects now has its theme to say.
      const before = answering;
      answering = connected();
      if ([...answering].some((id) => !before.has(id))) readWorn();
    },
    leave() {
      asking++;
      if (look) look.refreshed = null;
      editor?.close();
    },
  };
}

// The base64url `key` as the bytes `subscribe` takes.
function keyBytes(key) {
  const text = atob(key.replace(/-/g, '+').replace(/_/g, '/') + '='.repeat((4 - (key.length % 4)) % 4));
  return Uint8Array.from(text, (c) => c.charCodeAt(0));
}

function pushReady() {
  return 'serviceWorker' in navigator && 'PushManager' in window && 'Notification' in window && window.isSecureContext;
}

// Whether this phone is subscribed with the host's current key.
async function pushStatus() {
  if (!pushReady()) return { supported: false };
  const registration = await navigator.serviceWorker.ready;
  const subscription = await registration.pushManager.getSubscription();
  const info = await request(`api/push${subscription ? `?endpoint=${encodeURIComponent(subscription.endpoint)}` : ''}`);
  return { supported: true, permission: Notification.permission, subscription, key: info.key, subscribed: Boolean(subscription && info.subscribed) };
}

async function pushOn() {
  const permission = await Notification.requestPermission();
  if (permission !== 'granted') throw new Error('Notifications are blocked for this site. Allow them in the browser’s site settings, then try again.');
  const { key } = await request('api/push');
  const registration = await navigator.serviceWorker.ready;
  const wanted = keyBytes(key);
  let subscription = await registration.pushManager.getSubscription();
  const current = subscription?.options?.applicationServerKey;
  // A subscription made for another host key can't be used: start over.
  if (subscription && current && !new Uint8Array(current).every((b, i) => b === wanted[i])) {
    await subscription.unsubscribe();
    subscription = null;
  }
  subscription ||= await registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: wanted });
  await request('api/push', { subscribe: subscription.toJSON() });
  return 'This phone will be notified.';
}

async function pushOff() {
  const registration = await navigator.serviceWorker.ready;
  const subscription = await registration.pushManager.getSubscription();
  if (subscription) {
    await request('api/push', { unsubscribe: subscription.endpoint });
    await subscription.unsubscribe();
  }
  return 'Notifications are off on this phone.';
}

async function pushTest() {
  const registration = await navigator.serviceWorker.ready;
  const subscription = await registration.pushManager.getSubscription();
  if (!subscription) throw new Error('This phone isn’t subscribed.');
  await request('api/push', { test: subscription.endpoint });
  return 'The push service took it: it should arrive in a few seconds.';
}

// iOS ignores interactive-widget=resizes-content. Fit the page, including its
// sheets, to the visible area without mistaking pinch zoom for a keyboard.
//
// Elsewhere the keyboard is a visual viewport much shorter than the tallest
// one seen at this width. A Home Screen app on iOS shrinks the whole layout
// with the keyboard (innerHeight too), so iOS compares with the page's height
// while nothing editable has focus, kept per width (one per orientation).
// After a rotation WebKit can report the keyboard as just its accessory bar
// (852 -> 784 on an iPhone 15 Pro while the keyboard covers ~396 px) until
// the app is relaunched. An iPhone Home Screen app then reuses the visible
// height it really measured at this width, remembered across launches. A
// hardware keyboard's bar after a rotation looks the same and is fitted too.
//
// On its side that app reports its keyboard as such a bar (440 -> 372 on an
// iPhone 17 Pro Max) or not at all, while only ~150 px stay visible above it:
// nothing it reports places the composer there. While a field is being edited
// with a finger on its side and no keyboard is fitted, html.blind puts the
// composer at the top instead (app.css). Never upright, where the remembered
// keyboard fits; leaving the field or turning upright brings everything back.
//
// A screenshot in an iPhone Home Screen app hides the keyboard but leaves its
// accessory bar on the page, the field still focused. No reading names it, but
// the order does: the window loses the focus as the screenshot's preview opens,
// and once it has it back the page is taller than when it lost it, however far
// off the readings are. (The attach menu takes the window's focus too, but there
// the keyboard goes while it is still away, and leaves no bar.)
// Nothing removes that bar on its own: WebKit only reloads the keyboard's views
// for a focus made while the page is being touched. So upright the page is
// fitted above it (ACCESSORY_BAR; on its side html.blind already has the composer
// at the top), and the first finger on the page takes it away (mend). As it
// lifts, the focus goes to a hidden field with inputmode "none", so the bar goes
// and no keyboard comes up; MEND_WAIT later, the tap's own click over, that field
// is taken out and the page is whole again. Nothing moves until then, so the tap
// lands where it was aimed. A finger on a field is left alone: its own tap brings
// the keyboard back. Safari tabs, iPads and other browsers get none of this.
//
// On any phone on its side the keyboard leaves ~110-250 px in sight (the fitted
// height, or the page itself where it shrinks: Android's resizes-content, a
// Home Screen app), and the header, the working strip and the task pill would
// take most of it. While a field is being edited with a finger there, and
// html.blind is not already moving the composer, html.short hides those three
// (app.css); the composer stays at the bottom above the keyboard and no height
// changes. Leaving the field, even pinch-zoomed, brings them back: html.short
// follows focusin and focusout in every browser, since a field can be left
// with no resize (an Android keyboard already hidden with Back).
//
// Under html.short, a visible height under TIGHT_VIEW (Android Chrome on its
// side keeps only ~66 px above its keyboard, its address bar included) also
// sets html.tight: the composer is one row, the message and Send, with attach,
// the bar of options and the images out of the way (app.css). It goes with
// html.short, so leaving the field brings them back, and is never set while
// pinch-zoomed.
const KEYBOARD_KEY = 'gentle-shell.keyboard';
// Set once the phone turned: WebKit's readings stay off until the app is opened
// anew, page reloads included, which is as long as sessionStorage lives.
const ROTATED_KEY = 'gentle-shell.keyboard-rotated';
// The visible height under which html.short applies: every phone on its side
// with its keyboard is under it (~110-250 px), while upright phones with their
// keyboard (an iPhone SE's Safari ~340 px, an iPhone 15 Pro ~456 px) and
// tablets on their side with theirs (~350 px and up) stay over it.
const SHORT_VIEW = 300;
// The visible height under which html.tight applies: the full composer is
// about 108 px, so under 170 px it leaves the transcript less than two lines.
const TIGHT_VIEW = 170;
// The keyboard's accessory bar: the inset iOS itself reports for it (852 -> 784
// on an iPhone 15 Pro; 956 -> 888 upright and 440 -> 372 on its side on an
// iPhone 17 Pro Max).
const ACCESSORY_BAR = 68;
// How long the page stays put after the touch that takes the bar away, in ms:
// enough for that tap's click.
const MEND_WAIT = 350;
// A field being typed in, which on a touch screen brings up the keyboard.
function editingField(field) {
  return Boolean(field?.isContentEditable || (!field?.readOnly &&
    (field?.tagName === 'TEXTAREA' || (field?.tagName === 'INPUT' &&
      !/^(button|checkbox|radio|range|file|submit|reset|color|date|time)$/.test(field.type)))));
}
export function fitKeyboard(win = globalThis.window) {
  const vv = win?.visualViewport;
  if (!vv) return;
  const doc = win.document;
  const root = doc.documentElement;
  // WebKit exposes standalone as a boolean in both Safari and Home Screen apps.
  const ios = typeof win.navigator?.standalone === 'boolean';
  const home = ios && win.navigator.standalone;
  const phone = home && /iPhone/.test(win.navigator.userAgent ?? '');
  if (home) root.classList.toggle('ios-home', true);
  let width = win.innerWidth;
  let tallest = 0;
  let rotated = false;
  let fitted = false; // the last fit was above a keyboard
  // Tapping a button takes the focus from the field before iOS delivers the
  // click: dropping the layout then moves the button from under the finger,
  // and the tap only closes the keyboard. Keep the fit until the click lands.
  let holding = 0;
  const HOLD_MS = 250;
  let above = 0; // the height of the last fit
  let blinded = false; // html.blind is applied
  let away = false; // the window lost the focus while a field was edited
  let before = 0; // the visible height then (0: nothing to compare with)
  let gone = false; // the keyboard went meanwhile, the field still being edited
  let bar = false; // and left its bar behind
  let mended = null; // ends the removal of the bar under way (null: none is)
  const zoomed = () => Boolean(vv.scale && Math.abs(vv.scale - 1) > 0.01);
  // html.short and html.tight; pinch-zoomed they are only ever cleared.
  const shorten = () => {
    const visible = fitted ? above : win.innerHeight || 0;
    const short = !blinded && editingField(doc.activeElement) &&
      win.matchMedia?.('(pointer: coarse)')?.matches === true && visible > 0 && visible < SHORT_VIEW;
    if (short && zoomed()) return;
    root.classList.toggle('short', short);
    root.classList.toggle('tight', short && visible < TIGHT_VIEW);
  };
  const onField = (event) => Boolean(event?.target?.closest?.(TAP_FIELD));
  // Takes away the bar a screenshot left, at the end of a touch (see above).
  const mend = (event) => {
    if (mended || !gone) return;
    if (onField(event)) {
      // Its keyboard is coming. After a turn it can read the same as its bar
      // alone: with nothing to compare with, only this tap tells.
      win.setTimeout(() => {
        if (vv.height <= before + 2 || !before) gone = false;
        fit();
      }, MEND_WAIT);
      return;
    }
    if (!bar) return;
    gone = false;
    before = 0;
    const asked = doc.activeElement?.closest?.('.asks');
    const helper = doc.createElement('input');
    helper.setAttribute('inputmode', 'none');
    helper.setAttribute('tabindex', '-1');
    helper.style.cssText = 'position:fixed;top:0;left:0;width:1px;height:1px;opacity:0;font-size:16px';
    const end = () => {
      if (mended !== end) return;
      // Still under way while the focus leaves: no wait for another click.
      helper.blur();
      helper.remove();
      asked?.classList.remove('answering');
      mended = null;
      fit();
    };
    mended = end;
    doc.body.append(helper);
    // The question being answered loses the focus, not its place under the tap.
    asked?.classList.add('answering');
    helper.focus({ preventScroll: true });
    win.setTimeout(end, MEND_WAIT);
  };
  const full = new Map(); // width -> the page's height with nothing editable focused
  let saved = {}; // width -> { full, height } of a keyboard really measured
  if (phone) {
    try {
      saved = JSON.parse(win.localStorage?.getItem(KEYBOARD_KEY) ?? '{}') ?? {};
    } catch {
      saved = {};
    }
    try {
      rotated = win.sessionStorage?.getItem(ROTATED_KEY) === '1';
    } catch {
      // Storage refused: known only until the page is loaded again.
    }
    // Loaded again, the page itself can read a bar short of its real height.
    if (rotated) for (const [at, entry] of Object.entries(saved)) full.set(Number(at), entry.full);
  }
  const remember = (entry) => {
    if (saved[width]?.full === entry.full && saved[width]?.height === entry.height) return;
    saved = { ...saved, [width]: entry };
    try {
      win.localStorage?.setItem(KEYBOARD_KEY, JSON.stringify(saved));
    } catch {
      // Storage refused (private mode): remembered for this launch only.
    }
  };
  const fit = (event) => {
    if (mended) return;
    const editing = editingField(doc.activeElement);
    // On its side: an installed iPhone's layout shrinks with the keyboard but
    // stays wider than tall (956x372).
    const blind = phone && editing && win.innerWidth > win.innerHeight &&
      win.matchMedia?.('(pointer: coarse)')?.matches === true;
    if (event?.type === 'focusout') {
      before = 0;
      gone = false;
    }
    if (zoomed()) {
      // Pinch-zoomed nothing is fitted, but the field left or the phone turned
      // upright, the header comes back.
      if (!blind) {
        root.classList.toggle('blind', false);
        blinded = false;
      }
      shorten();
      return;
    }
    if (win.innerWidth !== width) {
      width = win.innerWidth;
      tallest = 0;
      before = 0;
    }
    if (before && !gone && vv.height > before + 2) {
      gone = true;
      bar = !away;
    }
    if (editing && holding) {
      win.clearTimeout(holding);
      holding = 0;
    }
    if (!editing && fitted && event?.type === 'focusout' && !holding && win.setTimeout) {
      holding = win.setTimeout(() => {
        holding = 0;
        fit();
      }, HOLD_MS);
    }
    let height = 0;
    if (!ios) {
      tallest = Math.max(tallest, vv.height);
      // During zoom-out a stale, oversized viewport can arrive at scale 1.
      if (win.innerHeight) tallest = Math.min(tallest, win.innerHeight);
      if (tallest - vv.height > 150) height = vv.height;
    } else if (!editing) {
      // innerHeight, which pinch zoom never changes. Not while the keyboard is
      // still up (focus passing between fields goes through the body), when a
      // Home Screen app's innerHeight reads the shrunken page.
      // Only ever taller: at a given width that page never shrinks, but a
      // turn can report a half-updated one (393 wide and 393 tall).
      if (win.innerHeight && !fitted) full.set(width, Math.max(full.get(width) ?? 0, win.innerHeight));
    } else {
      // Rotated with the keyboard open, or hidden by an iPad's keyboard key
      // with the field still focused, the page may never have been seen
      // unfocused at this width: its own height is the floor (an iPad's page
      // keeps it with the keyboard up).
      const page = Math.max(full.get(width) ?? 0, win.innerHeight || 0);
      const drop = page - vv.height;
      const entry = saved[width];
      if (drop > 150) {
        gone = false;
        height = vv.height;
        // Once rotated, WebKit's numbers can be off by a bar until relaunch:
        // only learn from before, and never fit taller than that.
        if (phone && !rotated) remember({ full: page, height });
        else if (phone && entry?.full === page) height = Math.min(height, entry.height);
      } else if (gone) {
        if (bar && win.innerWidth <= win.innerHeight) height = page - ACCESSORY_BAR;
      } else if (phone && rotated && drop >= 44 && entry?.full === page &&
                 entry.height < vv.height && Math.abs(vv.height - win.innerHeight) < 1) {
        height = entry.height;
      }
    }
    if (!(holding && !editing)) {
      fitted = height > 0;
      above = height;
      blinded = blind && !fitted;
      root.classList.toggle('keyboard', fitted);
      root.classList.toggle('blind', blinded);
      shorten();
      if (height) root.style.setProperty('--vvh', `${height}px`);
      else root.style.removeProperty('--vvh');
    }
    // The page itself never scrolls: only the lists inside it do. iOS still
    // scrolls it to show a focused field, sometimes after the keyboard settled.
    if (win.scrollY || vv.offsetTop) win.scrollTo(0, 0);
  };
  vv.addEventListener('resize', fit);
  vv.addEventListener('scroll', fit);
  if (ios) {
    for (const name of ['focusin', 'focusout', 'visibilitychange']) doc.addEventListener(name, fit);
    for (const name of ['pageshow', 'resize', 'scroll']) win.addEventListener(name, fit);
    win.addEventListener('orientationchange', () => {
      rotated = true;
      try {
        if (phone) win.sessionStorage?.setItem(ROTATED_KEY, '1');
      } catch {
        // As above.
      }
      fit();
    });
    if (phone) {
      doc.addEventListener('touchend', mend, { capture: true, passive: true });
      doc.addEventListener('touchstart', (event) => {
        // Touched with nothing gone: the window came back with its keyboard.
        if (!gone) before = 0;
        // A finger on a field is about to type: over at once.
        if (onField(event)) mended?.();
      }, { capture: true, passive: true });
      win.addEventListener('blur', () => {
        if (mended || gone || !editingField(doc.activeElement)) return;
        away = true;
        before = vv.height;
      });
      win.addEventListener('focus', () => { away = false; });
      // Another app in front: iOS brings the keyboard back by itself.
      doc.addEventListener('visibilitychange', () => { if (doc.visibilityState === 'hidden') before = 0; });
    }
  } else {
    // Elsewhere only html.short follows the focus: the fit itself stays on the
    // visual viewport's own events.
    for (const name of ['focusin', 'focusout']) doc.addEventListener?.(name, shorten);
  }
  fit();
}

// Tapping a control while typing leaves the keyboard up. On a touch screen the
// browser moves the focus to it on mousedown, which closes the keyboard: Send
// would end the typing. The field keeps the focus instead and the click still
// runs; a control that moves the focus itself does so in its click. A mouse, a
// tap on another field and a tap with nothing being edited are the browser's as
// before. A pointer of unknown type ('' or none, as taps injected by automation
// and assistive tools arrive on Android Chrome, or no pointerdown seen yet) is a
// finger only where the primary pointer is coarse; touch and pen are fingers on
// any screen.
const TAP_CONTROL = 'button, [role="button"], [role="option"], [role="menuitem"], [role="tab"], a[href], summary, label';
const TAP_FIELD = 'input, textarea, select, [contenteditable]';
export function keepFieldOnTap(doc = globalThis.document) {
  if (!doc?.addEventListener) return;
  let pointer = '';
  doc.addEventListener('pointerdown', (e) => {
    pointer = e.pointerType ?? '';
  }, true);
  const finger = () => pointer === 'touch' || pointer === 'pen' ||
    (pointer === '' && doc.defaultView?.matchMedia?.('(pointer: coarse)')?.matches === true);
  doc.addEventListener('mousedown', (e) => {
    if (!finger()) return;
    if (!editingField(doc.activeElement)) return;
    const target = e.target;
    if (typeof target?.closest !== 'function' || !target.closest(TAP_CONTROL) || target.closest(TAP_FIELD)) return;
    e.preventDefault();
  }, true);
}

// ---------------------------------------------------------------------------

function boot() {
  fitKeyboard();
  keepFieldOnTap();
  events = openEvents();
  for (const name of ['online', 'focus']) window.addEventListener(name, reviveAll);
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState !== 'visible') return;
    // Its connection may have died meanwhile and still look open: ask again
    // for who needs the user.
    events?.reopen();
    view?.revive?.();
  });
  window.addEventListener('hashchange', () => route());
  // Between entries of one screen only that screen moves.
  window.addEventListener('popstate', () => {
    if ((location.hash || '#/') !== here?.href || !history.state?.id) return;
    here.id = history.state.id;
    view?.back?.();
  });
  window.addEventListener('beforeunload', (event) => {
    if ([...state.profileEdits.values()].some(isEdited)) event.preventDefault();
  });
  route();
  if ('serviceWorker' in navigator && window.isSecureContext) {
    navigator.serviceWorker.register('sw.js').catch(() => {});
    // A notification tapped while the app is open opens its session here.
    navigator.serviceWorker.addEventListener('message', (event) => {
      if (typeof event.data?.open === 'string') location.href = event.data.open;
    });
  }
}

if (globalThis.document) boot();
