// The phone's profile rules: `node --test crates/server/web/tests/profiles.test.mjs`.
// The list's and the jobs' cases are the desktop's (gentle-core,
// profiles/library.rs and profiles/jobs.rs), so both keep the same rules.
import test from 'node:test';
import assert from 'node:assert/strict';
import * as rules from '../profiles.js';
import { ORCHESTRATOR } from '../profiles.js';

const route = (model, thinking = '', tier = '') => Object.fromEntries(Object.entries({ model, thinking, tier }).filter(([, value]) => value));
const profile = (name, orchestrator) => [name, { [ORCHESTRATOR]: route(orchestrator) }];
const profiles = (names) => names.map((name) => profile(name, ''));
const grouped = (names) => rules.groupProfiles(names).map((group) => [group.word, group.profiles.map((at) => names[at])]);
// The rows as text: `# word count` (`+` open, `-` folded, `=` can't fold) and names.
const rows = (list, { query = '', maker = null, used = [], folds = new Map() } = {}) => rules.libraryRows(list, { query, maker, used, folds }).map((row) => {
  if (row.inUse) return '# in use';
  if (row.group) return `# ${row.group.word ?? 'others'} ${row.group.count} ${row.group.folds ? (row.group.open ? '+' : '-') : '='}`;
  return list[row.profile][0];
});

test('groups share a first word ignoring case, and the rest go last', () => {
  assert.deepEqual(grouped(['solo', 'Claude', 'claude-opus', 'open_ai', 'team.a', 'TEAM/b', 'open source', 'claude2', 'x', 'claude.fable']), [
    ['claude', ['Claude', 'claude-opus', 'claude.fable']],
    ['open', ['open_ai', 'open source']],
    ['team', ['team.a', 'TEAM/b']],
    [null, ['solo', 'claude2', 'x']],
  ]);
});

test('fewer than ten profiles, or ten that share no word, are one plain list that never folds', () => {
  for (const names of [Array.from({ length: 9 }, (_, i) => `team-${i}`), Array.from({ length: 10 }, (_, i) => `p${i}`)]) {
    const groups = rules.groupProfiles(names);
    assert.deepEqual(groups.map((group) => [group.word, group.folds, rules.startsFolded(group)]), [[null, false, false]]);
  }
});

test('groups of more than eight start folded', () => {
  const many = (n, word) => Array.from({ length: n }, (_, i) => `${word}${i}`);
  const groups = rules.groupProfiles([...many(8, 'small-'), ...many(9, 'big-'), ...many(9, 'p')]);
  assert.deepEqual(groups.map((group) => [group.word, rules.startsFolded(group)]), [['small', false], ['big', true], [null, true]]);
});

test('in use is the session’s and the default, each once and only while it exists', () => {
  const names = ['a', 'b', 'c'];
  assert.deepEqual(rules.inUse(names, 'c', 'a'), ['c', 'a']);
  assert.deepEqual(rules.inUse(names, 'a', 'a'), ['a']);
  assert.deepEqual(rules.inUse(names, 'gone', 'b'), ['b']);
  assert.deepEqual(rules.inUse(names, null, null), []);
});

test('the list shows what is in use first and not again in its group; searching ignores and keeps the folds', () => {
  const all = profiles(['claude', 'claude-a', 'claude-b', ...Array.from({ length: 9 }, (_, i) => `bench-${i + 1}`), 'solo']);
  const used = ['claude-a', 'bench-1'];
  const folds = new Map();
  assert.deepEqual(rows(all, { used, folds }), ['# in use', 'claude-a', 'bench-1', '# claude 2 +', 'claude', 'claude-b', '# bench 8 -', '# others 1 +', 'solo']);
  folds.set('claude', true).set(null, true);
  assert.deepEqual(rows(all, { used, folds }), ['# in use', 'claude-a', 'bench-1', '# claude 2 -', '# bench 8 -', '# others 1 -']);
  assert.deepEqual(rows(all, { query: '1', used, folds }), ['# bench 1 +', 'bench-1']);
  assert.deepEqual(rows(all, { query: 'claude', used, folds }), ['# claude 3 +', 'claude', 'claude-a', 'claude-b']);
  assert.deepEqual(rows(all, { query: 'missing', used, folds }), []);
  assert.equal(folds.size, 2);
});

test('a short list whose profiles are all in use has no empty group', () => {
  const all = profiles(['a', 'b']);
  assert.deepEqual(rows(all, { used: ['a', 'b'] }), ['# in use', 'a', 'b']);
  assert.deepEqual(rows(all, { used: ['a'] }), ['# in use', 'a', '# others 1 =', 'b']);
  assert.deepEqual(rows(all), ['# others 2 =', 'a', 'b']);
});

test('makers count the orchestrators and filter the list', () => {
  const all = [
    profile('one', 'claude-bridge/claude-opus-5-6'), profile('two', 'openai/gpt-6.3-astra'),
    profile('three', 'openrouter/anthropic/claude-fable-5-2'), profile('four', 'zai/glm-5.3'), profile('none', ''),
    profile('custom', 'local/my-model'), profile('five', 'openai-codex/gpt-6.2-astra'), profile('six', 'openai/gpt-6.2-sol'),
  ];
  assert.deepEqual(rules.makers(all), [['OpenAI', 3], ['Claude', 2], ['GLM', 1]]);
  assert.deepEqual(rows(all, { maker: 'Claude', used: ['one'] }), ['# others 2 =', 'one', 'three']);
  assert.deepEqual(rows(all, { maker: 'Claude', query: 'fable' }), ['# others 1 =', 'three']);
  assert.deepEqual(rows(all, { maker: 'OpenAI', query: 'fable' }), []);
});

test('a model’s maker is its family, else who serves it', () => {
  for (const [model, maker] of [
    ['openrouter/anthropic/claude-sonnet-5-5', 'Claude'], ['github-copilot/gpt-6.2', 'OpenAI'], ['vercel-ai-gateway/xai/grok-5', 'Grok'],
    ['together/meta-llama/Llama-4-Maverick', 'Llama'], ['claude-haiku-5-5', 'Claude'], ['openrouter/auto', 'OpenRouter'],
    ['zai-coding-cn/some-model', 'GLM'], ['google-vertex/x', 'Vertex AI'], ['google/x', 'Gemini'], ['ant-ling/x', 'Ling'], ['radius/model-x', null], ['', null],
  ]) assert.equal(rules.makerOf(model), maker, model);
});

test('a search needs every word in the name, a model or an effort', () => {
  const all = [
    ['claude-work', { [ORCHESTRATOR]: route('bridge/claude-opus-5-6', 'high', 'fast'), explore: route('zai/glm-5.3', 'low') }],
    ['astra', { [ORCHESTRATOR]: route('openai/gpt-6.3-astra', 'xhigh') }],
    ['empty', {}],
  ];
  for (const [query, found] of [['glm', [0]], ['GPT-6.3', [1]], ['high', [0, 1]], ['low  work OPUS', [0]], ['opus astra', []], ['fast', []], ['explore', []], ['  ', [0, 1, 2]]]) {
    assert.deepEqual(rules.matchingProfiles(all, query), found, query);
  }
});

const OPUS = 'bridge/claude-opus-5-6';
const ASTRA = 'openai/gpt-6.3-astra';
const LOCAL = 'local/plain';
const levels = (model) => (model === LOCAL ? ['off'] : null); // LOCAL doesn't reason
const offers = (model) => model.startsWith('openai/');

test('agents fall into their jobs and the rest into other; a job with none here is left out', () => {
  const review = ['review-risk', 'review-reliability', 'review-resilience', 'review-readability', 'review-refuter', 'review-validator'];
  const names = ['review-refuter', 'review-validator', 'jd-judge-a', 'jd-judge-b', 'jd-fix-agent', 'gentle-ai-explore', 'gentle-ai-verify', 'gentle-ai-worker',
    'my-agent', 'review-readability', 'review-reliability', 'review-resilience', 'review-risk', 'review-spelling'];
  assert.deepEqual(rules.agentJobs(names), [
    ['orchestrator', [ORCHESTRATOR]], ['explore', ['gentle-ai-explore']], ['build', ['gentle-ai-worker', 'jd-fix-agent']], ['verify', ['gentle-ai-verify']],
    ['review', review], ['judges', ['jd-judge-a', 'jd-judge-b']], ['other', ['my-agent', 'review-spelling']],
  ]);
  assert.deepEqual(rules.agentJobs(['gentle-ai-worker']).map(([job]) => job), ['orchestrator', 'build']);
});

test('the agents reported are named once, the review roles and the core ones first', () => {
  assert.deepEqual(rules.assignmentNames(['Worker', 'explore', 'jd-fix-agent', 'jd-judge-a', 'explore', 'jd-judge-b', 'review-refuter']),
    ['review-refuter', 'review-validator', 'jd-judge-a', 'jd-judge-b', 'jd-fix-agent', 'explore', 'Worker']);
});

test('all agents share a value or read mixed', () => {
  const all = [ORCHESTRATOR, 'a', 'b'];
  const draft = { [ORCHESTRATOR]: route(OPUS, 'high'), a: route(OPUS, 'high'), b: route(OPUS, 'low') };
  assert.equal(rules.sharedModel(draft, all), OPUS);
  assert.equal(rules.sharedThinking(draft, all), rules.MIXED);
  draft[ORCHESTRATOR] = route(ASTRA, 'high');
  assert.equal(rules.sharedModel(draft, all), rules.MIXED);
  assert.equal(rules.sharedModel(draft, ['a', 'gone']), rules.MIXED);
  assert.equal(rules.sharedModel({}, all), null);
  // An orchestrator left untouched follows its model's effort.
  assert.equal(rules.sharedThinking({ a: route('', 'high'), b: route('', 'high') }, all), 'high');
});

test('a job shows what most of its agents have and how many differ', () => {
  const agents = ['a', 'b', 'c'];
  // No tier and the standard one are the same speed.
  assert.deepEqual(rules.jobRoute({ a: route(OPUS, 'high'), b: route(OPUS, 'high', 'standard'), c: route(OPUS, 'high') }, agents), { entry: route(OPUS, 'high'), differ: 0 });
  assert.deepEqual(rules.jobRoute({ a: route(ASTRA, 'high'), b: route(OPUS, 'high'), c: route(OPUS, 'high') }, agents), { entry: route(OPUS, 'high'), differ: 1 });
  // On a tie the first agent's; effort and Fast count too.
  assert.deepEqual(rules.jobRoute({ a: route(ASTRA, 'high', 'fast'), b: route(ASTRA, 'high'), c: route(ASTRA, 'low', 'fast') }, agents), { entry: route(ASTRA, 'high', 'fast'), differ: 2 });
});

test('a model for all keeps the efforts it supports, clears Fast and touches no agent unknown here', () => {
  const all = [ORCHESTRATOR, 'a', 'b', 'new'];
  const before = { [ORCHESTRATOR]: route(ASTRA, 'high', 'fast'), a: route(OPUS, 'low'), b: {}, 'not-here': route(ASTRA, 'low', 'fast') };
  const draft = rules.setModel(before, all, OPUS, levels);
  assert.deepEqual(draft, { [ORCHESTRATOR]: route(OPUS, 'high'), a: route(OPUS, 'low'), b: route(OPUS), 'not-here': route(ASTRA, 'low', 'fast'), new: route(OPUS) });
  assert.deepEqual(before[ORCHESTRATOR], route(ASTRA, 'high', 'fast'), 'the saved version is left alone');
  const plain = rules.setModel(draft, all, LOCAL, levels);
  assert.deepEqual([plain[ORCHESTRATOR], plain.b], [route(LOCAL, 'off'), route(LOCAL)]);
  assert.deepEqual(rules.setModel({ a: route(ASTRA, 'high', 'fast') }, ['a'], ASTRA, levels), { a: route(ASTRA, 'high', 'fast') });
});

test('inheriting for all leaves the orchestrator with no route', () => {
  const draft = { [ORCHESTRATOR]: route(OPUS, 'high'), a: route(ASTRA, 'high', 'fast'), b: route(ASTRA, '', 'fast') };
  assert.deepEqual(rules.setModel(draft, [ORCHESTRATOR, 'a', 'b'], null, levels), { a: route('', 'high'), b: {} });
});

test('an effort for all keeps each model', () => {
  const all = [ORCHESTRATOR, 'a', 'b'];
  const draft = rules.setThinking({ [ORCHESTRATOR]: route(ASTRA, 'low', 'fast'), a: route(LOCAL) }, all, 'max', levels);
  assert.deepEqual(draft, { [ORCHESTRATOR]: route(ASTRA, 'max', 'fast'), a: route(LOCAL, 'off'), b: route('', 'max') });
  assert.deepEqual(rules.setThinking({}, [ORCHESTRATOR], 'low', levels), {});
  const inherited = rules.setThinking(draft, all, null, levels);
  assert.deepEqual([inherited.a, inherited.b], [route(LOCAL), {}]);
});

test('Fast for all sets only the routes that offer it', () => {
  const all = [ORCHESTRATOR, 'a', 'b'];
  const saved = { [ORCHESTRATOR]: route(ASTRA, 'high'), a: route(OPUS, 'high'), b: route(ASTRA, 'low', 'fast') };
  assert.equal(rules.fastState(saved, all, offers), false);
  const on = rules.setFast(saved, saved, all, true, offers);
  assert.equal(rules.fastState(on, all, offers), true);
  assert.deepEqual([on.a, on[ORCHESTRATOR]], [saved.a, route(ASTRA, 'high', 'fast')]);
  const off = rules.setFast(on, saved, all, false, offers);
  assert.deepEqual([off[ORCHESTRATOR], off.b], [saved[ORCHESTRATOR], route(ASTRA, 'low', 'standard')]);
  assert.equal(rules.fastState(off, ['a', 'gone'], offers), null);
});

// What `get_available_models` answers of each, as Pi's catalog has it.
const catalog = [
  { provider: 'openai', id: 'gpt-6.3-astra', api: 'openai-responses', reasoning: true, thinkingLevelMap: { off: null, xhigh: 'xhigh' } },
  { provider: 'openai-codex', id: 'gpt-6.2-sol', api: 'openai-codex-responses', reasoning: true },
  { provider: 'openrouter', id: 'gpt-6.3-astra', api: 'openai-completions', reasoning: true },
  { provider: 'openai', id: 'gpt-4o', api: 'openai-responses', reasoning: false },
];

test('a model’s levels are the ones Pi says it takes; one unknown here takes any', () => {
  assert.deepEqual(rules.supportedLevels(catalog, 'openai/gpt-6.3-astra'), ['minimal', 'low', 'medium', 'high', 'xhigh']);
  assert.deepEqual(rules.supportedLevels(catalog, 'openai-codex/gpt-6.2-sol'), ['off', 'minimal', 'low', 'medium', 'high']);
  assert.deepEqual(rules.supportedLevels(catalog, 'openai/gpt-4o'), ['off']);
  assert.equal(rules.supportedLevels(catalog, 'local/x'), null);
  assert.equal(rules.supportedLevels(catalog, null), null);
  assert.deepEqual([rules.clampLevel('high', ['off']), rules.clampLevel('minimal', ['off', 'low', 'high'])], ['off', 'low']);
});

test('the efforts offered are the ones all the models take; of a model of Claude or Antigravity unknown here, only the saved one', () => {
  const [sonnet, carbon, newClaude, newGemini] = ['claude-code/sonnet', 'antigravity/carbon', 'claude-code/next', 'antigravity/next'];
  const known = { [sonnet]: ['low', 'medium', 'high', 'max'], [carbon]: ['low', 'medium', 'high'], [ASTRA]: ['xhigh'], [LOCAL]: ['off'] };
  const takes = (model) => known[model] ?? null;
  const offered = (...routes) => {
    const config = Object.fromEntries(routes.map((one, at) => [`a${at}`, one]));
    return rules.offeredLevels(config, config, Object.keys(config), takes);
  };
  const upToHigh = ['low', 'medium', 'high'];
  assert.deepEqual(offered(route(sonnet)), known[sonnet]);
  assert.deepEqual(offered(route(sonnet), route(carbon)), upToHigh);
  assert.deepEqual(offered(route(sonnet), route(ASTRA)), []);
  assert.deepEqual(offered(route(carbon), route(OPUS), {}), upToHigh, 'any, or an inherited model, limits nothing');
  assert.deepEqual(offered(route(carbon), route(LOCAL)), upToHigh, 'nor one with no efforts');
  assert.deepEqual(offered(route(LOCAL), route(LOCAL)), ['off']);
  for (const model of [newClaude, newGemini]) {
    assert.deepEqual(offered(route(model)), [], model);
    assert.deepEqual(offered(route(model, 'high')), ['high'], model);
    assert.deepEqual(offered(route(model, 'off'), route(sonnet)), [], model);
  }
  assert.deepEqual(offered(route(OPUS, 'high')), rules.THINKING_LEVELS);
  // Set to inherit and not saved yet, the one it had is there to go back to.
  const saved = { a: route(newClaude, 'high') };
  assert.deepEqual(rules.offeredLevels({ a: route(newClaude) }, saved, ['a'], takes), ['high']);
  assert.deepEqual(rules.offeredLevels({ a: route(newGemini) }, saved, ['a'], takes), []);
});

test('Fast is offered by Gentle Shell’s list of models, served by OpenAI', () => {
  assert.deepEqual(['openai/gpt-6.3-astra', 'openai-codex/gpt-6.2-sol', 'openrouter/gpt-6.3-astra', 'openai/gpt-4o', 'local/x'].map((model) => rules.offersFast(catalog, model)),
    [true, true, false, false, false]);
});

const definition = (config, orchestratorMode = 'organic', controlledEngineering = false) => ({ config, orchestratorMode, controlledEngineering });

test('the store is read as saved: each profile’s routing whole, its options with their defaults', () => {
  const config = { [ORCHESTRATOR]: route(OPUS, 'high'), a: { ...route(ASTRA), later: { kept: true } } };
  const store = rules.readProfiles({ status: 'ok', value: { active: 'team', profiles: { team: config, solo: {} }, workflow: { team: { orchestratorMode: 'full-delegation', controlledEngineering: true } } } });
  assert.deepEqual([store.active, store.profiles.map(([name]) => name)], ['team', ['team', 'solo']]);
  assert.deepEqual(store.saved('team'), definition(config, 'full-delegation', true));
  assert.deepEqual(store.saved('solo'), definition({}));
  assert.equal(store.saved('gone'), null);
  assert.deepEqual(rules.readProfiles({ status: 'missing' }).profiles, []);
});

test('the changes are counted by agent and field, and what the phone doesn’t know is kept', () => {
  const saved = definition({ a: { ...route(ASTRA, 'high', 'fast'), later: 1 }, b: route(OPUS), 'not-here': { model: 'x/y', later: 2 } });
  assert.equal(rules.changeCount(saved, saved), 0);
  const config = rules.setModel(saved.config, ['a', 'b'], OPUS, levels);
  const draft = { config, orchestratorMode: 'full-delegation', controlledEngineering: true };
  assert.equal(rules.changeCount(saved, draft), 4, 'a’s model and speed, the mode and Controlled Engineering');
  assert.deepEqual(config, { a: { ...route(OPUS, 'high'), later: 1 }, b: route(OPUS), 'not-here': { model: 'x/y', later: 2 } });
  assert.deepEqual(rules.setModel({ a: { ...route(ASTRA), later: 1 } }, ['a'], null, levels), { a: { later: 1 } });
});

test('edits go on top of a version saved elsewhere, and undo nothing of it', () => {
  const base = definition({ a: route(OPUS, 'high'), b: route(OPUS), c: route(OPUS), [ORCHESTRATOR]: route(OPUS) });
  const draft = definition({ a: route(ASTRA, 'high'), b: route(OPUS), c: route(OPUS) }, 'full-delegation');
  const latest = definition({ a: { ...route(OPUS, 'low'), later: 1 }, b: route(LOCAL), d: route(LOCAL), [ORCHESTRATOR]: route(LOCAL) }, 'organic', true);
  const next = rules.rebase(base, draft, latest);
  assert.deepEqual(next, definition({ a: { ...route(ASTRA, 'high'), later: 1 }, b: route(LOCAL), d: route(LOCAL) }, 'full-delegation', true));
  // One that has the same edits already leaves nothing to save.
  assert.equal(rules.changeCount(draft, rules.rebase(base, draft, draft)), 0);
});

test('the models of Claude go to every agent, and those of Antigravity to all but the reviews', () => {
  const all = [ORCHESTRATOR, 'a', 'review-risk', 'review-refuter'];
  const before = { [ORCHESTRATOR]: route(ASTRA, 'high'), 'review-risk': route(OPUS, 'low') };
  const claude = 'claude-code/opus';
  const everywhere = rules.setModel(before, all, claude, levels);
  assert.deepEqual(everywhere, { [ORCHESTRATOR]: route(claude, 'high'), a: route(claude), 'review-risk': route(claude, 'low'), 'review-refuter': route(claude) });
  assert.equal(rules.sharedModel(everywhere, all), claude);
  const mine = 'antigravity/gemini';
  const draft = rules.setModel(before, all, mine, levels);
  assert.deepEqual(draft, { [ORCHESTRATOR]: route(mine, 'high'), a: route(mine), 'review-risk': route(OPUS, 'low') });
  assert.equal(rules.sharedModel(draft, all), mine, 'all that can have it do');
  assert.equal(rules.sharedModel({ ...draft, a: route(ASTRA) }, all), rules.MIXED);
  assert.equal(rules.sharedModel(rules.setModel(draft, all, ASTRA, levels), all), ASTRA);
  for (const [keys, runs] of [[[ORCHESTRATOR], true], [all, true], [['a'], true], [['review-refuter', 'review-risk'], false]]) {
    assert.equal(rules.canTake(keys, mine), runs, keys.join());
    for (const other of [claude, ASTRA]) assert.equal(rules.canTake(keys, other), true, `${other} ${keys.join()}`);
  }
  const saved = { [ORCHESTRATOR]: route(mine), a: route(mine), 'review-risk': route(mine), 'review-refuter': route(claude) };
  assert.deepEqual([all, ['a'], ['review-risk'], ['review-refuter']].map((keys) => rules.hasBrokenReview(saved, keys)), [true, false, true, false]);
  assert.deepEqual([saved, before, {}].map(rules.skipsRdd), [true, false, false]);
});
