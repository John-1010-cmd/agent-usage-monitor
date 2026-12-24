import assert from 'node:assert/strict';
import { test } from 'node:test';
import { menuTotals } from "../../src/features/dashboard/token-metrics.ts";
import { updateMenu } from '../../src/features/dashboard/local-menu.ts';

function reading(sum, limit = 'all', client = 'codex') {
  const fields = ["0", "0", sum, "0", sum].map(sum => ({ n: sum == null ? 0 : 1, sum }));
  // Kimi's fifth field is cache writes. A reported total belongs to Codex.
  if (client === 'kimi') fields[4] = {n:0,sum:null};
  const b = {date: "2025-01-02", records: 1, model: null, fields};
  return { limit, snapshot: { asOfMs: Date.parse("2025-01-01T16:00:00Z"), coverage: {candidates:1},
    history: { breakdown: [{...b, date:"2025-01-01"}, b] } } };
}

test('仅展示成功全量来源的今日用量，缺报、零、隐藏数量和超大整数分开处理', () => {
  const values = {
    kimi: reading('9007199254740993', 'all', 'kimi'), codex: reading('10'),
    antigravity_app: reading('20', 8), antigravity_ide: reading(null),
  };
  assert.deepEqual(menuTotals(values, [], true), { sources: 2, output: '9007199254741003' });
  assert.deepEqual(menuTotals(values, ['codex'], true), { sources: 1, output: '9007199254740993' });
  assert.deepEqual(menuTotals(values, [], false), { sources: 2, output: null });
  assert.deepEqual(menuTotals({}, [], true), { sources: 0, output: null });
  assert.deepEqual(menuTotals({ kimi: reading('0') }, [], true), { sources: 1, output: '0' });
});

test('菜单只汇总三个在用来源，旧 IDE 记录不改变用量、速度、费用或今日的日期', () => {
  const active = { kimi: reading('583293', 'all', 'kimi'), codex: reading('185907338'), antigravity_app: reading('4948091') };
  const ide = reading('123456789');
  Object.assign(ide.snapshot.history.breakdown[1], {
    model: 'gpt-6.3-astra', timed: 1, timedOutput: '123456789', generationMs: '4000',
  });
  const totals = values => menuTotals(values, [], true, new Map());
  const expected = totals(active);
  assert.equal(expected.sources, 3);
  // The native menu formats the total only after adding exact token counts.
  assert.equal(expected.output, '191438722');
  assert.deepEqual(totals({ ...active, antigravity_ide: ide }), expected);
  ide.snapshot.asOfMs += 86_400_000;
  assert.deepEqual(totals({ ...active, antigravity_ide: ide }), expected);
  assert.deepEqual(totals({ antigravity_ide: ide }), { sources: 0, output: null });
});

test('今日菜单按当日有效计时和准确价格汇总，隐藏时不传附加指标', () => {
  const codex = reading('500');
  Object.assign(codex.snapshot.history.breakdown[1], {model:'gpt-6.3-astra',timed:1,timedOutput:'500',generationMs:'4000'});
  assert.deepEqual(menuTotals({codex}, [], true, new Map()), {sources:1, output:'500',
    detail:{minute:0, records:1, priced:1, timed:1, speed:'1250', cost:'20000000000'}});
  codex.snapshot.history.breakdown[1].content = {tokens:'120',ms:'2000',timed:1,peakTenths:'600'};
  const { detail } = menuTotals({codex}, [], true, new Map());
  assert.deepEqual(detail.content,{timed:1,records:1,speed:'600'});
  assert.equal(detail.speed,'1250');
  assert.deepEqual(menuTotals({codex}, [], false, new Map()), {sources:1, output:null});
});

test('仅本机窗口同步固定字段，重排和拒绝不会让旧统计复活', async t => {
  t.after(() => { delete globalThis.window; });
  const calls = [];
  let allow;
  const blocked = new Promise(resolve => { allow = resolve; });
  globalThis.window = { location: { protocol: 'https:', host: 'localhost' },
    __TAURI__: { core: { invoke: async (command, { request }) => {
      calls.push({ command, ...request });
      if (calls.length === 1) await blocked;
      if (calls.length === 2) throw new Error('menu unavailable');
    } } } };
  await updateMenu(true, 1, '10');
  assert.equal(calls.length, 0);
  window.location.protocol = 'tauri:';
  window.location.host = 'untrusted';
  await updateMenu(false, 2, '24');
  assert.equal(calls.length, 0);
  window.location.host = 'localhost';
  void updateMenu(true, 1, '10');
  void updateMenu(false, 1, '12');
  const cleared = updateMenu(false, 0, null);
  await Promise.resolve();
  assert.equal(calls.length, 1);
  allow();
  await cleared;
  assert.deepEqual(calls, [
    { command: 'read_dashboard', query: 'localMenu', busy: true, sources: 1, output: '10' },
    { command: 'read_dashboard', query: 'localMenu', busy: false, sources: 1, output: '12' },
    { command: 'read_dashboard', query: 'localMenu', busy: false, sources: 0, output: null },
  ]);
});

test('Codex 只合并今日响应估算，与正文和通用速度的分子分母独立', () => {
  const codex = reading('500');
  const [old, today] = codex.snapshot.history.breakdown;
  old.estimate = { timed: 1, tokens: '400', ms: '2000' };
  today.estimate = { timed: 1, tokens: '500', ms: '2000' };
  today.content = { timed: 1, tokens: '120', ms: '2000' };
  codex.snapshot.history.breakdown.push(
    { ...today, content: undefined, estimate: { timed: 1, tokens: '100', ms: '1000' } },
    { ...today, content: undefined, estimate: undefined },
  );
  const kimi = reading('500', 'all', 'kimi');
  Object.assign(kimi.snapshot.history.breakdown[1], {
    timed: 1, timedOutput: '500', generationMs: '4000', estimate: today.estimate,
  });
  const { detail } = menuTotals({ codex, kimi }, [], true, new Map());
  assert.deepEqual(detail.estimate, { timed: 2, records: 3, speed: '2000' });
  assert.deepEqual(detail.content, { timed: 1, records: 3, speed: '600' });
  assert.equal(detail.speed, '1250');
  assert.equal(menuTotals({ codex, kimi }, ['codex'], true, new Map()).detail.estimate, undefined);
  assert.deepEqual(menuTotals({ codex, kimi }, [], false, new Map()), { sources: 2, output: null });
});

test('响应估算菜单仅传汇总速度和覆盖数，隐藏后不传详细指标', async t => {
  t.after(() => { delete globalThis.window; });
  const calls = [];
  globalThis.window = { location: { protocol: 'tauri:', host: 'localhost' },
    __TAURI__: { core: { invoke: async (_command, { request }) => { calls.push(request); } } } };
  const detail = { cost: null, speed: null, priced: 0, timed: 0, records: 3, minute: 123,
    estimate: { speed: '2000', records: 3, timed: 2, firstMs: '987', raw: 'PRIVATE' } };
  await updateMenu(false, 1, '320', detail);
  await updateMenu(false, 1, null, detail);
  assert.deepEqual(calls[0].detail.estimate, { speed: '2000', records: 3, timed: 2 });
  assert.ok(!Object.hasOwn(calls[1], 'detail'));
});
