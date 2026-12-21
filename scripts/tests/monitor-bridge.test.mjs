import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readFileSync } from 'node:fs';
import { readCollection, readHistory, readLive } from '../../src/lib/monitor.ts';

const cases = JSON.parse(readFileSync(new URL('../../src-tauri/tests/fixtures/alpha/bridge.json', import.meta.url), 'utf8'));
const scope = cases.ready.history.snapshot.scope;

test('历史和进度只接受独立的 App 与 IDE 来源，不能混用 CLI 或模糊别名', async t => {
  t.after(() => { delete globalThis.window; });
  const base = cases.ready;
  for (const source of ['antigravity_app', 'antigravity_ide', 'antigravity', 'antigravity_cli']) {
    const history = { ...base.history, sources: [source], models: [{ source, name: 'same' }],
      groups: [{ source, rawModel: 'same', metrics: base.history.summary }] };
    const collection = { ...base.collection, sources: [{ ...base.collection.sources[0], source }] };
    globalThis.window = { __TAURI__: { core: { invoke: async (_, { request }) => ({ history, collection })[request.query] } } };
    const expected = ['antigravity_app', 'antigravity_ide'].includes(source);
    assert.equal((await readCollection()).ok, expected);
    assert.equal((await readHistory({ scope, tab: history.tab, page: history.page, snapshot: null })).ok, expected);
  }
});

test('采集暂停信号可省略，只接受显式布尔值', async t => {
  t.after(() => { delete globalThis.window; });
  for (const patch of [{}, { paused: false }, { paused: true }, { paused: 'false' }, { paused: 0 }, { paused: null }]) {
    const response = { ...cases.ready.collection, ...patch };
    globalThis.window = { __TAURI__: { core: { invoke: async () => response } } };
    const valid = !('paused' in patch) || typeof patch.paused === 'boolean';
    assert.deepEqual(await readCollection(), valid
      ? { ok: true, data: response }
      : { ok: false, code: 'ledger_unavailable' });
  }
});

test('独立读取采集、历史与实时，区分无值和无法复现的快照', async t => {
  t.after(() => { delete globalThis.window; });
  for (const [state, replies] of Object.entries(cases)) {
    const calls = [];
    globalThis.window = { __TAURI__: { core: { invoke: async (command, { request }) => {
      calls.push([command, request]);
      if (state === 'failed') throw replies[request.query];
      return replies[request.query];
    } } } };
    const request = { scope, tab: replies.history.tab ?? 'usage', page: 1, snapshot: null };
    const results = [await readCollection(), await readHistory(request), await readLive(scope)];
    assert.deepEqual(calls, [
      ['read_dashboard', { query: 'collection' }],
      ['read_dashboard', { query: 'history', ...request }],
      ['read_dashboard', { query: 'live', scope }],
    ]);
    assert.deepEqual(results, ['collection', 'history', 'live'].map(k => state === 'failed'
      ? { ok: false, code: replies[k] } : { ok: true, data: replies[k] }));
  }
});

test('损坏回包、错页与跨筛选回包不交给看板，错误文本不透传', async t => {
  t.after(() => { delete globalThis.window; });
  const request = {scope, tab: 'models', page: 1, snapshot: null};
  const { history, collection, live } = cases.ready;
  for (const [read, bad] of [
    [() => readHistory(request), {...history, summary: {...history.summary, knownCostUsd: 'SENTINEL'}}],
    [() => readHistory(request), {...history, snapshot: {...history.snapshot, scope: {...scope, source: 'codex'}}}],
    [() => readHistory(request), {...history, page: 2}],
    [() => readHistory(request), {...history, models: [{source: 'kimi', name: '/path/SENTINEL'}]}],
    [() => readHistory(request), {...history, trend: [{startMs: 10, metrics: null}]}],
    [() => readLive(scope), {...live, active: [{...live.active[0], tokS: -1}]}],
    [() => readLive(scope), {...live, active: [{...live.active[0], agentMark: 'private/path'}]}],
    [readCollection, {...collection, sources: [{...collection.sources[0], problem: 'SENTINEL'}]}],
    [readCollection, null],
  ]) {
    globalThis.window = {__TAURI__: {core: {invoke: async () => bad}}};
    assert.deepEqual(await read(), {ok: false, code: 'ledger_unavailable'});
  }
});
