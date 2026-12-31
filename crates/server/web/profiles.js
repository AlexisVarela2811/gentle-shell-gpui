// Agent-model profiles on the phone: the list's search, groups and makers, a
// profile edited by job, and its unsaved edits. No page here, only the rules.
// They are the desktop's (gentle-core: profiles/library.rs, profiles/jobs.rs,
// provider_brand.rs), and the tests share their cases.

export const ORCHESTRATOR = 'orchestrator';
export const THINKING_LEVELS = ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'];
// What agents that differ show together.
export const MIXED = Symbol('mixed');

const REVIEW_ROLES = ['review-refuter', 'review-validator'];
const CORE_AGENTS = ['jd-judge-a', 'jd-judge-b', 'jd-fix-agent'];
// The agents Gentle Shell ships for each job, in the order they show.
const JOBS = [
  ['orchestrator', [ORCHESTRATOR]],
  ['explore', ['gentle-ai-explore']],
  ['build', ['gentle-ai-worker', 'jd-fix-agent']],
  ['verify', ['gentle-ai-verify']],
  ['review', ['review-risk', 'review-reliability', 'review-resilience', 'review-readability', ...REVIEW_ROLES]],
  ['judges', ['jd-judge-a', 'jd-judge-b']],
];
// Gentle Shell's own list (gentle-pi, lib/openai-fast-tier.ts): no request says it.
const FAST_MODELS = new Set(['gpt-5.6-luna', 'gpt-5.6-sol', 'gpt-5.6-terra', 'gpt-6-astra', 'gpt-6-sol', 'gpt-6-luna',
  'gpt-6.1-sol', 'gpt-6.1-terra', 'gpt-6.2-sol', 'gpt-6.2-astra', 'gpt-6.3-astra']);
const FAST_APIS = { openai: 'openai-responses', 'openai-codex': 'openai-codex-responses' };

const record = (value) => (value && typeof value === 'object' && !Array.isArray(value) ? value : {});
const text = (value) => (typeof value === 'string' && value ? value : null);
// An agent's route in `config`, as saved.
const entryOf = (config, key) => (Object.hasOwn(config, key) ? record(config[key]) : {});

export const isReviewRole = (name) => REVIEW_ROLES.includes(name);
// A model without the provider that serves it.
export const shortModel = (model) => model.slice(model.indexOf('/') + 1) || model;

// ---------------------------------------------------------------------------
// The store

// The profiles as `get_config` answers them: each one's routing and options as
// saved, in the store's order.
export function readProfiles(answer) {
  const file = record(answer?.value);
  const profiles = Object.entries(record(file.profiles)).map(([name, config]) => [name, record(config)]);
  const workflow = record(file.workflow);
  return {
    active: text(file.active),
    profiles,
    // The definition Gentle Shell compares with its own when saving, or null
    // for a profile that isn't there.
    saved(name) {
      const found = profiles.find(([known]) => known === name);
      const options = Object.hasOwn(workflow, name) ? record(workflow[name]) : {};
      return found ? {
        config: found[1],
        orchestratorMode: options.orchestratorMode === 'full-delegation' ? 'full-delegation' : 'organic',
        controlledEngineering: options.controlledEngineering === true,
      } : null;
    },
    // What this page just saved.
    put(name, { config, ...options }) {
      const found = profiles.find(([known]) => known === name);
      if (found) found[1] = config;
      workflow[name] = options;
    },
  };
}

// ---------------------------------------------------------------------------
// The list

const GROUPED_FROM = 10; // a shorter list stays plain
const OPEN_UP_TO = 8; // a group with more starts folded

const firstWord = (name) => name.split(/[-_./ ]/)[0].toLowerCase();

// The groups `names` make by a first word two or more share, each where it
// first appears, and the rest last (`word` null).
export function groupProfiles(names) {
  const words = names.map(firstWord);
  const shared = (word) => names.length >= GROUPED_FROM && words.filter((other) => other === word).length > 1;
  const groups = [];
  const rest = [];
  words.forEach((word, at) => {
    const group = groups.find((known) => known.word === word);
    if (group) group.profiles.push(at);
    else if (shared(word)) groups.push({ word, profiles: [at], folds: true });
    else rest.push(at);
  });
  if (rest.length) groups.push({ word: null, profiles: rest, folds: groups.length > 0 });
  return groups;
}

export const startsFolded = (group) => group.folds && group.profiles.length > OPEN_UP_TO;

// Those of `used` that exist, each once.
export const inUse = (names, ...used) => [...new Set(used)].filter((name) => names.includes(name));

const FAMILIES = [
  ['Claude', /claude/], ['OpenAI', /gpt|codex|^o[134]/], ['Gemini', /gemini|gemma/], ['Grok', /grok/], ['DeepSeek', /deepseek/],
  ['Mistral', /mistral|codestral|devstral|magistral|pixtral/], ['Qwen', /qwen|qwq/], ['Kimi', /kimi|moonshot/], ['GLM', /glm/],
  ['MiniMax', /minimax/], ['Llama', /llama/], ['NVIDIA', /nemotron/], ['MiMo', /mimo/], ['Ling', /^(?:ling|ring)-/],
];
const PROVIDERS = [
  ['anthropic', 'Claude'], ['google-vertex', 'Vertex AI'], ['google', 'Gemini'], ['openai', 'OpenAI'], ['amazon-bedrock', 'Bedrock'],
  ['azure', 'Azure'], ['nvidia', 'NVIDIA'], ['deepseek', 'DeepSeek'], ['github-copilot', 'Copilot'], ['xai', 'Grok'], ['groq', 'Groq'],
  ['cerebras', 'Cerebras'], ['openrouter', 'OpenRouter'], ['vercel-ai-gateway', 'Vercel'], ['zai', 'GLM'], ['mistral', 'Mistral'],
  ['minimax', 'MiniMax'], ['moonshotai', 'Kimi'], ['kimi', 'Kimi'], ['huggingface', 'Hugging Face'], ['fireworks', 'Fireworks'],
  ['together', 'Together'], ['baseten', 'Baseten'], ['opencode', 'OpenCode'], ['meta', 'Llama'], ['cloudflare', 'Cloudflare'],
  ['qwen', 'Qwen'], ['xiaomi', 'MiMo'], ['ant-ling', 'Ling'],
];
const family = (name) => FAMILIES.find(([, says]) => says.test(name))?.[0];
const provider = (name) => PROVIDERS.find(([id]) => name === id || (id !== 'google-vertex' && name.startsWith(`${id}-`)))?.[1];

// Who makes a model, by the name its models go by: the family its name says,
// whoever serves it, else its provider; null when neither is known.
export function makerOf(model) {
  const [servedBy, ...rest] = model.trim().toLowerCase().split('/');
  const [by, name] = rest.length ? [servedBy, rest.join('/')] : ['', servedBy];
  return family(name) ?? family(by) ?? provider(by) ?? provider(name) ?? null;
}
const makerOfProfile = (config) => {
  const model = text(entryOf(config, ORCHESTRATOR).model);
  return model && makerOf(model);
};

// The makers behind the profiles' orchestrators with how many each has, the
// most used first.
export function makers(profiles) {
  const counts = new Map();
  for (const maker of profiles.map(([, config]) => makerOfProfile(config)).filter(Boolean)) counts.set(maker, (counts.get(maker) || 0) + 1);
  return [...counts].sort(([, a], [, b]) => b - a);
}

// The profiles where every word of `query` is in the name, a model or an effort.
export function matchingProfiles(profiles, query) {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  return profiles.flatMap(([name, config], at) => {
    const fields = [name, ...Object.keys(config).flatMap((key) => [entryOf(config, key).model, entryOf(config, key).thinking])].map((field) => text(field)?.toLowerCase() ?? '');
    return words.every((word) => fields.some((field) => field.includes(word))) ? [at] : [];
  });
}

// The list as drawn: `{inUse}`, `{group: {word, count, open, folds}}` and
// `{profile}`, an index of `profiles`. Searching, or with a maker chosen, every
// match shows in its group whatever is folded; `folds` (by word) isn't changed.
export function libraryRows(profiles, { query, maker, used, folds }) {
  const searching = Boolean(query.trim() || maker);
  let shown = matchingProfiles(profiles, query).filter((at) => !maker || makerOfProfile(profiles[at][1]) === maker);
  const rows = [];
  if (!searching && used.length) {
    rows.push({ inUse: true }, ...used.map((name) => ({ profile: profiles.findIndex(([known]) => known === name) })));
    shown = shown.filter((at) => !used.includes(profiles[at][0]));
  }
  for (const group of groupProfiles(profiles.map(([name]) => name))) {
    const members = group.profiles.filter((at) => shown.includes(at));
    if (!members.length) continue;
    const open = searching || !group.folds || !(folds.get(group.word) ?? startsFolded(group));
    rows.push({ group: { word: group.word, count: members.length, open, folds: group.folds } });
    if (open) rows.push(...members.map((profile) => ({ profile })));
  }
  return rows;
}

// ---------------------------------------------------------------------------
// Models

const routeOf = (model) => `${model.provider}/${model.id}`;
const known = (models, route) => models.find((model) => routeOf(model) === route);
// The providers of a subscription, each run by the user's own program: Claude
// and Antigravity.
export const SUBSCRIPTIONS = ['claude-code', 'antigravity'];
const isSubscription = (route) => SUBSCRIPTIONS.includes(text(route)?.split('/')[0]);
const onAntigravity = (route) => route.split('/')[0] === 'antigravity';
export const isReview = (key) => JOBS.find(([job]) => job === 'review')[1].includes(key);
// A review has no tools, and Antigravity can't start without its own.
export const canReview = (route) => !onAntigravity(route);
// Whether any of `keys` can have the model `route`.
export const canTake = (keys, route) => canReview(route) || !keys.every(isReview);
// Whether a review among `keys` has a model that can't do it.
export const hasBrokenReview = (config, keys) => keys.some((key) => isReview(key) && !canReview(text(entryOf(config, key).model) ?? ''));
// Whether the native reviews (RDD) don't run in a session with `config`: none
// starts from an orchestrator on Antigravity.
export const skipsRdd = (config) => onAntigravity(text(entryOf(config, ORCHESTRATOR).model) ?? '');
// Whether Gentle Shell takes `route` as a model.
export const isRoute = (route) => /^[A-Za-z0-9._~:@/+%-]+$/.test(route);

// The levels `route` takes, as Pi reads them from the model's own map
// (`getSupportedThinkingLevels`); null for one that isn't known.
export function supportedLevels(models, route) {
  const model = route && known(models, route);
  if (!model) return null;
  if (!model.reasoning) return ['off'];
  return THINKING_LEVELS.filter((level) => {
    const mapped = model.thinkingLevelMap?.[level];
    return mapped !== null && (mapped !== undefined || !['xhigh', 'max'].includes(level));
  });
}

// The level nearest to `level` among `supported`: the next one up, else down.
export function clampLevel(level, supported) {
  if (supported.includes(level)) return level;
  const at = Math.max(THINKING_LEVELS.indexOf(level), 0);
  return [...THINKING_LEVELS.slice(at + 1), ...THINKING_LEVELS.slice(0, at).reverse()].find((next) => supported.includes(next)) ?? supported[0] ?? 'off';
}

export function offersFast(models, route) {
  const model = known(models, route);
  return Boolean(model) && FAST_MODELS.has(model.id) && FAST_APIS[model.provider] === model.api;
}

// ---------------------------------------------------------------------------
// A profile by job

// The agents a profile can route, from the ones Gentle Shell reports: the
// review roles, the core ones, then the rest by name.
export function assignmentNames(reported) {
  const rest = reported.filter((name) => !CORE_AGENTS.includes(name)).sort((a, b) => {
    const [low, high] = [a.toLowerCase(), b.toLowerCase()];
    return low < high || (low === high && a < b) ? -1 : 1;
  });
  return [...new Set([...REVIEW_ROLES, ...CORE_AGENTS.filter((name) => reported.includes(name)), ...rest])];
}

// Each job with the agents of `names` that do it: the orchestrator always, a
// job none does left out, and those in no job last, as `other`.
export function agentJobs(names) {
  const shipped = JOBS.flatMap(([, agents]) => agents);
  return [
    ...JOBS.map(([job, agents]) => [job, agents.filter((agent) => agent === ORCHESTRATOR || names.includes(agent))]),
    ['other', names.filter((name) => !shipped.includes(name))],
  ].filter(([, agents]) => agents.length);
}

// The orchestrator has an effort of its own only with a model of its own.
export const takesEffort = (config, key) => key !== ORCHESTRATOR || Boolean(text(entryOf(config, key).model));

const shared = (values) => (values.every((value) => value === values[0]) ? values[0] ?? null : MIXED);
// The model, or the effort, all of `keys` have: null when they inherit it. One
// that can't review is shared by those that can have it.
export function sharedModel(config, keys) {
  const modelOf = (key) => text(entryOf(config, key).model);
  const able = keys.filter((key) => !isReview(key)).map(modelOf);
  return able[0] && !canReview(able[0]) ? shared(able) : shared(keys.map(modelOf));
}
export const sharedThinking = (config, keys) => shared(keys.filter((key) => takesEffort(config, key)).map((key) => text(entryOf(config, key).thinking)));

// Same model, same effort, both Fast or neither (no tier is the standard one).
const alike = (a, b) => text(a.model) === text(b.model) && text(a.thinking) === text(b.thinking) && (a.tier === 'fast') === (b.tier === 'fast');

// What a job done by `keys` shows: the route most have (the first one's on a
// tie), and how many have another.
export function jobRoute(config, keys) {
  const routes = keys.map((key) => entryOf(config, key));
  const same = routes.map((route) => routes.filter((other) => alike(route, other)).length);
  const most = Math.max(...same);
  return { entry: routes[same.indexOf(most)], differ: routes.length - most };
}

const FIELDS = ['model', 'thinking', 'tier'];
// `entry` with its known fields set (null: none), whatever else it has kept.
function withFields(entry, fields) {
  const next = { ...entry };
  for (const field of FIELDS) {
    if (!(field in fields)) continue;
    if (fields[field]) next[field] = fields[field];
    else delete next[field];
  }
  // Neither model nor effort is an explicit inherit, with no speed left over.
  if (!next.model && !next.thinking) delete next.tier;
  return next;
}

// Each of these answers a new routing; the one given stays as it was.

// `model` (null: inherit) on every one of `keys`. Each keeps its effort, or the
// nearest one the model takes; a route that changes model loses its speed. The
// orchestrator that inherits has no route. The reviews keep theirs when the
// model can't do them.
export function setModel(config, keys, model, levels) {
  const next = { ...config };
  const supported = levels(model);
  for (const key of model && !canReview(model) ? keys.filter((name) => !isReview(name)) : keys) {
    const entry = entryOf(next, key);
    if (key === ORCHESTRATOR && !model) {
      delete next[key];
    } else if (text(entry.model) === model) {
      next[key] = withFields(entry, { model });
    } else {
      const thinking = text(entry.thinking);
      next[key] = withFields(entry, { model, thinking: thinking && supported ? clampLevel(thinking, supported) : thinking, tier: null });
    }
  }
  return next;
}

// The effort `level` (null: inherit) on every one of `keys`, each keeping its
// model and taking the nearest level it takes.
export function setThinking(config, keys, level, levels) {
  const next = { ...config };
  for (const key of keys.filter((name) => takesEffort(next, name))) {
    const entry = entryOf(next, key);
    const supported = levels(text(entry.model));
    next[key] = withFields(entry, { thinking: level && supported ? clampLevel(level, supported) : level });
  }
  return next;
}

// The efforts to choose from for `keys`: the ones that all their models take. A
// model with no efforts (it only takes `off`) limits nothing while another has
// some. One of a subscription that isn't known has only the effort chosen for
// it, or the one `saved` has with that model.
export function offeredLevels(config, saved, keys, levels) {
  const taken = keys.filter((key) => takesEffort(config, key)).map((key) => {
    const { model, thinking } = entryOf(config, key);
    const own = levels(text(model));
    if (own || !isSubscription(model)) return own ?? THINKING_LEVELS;
    const before = entryOf(saved, key);
    return [thinking, before.model === model && before.thinking, null]; // never taken for a known one's
  });
  const some = taken.filter((takes) => !(takes.length === 1 && takes[0] === 'off'));
  const all = some.length ? some : taken;
  return all.length ? THINKING_LEVELS.filter((level) => all.every((takes) => takes.includes(level))) : [];
}

const offering = (config, keys, offers) => keys.filter((key) => text(entryOf(config, key).model) && offers(entryOf(config, key).model));

// Fast on or off on every one of `keys` whose model `offers` it, and no other.
// Off is the speed `saved` has, unless that is Fast too.
export function setFast(config, saved, keys, on, offers) {
  const next = { ...config };
  for (const key of offering(config, keys, offers)) {
    const was = text(entryOf(saved, key).tier);
    next[key] = withFields(entryOf(next, key), { tier: on ? 'fast' : was === 'fast' ? 'standard' : was });
  }
  return next;
}

// Whether all of `keys` whose model `offers` Fast have it on; null: none does.
export function fastState(config, keys, offers) {
  const found = offering(config, keys, offers);
  return found.length ? found.every((key) => entryOf(config, key).tier === 'fast') : null;
}

// ---------------------------------------------------------------------------
// Unsaved edits: `base` is the saved definition `draft` was edited from

const keysOf = (...configs) => [...new Set(configs.flatMap((config) => Object.keys(config)))];
const changed = (base, draft, key) => FIELDS.filter((field) => text(entryOf(base, key)[field]) !== text(entryOf(draft, key)[field]));

export const changeCount = (base, draft) => keysOf(base.config, draft.config).reduce((sum, key) => sum + changed(base.config, draft.config, key).length, 0)
  + (base.orchestratorMode !== draft.orchestratorMode) + (base.controlledEngineering !== draft.controlledEngineering);

// The edits of `draft` on top of `latest`, saved elsewhere meanwhile: an agent
// edited here keeps its edit, and the rest is as saved there.
export function rebase(base, draft, latest) {
  const config = { ...latest.config };
  for (const key of keysOf(base.config, draft.config).filter((name) => changed(base.config, draft.config, name).length)) {
    const { model = null, thinking = null, tier = null } = entryOf(draft.config, key);
    if (Object.hasOwn(draft.config, key)) config[key] = withFields(entryOf(config, key), { model, thinking, tier });
    else delete config[key];
  }
  const option = (name) => (base[name] === draft[name] ? latest : draft)[name];
  return { config, orchestratorMode: option('orchestratorMode'), controlledEngineering: option('controlledEngineering') };
}
