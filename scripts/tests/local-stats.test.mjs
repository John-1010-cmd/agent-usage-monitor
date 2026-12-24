import assert from 'node:assert/strict';
import { test } from 'node:test';
import { summarize, speed } from '../../src/features/dashboard/stats-summary.ts';
import { modelName } from '../../src/features/dashboard/token-metrics.ts';
import { clearLocalCache, readCachedOverview, readLocalOverview, readOverviewProgress, validSnapshot } from '../../src/lib/local-stats.ts';

// Two responses from one Codex turn. The faster short burst contributes
// to the average only. No first token here is a client clock.
function report(source = 'codex') {
  const asOfMs = Date.parse('2026-01-02T00:00:02Z');
  const model = 'gpt-6.3-astra';
  const date = '2026-01-02';
  const fields = ['200', '10', '220', '20', '420'].map(sum => ({ n: 2, sum }));
  const group = { date, model, records: 2, fields, timed: 0, generationMs: null, timedOutput: null,
    firstCount: 0, firstMs: null, peakTenths: null };
  const events = [120, 100].map((n, i) => ({
    atMs: asOfMs - i * 1000, model, generationMs: null, firstMs: null,
    values: ['100', '5', String(n), '10', String(n + 100)],
  }));
  if (source === 'codex') {
    group.estimate = { timed: 2, tokens: '220', ms: '1300', peakTenths: '1000' };
    events[0].estimate = { ms: '1200', speedTenths: '1000' };
    events[1].estimate = { ms: '100', speedTenths: '10000' };
    for (const event of events) event.multiResponseTurn = true;
  }
  return {
    source, asOfMs, fields, days: [{ date, output: fields[2] }],
    coverage: { candidates: 1, read: 1, held: 0, tooLarge: 0, changed: 0, skipped: 0,
      mismatch: 0, missing: 0, problems: 0, lines: 2, invalid: 0, partial: 0, primary: 2,
      unique: 2, repeated: 0, conflicts: 0, unkeyed: 0, secondary: 0, counters: 0, roleRows: 0,
      unknownSource: 0, responseRows: 0, modelRows: 0 },
    history: { bytes: '1234', archiveFiles: 0, agentFiles: 0, forkFiles: 0, agentKeys: 0,
      forkKeys: 0, inherited: 0, oversizeLines: 0, scanned: 1, heldRows: 0, withUsage: 2,
      nativeKeys: 0, breakdown: [group], events },
  };
}

test('Antigravity 原生 Helium 可按准确型号筛选与估价，同用量的未知模型独立保留', () => {
  const model = 'gemini-4-helium';
  const r = report('antigravity_app');
  const values = ['100000', '200000', '10000', null, null];
  const fields = n => values.map(v => v === null ? { n: 0, sum: null } : { n, sum: String(n * Number(v)) });
  r.history.nativeKeys = 2;
  r.fields = fields(2);
  r.days[0].output = r.fields[2];
  r.history.events = r.history.events.map((event, i) => ({ ...event, model: i ? null : model, values }));
  r.history.breakdown = r.history.events.map(event => ({
    ...r.history.breakdown[0], model: event.model, fields: fields(1), records: 1,
  }));
  assert.equal(validSnapshot(r, 'antigravity_app'), true);
  const readings = { antigravity_app: { limit: 'all', snapshot: r } };
  const all = summarize(readings, [], { period: 'today' });
  assert.equal(all.combined.total.tokens, 620000n);
  assert.equal(all.combined.priced, 1);
  assert.equal(all.rankings.find(row => row.model === null).cost, null);
  const only = summarize(readings, [], { period: 'today', model });
  assert.equal(only.rankings.length, 1);
  assert.equal(modelName(only.rankings[0].model), 'Gemini Helium');
  assert.equal(only.combined.total.tokens, 310000n);
  assert.equal(only.rankings[0].cost, '$0.24');
});

test('概览和单来源的模型筛选与用量表将 Codex Auto Review 置底，仍可独立筛选并计量', () => {
  for (const review of ['codex-auto-review', 'requested-codex-auto-review']) {
    const r = report();
    const other = 'gpt-6.2-sol';
    r.history.events[0].model = review;
    r.history.events[1].model = other;
    r.history.breakdown = r.history.events.map(({ model, values, estimate }, i) => ({
      ...r.history.breakdown[0], model, records: 1, fields: values.map(sum => ({ n: 1, sum })),
      estimate: { timed: 1, tokens: values[2], ms: estimate.ms, peakTenths: i ? null : estimate.speedTenths },
    }));
    assert.equal(validSnapshot(r, 'codex'), true);
    const readings = { codex: { limit: 'all', snapshot: r },
      antigravity_app: { limit: 'all', snapshot: report('antigravity_app') } };
    const all = summarize(readings, [], { period: 'today' });
    assert.deepEqual([...all.modelOptions], [other, 'gpt-6.3-astra', review]);
    assert.deepEqual(all.rankings.map(row => row.model), ['gpt-6.3-astra', other, review]);
    assert.equal(all.combined.total.tokens, 840n);
    const codex = summarize(readings, [], { period: 'today', client: 'codex' });
    assert.deepEqual([...codex.modelOptions], [other, review]);
    assert.deepEqual(codex.rankings.map(row => row.model), [other, review]);
    assert.equal(summarize(readings, [], { period: 'today', model: review }).combined.total.tokens, 220n);
  }
});

test('Codex 响应估算独立对账，短流计入均速，历史汇总可超出明细窗口', () => {
  const r = report();
  assert.equal(validSnapshot(r, 'codex'), true);
  const group = r.history.breakdown[0];
  const first = r.history.events[0];
  delete first.multiResponseTurn;
  first.content = { tokens: '70', ms: '2000' };
  group.content = { ...first.content, timed: 1, aggregateOnly: 0, peakTenths: '350' };
  assert.equal(validSnapshot(r, 'codex'), true);
  r.history.events.shift();
  assert.equal(validSnapshot(r, 'codex'), true);
  group.estimate.peakTenths = '999';
  assert.equal(validSnapshot(r, 'codex'), false);
});

test('响应估算需至少 100 毫秒，峰值同时要求 1 秒与 100 个输出 Token', () => {
  for (const [output, ms, peakTenths, expected] of [
    [120, 99, null, false], [120, 100, null, true], [120, 999, '1201', false],
    [120, 1000, null, false], [120, 1000, '1200', true], [120, 1001, '1199', true],
    [99, 1000, null, true], [99, 1000, '990', false], [100, 1000, '1000', true],
    [1, 30000, null, true], [100, 0, null, false],
  ]) {
    const r = report();
    delete r.history.events[1].estimate;
    const group = r.history.breakdown[0];
    const first = r.history.events[0];
    first.values[2] = String(output);
    first.values[4] = String(output + 100);
    r.fields[2].sum = String(output + 100);
    r.fields[4].sum = String(output + 300);
    group.estimate = { timed: 1, tokens: String(output), ms: String(ms), peakTenths };
    first.estimate = { ms: String(ms), speedTenths: String(Math.round(output * 10000 / (ms || 1))) };
    assert.equal(validSnapshot(r, 'codex'), expected, [output, ms, peakTenths].join('/'));
  }
});

test('响应估算与正文分开汇总，小时、日和多日趋势按已估价的记录精确相加', () => {
  const r = report();
  const b = r.history.breakdown[0];
  b.content = { timed: 1, aggregateOnly: 1, tokens: '70', ms: '2000', peakTenths: '350' };
  b.parts = [{hour: 8, long: false, records: 2, values: b.fields.map(f => f.sum)}];
  b.skippedTiming = 0;
  assert.equal(validSnapshot(r, 'codex'), true);
  const priced = { ...b, date: '2026-01-01' };
  const unpriced = { ...b, model: 'unknown' };
  const unmetered = { ...b, model: 'partial', parts: [{...b.parts[0], values: ['200', '10', '220', '20', null]}] };
  r.history.breakdown.push(priced, unpriced, unmetered);
  const readings = { codex: { limit: 'all', snapshot: r } };
  const result = summarize(readings, [], {period: 'custom', start: '2026-01-01', end: '2026-02-15'});
  const { combined, hours, daily, bars } = result;
  assert.equal(speed(combined), '—');
  assert.equal(speed(combined.estimate), '169.2');
  assert.equal(combined.estimate.peak, 1000n);
  assert.equal(speed(combined.content), '35.0');
  assert.equal(combined.firstCount, 0);
  assert.equal(combined.priced, 4);
  assert.ok(combined.costSum > 0n);
  const expected = {n: 6, tokens: 1260n, priced: 4, cost: combined.costSum};
  assert.deepEqual(hours[8].total, expected);
  assert.deepEqual(hours[8].codex, expected);
  assert.deepEqual(daily[1].values.codex, {n: 4, tokens: 840n, priced: 2, cost: combined.costSum / 2n});
  assert.deepEqual(bars[0].values.total, expected);
  assert.deepEqual(bars[1].values.total, {n: 0, tokens: 0n, priced: 0, cost: 0n});
});

test('拒绝未脱敏字段、跨来源响应估算、矛盾的速度与汇总', () => {
  for (const patch of [{ timed: 0 }, { timed: 3 }, { tokens: '219' }, { tokens: '221' },
    { ms: '1299' }, { ms: '1301' }, { firstMs: '301' }, { firstMs: null }, { peakTenths: null },
    { peakTenths: '1001' }, { peakTenths: '999' }, { response_id: 'private' }]) {
    const r = report();
    Object.assign(r.history.breakdown[0].estimate, patch);
    assert.equal(validSnapshot(r, 'codex'), false);
  }
  for (const patch of [{ ms: '1201' }, { ms: '0' }, { ms: '1.2' }, { ms: 1200 },
    { speedTenths: '0999' }, { speedTenths: '999' }, { speedTenths: '1001' }, { firstMs: '1' }, { key: 'private' }]) {
    const r = report();
    Object.assign(r.history.events[0].estimate, patch);
    assert.equal(validSnapshot(r, 'codex'), false);
  }
  const orphan = report();
  delete orphan.history.breakdown[0].estimate;
  assert.equal(validSnapshot(orphan, 'codex'), false);
  const missing = report();
  delete missing.history.events[0].estimate;
  assert.equal(validSnapshot(missing, 'codex'), false);
  for (const client of ['kimi', 'antigravity_app']) {
    const other = report(client);
    assert.equal(validSnapshot(other, client), true);
    other.history.breakdown[0].estimate = report().history.breakdown[0].estimate;
    assert.equal(validSnapshot(other, client), false);
  }
});

test('批量读取核对三来源标识，单项失败隔离，菜单票据和清空使用限定的 IPC', async t => {
  t.after(() => { delete globalThis.window; });
  const calls = [];
  const empty = { codex: null, antigravity_app: null, kimi: null };
  const replies = { codex: report(), antigravity_app: null, kimi: report('kimi') };
  globalThis.window = { __TAURI__: { core: { invoke: async (command, args) => {
    calls.push({ command, ...args });
    if (args.request.query === 'localClear') throw new Error('private');
    return replies;
  } } } };
  assert.deepEqual(await readLocalOverview(1), replies);
  replies.codex.history.events[0].estimate.path = 'private';
  assert.deepEqual(await readLocalOverview(2, 42), { ...empty, kimi: replies.kimi });
  assert.equal(await clearLocalCache(), false);
  assert.deepEqual(calls, [
    { command: 'read_dashboard', request: { query: 'localOverview', id: 1 } },
    { command: 'read_dashboard', request: { query: 'localOverview', id: 2, menuTicket: 42 } },
    { command: 'read_dashboard', request: { query: 'localClear' } },
  ]);
  replies.codex = report('kimi');
  assert.deepEqual(await readLocalOverview(3), { ...empty, kimi: replies.kimi });
  replies.antigravity_ide = null;
  assert.deepEqual(await readLocalOverview(4), empty);
  delete replies.antigravity_ide;
  delete replies.codex;
  assert.deepEqual(await readLocalOverview(5), empty);
});

test('启动预览和分批快照共用严格校验，清空需收到明确的成功确认', async t => {
  t.after(() => { delete globalThis.window; });
  const calls = [];
  const empty = { codex: null, antigravity_app: null, kimi: null };
  let reply = { ...empty, codex: report(), kimi: report('kimi') };
  globalThis.window = { __TAURI__: { core: { invoke: async (command, { request }) => {
    assert.equal(command, 'read_dashboard');
    calls.push(request);
    return reply;
  } } } };
  reply.codex.history.events[0].path = 'private';
  assert.deepEqual(await readCachedOverview(), { ...empty, kimi: reply.kimi });
  reply = { ...empty, codex: report('kimi'), kimi: report('kimi') };
  assert.deepEqual(await readOverviewProgress(7), { ...empty, kimi: reply.kimi });
  assert.deepEqual(calls, [{ query: 'localCached' }, { query: 'localProgress', id: 7 }]);
  reply = { ...reply, extra: 'private' };
  assert.deepEqual(await readCachedOverview(), empty);
  assert.deepEqual(await readOverviewProgress(8), empty);
  for (reply of [false, 'true', null, undefined, true]) assert.equal(await clearLocalCache(), reply === true);
});
