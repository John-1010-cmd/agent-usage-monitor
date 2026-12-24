import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { test } from 'node:test';
import { act } from 'react';
import ts from 'typescript';

const fixture = JSON.parse(readFileSync('src-tauri/tests/fixtures/alpha/bridge.json', 'utf8'));
const src = new URL('../../src/', import.meta.url).href;
const hooks = registerHooks({
  resolve(name, context, next) {
    if (context.parentURL?.startsWith(src) && name.startsWith('.')) {
      for (const ext of ['.tsx', '.ts']) {
        const url = new URL(name + ext, context.parentURL);
        if (existsSync(url)) return next(url.href, context);
      }
    }
    return next(name, context);
  },
  load(url, context, next) {
    if (!url.startsWith(src)) return next(url, context);
    if (url.endsWith('.css')) return { format: 'module', source: '', shortCircuit: true };
    const source = ts.transpileModule(readFileSync(new URL(url), 'utf8'), {
      fileName: new URL(url).pathname,
      compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX },
    }).outputText;
    return { format: 'module', source, shortCircuit: true };
  },
});
test.after(() => hooks.deregister());

// Small in-memory DOM for react-dom/client, including root event delegation. No layout engine.
class Element {
  children = [];
  attrs = {};
  events = new Map();
  style = {};
  constructor(name, owner, nodeType = 1) {
    this.tagName = this.nodeName = name.toUpperCase();
    this.ownerDocument = owner;
    this.nodeType = nodeType;
  }
  get firstChild() { return this.children[0] ?? null; }
  get lastChild() { return this.children.at(-1) ?? null; }
  get options() { return this.children; }
  getBoundingClientRect() {
    // A 72 pt sticky toolbar followed by filters ending at 128 pt.
    if (this.attrs.id === 'alpha-content') return { bottom: 128 - window.scrollY };
    if (this.tagName === 'HEADER') return { bottom: 72 };
    throw new Error('No layout fixture for ' + this.tagName);
  }
  get textContent() { return this.nodeValue ?? this.children.map(c => c.textContent).join(''); }
  set textContent(value) { this.children = []; if (value) this.appendChild(this.ownerDocument.createTextNode(value)); }
  appendChild(child) { this.insertBefore(child, null); }
  insertBefore(child, next) {
    child.parentNode?.removeChild(child);
    this.children.splice(next ? this.children.indexOf(next) : this.children.length, 0, child);
    child.parentNode = this;
  }
  removeChild(child) { this.children.splice(this.children.indexOf(child), 1); child.parentNode = null; }
  setAttribute(name, value) {
    this.attrs[name] = String(value);
    if (['value', 'type'].includes(name)) this[name] = String(value);
  }
  setAttributeNS(_, name, value) { this.setAttribute(name, value); }
  removeAttribute(name) { delete this.attrs[name]; }
  addEventListener(name, fn) {
    if (!this.events.has(name)) this.events.set(name, new Set());
    this.events.get(name).add(fn);
  }
  removeEventListener(name, fn) { this.events.get(name)?.delete(fn); }
  emit(type, target = this, detail) {
    const event = { type, target, detail, preventDefault() { this.defaultPrevented = true; } };
    for (const fn of [...(this.events.get(type) ?? [])]) fn(event);
  }
  all() { return [this, ...this.children.flatMap(c => c.all())]; }
}

let mounts = 0;
const localCollection = { enabled: false, localStats: true, sources: [], version: '0' };
function localReply(source = 'kimi', output = '0') {
  const shape = source.startsWith('antigravity');
  const measure = { n: 1, sum: output };
  return { source, asOfMs: 1735689600000,
    coverage: { candidates: 4, read: 1, held: 0, tooLarge: 1, changed: 1, skipped: 1, mismatch: 0, missing: 0,
      problems: 0, lines: 3, invalid: 0, partial: 0, primary: shape ? 0 : 2, unique: shape ? 0 : 1,
      repeated: shape ? 0 : 1, conflicts: 0, unkeyed: 0, secondary: 0, counters: 0, roleRows: shape ? 2 : 0,
      unknownSource: shape ? 1 : 0, responseRows: 0, modelRows: 0 },
    fields: shape ? [] : [{ n: 0, sum: null }, { n: 1, sum: '0' }, measure, { n: 0, sum: null }, { n: 0, sum: null }],
    days: shape ? [] : [{ date: '2025-01-01', output: measure }] };
}

function fullReply(source = 'kimi', output = '9007199254740993') {
  const r = localReply(source, output);
  const agentFiles = source === 'codex' ? 10 : 0;
  const forkFiles = source === 'codex' ? 3 : 0;
  const held = 1;
  Object.assign(r.coverage, { candidates: 41 + held, read: 40, lines: 53331, tooLarge: 0, changed: 1, held,
    skipped: 0, invalid: 3, partial: 1 });
  r.history = { archiveFiles: source === 'codex' ? 5 : 0, agentFiles, forkFiles, scanned: r.coverage.candidates, bytes: '9223372036854775807',
    oversizeLines: 2, withUsage: r.coverage.primary, heldRows: 0, nativeKeys: 0,
    agentKeys: source === 'codex' ? 1 : 0, forkKeys: 0, inherited: source === 'codex' ? 1 : 0,
    breakdown: r.coverage.unique ? [group(r)] : [] };
  return r;
}

function group(r) {
  return { date: r.days[0]?.date ?? null, model: null, records: r.coverage.unique,
    fields: structuredClone(r.fields), timed: 0, timedOutput: null, generationMs: null };
}

function assertCompact(container, compact, exact) {
  const amount = container.all().find(el => el.attrs['data-exact'] === exact);
  assert.ok(amount, '应可查看完整数值 ' + exact);
  assert.equal(amount.textContent, compact);
}

test('概览和来源页按万、亿展示 Token，用完整计量计算总和并保留精确值', async t => {
  const r = fullReply('codex');
  r.fields = ['190855429','185907338','583293','0','191438722'].map(sum => ({ n: 1, sum }));
  r.days[0].output = r.fields[2];
  r.history.breakdown = [{ ...group(r), model: 'gpt-6.3-astra' }];
  const { click, get, requests } = await mount(t, { collection: localCollection, localHistory: () => r });
  await click('stats-codex');
  await click('stats-read');
  assertCompact(get('overview-output'), '1.91亿', '191,438,722');
  await click('stats-home');
  assertCompact(get('overview-output'), '1.91亿', '191,438,722');
  assertCompact(get('overview-uncached'), '494.81万', '4,948,091');
  assertCompact(get('overview-cache'), '1.86亿', '185,907,338');
  assertCompact(get('overview-generated'), '58.33万', '583,293');
  assertCompact(get('overview-codex'), '1.91亿', '191,438,722');
  assertCompact(get('overview-models'), '1.91亿', '191,438,722');
  await click('model-0');
  assertCompact(get('overview-models'), '494.81万', '4,948,091');
  assert.equal(requests('localHistory').length, 1);
});

test('流向图合并小额模型后保持总量，缺价与缺缓存均不补零', async t => {
  const r = fullReply('codex');
  const ids = ['gpt-5.4-mini', 'gpt-5.4', 'gpt-5.2', 'gpt-5', 'gpt-5.1', null];
  const n = ids.length;
  Object.assign(r.coverage, { primary: n, unique: n, repeated: 0 });
  r.fields = ['600', null, '210', '0', '810'].map(sum => ({ n: sum === null ? 0 : n, sum }));
  r.days[0].output = r.fields[2];
  r.history.breakdown = ids.map((model, i) => {
    const output = 60 - i * 10;
    const fields = ['100', null, String(output), '0', String(100 + output)].map(sum => ({ n: Number(sum !== null), sum }));
    return { ...group(r), records: 1, fields, model };
  });
  const { click, get, find } = await mount(t, { collection: localCollection, localHistory: () => r });
  await click('stats-codex');
  await click('stats-read');
  assert.equal(get('overview-output').textContent, '810');
  assert.equal(find('token-composition'), undefined);
  assert.equal(find('flow-source-codex'), undefined);
  assert.match(get('usage-flow').textContent, /其余 2 个模型23028.4%/);
  assert.match(get('overview-models').textContent, /未识别模型/);
  assert.equal(find('flow-model-4'), undefined);
  await click('chart-cost');
  assert.equal(find('usage-flow'), undefined);
  assert.match(get('usage-charts').textContent, /暂无可核对的价格.*0 \/ 6 条/);
  await click('chart-tokens');
  assert.equal(get('overview-output').textContent, '810');
});

test('小于一万的量保持原样，临近一亿时舍入进位，刷新后不会残留旧精确值', async t => {
  const r = fullReply('kimi');
  const { click, get } = await mount(t, { collection: localCollection, localHistory: () => structuredClone(r) });
  await click('stats-kimi');
  for (const [exact, display] of [
    ['10,000', '1万'], ['10,049', '1万'], ['10,050', '1.01万'], ['99,999,949', '9,999.99万'],
    ['99,999,950', '1亿'], ['100,000,000', '1亿'], ['9,999', '9,999'], ['0', '0'],
  ]) {
    r.days[0].output = r.fields[2] = { n: 1, sum: exact.replaceAll(',', '') };
    r.history.breakdown = [group(r)];
    await click('stats-read');
    const generated = get('overview-generated');
    assert.equal(generated.textContent, display);
    if (display !== exact) assertCompact(generated, display, exact);
    else assert.ok(generated.all().every(el => !('data-exact' in el.attrs)));
  }
});

test('GPT 按每次输入分档，流向、小时图与模型费用一致，无生成计时不补零', async t => {
  const r = fullReply('codex');
  const model = 'gpt-6.3-astra';
  const parts = [
    { hour: 0, long: false, records: 2, values: ['400000','0','1000','0','401000'] },
    { hour: 23, long: true, records: 1, values: ['300000','0','2000','0','302000'] },
  ];
  r.fields = ['700000','0','3000','0','703000'].map(sum => ({ n: 3, sum }));
  Object.assign(r.coverage, { primary: 3, unique: 3, repeated: 0 });
  r.days[0].output = r.fields[2];
  r.history.breakdown = [{ ...group(r), model, firstCount: 0, firstMs: null, peakTenths: null, parts, skippedTiming: 0 }];
  r.history.errors = [{ date: '2025-01-01', model, records: 2, kind: 'quota' }];
  const { click, get } = await mount(t, { collection: localCollection, localHistory: () => r });
  await click('stats-codex');
  await click('stats-read');
  assert.equal(get('overview-cost').textContent, '$8.16');
  assert.equal(get('overview-speed').textContent, '—');
  assert.match(get('overview-models').textContent, /gpt-6\.3-astra.*\$8\.16.*缺生成计时/);
  assert.equal(get('chart-flow').attrs['aria-pressed'], 'true');
  assert.equal(get('usage-charts').all().some(el => el.attrs.id === 'chart-heat'), false);
  assert.match(get('usage-flow').textContent, /本机汇总.*统计来源.*模型/);
  assert.equal(get('token-composition').children.length, 2);
  await click('chart-trend');
  assert.match(get('overview-hourly').textContent, /峰值 00 时 · 40\.1万 Token/);
  assert.doesNotMatch(get('overview-hourly').textContent, /逐时明细|热图/);
  assert.ok(get('overview-hourly').all().some(el => el.attrs['aria-label']?.includes('23 时 · 302,000 Token')));
  assert.ok(get('overview-hourly').all().some(el => el.attrs['aria-label']?.includes('00 时 · 401,000 Token')));
  assert.match(get('overview-errors').textContent, /已核对 2 条.*额度耗尽2/);
  await click('chart-cost');
  assert.match(get('overview-hourly').textContent, /峰值 23 时 · \$/);
  assert.equal(get('overview-hourly').all().filter(el => el.tagName === 'LI').length, 24);
  await click('chart-flow');
  assert.match(get('usage-flow').textContent, /Codex\$8\.16.*gpt-6\.3-astra\$8\.16/);
  await click('chart-tokens');
  assert.match(get('usage-flow').textContent, /70\.3万/);
  assert.equal(get('overview-cost').textContent, '$8.16');
  const { validSnapshot } = await import('../../src/lib/local-stats.ts');
  for (const malformed of [{hour:24}, {long:true}, {records:3}, {values:['400001','0','1000','0','401000']}]) {
    const invalid = structuredClone(r);
    Object.assign(invalid.history.breakdown[0].parts[0], malformed);
    assert.equal(validSnapshot(invalid, 'codex', 'all'), false);
  }
  r.history.errors[0].detail = 'PRIVATE';
  assert.equal(validSnapshot(r, 'codex', 'all'), false);
});

test('正文用消息自身 Token 作分子，响应和正文同时可用时独立统计，并核对明细', async t => {
  const r = fullReply('codex');
  const values = ['300', '0', '600', '400', '900'];
  r.fields = values.map(sum => ({n:1,sum}));
  r.days[0].output = r.fields[2];
  const model = 'gpt-6.3-astra';
  const content = {tokens:'120',ms:'2000'};
  const b = {...group(r),model,content:{...content,timed:1,aggregateOnly:0,peakTenths:'600'},firstCount:0,firstMs:null,peakTenths:null};
  const event = {atMs:r.asOfMs,model,values,generationMs:null,firstMs:null,content};
  Object.assign(r.history,{breakdown:[b], events:[event]});
  const { get, click } = await mount(t,{collection:localCollection,localHistory:()=>structuredClone(r)});
  await click('stats-codex');
  await click('stats-read');
  assert.equal(get('overview-speed').textContent,'60.0 tok/s');
  assert.match(get('overview-models').textContent,/60\.0 tok\/s计时 1\/1.*60\.0 tok\/s正文计时/);
  assert.match(get('event-coverage').textContent, /匹配 1 条 · 可测速 1 条 · 有首字计时 0 条/);
  assert.ok(get('event-codex-note'));
  assert.equal(get('overview-generated').textContent,'600');
  Object.assign(b,{timed:1,timedOutput:'600',generationMs:'4000',peakTenths:'1500'});
  event.generationMs='4000';
  await click('stats-read');
  assert.equal(get('overview-speed').textContent,'150.0 tok/s');
  assert.match(get('overview-models').textContent,/150\.0 tok\/s计时 1\/1.*150\.0 tok\/s响应计时/);
  assert.match(get('event-coverage').textContent, /可测速 1 条/);
  assert.equal(get('overview-results').all().some(el => el.attrs.id === 'overview-content'), false);
  await click('model-0');
  assert.match(get('overview-models').textContent,/正文计时 1 条.*均速 60\.0 tok\/s/);
  const {validSnapshot} = await import('../../src/lib/local-stats.ts');
  const aggregate = structuredClone(r);
  aggregate.history.breakdown[0].content.aggregateOnly = 1;
  assert.equal(validSnapshot(aggregate,'codex','all'),false);
  delete aggregate.history.events[0].content;
  assert.equal(validSnapshot(aggregate,'codex','all'),true);
  for (const n of [0,-1,2,1.5]) {
    aggregate.history.breakdown[0].content.aggregateOnly = n;
    assert.equal(validSnapshot(aggregate,'codex','all'),false);
  }
  for (const change of [{ms:'2001'},{ms:'999'},{tokens:'201'},{tokens:'119'},{path:'PRIVATE'}]) {
    const invalid = structuredClone(r);
    Object.assign(invalid.history.events[0].content,change);
    assert.equal(validSnapshot(invalid,'codex','all'),false);
  }
});

test('请求明细区分正文、逐响应、仅有首字和无计时，筛选不修改概览', async t => {
  const r = fullReply('codex');
  const model = 'gpt-6.3-astra';
  const values = ['300', '0', '600', '400', '900'];
  r.fields = values.map(v => ({n: 4, sum: String(Number(v) * 4)}));
  r.days[0].output = r.fields[2];
  Object.assign(r.coverage, { primary: 4, unique: 4, repeated: 0 });
  const content = {tokens: '120', ms: '2000'};
  const base = {model, values, generationMs: null, firstMs: null};
  r.history.events = [{content}, {generationMs: '4000', firstMs: '700'}, {firstMs: '200'}, {}]
    .map((fields, i) => ({...base, ...fields, atMs: r.asOfMs - i * 1000}));
  r.history.breakdown = [{...group(r), model, firstCount: 2, firstMs: '900',
    timed: 1, timedOutput: '600', generationMs: '4000', peakTenths: '1500',
    content: {...content, timed: 1, aggregateOnly: 0, peakTenths: '600'}}];
  const { get, root, click, change, requests } = await mount(t, {collection:localCollection, localHistory:()=>r});
  await click('stats-codex');
  await click('stats-read');
  const table = () => root.all().find(e => e.attrs['aria-label'] === '请求计量明细').textContent;
  assert.match(get('event-coverage').textContent, /匹配 4 条 · 可测速 2 条 · 有首字计时 2 条/);
  assert.doesNotMatch(get('event-coverage').textContent, /引擎计时/);
  assert.ok(!get('event-timing').options.some(o => o.value === 'engine'));
  assert.doesNotMatch(get('event-codex-note').textContent, /接入|终端|统计设置/);
  assert.match(table(), /60\.0 tok\/s正文计时.*150\.0 tok\/s首字 0\.70 s.*未测速首字 0\.20 s.*缺单次计时/);
  await change('event-timing','speed');
  assert.match(get('event-title').textContent, /2 条/);
  assert.doesNotMatch(table(), /首字 0\.20 s|缺单次计时/);
  await change('event-timing','first');
  assert.match(table(), /首字 0\.70 s.*首字 0\.20 s/);
  assert.doesNotMatch(table(), /正文计时/);
  await change('event-timing','none');
  assert.match(get('event-title').textContent, /1 条/);
  assert.match(table(), /缺单次计时/);
  assert.doesNotMatch(table(), /首字 —|tok\/s/);
  assert.equal(get('overview-output').textContent, '3,600');
  assert.equal(requests('localHistory').length, 1);
});

test('Codex 同轮多响应标明计时范围，汇总样本不会算成可测速请求', async t => {
  const r = fullReply('codex');
  const model = 'gpt-6.3-astra';
  const values = ['300', '0', '600', '400', '900'];
  r.fields = values.map(v => ({n: 2, sum: String(Number(v) * 2)}));
  r.days[0].output = r.fields[2];
  Object.assign(r.coverage, { primary: 2, unique: 2, repeated: 0 });
  r.history.events = ['350', null].map((firstMs, i) => ({
    model, values, atMs: r.asOfMs - i * 1000, generationMs: null, firstMs, multiResponseTurn: true,
  }));
  r.history.breakdown = [{...group(r), model, firstCount: 1, firstMs: '350', peakTenths: null,
    content: {tokens:'120',ms:'2000',timed: 1, aggregateOnly: 1, peakTenths: '600'}}];
  const { get, root, click, change } = await mount(t, {collection:localCollection, localHistory:()=>r});
  await click('stats-codex');
  await click('stats-read');
  assert.equal(get('overview-speed').textContent, '60.0 tok/s');
  await click('model-0');
  assert.match(get('overview-models').textContent, /正文计时 1 条.*其中 1 条仅计入汇总/);
  assert.match(get('event-coverage').textContent, /匹配 2 条 · 可测速 0 条 · 有首字计时 1 条/);
  const table = () => root.all().find(e => e.attrs['aria-label'] === '请求计量明细').textContent;
  assert.match(table(), /同轮多响应首字 0\.35 s.*同轮多响应/);
  assert.doesNotMatch(table(), /tok\/s/);
  await change('event-timing', 'none');
  assert.match(get('event-title').textContent, /1 条/);
  assert.doesNotMatch(table(), /首字 0\.35 s/);
  await change('event-timing', 'speed');
  assert.match(get('event-title').textContent, /0 条/);
  const { validSnapshot } = await import('../../src/lib/local-stats.ts');
  for (const bad of [false, 'true', 1, null]) {
    const invalid = structuredClone(r);
    invalid.history.events[0].multiResponseTurn = bad;
    assert.equal(validSnapshot(invalid, 'codex'), false);
  }
});

test('首次打开概览只批量读取一次，精确汇总输出，失败来源的历史不重复计入', async t => {
  let failCodex = false;
  const { calls, click, change, requests, find, get } = await mount(t, {
    collection: localCollection,
    localHistory: ({ source }) => {
      if (failCodex && source === 'codex') throw new Error('PRIVATE');
      return fullReply(source);
    },
  }, { setItem() { assert.fail('不得持久化概览'); } });
  assert.ok(get('stats-overview'));
  assert.deepEqual(calls.map(req => req.query), ['collection', 'localOverview']);
  assert.equal(get('overview-results').attrs['data-sources'], '3');
  assert.equal(get('settings-refresh').checked, true);
  assert.deepEqual(requests('localOverview'), [{ command: 'read_dashboard', query: 'localOverview', id: 1 }]);
  assert.equal(requests('localHistory').length, 0);
  assertCompact(get('overview-generated'), '180,143,985.09亿', '18,014,398,509,481,986');
  assert.match(get('overview-models').textContent, /未识别模型/);
  assert.doesNotMatch(get('overview-results').textContent, /总量覆盖|统计口径|计时显示有效条数|查看计时与费用说明/);
  assert.match(get('overview-omitted').textContent, /Codex 1 份.*本次未计入/);
  assert.deepEqual(get('overview-model').options.map(o => o.textContent), ['所有模型']);
  await change('overview-client', 'kimi');
  assert.match(get('overview-omitted').textContent, /^Kimi Code 1 份日志/);
  assert.doesNotMatch(get('overview-omitted').textContent, /Codex/);
  assertCompact(get('overview-generated'), '90,071,992.55亿', '9,007,199,254,740,993');
  assert.equal(find('overview-codex'), undefined);
  await change('overview-client', 'antigravity_app');
  assert.equal(get('overview-generated').textContent, '—');
  assert.equal(find('overview-models'), undefined);
  await change('overview-client', '');
  assert.match(get('overview-antigravity_app').textContent, /无可核对计量/);
  await click('overview-kimi');
  assert.equal(get('stats-result').attrs['data-scope'], 'all');
  await click('stats-read');
  assert.equal(requests('localHistory')[0].source, 'kimi');
  await click('stats-home');
  assertCompact(get('overview-generated'), '180,143,985.09亿', '18,014,398,509,481,986');
  failCodex = true;
  await click('stats-read');
  assert.equal(requests('localHistory').length, 1);
  assert.equal(requests('localOverview').length, 2);
  assert.equal(requests('localSnapshot').length, 0);
  assertCompact(get('overview-generated'), '90,071,992.55亿', '9,007,199,254,740,993');
  assert.match(get('stats-overview').textContent, /Codex 本次读取失败/);
  assert.equal(get('settings-refresh').checked, false);
  assert.doesNotMatch(get('stats-overview').textContent, /PRIVATE/);
  await click('overview-codex');
  assert.match(get('stats-result').textContent, /9,007,199,254,740,993/);
  await click('stats-clear');
  await change('stats-client', 'overview');
  assert.equal(find('overview-results'), undefined);
});

test('概览与来源页按系列和档位排列模型，隐藏项仍计量且流向图不能选中', async t => {
  const r = fullReply('codex', '100');
  r.fields = ['10', '4', '100', '0', '110'].map(sum => ({ n: 1, sum }));
  r.history.breakdown = [{ ...group(r), model: 'gpt-6.2-astra' }];
  r.history.errors = [
    null, 'gpt-6.2-sol', 'gemini-4-carbon-low', 'gemini-4-neon-high', 'gemini-4-carbon-high',
    'gemini-4-neon-xhigh', 'gemini-4-neon-medium', 'gemini-3.8-flash-high', 'requested-gemini-3.8-flash-high',
    'gpt-6.1-sol', 'requested-gpt-6.1-sol', 'requested-gpt-6.2-astra',
  ].map(model => ({ date: r.days[0].date, model, records: 1, kind: 'other' }));
  const { click, get, find } = await mount(t, { collection: localCollection, localHistory: () => r });
  await click('stats-codex');
  await click('stats-read');
  const check = () => {
    assert.deepEqual(get('overview-model').options.map(o => o.textContent), [
      '所有模型', 'gpt-6.2-sol', 'Gemini Neon (XHigh)', 'Gemini Neon (High)', 'Gemini Neon (Medium)',
      'Gemini Carbon (High)', 'Gemini Carbon (Low)',
    ]);
    assert.equal(get('overview-output').textContent, '110');
    assert.match(get('overview-models').textContent, /gpt-6\.2-astra/);
    assert.match(get('usage-flow').textContent, /gpt-6\.2-astra/);
    assert.equal(find('flow-model-0'), undefined);
  };
  check();
  await click('stats-home');
  check();
});

test('同型号只列一次，跨来源筛选汇总、趋势、明细和错误，切换来源和重读时校正选择', async t => {
  const shared = 'gpt-6.3-astra';
  let renamed = false;
  function snapshot({ source }) {
    const r = fullReply(source);
    const model = source === 'antigravity_app' ? 'requested-' + shared : renamed ? 'gpt-5.4-mini' : shared;
    const values = source === 'codex' ? ['10', '4', '200', '0', '210']
      : ['10', '4', source === 'kimi' ? '100' : '300', null, null];
    r.fields = values.map(sum => ({ n: sum == null ? 0 : 1, sum }));
    r.days = [{ date: '2025-01-01', output: r.fields[2] }];
    Object.assign(r.coverage, { primary: 1, unique: 1, repeated: 0 });
    Object.assign(r.history, {
      nativeKeys: source === 'antigravity_app' ? 1 : 0, withUsage: 1,
      events: [{ atMs: r.asOfMs, model, values, generationMs: null, firstMs: null }],
      errors: [{ date: r.days[0].date, model, records: 1, kind: 'quota' }],
      breakdown: [{ ...group(r), model, firstMs: null, firstCount: 0, peakTenths: null,
        parts: [{ hour: 8, long: false, records: 1, values }], skippedTiming: 0 }],
    });
    if (source === 'codex') r.history.errors.push({ date: r.days[0].date, model: 'o3', records: 2, kind: 'other' });
    return r;
  }
  const { get, find, click, change, requests } = await mount(t, { collection: localCollection, localHistory: snapshot });
  const options = () => get('overview-model').options.map(o => o.textContent);
  assert.deepEqual(options().sort(), ['所有模型', shared, 'o3', shared + ' · 请求型号'].sort());
  await click('chart-flow');
  assert.match(get('flow-model-0').textContent, /gpt-6\.3-astra324/);
  const paths = () => get('usage-flow').all().filter(el => el.attrs['vector-effect'] === 'non-scaling-stroke');
  assert.equal(paths().length, 6);
  assert.match(get('flow-model-0').attrs.title, /Codex 210 Token.*Kimi Code 114 Token/);
  await click('flow-source-codex');
  assert.equal(get('overview-output').textContent, '210');
  assert.equal(get('flow-source-codex').attrs['aria-pressed'], 'true');
  assert.equal(paths().length, 2);
  await click('flow-source-codex');
  assert.equal(get('overview-output').textContent, '638');
  await click('flow-model-0');
  assert.equal(get('flow-model-0').attrs['aria-pressed'], 'true');
  await click('flow-model-0');
  assert.equal(get('overview-output').textContent, '638');
  await click('flow-model-0');
  assert.equal(get('overview-output').textContent, '324');
  await click('chart-trend');
  assert.equal(get('overview-output').textContent, '324');
  assert.match(get('overview-hourly').textContent, /08 时 · 324 Token/);
  assert.match(get('overview-errors').textContent, /已核对 2 条/);
  assert.match(get('event-title').textContent, /2 条/);
  assert.equal(get('model-0').textContent, get('model-1').textContent);
  assert.equal(find('overview-antigravity_app'), undefined);
  await change('stats-period', 'week');
  assert.match(get('overview-trend').textContent, /Kimi Code.*Codex.*324/);
  await click('overview-codex');
  assert.deepEqual(options().sort(), ['所有模型', shared, 'o3'].sort());
  assert.ok(get('overview-model').options.find(o => o.value === shared)?.selected);
  assert.match(get('overview-errors').textContent, /已核对 1 条/);
  await click('stats-home');
  await change('overview-client', 'codex');
  assert.equal(get('overview-output').textContent, '210');
  await change('overview-client', '');
  assert.equal(get('overview-output').textContent, '324');
  await change('overview-model', 'o3');
  assert.equal(get('overview-output').textContent, '—');
  assert.match(get('overview-errors').textContent, /已核对 2 条/);
  await change('overview-client', 'kimi');
  assert.deepEqual(options(), ['所有模型', shared]);
  assert.equal(get('overview-output').textContent, '114');
  assert.equal(requests('localOverview').length, 1);
  await change('overview-client', '');
  await change('overview-model', shared);
  renamed = true;
  await click('stats-read');
  assert.ok(!options().includes(shared));
  assert.equal(get('overview-output').textContent, '638');
  assert.match(get('event-title').textContent, /3 条/);
});

test('模型排行仅按 Codex 完整分母展示缓存命中，系列不充当单一型号', async t => {
  const r = fullReply('codex');
  r.fields = ['9', '4', '7', '2', '16'].map(sum => ({ n: 1, sum }));
  r.days[0].output = r.fields[2];
  r.history.breakdown = [{ ...group(r), model: 'gpt-5.3-family' }];
  const { click, get } = await mount(t, { collection: localCollection, localHistory: () => r });
  await click('stats-codex');
  await click('stats-read');
  await click('stats-home');
  assert.match(get('overview-models').textContent, /gpt-5\.3 系列.*44\.4%/);
});

test('概览默认每分钟刷新，失焦、隐藏、单来源和对话框暂停，手动关闭和清空后停止', async t => {
  const { doc, requests, click, tick, change, get, hidden } = await mount(t, {
    collection: localCollection, localHistory: req => fullReply(req.source),
  });
  let focused = true;
  let modal = false;
  doc.hasFocus = () => focused;
  doc.querySelector = () => modal ? {} : null;
  const scans = () => requests('localOverview').length;
  assert.equal(get('settings-refresh').checked, true);
  await tick(59_999);
  assert.equal(scans(), 1);
  await tick(1);
  assert.equal(scans(), 2);
  focused = false;
  await tick(60_000);
  focused = true;
  modal = true;
  await tick(60_000);
  modal = false;
  await hidden(true);
  await tick(60_000);
  await hidden(false);
  await click('stats-kimi');
  await tick(60_000);
  await click('stats-home');
  await change('settings-refresh', false);
  await tick(60_000);
  assert.equal(scans(), 2);
  await change('settings-refresh', true);
  await tick(60_000);
  assert.deepEqual(requests('localOverview').map(r => r.id), [1, 2, 3]);
  await click('stats-clear');
  assert.equal(get('settings-refresh').checked, false);
  await hidden(true);
  await hidden(false);
  await tick(60_000);
  assert.equal(scans(), 3);
  assert.deepEqual(requests('localClear'), [{ command: 'read_dashboard', query: 'localClear' }]);
});

test('窗口隐藏时延后启动读取，首次可见只读一次，未完成前不发起下一批', async t => {
  let finish;
  const { requests, hidden, tick, get } = await mount(t, {
    collection: localCollection, initiallyHidden: true,
    localOverview: () => new Promise(resolve => { finish = resolve; }),
  });
  await tick(120_000);
  assert.equal(requests('localOverview').length, 0);
  await hidden(false);
  await hidden(false);
  await tick(120_000);
  assert.equal(requests('localOverview').length, 1);
  assert.equal(requests('localCancel').length, 0);
  assert.ok(get('stats-cancel'));
  await act(async () => finish({ codex: fullReply('codex'), antigravity_app: fullReply('antigravity_app'), kimi: fullReply('kimi') }));
  await hidden(true);
  await hidden(false);
  assert.equal(requests('localOverview').length, 1);
  assert.equal(get('overview-results').attrs['data-sources'], '3');
});

test('启动预览标明上次读取时间，按来源更新且不向菜单提交暂时数据', async t => {
  let finish;
  const { requests, get, click, tick } = await mount(t, {
    collection: localCollection, nativePrices: { status: 'ok', revision: null, entries: [] },
    localCached: { codex: fullReply('codex', '21'), antigravity_app: null, kimi: fullReply('kimi', '9') },
    localProgress: { codex: fullReply('codex', '42'), antigravity_app: null, kimi: null },
    localOverview: () => new Promise(resolve => { finish = resolve; }),
  });
  assert.equal(requests('localCached').length, 1);
  assert.equal(requests('localOverview').length, 1);
  assert.match(get('stats-content').textContent, /上次统计 .*08:00.*正在更新 0 \/ 3/);
  assert.match(get('overview-results').textContent, /2025-01-01 Token 总量/);
  assert.doesNotMatch(get('overview-results').textContent, /已检查|今日 Token 总量/);
  assert.equal(get('overview-generated').textContent, '30');
  await tick(149);
  assert.equal(requests('localProgress').length, 0);
  await tick(1);
  assert.deepEqual(requests('localProgress'), [{ command: 'read_dashboard', query: 'localProgress', id: 1 }]);
  assert.match(get('stats-content').textContent, /正在更新 1 \/ 3/);
  assert.equal(get('overview-generated').textContent, '51');
  assert.ok(requests('localMenu').every(req => req.sources === 0));
  await act(async () => finish({ codex: fullReply('codex', '56'), antigravity_app: fullReply('antigravity_app'), kimi: null }));
  assert.match(get('stats-overview').textContent, /Kimi Code 本次读取失败/);
  assert.doesNotMatch(get('stats-content').textContent, /上次统计|正在更新/);
  assert.equal(get('overview-generated').textContent, '56');
  assert.match(get('overview-results').textContent, /今日 Token 总量/);
  await tick(500);
  assert.equal(requests('localProgress').length, 1);
  await click('stats-read');
  assert.equal(requests('localCached').length, 1);
  await click('stats-cancel');
});

test('先完成的来源不被迟到的启动缓存覆盖，窗口隐藏丢弃预览并停止轮询', async t => {
  let cached, finish, late;
  let polls = 0;
  const { get, find, requests, tick, hidden } = await mount(t, {
    collection: localCollection, nativePrices: { status: 'ok', revision: null, entries: [] },
    localCached: () => new Promise(resolve => { cached = resolve; }),
    localProgress: () => polls++ ? new Promise(resolve => { late = resolve; })
      : { codex: fullReply('codex', '24'), antigravity_app: null, kimi: null },
    localOverview: () => new Promise(resolve => { finish = resolve; }),
  });
  await tick(150);
  assert.equal(get('overview-generated').textContent, '24');
  await act(async () => cached({ codex: fullReply('codex', '8'), antigravity_app: null, kimi: fullReply('kimi', '2') }));
  assert.equal(get('overview-generated').textContent, '26');
  await tick(150);
  await tick(2000);
  assert.equal(requests('localProgress').length, 2);
  await hidden(true);
  assert.equal(find('overview-results'), undefined);
  await act(async () => {
    const stale = { codex: null, antigravity_app: null, kimi: fullReply('kimi') };
    late(stale);
    finish(stale);
  });
  await hidden(false);
  await tick(60_000);
  assert.equal(requests('localProgress').length, 2);
  assert.equal(requests('localCached').length, 1);
  assert.equal(find('overview-results'), undefined);
});

test('清空失败时移除窗口统计并保留重试入口，成功不会重启自动读取', async t => {
  let clears = 0;
  const { click, get, find, requests, tick } = await mount(t, {
    collection: localCollection, nativePrices: { status: 'ok', revision: null, entries: [] },
    localHistory: req => fullReply(req.source), localClear: () => ++clears === 2,
  });
  const dialog = get('stats-preferences');
  dialog.showModal = () => { dialog.open = true; };
  dialog.close = () => { dialog.open = false; };
  await click('stats-settings');
  await click('settings-clear');
  assert.equal(dialog.open, false);
  assert.equal(find('overview-results'), undefined);
  assert.match(get('stats-content').textContent, /本机缓存未能清除/);
  await click('stats-clear');
  assert.equal(find('stats-clear'), undefined);
  assert.match(get('stats-content').textContent, /已清空统计和本机缓存/);
  assert.doesNotMatch(get('stats-content').textContent, /本机缓存未能清除/);
  await tick(60_000);
  assert.equal(requests('localClear').length, 2);
  assert.equal(requests('localOverview').length, 1);
});

test('打开统计设置可清空缓存，不发起计时接入或轮询', async t => {
  const { get, requests, click, tick } = await mount(t, { collection: localCollection });
  const dialog = get('stats-preferences');
  dialog.showModal = () => { dialog.open = true; };
  await click('stats-settings');
  assert.doesNotMatch(dialog.textContent, /接入命令|Codex 引擎计时/);
  await tick(6000);
  assert.equal(requests('localTiming').length, 0);
  assert.equal(requests('localHistory').length, 0);
  assert.equal(requests('localOverview').length, 1);
});

test('概览取消整批读取，丢弃所有来源的迟到结果', async t => {
  let resolve;
  const { click, find, requests, get } = await mount(t, {
    collection: localCollection, localOverview: () => new Promise(done => { resolve = done; }),
  });
  assert.equal(requests('localOverview').length, 1);
  assert.ok(get('stats-cancel'));
  await click('stats-cancel');
  assert.equal(get('settings-refresh').checked, false);
  await act(async () => { resolve({ codex: fullReply('codex'), antigravity_app: null, kimi: fullReply('kimi') }); });
  assert.equal(requests('localOverview').length, 1);
  assert.deepEqual(requests('localCancel').map(r => r.id), [1]);
  assert.equal(find('overview-results'), undefined);
  await click('stats-codex');
  assert.equal(find('stats-result'), undefined);
});

test('隐藏窗口的菜单刷新读取全部来源，保持当前页面和价格草稿，不创建后台定时器', async t => {
  const { click, change, doc, get, hidden, requests, tick } = await mount(t, {
    collection: localCollection, nativePrices: { status: 'ok', revision: null, entries: [] },
    localHistory: ({ source }) => {
      const r = fullReply(source, '20');
      if (source === 'codex') {
        r.fields = ['5', '0', '20', '0', '25'].map(sum => ({ n: 1, sum }));
        r.history.breakdown = [{ ...group(r), model: 'gpt-5.4-mini' }];
      }
      return r;
    },
  });
  await click('stats-kimi');
  await click('price-manager-open');
  await change('price-output', '345');
  const draft = get('price-output');
  await hidden(true);
  await act(async () => { doc.emit('aum-menu-refresh', doc, 42); });
  assert.deepEqual(requests('localOverview'), [
    { command: 'read_dashboard', query: 'localOverview', id: 1 },
    { command: 'read_dashboard', query: 'localOverview', id: 2, menuTicket: 42 },
  ]);
  assert.equal(requests('localHistory').length, 0);
  assert.equal(requests('localMenu').at(-1).output, '25');
  assert.equal(requests('localMenu').at(-1).busy, false);
  assert.equal(get('stats-kimi').attrs['aria-current'], 'page');
  assert.equal(get('stats-result').attrs['data-client'], 'kimi');
  assert.equal(get('price-output'), draft);
  assert.equal(draft.value, '345');
  assert.equal(doc.hidden, true);
  await tick(120_000);
  assert.equal(requests('localOverview').length, 2);
});

test('菜单手动刷新不被窗口隐藏中断，重复点击互斥，取消后不提交在途结果', async t => {
  let finish;
  const { doc, find, requests, hidden } = await mount(t, {
    collection: localCollection, initiallyHidden: true, nativePrices: { status: 'invalid' },
    localOverview: () => new Promise(resolve => { finish = resolve; }),
  });
  await act(async () => { doc.emit('aum-menu-refresh', doc, 0); });
  assert.equal(requests('localOverview').length, 0);
  await act(async () => { doc.emit('aum-menu-refresh', doc, 7); });
  await hidden(false);
  await hidden(true);
  await act(async () => { doc.emit('aum-menu-refresh', doc, 8); });
  assert.equal(requests('localOverview').length, 1);
  assert.equal(requests('localCached').length, 0);
  assert.equal(requests('localProgress').length, 0);
  assert.equal(requests('localCancel').length, 0);
  assert.equal(requests('localMenu').at(-1).busy, true);
  await act(async () => { doc.emit('aum-menu-cancel'); });
  assert.deepEqual(requests('localCancel').map(r => r.id), [1]);
  await act(async () => { finish({ codex: null, antigravity_app: null, kimi: fullReply('kimi') }); });
  assert.equal(requests('localMenu').at(-1).busy, false);
  assert.equal(find('overview-results'), undefined);
});

test('概览按 UTC+8 过滤日期，有输出零值和日期缺失时保持精确，速度按相同计时范围的列相除', async t => {
  const report = fullReply('kimi');
  report.asOfMs = Date.parse('2025-01-05T16:00:00Z'); // Jan 6 locally.
  const make = (date, out, duration) => {
    const output = { n: 1, sum: String(out) };
    const fields = [null, null, output, null, null].map(m => m ?? { n: 0, sum: null });
    return { model: 'kimi-k2', date, records: 1, fields, timed: duration ? 1 : 0,
      generationMs: duration ? String(duration) : null, timedOutput: duration ? String(out) : null };
  };
  report.history.breakdown = [make('2024-11-01', 123), make('2024-12-31', 30, 1000),
    make('2025-01-01', 10, 4000), make('2025-01-06', 0), make(null, 777)];
  report.days = report.history.breakdown.filter(b => b.date).map(b => ({ date: b.date, output: b.fields[2] }));
  Object.assign(report.coverage, { primary: 5, unique: 5, repeated: 0 });
  report.fields = structuredClone(report.history.breakdown[0].fields);
  report.fields[2] = { n: 5, sum: '940' };
  const { click, get, find, change, requests } = await mount(t, {
    collection: localCollection, localHistory: ({ source }) => source === 'kimi' ? report : fullReply('antigravity_app'),
  });
  await click('stats-kimi');
  await click('stats-read');
  assert.match(get('stats-result').textContent, /历史速度 8.0 tok.s.*日志流式时长估算/);
  await click('stats-home');
  assert.equal(get('overview-generated').textContent, '0');
  await change('stats-period', 'all');
  assert.equal(get('overview-generated').textContent, '940');
  assert.match(get('overview-models').textContent, /kimi-k2.*8.0/);
  assert.match(get('overview-results').textContent, /1 条记录日期不明确/);
  for (const [period, sum] of [['today', '0'], ['month', '10'], ['week', '40'], ['recent', '40'], ['custom', '40']]) {
    await change('stats-period', period);
    assert.equal(get('overview-generated').textContent, sum);
  }
  await change('overview-start', '2025-01-07');
  assert.equal(find('overview-results'), undefined);
  await change('overview-end', '2025-01-08');
  assert.equal(get('overview-generated').textContent, '—');
  assert.equal(find('overview-trend'), undefined);
  assert.equal(requests('localHistory').length, 1);
});

test('概览拒绝未经核对的字段分组、不安全的模型标签、重复键与超出输出范围的计时', async () => {
  const { validSnapshot } = await import('../../src/lib/local-stats.ts');
  const report = fullReply('kimi');
  assert.equal(validSnapshot(report, 'kimi', 'all'), true);
  for (const row of [
    { records: 0 }, { records: 2 }, { date: '2025-01-02' }, { model: 'file/private' }, { model: 'x'.repeat(65) },
    { raw: 'private' }, { timed: 1 }, { timed: 1, timedOutput: '4', generationMs: '0' },
    { timed: 1, timedOutput: '9007199254740994', generationMs: '1' }, { fields: localReply().fields },
  ]) {
    const next = structuredClone(report);
    Object.assign(next.history.breakdown[0], row);
    assert.equal(validSnapshot(next, 'kimi', 'all'), false);
  }
  report.history.breakdown.push(group(report));
  report.coverage.unique = 2;
  report.days[0].output = { n: 2, sum: '18014398509481986' };
  report.fields[1] = { n: 2, sum: '0' };
  report.fields[2] = report.days[0].output;
  assert.equal(validSnapshot(report, 'kimi', 'all'), false);
});

test('首次汇总后可逐来源重读全部历史，无抽样或时间参数，精确展示超大计数和读取缺口', async t => {
  const { root, click, get, requests, calls } = await mount(t, {
    collection: localCollection, localHistory: req => fullReply(req.source),
  }, { setItem() { assert.fail('不能保存个人历史'); } });
  assert.deepEqual(calls.map(req => req.query), ['collection', 'localOverview']);
  await click('stats-kimi');
  assert.match(root.textContent, /主代理与子代理/);
  await click('stats-read');
  assert.equal(get('stats-result').attrs['data-scope'], 'all');
  assert.match(get('stats-result').textContent, /主代理与子代理/);
  assert.match(get('stats-result').textContent, /9,007,199,254,740,993/);
  assert.match(get('stats-result').textContent, /9,223,372,036,854,775,807/);
  assert.match(get('stats-result').textContent, /部分记录未计入/);
  assert.match(get('stats-result').textContent, /超过 16 MiB 的行2/);
  assert.match(get('stats-result').textContent, /无法解析的行1/);
  assert.doesNotMatch(get('stats-result').textContent, /抽样|512 行|近两日/);
  await click('stats-codex');
  assert.equal(requests('localHistory').length, 1);
  await click('stats-read');
  assert.match(get('stats-result').textContent, /读入归档文件5/);
  assert.match(get('stats-result').textContent, /主会话、子代理与分叉会话/);
  assert.match(get('stats-result').textContent, /子代理 10 份 · 独立计入 1 条.*分叉会话 3 份 · 独立计入 0 条.*继承重放 1 行/);
  assert.match(get('stats-result').textContent, /子代理文件10子代理独立记录1.*分叉会话文件3分叉独立记录0/);
  assert.match(get('stats-result').textContent, /为空或归属不明的文件1(?!\d)/);
  assert.deepEqual(requests('localHistory'), [
    { command: 'read_dashboard', query: 'localHistory', id: 2, source: 'kimi' },
    { command: 'read_dashboard', query: 'localHistory', id: 3, source: 'codex' },
  ]);
  assert.equal(requests('localSnapshot').length, 0);
});

test('全量 Codex 子代理与分叉文件只算一次，拒绝归属计数越界或缺字段', async t => {
  const r = fullReply('codex');
  Object.assign(r.coverage, { candidates: 13, read: 0, held: 13, changed: 0, lines: 0,
    invalid: 0, partial: 0, primary: 0, repeated: 0, unique: 0 });
  Object.assign(r.history, { archiveFiles: 0, scanned: 13, oversizeLines: 0, withUsage: 0, agentFiles: 0, forkFiles: 0,
    agentKeys: 0, inherited: 0, breakdown: [] });
  r.fields = [];
  r.days = [];
  const { root, click, get } = await mount(t, { collection: localCollection, localHistory: () => structuredClone(r) });
  await click('stats-codex');
  await click('stats-read');
  assert.match(get('stats-result').textContent, /没有读入文件/);
  assert.match(get('stats-result').textContent, /部分记录未计入.*为空或归属不明的文件13/);
  r.history.agentFiles++;
  await click('stats-read');
  assert.match(root.textContent, /未能读取统计/);
  r.history.agentFiles = 0;
  delete r.history.forkFiles;
  await click('stats-read');
  assert.match(root.textContent, /未能读取统计/);
});

test('历史结构错误时保留旧结果，不回退到抽样', async t => {
  let next = fullReply();
  const { root, get, click, requests } = await mount(t, {
    collection: localCollection, localHistory: () => next,
  });
  await click('stats-kimi');
  await click('stats-read');
  for (const invalid of [localReply(), fullReply('codex'), { ...next, history: { ...next.history, raw: 'PRIVATE' } },
    { ...next, history: { ...next.history, agentFiles: 41 } }, { ...next, history: { ...next.history, forkFiles: 1 } },
    { ...next, history: { ...next.history, scanned: 1 } }, { ...next, history: { ...next.history, bytes: 'PRIVATE' } }]) {
    next = invalid;
    await click('stats-read');
    assert.match(root.textContent, /未能读取统计/);
    assert.match(get('stats-result').textContent, /9,007,199/);
    assert.doesNotMatch(root.textContent, /PRIVATE/);
  }
  assert.equal(requests('localSnapshot').length, 0);
  assert.equal(get('stats-result').attrs['data-scope'], 'all');
  next = fullReply();
  await click('stats-read');
  assert.doesNotMatch(root.textContent, /未能读取统计/);
});

test('全量读取允许丢失焦点，手动取消或隐藏后不接受迟到结果', async t => {
  const pending = [];
  const { click, get, find, hidden, requests } = await mount(t, {
    collection: localCollection, localOverview: { codex: null, antigravity_app: null, kimi: null },
    localHistory: () => new Promise(resolve => pending.push(resolve)),
  });
  await click('stats-kimi');
  await click('stats-read');
  await act(async () => { window.emit('blur'); });
  assert.equal(requests('localCancel').length, 0);
  assert.ok(get('stats-cancel'));
  await click('stats-cancel');
  await click('stats-read');
  await act(async () => { pending[0](fullReply()); });
  assert.equal(find('stats-result'), undefined);
  assert.ok(get('stats-cancel'));
  await hidden(true);
  await act(async () => { pending[1](fullReply()); });
  await hidden(false);
  assert.equal(find('stats-result'), undefined);
  assert.deepEqual(requests('localCancel').map(req => req.id), [2, 3]);
  assert.equal(requests('localHistory').length, 2);
});

test('Antigravity App 区分原生步骤和响应计量，缺少明确计量时仅显示覆盖原因', async t => {
  let native = true;
  let invalidTotal = false;
  let generic = false;
  const { click, get, root } = await mount(t, {
    collection: localCollection, localHistory: ({ source }) => {
      const r = fullReply(source);
      if (native) {
        Object.assign(r.coverage, { primary: 1, unique: 1 });
        Object.assign(r.history, { nativeKeys: 1, withUsage: 1 });
        r.fields = ['7', '11', '83', null, null].map(sum => ({ n: sum === null ? 0 : 1, sum }));
        if (invalidTotal) r.fields[4] = { n: 1, sum: '101' };
        r.days = [{ date: '2025-08-21', output: r.fields[2] }];
      } else if (generic) {
        Object.assign(r.coverage, { primary: 1, unique: 1 });
        Object.assign(r.history, { withUsage: 1 });
        r.fields = ['12', '3', '8', '1', '20'].map(sum => ({ n: 1, sum }));
      } else Object.assign(r.history, { heldRows: 3, withUsage: 3 });
      if (r.coverage.unique) r.history.breakdown = [group(r)];
      return r;
    },
  });
  await click('stats-antigravity_app');
  await click('stats-read');
  const app = get('stats-result').textContent;
  assert.match(app, /记录的输入17缓存读取111输出183推理输出0—总量0—/);
  assert.match(app, /按会话与步骤去重/);
  assert.doesNotMatch(app, /其中缓存输入|输入包含缓存输入/);
  invalidTotal = true;
  await click('stats-read');
  assert.match(root.textContent, /未能读取统计/);
  assert.equal(get('stats-result').textContent, app);
  native = false;
  await click('stats-read');
  const unmetered = get('stats-result').textContent;
  assert.match(unmetered, /发现候选计量字段/);
  assert.match(unmetered, /计量归属待核对的行3/);
  assert.doesNotMatch(unmetered, /每日输出|输出183|按会话与步骤去重/);
  generic = true;
  await click('stats-read');
  assert.match(get('stats-result').textContent, /输入包含缓存输入，输出包含推理输出/);
  assert.doesNotMatch(get('stats-result').textContent, /按会话与步骤去重/);
});

test('候选主窗口启动读取后复用三来源结果，切换和清空不再读取或持久化', async t => {
  const { calls, click, find, get, requests } = await mount(t, {
    collection: localCollection, localHistory: req => fullReply(req.source),
  }, { setItem() { assert.fail('不能保存本机统计'); } });
  assert.deepEqual(calls, [{ command: 'read_dashboard', query: 'collection' },
    { command: 'read_dashboard', query: 'localOverview', id: 1 }]);
  assert.ok(get('local-stats'));
  assert.equal(find('stats-result'), undefined);
  await click('stats-kimi');
  assert.equal(requests('localHistory').length, 0);
  assert.match(get('stats-result').textContent, /9,007,199,254,740,993/);
  await click('stats-read');
  assert.deepEqual(requests('localHistory'), [{ command: 'read_dashboard', query: 'localHistory', source: 'kimi', id: 2 }]);
  assert.match(get('stats-result').textContent, /9,007,199,254,740,993/);
  assert.match(get('stats-result').textContent, /缓存读取10/);
  assert.match(get('stats-result').textContent, /缓存写入0—/);
  await click('stats-antigravity_app');
  assert.match(get('stats-result').textContent, /未发现可用的计量字段/);
  await click('stats-read');
  assert.match(get('stats-result').textContent, /未发现可用的计量字段/);
  assert.doesNotMatch(get('stats-result').textContent, /9,007|每日输出/);
  await click('stats-kimi');
  assert.match(get('stats-result').textContent, /9,007/);
  await click('stats-clear');
  await click('stats-antigravity_app');
  assert.equal(find('stats-result'), undefined);
  assert.deepEqual(requests('localHistory').map(r => r.source), ['kimi', 'antigravity_app']);
  assert.equal(requests('localOverview').length, 1);
  assert.equal(requests('localSnapshot').length, 0);
  assert.ok(calls.every(req => req.command === 'read_dashboard'));
});

test('重新读取时取消或隐藏窗口，迟到的全量结果不会覆盖上次成功的统计', async t => {
  let finish;
  const { click, get, hidden, requests } = await mount(t, {
    collection: localCollection, localHistory: ({ source, id }) => id === 1 ? fullReply(source, '321')
      : new Promise(resolve => { finish = resolve; }),
  });
  await click('stats-kimi');
  await click('stats-read');
  await click('stats-cancel');
  await act(async () => { finish(fullReply('kimi', '999')); });
  assert.equal(get('overview-generated').textContent, '321');
  await click('stats-read');
  await hidden(true);
  await act(async () => { finish(fullReply('kimi', '999')); });
  await hidden(false);
  assert.deepEqual(requests('localCancel').map(req => req.id), [2, 3]);
  assert.equal(requests('localHistory').length, 2);
  assert.equal(get('overview-generated').textContent, '321');
});

test('刷新按同一来源替换，异常日期、额外字段、错误来源和超额统计不替换上次结果', async t => {
  let next = fullReply('kimi', '0');
  const { root, click, get } = await mount(t, { collection: localCollection, localHistory: () => next });
  await click('stats-kimi');
  await click('stats-read');
  next = fullReply('kimi', '154');
  await click('stats-read');
  assert.match(get('stats-result').textContent, /输出 \+154 tokens/);
  for (const invalid of [{ ...next, raw: 'PRIVATE' }, fullReply('codex'),
    { ...next, days: [{ date: '2025-02-30', output: next.fields[2] }] },
    { ...next, coverage: { ...next.coverage, read: next.coverage.candidates + 1 } }]) {
    next = invalid;
    await click('stats-read');
    assert.match(root.textContent, /未能读取统计/);
    assert.equal(get('overview-generated').textContent, '154');
    assert.doesNotMatch(root.textContent, /PRIVATE/);
  }
});

test('单来源一次读取全部历史，稀疏日期翻页可逆且无需扩大范围', async t => {
  const r = fullReply('codex', '123');
  const second = group(r);
  second.date = '2025-08-21';
  second.fields[1] = { n: 0, sum: null };
  second.fields[2] = { n: 1, sum: '1' };
  r.history.breakdown.push(second);
  r.days.push({ date: second.date, output: second.fields[2] });
  r.fields[2] = { n: 2, sum: '124' };
  Object.assign(r.coverage, { unique: 2, repeated: 0 });
  const { click, get, requests, change, find } = await mount(t, { collection: localCollection, localHistory: () => r });
  await click('stats-codex');
  await click('stats-read');
  assert.equal(find('stats-expand'), undefined);
  assert.match(get('stats-result').textContent, /至 2025-08-21/);
  await click('stats-earlier');
  assert.match(get('stats-result').textContent, /01\/01/);
  await click('stats-later');
  assert.match(get('stats-result').textContent, /至 2025-08-21/);
  await change('stats-week', '1');
  assert.match(get('stats-result').textContent, /01\/01/);
  assert.deepEqual(requests('localHistory').map(r => r.source), ['codex']);
  assert.equal(requests('localSnapshot').length, 0);
});

test('候选窗口保留刷新和菜单设置，概览、单来源和结果页均无合成入口或抽样控件', async t => {
  const { root, click, requests, get, find, calls } = await mount(t, {
    collection: localCollection, localHistory: req => fullReply(req.source),
  });
  function checkControls() {
    assert.ok(get('settings-refresh'));
    assert.ok(get('settings-counts'));
    for (const id of ['open-sample', 'open-preview', 'stats-expand', 'settings-limit', 'stats-limit']) {
      assert.equal(find(id), undefined, id);
    }
    assert.doesNotMatch(root.textContent, /抽样|查看合成样例|合成导入预览|单一来源读取范围|体验功能|读取样本/);
  }
  checkControls();
  await click('stats-codex');
  checkControls();
  assert.equal(requests('localHistory').length, 0);
  await click('stats-read');
  checkControls();
  assert.equal(requests('localSnapshot').length, 0);
  assert.equal(calls.some(c => c.command === 'read_sample_preview'), false);
});

test('本机价目损坏时在概览持续提示，菜单不发送未经核对的费用', async t => {
  const r = fullReply('codex');
  r.fields = ['300','0','600','400','900'].map(sum => ({n:1,sum}));
  r.days[0].output = r.fields[2];
  r.history.breakdown = [{ ...group(r), model:'gpt-5.4-mini' }];
  const {get, click, requests, calls} = await mount(t, {
    collection:localCollection, localHistory:()=>r, nativePrices:{status:'invalid'},
  });
  assert.match(get('price-warning').textContent,/未能核对本机价格/);
  await click('stats-codex');
  await click('stats-read');
  const detail = requests('localMenu').at(-1).detail;
  assert.equal(detail.cost,null);
  assert.equal(detail.priced,0);
  assert.equal(calls.some(c => c.command === 'beta_save_prices'),false);
});

async function mount(t, data = structuredClone(fixture.ready), localStorage) {
  const calls = [];
  const doc = new Element('#document', null, 9);
  const root = new Element('div', doc);
  Object.assign(doc, {
    oninput: null, hidden: data.initiallyHidden ?? false, getElementById: () => root,
    hasFocus: () => true, querySelector: () => null,
    createElement: name => new Element(name, doc),
    createElementNS: (ns, name) => Object.assign(new Element(name, doc), { namespaceURI: ns }),
    createTextNode: nodeValue => Object.assign(new Element('#text', doc, 3), { nodeValue }),
  });
  async function invoke(command, { request }) {
    calls.push({ command, ...request });
    if (command === 'beta_status' && data.nativePrices) return data.nativePrices;
    if (command === 'read_sample_preview') return data.preview;
    if (!request?.query) return { mode: request?.mode, status: 'notInitialized' };
    const reply = data[request.query];
    if (request.query === 'localOverview' && !reply && data.localHistory) {
      return Object.fromEntries(await Promise.all(['codex', 'antigravity_app', 'kimi'].map(async source => {
        try { return [source, await data.localHistory({ source, id: request.id })]; }
        catch { return [source, null]; }
      })));
    }
    if (typeof reply === 'function') return reply(request);
    if (typeof reply === 'string') throw reply;
    if (request.query !== 'history') return structuredClone(reply);
    return structuredClone({ ...reply, page: request.page, tab: request.tab,
      snapshot: request.snapshot ?? { ...reply.snapshot, scope: request.scope } });
  }
  globalThis.document = doc;
  globalThis.window = Object.assign(new Element('window', doc), {
    ...(data.nativePrices ? { location: {protocol:'tauri:',host:'localhost'} } : {}),
    document: doc, localStorage, HTMLIFrameElement: class {}, __TAURI__: { core: { invoke } },
  });
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  t.after(() => { delete globalThis.document; delete globalThis.window; delete globalThis.IS_REACT_ACT_ENVIRONMENT; });
  await act(async () => { await import(`../../src/main.tsx?window=${++mounts}`); });
  const find = id => root.all().find(el => el.attrs.id === id);
  const get = id => { const el = find(id); assert.ok(el, `主窗口应展示 #${id}`); return el; };
  const click = id => act(async () => {
    const el = get(id);
    assert.ok(!('disabled' in el.attrs));
    root.emit('click', el);
  });
  const change = (id, value) => act(async () => {
    const el = get(id);
    if (typeof value === 'boolean') el.checked = value;
    else el.value = value;
    root.emit(el.tagName === 'SELECT' ? 'change' : el.type === 'checkbox' ? 'click' : 'input', el);
  });
  const hidden = value => act(async () => { doc.hidden = value; doc.emit('visibilitychange'); });
  const tick = ms => act(async () => { t.mock.timers.tick(ms); });
  return { root, doc, calls, get, find, click, data, change, hidden, tick, requests: query => calls.filter(c => c.query === query) };
}

test('启用采集时主窗口只读今日快照，按桥接值展示已知量、缺项、估价和范围平均', async t => {
  const { calls, get, requests } = await mount(t);
  assert.deepEqual(calls[0], { command: 'read_dashboard', query: 'collection' });
  const first = requests('history')[0];
  const local = Intl.DateTimeFormat().resolvedOptions().timeZone;
  const zone = ['UTC', 'America/New_York'].includes(local) ? local : 'Asia/Shanghai';
  assert.deepEqual(first, { command: 'read_dashboard', query: 'history', scope: { range: { kind: 'today' }, zone,
    source: null, model: null }, tab: 'usage', page: 1, snapshot: null });
  const view = get('alpha-dashboard').textContent;
  assert.equal(get('alpha-records').textContent, '3');
  assert.equal(get('alpha-output').textContent, '160');
  assert.match(get('alpha-average').textContent, /^32 tok\/s/u);
  assert.match(view, /已知 Token.*160.*3 条缺项/u);
  assert.match(view, /未估价.*覆盖 0\/3/u);
  assert.match(view, /范围平均.*覆盖 3\/3/u);
  assert.match(view, /Kimi.*5 分钟.*—/u);
});

test('侧边栏可收起再展开，关闭维护面板后回到同一用量快照', async t => {
  const { get, click, calls, find } = await mount(t);
  const before = calls.length;
  assert.equal(get('mac-home').attrs['aria-current'], 'page');
  assert.equal(get('mac-toggle').attrs['aria-controls'], 'mac-sidebar');
  await click('mac-toggle');
  assert.equal(get('mac-toggle').attrs['aria-expanded'], 'false');
  assert.ok('hidden' in get('mac-sidebar').attrs);
  await click('mac-toggle');
  assert.equal(get('mac-toggle').attrs['aria-expanded'], 'true');
  await click('beta-open-maintenance');
  assert.ok(get('beta-maintenance'));
  assert.equal(get('beta-open-maintenance').attrs['aria-expanded'], 'true');
  await click('beta-close');
  assert.equal(find('beta-maintenance'), undefined);
  assert.equal(get('mac-home').attrs['aria-current'], 'page');
  assert.equal(get('alpha-records').textContent, '3');
  assert.equal(calls.length, before);
});

test('Alpha 可进入原合成样例与预览，返回采集看板；未启用或探测失败进入旧 App', async t => {
  const { get, click, calls, data } = await mount(t);
  await click('open-sample');
  assert.match(get('main-content').textContent, /合成样例 · 非个人数据/u);
  assert.equal(calls.at(-1).mode, 'sample');
  await click('back-local');
  assert.equal(get('alpha-records').textContent, '3');
  const summary = { ready: 1, knownTokens: '27', incomplete: 0, folded: 0, pending: {}, uncovered: {} };
  data.preview = { kimi: summary, codex: summary };
  await click('open-preview');
  assert.match(get('main-content').textContent, /已知 27 Token/u);
  await click('close-preview');
  assert.ok(get('alpha-dashboard'));
  assert.ok(!calls.some(c => c.mode === 'local'));
  for (const state of [fixture.empty, fixture.failed]) {
    const legacy = await mount(t, state);
    assert.match(legacy.get('main-content').textContent, /未运行采集/u);
    assert.ok(legacy.get('open-sample') && legacy.get('open-preview'));
  }
});

test.beforeEach(t => { t.mock.timers.enable({ apis: ['setInterval', 'setTimeout'] }); });

test('三路活跃独立变为无值、撤行；最近完成、范围平均分开，隐藏停读恢复即更新', async t => {
  const { data, get, tick, requests, hidden, calls } = await mount(t);
  const rates = () => get('alpha-live').all().filter(el => 'data-rate' in el.attrs).map(el => el.attrs['data-rate']);
  assert.deepEqual(rates(), ['60', '40', '45']);
  assert.match(get('alpha-live').textContent, /a1.*11.*aa.*60 tok\/s/u);
  assert.match(get('alpha-recent').textContent, /30 tok\/s.*3 条/u);
  const count = requests('history').length;
  Object.assign(data.live.active[1], { tokS: null, reason: 'unsupported' });
  data.live.recent = null;
  await tick(500);
  assert.deepEqual(rates(), ['60', '', '45']);
  assert.match(get('alpha-live').textContent, /—.*来源未提供实时计数/u);
  assert.match(get('alpha-recent').textContent, /—/u);
  assert.equal(requests('history').length, count);
  assert.equal(get('alpha-average').textContent, '32 tok/s');
  await hidden(true);
  const before = calls.length;
  data.live = fixture.empty.live;
  await tick(60000);
  assert.equal(calls.length, before);
  await hidden(false);
  assert.deepEqual(rates(), []);
  assert.match(get('alpha-live').textContent, /—/u);
  assert.ok(requests('history').length > count);
  data.live = fixture.failed.live;
  await tick(500);
  assert.match(get('alpha-live').textContent, /无法读取实时/u);
  assert.equal(get('alpha-output').textContent, '160');
});

test('同名模型按来源分开，切来源清模型，时间与时区原样传给历史和实时，迟到回包失效', async t => {
  const data = structuredClone(fixture.ready);
  data.history.models.push({ source: 'codex', name: 'alpha' }, { source: 'kimi', name: null });
  const { get, requests, change } = await mount(t, data);
  const options = () => get('alpha-model').options;
  assert.deepEqual(options().slice(1).map(o => o.textContent), ['Kimi Code · alpha', 'Codex · alpha', 'Kimi Code · 未识别']);
  await change('alpha-model', options()[2].value);
  assert.deepEqual(requests('history').at(-1).scope.model, { source: 'codex', name: 'alpha' });
  assert.equal(options().length, 4);
  const old = Promise.withResolvers();
  const late = Promise.withResolvers();
  data.history = () => old.promise;
  data.live = () => late.promise;
  await change('alpha-source', 'kimi');
  assert.equal(requests('history').at(-1).scope.model, null);
  assert.ok(!get('alpha-dashboard').textContent.includes('60 tok/s'));
  data.history = fixture.empty.history;
  data.live = fixture.empty.live;
  await change('alpha-source', 'claude');
  await change('alpha-zone', 'America/New_York');
  await change('alpha-range', 'days14');
  const last = requests('history').at(-1);
  assert.deepEqual(last.scope, { source: 'claude', model: null, zone: 'America/New_York', range: { kind: 'days', days: 14 } });
  assert.equal(last.snapshot, null);
  assert.deepEqual(requests('live').at(-1).scope, last.scope);
  await act(async () => { old.reject('snapshot_expired'); late.resolve(fixture.ready.live); });
  assert.doesNotMatch(get('alpha-dashboard').textContent, /快照已过期|60 tok\/s|Kimi 近 5 分钟/u);
});

test('Antigravity App 和 IDE 可分别筛选，同名模型不混合，缺少实时依据时不请求测速', async t => {
  const data = structuredClone(fixture.ready);
  data.history.models = [
    { source: 'antigravity_app', name: 'shared' }, { source: 'antigravity_ide', name: 'shared' },
  ];
  data.collection.sources.push({ ...data.collection.sources[0], source: 'antigravity_app' });
  const { root, get, find, requests, change, tick } = await mount(t, data);
  assert.ok(root.all().some(el => el.attrs['data-tool'] === 'antigravity_app'));
  const options = get('alpha-model').options;
  assert.deepEqual(options.slice(1).map(o => o.textContent), ['Antigravity App · shared', 'Antigravity IDE · shared']);
  const before = requests('live').length;
  await change('alpha-model', options[1].value);
  assert.match(get('beta-scope').textContent, /Antigravity App.*真实版本待验证/u);
  assert.equal(find('alpha-live'), undefined);
  await change('alpha-source', 'antigravity_ide');
  const scope = requests('history').at(-1).scope;
  assert.equal(scope.source, 'antigravity_ide');
  assert.equal(scope.model, null);
  assert.match(get('beta-scope').textContent, /Antigravity IDE.*真实版本待验证/u);
  await tick(1000);
  assert.equal(requests('live').length, before);
  assert.equal(find('alpha-recent'), undefined);
  await change('alpha-source', 'kimi');
  assert.ok(requests('live').length > before);
});

test('自定义本地起止原样应用，固定历史只留范围平均；结束于现在恢复实时和 Kimi', async t => {
  const { get, find, change, click, requests, tick } = await mount(t);
  await change('alpha-zone', 'UTC');
  await change('alpha-range', 'custom');
  await change('alpha-start', '2025-11-02T05:00');
  await change('alpha-now', false);
  await change('alpha-end', '2025-11-02T07:00');
  const live = requests('live').length;
  await click('alpha-apply');
  await tick(1000);
  assert.deepEqual(requests('history').at(-1).scope.range,
    { kind: 'custom', start: '2025-11-02T05:00', end: '2025-11-02T07:00' });
  assert.equal(requests('live').length, live);
  assert.equal(find('alpha-live'), undefined);
  assert.equal(find('alpha-recent'), undefined);
  assert.doesNotMatch(get('alpha-dashboard').textContent, /Kimi 近 5 分钟/u);
  assert.equal(get('alpha-average').textContent, '32 tok/s');
  await change('alpha-now', true);
  await click('alpha-apply');
  assert.deepEqual(requests('live').at(-1).scope.range, { kind: 'custom', start: '2025-11-02T05:00', end: null });
  assert.match(get('alpha-dashboard').textContent, /Kimi 近 5 分钟/u);
});

function pages() {
  const data = structuredClone(fixture.ready);
  data.history.pageCount = 3;
  data.history.rows = [{ id: 'hidden-id', source: 'kimi', occurredAtMs: 1735689600000, sessionMark: 'a1',
    agentMark: '11', rawModel: 'first', knownTokens: '9007199254740993', tokensComplete: false, newInput: null,
    output: '0', cacheRead: '8', cacheWrite: null, costUsd: '0.000000000000001', generationMs: '1200', ttftMs: '300' }];
  return data;
}

test('明细原序和精度，翻页冻结，跳页及来源、模型页签复用同一令牌，换筛选重回第一页', async t => {
  const { data, get, requests, change, click } = await mount(t, pages());
  const rows = () => get('alpha-rows').textContent;
  const last = () => requests('history').at(-1);
  const snapshot = { ...data.history.snapshot, scope: last().scope };
  assert.match(rows(), /a1.*11.*first.*9007199254740993.*有缺项.*0\.000000000000001.*1200 ms.*300 ms/u);
  assert.doesNotMatch(rows(), /hidden-id/u);
  data.history.rows[0].rawModel = 'next-model';
  await click('alpha-next');
  assert.equal(get('alpha-freeze').attrs['aria-pressed'], 'true');
  assert.deepEqual(last().snapshot, snapshot);
  assert.equal(last().page, 2);
  assert.match(rows(), /next-model/u);
  await change('alpha-page', '3');
  await click('alpha-jump');
  assert.equal(last().page, 3);
  for (const tab of ['sources', 'models', 'usage']) {
    await click(`alpha-tab-${tab}`);
    assert.equal(last().tab, tab);
    assert.equal(last().page, 1);
    assert.deepEqual(last().snapshot, snapshot);
    assert.match(rows(), /Kimi Code/u);
    if (tab === 'models') assert.match(rows(), /alpha.*160.*未估价.*32 tok\/s/u);
  }
  await change('alpha-range', 'last24h');
  assert.equal(last().snapshot, null);
  assert.equal(last().page, 1);
  assert.equal(get('alpha-freeze').attrs['aria-pressed'], 'false');
});

test('历史默认 30 秒，关闭后重开保留设置；无提交通知时实时仍刷新', async t => {
  const storage = new Map();
  const localStorage = { getItem: key => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value) };
  const first = await mount(t, pages(), localStorage);
  const history = () => first.requests('history').length;
  const before = history();
  await first.tick(29999);
  assert.equal(history(), before);
  await first.tick(1);
  assert.equal(history(), before + 1);
  await first.change('alpha-poll', '5');
  await first.tick(5000);
  assert.equal(history(), before + 2);
  await first.change('alpha-poll', '0');
  await first.hidden(true);
  const second = await mount(t, pages(), localStorage);
  const paused = second.requests('history').length;
  second.data.live.active[0].tokS = null;
  second.data.live.active[0].reason = 'stale';
  await second.tick(60000);
  assert.equal(second.requests('history').length, paused);
  assert.match(second.get('alpha-live').textContent, /样本已过期/u);
});

test('关闭轮询仍接收版本；冻结时只探测旧快照，恢复后补正过期保留原页，主动刷新才换版', async t => {
  const { data, requests, click, change, get, find, tick, hidden } = await mount(t, pages());
  const history = () => requests('history');
  await change('alpha-poll', '0');
  data.collection.version = '2';
  data.history.summary.output = '290';
  await tick(1000);
  assert.equal(get('alpha-output').textContent, '290');
  await click('alpha-next');
  const frozen = history().at(-1);
  const count = history().length;
  data.history.rows[0].rawModel = 'should-not-appear';
  data.collection.version = '3';
  await tick(1000);
  assert.equal(history().length, count + 1);
  assert.deepEqual(history().at(-1), frozen);
  assert.match(get('alpha-new').textContent, /新/u);
  assert.match(get('alpha-rows').textContent, /first/u);
  await hidden(true);
  data.collection.version = '4';
  data.history = fixture.failed.history;
  await hidden(false);
  assert.deepEqual(history().at(-1), frozen);
  assert.match(get('alpha-expired').textContent, /过期/u);
  assert.match(get('alpha-dashboard').textContent, /第 2 \/ 3 页/u);
  assert.match(get('alpha-rows').textContent, /first/u);
  data.history = pages().history;
  await tick(60000);
  assert.equal(history().length, count + 2);
  await click('alpha-refresh');
  assert.equal(history().at(-1).snapshot, null);
  assert.equal(history().at(-1).page, 1);
  assert.equal(find('alpha-expired'), undefined);
  assert.equal(find('alpha-new'), undefined);
  assert.equal(get('alpha-output').textContent, '160');
});

test('手动冻结拦住在途刷新，向下阅读同样冻结；切筛选隔离迟到的过期探测', async t => {
  const { data, tick, click, change, find, get, doc, requests } = await mount(t, pages());
  const old = Promise.withResolvers();
  data.history = () => old.promise;
  await tick(30000);
  await click('alpha-freeze');
  const snapshot = { ...fixture.empty.history.snapshot, scope: requests('history').at(-1).scope };
  await act(async () => { old.resolve({ ...fixture.empty.history, snapshot }); });
  assert.equal(get('alpha-output').textContent, '160');
  data.history = pages().history;
  await click('alpha-refresh');
  await act(async () => { window.scrollY = 32; doc.emit('scroll'); });
  assert.equal(get('alpha-freeze').attrs['aria-pressed'], 'false');
  await act(async () => { window.scrollY = 120; doc.emit('scroll'); });
  assert.equal(get('alpha-freeze').attrs['aria-pressed'], 'true');
  const probe = Promise.withResolvers();
  data.history = () => probe.promise;
  data.collection.version = '20';
  await tick(1000);
  assert.ok(requests('history').at(-1).snapshot);
  data.history = fixture.empty.history;
  await change('alpha-source', 'codex');
  await act(async () => { probe.reject('snapshot_expired'); });
  assert.equal(find('alpha-expired'), undefined);
  assert.equal(get('alpha-freeze').attrs['aria-pressed'], 'false');
});

test('一个时间桶按四类 Token 比较，零与未知分开显示，金额不参与条形长度', async t => {
  const data = structuredClone(fixture.ready);
  data.history.trend = [{ startMs: data.history.snapshot.startMs, metrics: {
    ...data.history.summary, newInput: "5", output: "20", cacheRead: null, cacheWrite: "0",
  } }];
  const { get } = await mount(t, data);
  const bars = get("alpha-trend").all().filter(el => el.tagName === "SVG" && el.attrs.role === "img");
  assert.deepEqual(bars.map(el => el.attrs["aria-label"]), ["新增输入 5", "输出 20", "缓存读取 未知", "缓存写入 0"]);
  assert.deepEqual(bars.map(el => el.all().find(child => child.attrs.fill === "currentColor")?.attrs.width),
    ["25%", "100%", undefined, "0%"]);
});

test('纽约重复小时趋势保留 UTC 桶、逐桶未知和精确估价；同快照展示命中覆盖', async t => {
  const data = pages();
  Object.assign(data.history.summary, { hit: { read: '400', input: '550', percent: 72.7, samples: 2 },
    knownCostUsd: '0.000605', pricedRecords: 2, estimated: true });
  data.history.trend = [
    { startMs: Date.parse('2025-11-02T05:00Z'), metrics: { ...data.history.summary, newInput: '100', cacheRead: '400' } },
    { startMs: Date.parse('2025-11-02T06:00Z'), metrics: fixture.ready.history.summary },
  ];
  const { get, change } = await mount(t, data);
  await change('alpha-zone', 'America/New_York');
  const trend = get('alpha-trend');
  assert.ok(trend.all().some(el => el.tagName === 'SVG' && el.attrs.role === 'img'));
  assert.match(trend.textContent, /新增输入.*输出.*缓存读.*USD/u);
  assert.match(trend.textContent, /01:00:00 GMT-4.*05:00:00\.000Z.*\$0\.000605.*01:00:00 GMT-5.*06:00:00\.000Z.*未估价/u);
  assert.match(get('alpha-dashboard').textContent, /含会话估算.*72\.7%.*覆盖 2\/3/u);
});

test('扫描和部分覆盖空态不报零用量，采集状态失败不覆盖历史；账本失败不泄露诊断', async t => {
  const data = structuredClone(fixture.ready);
  data.history = fixture.empty.history;
  data.collection.sources[0].phase = 'scanning';
  const { get, tick, root, click } = await mount(t, data);
  assert.match(root.textContent, /没有匹配的已记账记录.*不能据此判断实际用量/u);
  assert.match(root.textContent, /扫描中.*1 \/ 1.*3 行.*部分覆盖.*等待完整行/u);
  assert.ok(root.all().some(el => el.attrs['data-tool'] === 'codex' && el.attrs['data-phase'] === 'partial'));
  assert.equal(get('alpha-output').textContent, '—');
  assert.equal(get('alpha-average').textContent, '—');
  data.collection = fixture.failed.collection;
  await tick(1000);
  assert.match(root.textContent, /无法读取采集状态/u);
  assert.equal(get('alpha-records').textContent, '0');
  data.history = () => { throw new Error('private-synthetic-path'); };
  await click('alpha-refresh');
  assert.match(root.textContent, /无法读取账本/u);
  assert.doesNotMatch(root.textContent, /private-synthetic-path|\$0/u);
  assert.match(get('alpha-live').textContent, /60 tok\/s/u);
});

test('当前快照明确半开区间、命中口径与未估价数；完整短标记与失速原因可读', async t => {
  const data = pages();
  data.live.active[1].responseMark = 'synthetic-response-22';
  data.live.active[1].tokS = null;
  data.live.active[1].reason = 'waiting';
  Object.assign(data.history.summary, { pricedRecords: 1, knownCostUsd: '0',
    hit: { read: '8', input: '10', percent: 80, samples: 1 } });
  const { change, get } = await mount(t, data);
  await change('alpha-zone', 'UTC');
  const text = get('alpha-dashboard').textContent;
  assert.match(text, /\[2025-01-01 00:00:00 GMT, 2025-01-01 00:00:10 GMT\)/u);
  assert.match(text, /\$0.*2 条无法估价/u);
  assert.match(text, /80\.0%.*8 \/ 10/u);
  assert.match(get('alpha-live').textContent, /synthetic-response-22.*等待有效样本/u);
});

test('模型查询失败时选中项和同名候选仍可见，可直接切换另一来源重试', async t => {
  const data = pages();
  data.history.models.push({ source: 'codex', name: 'alpha' });
  const { get, requests, change } = await mount(t, data);
  data.history = 'invalid_request';
  await change('alpha-model', get('alpha-model').options[1].value);
  assert.equal(get('alpha-model').options.length, 3);
  assert.match(get('alpha-dashboard').textContent, /查询条件无效/u);
  data.history = fixture.empty.history;
  await change('alpha-model', get('alpha-model').options[2].value);
  assert.deepEqual(requests('history').at(-1).scope.model, { source: 'codex', name: 'alpha' });
  assert.match(get('alpha-model').textContent, /Codex · alpha/u);
});

test('全桶未知显示缺项；明确零输出与未知估价保留各自含义', async t => {
  const fixture = pages();
  const row = fixture.history.rows[0];
  Object.assign(row, {knownTokens: null, output: null, cacheRead: null, costUsd: null});
  fixture.history.rows.push({...row, id: 'zero', rawModel: 'zero-only', knownTokens: '0', output: '0'});
  const { get } = await mount(t, fixture);
  assert.match(get('alpha-rows').textContent, /first—有缺项.*输出 —.*未估价.*zero-only0有缺项.*输出 0/u);
});

test('最近完成只出现在用量记录区，统计页签保留独立实时行', async t => {
  const { get, find, click } = await mount(t, pages());
  const inUsage = () => get('alpha-dashboard').textContent;
  assert.match(inUsage(), /用量记录.*最近完成.*30 tok\/s.*first/u);
  await click('alpha-tab-models');
  assert.equal(find('alpha-recent'), undefined);
  assert.match(get('alpha-live').textContent, /60 tok\/s/u);
  await click('alpha-tab-usage');
  assert.match(get('alpha-recent').textContent, /30 tok\/s/u);
});

test('价目随采集状态切换，冻结历史时仍说明重读、沿用和无有效价，旧回包不猜来源', async t => {
  const data = pages();
  delete data.collection.prices;
  const { get, find, tick, click, calls, requests } = await mount(t, data);
  assert.equal(find('beta-prices'), undefined);
  await click('alpha-freeze');
  const count = requests('history').length;
  for (const [prices, label] of [
    ['builtin', /合成内置价/u], ['local', /本地配置已生效/u],
    ['retained', /读取失败.*沿用最后有效版/u], ['unavailable', /无有效价.*不估算/u],
  ]) {
    data.collection.prices = prices;
    await tick(1000);
    const panel = get('beta-prices');
    assert.equal(panel.tagName, 'DETAILS');
    assert.ok(!('open' in panel.attrs));
    assert.match(panel.firstChild.textContent, label);
    assert.match(panel.textContent, /隔离数据目录.*model-pricing\.json.*自动重读.*已估价历史.*保留/u);
    assert.ok(!panel.all().some(el => ['INPUT', 'BUTTON'].includes(el.tagName)));
  }
  assert.equal(requests('history').length, count);
  assert.ok(calls.every(c => c.command === 'read_dashboard' && ['collection', 'history', 'live'].includes(c.query)));
});

test('全部来源缺目录或权限提示覆盖不完整，选中可用来源清除提示，Claude 仅离线合成回放', async t => {
  const data = pages();
  const codex = data.collection.sources.find(s => s.source === 'codex');
  Object.assign(codex, { phase: 'failed', problem: 'notFound' });
  const { get, change, tick, find } = await mount(t, data);
  const notice = () => get('beta-scope').textContent;
  assert.match(notice(), /全部来源.*统计覆盖不完整/u);
  assert.match(get('alpha-dashboard').textContent, /Codex.*目录不存在/u);
  await change('alpha-source', 'kimi');
  assert.equal(find('beta-scope'), undefined);
  await change('alpha-source', 'codex');
  assert.match(notice(), /Codex.*统计覆盖不完整/u);
  await change('alpha-source', 'claude');
  assert.match(notice(), /Claude Code.*仅离线合成回放/u);
  await change('alpha-source', '');
  codex.problem = 'permissionDenied';
  await tick(1000);
  assert.match(notice(), /全部来源.*统计覆盖不完整/u);
  assert.match(get('alpha-dashboard').textContent, /Codex.*无读取权限/u);
  Object.assign(codex, { phase: 'following', problem: null });
  await tick(1000);
  assert.equal(find('beta-scope'), undefined);
});

test('采集暂停时停读实时与最近完成，历史仍可查，迟到读数及出错状态不能自行恢复', async t => {
  const { get, find, data, requests, tick, click } = await mount(t);
  const pending = Promise.withResolvers();
  data.live = () => pending.promise;
  await tick(450);
  const stopped = { ...data.collection, paused: true, prices: 'local' };
  data.collection = stopped;
  await tick(350);
  assert.match(get('alpha-paused').textContent, /采集已暂停.*恢复采集/u);
  assert.match(get('beta-prices').textContent, /恢复采集后/u);
  assert.doesNotMatch(get('alpha-dashboard').textContent, /增量跟进/u);
  assert.equal(find('alpha-live'), undefined);
  assert.equal(find('alpha-recent'), undefined);
  const before = requests('live').length;
  const reads = requests('history').length;
  await click('alpha-refresh');
  assert.equal(requests('history').length, reads + 1);
  assert.equal(get('alpha-output').textContent, '160');
  assert.equal(get('alpha-average').textContent, '32 tok/s');
  await act(async () => { pending.resolve(fixture.ready.live); });
  data.collection = { ...stopped, paused: 'no' };
  await tick(1500);
  assert.match(get('alpha-dashboard').textContent, /无法读取采集状态/u);
  assert.equal(find('alpha-live'), undefined);
  assert.equal(requests('live').length, before);
  data.live = fixture.empty.live;
  data.collection = { ...stopped, paused: false };
  await tick(800);
  assert.equal(find('alpha-paused'), undefined);
  assert.ok(requests('live').length > before);
  assert.doesNotMatch(get('alpha-live').textContent, /60 tok\/s/u);
  assert.doesNotMatch(get('alpha-recent').textContent, /30 tok\/s/u);
});

test('首次发现已暂停时无实时读取，缺省暂停标记的旧回包仍能恢复看板', async t => {
  const { get, data, requests, tick } = await mount(t, {
    ...fixture.ready, collection: { ...fixture.ready.collection, paused: true, sources: [] },
  });
  assert.match(get('alpha-paused').textContent, /采集已暂停/u);
  assert.equal(requests('live').length, 0);
  data.collection = fixture.ready.collection;
  await tick(800);
  assert.match(get('alpha-live').textContent, /60 tok\/s/u);
});

test('价目草稿跨合成样例和导入预览保留，未完成的多行编辑不丢失或重复行号', async t => {
  const data = structuredClone(fixture.ready);
  data.collection.prices = 'builtin';
  const { get, find, click, change, calls } = await mount(t, data);
  const expand = () => act(async () => {
    const details = get('beta-prices');
    details.open = true;
    details.emit('toggle');
  });
  await expand();
  await change('price-draft-0-mode', 'delete');
  assert.equal(find('price-draft-0-output'), undefined);
  await click('open-sample');
  await click('back-local');
  await expand();
  assert.match(get('price-draft').textContent, /停用 1/u);
  await click('price-draft-add');
  assert.ok(get('price-draft-error'));
  await click('open-preview');
  await click('close-preview');
  await expand();
  assert.equal(find('price-draft-0-output'), undefined);
  assert.ok(get('price-draft-1-model') && get('price-draft-error'));
  await click('price-draft-add');
  assert.ok(get('price-draft-2-model'));
  assert.ok(calls.every(call => ['read_dashboard', 'read_sample_preview'].includes(call.command)));
});

test('本机启动连接失败时不回退到合成数据', async t => {
  const { root, calls } = await mount(t, { collection: 'ledger_unavailable', nativePrices: { status: 'unavailable' } });
  assert.match(root.textContent, /暂时无法打开用量统计/);
  assert.doesNotMatch(root.textContent, /合成|样例/);
  assert.deepEqual(calls.map(c => c.query), ['collection']);
});

test('来源图标只取一次，等待时不显示替代图形，按来源复用且拒绝无效图片', async t => {
  let respond;
  const { get, click, requests } = await mount(t, {
    collection: localCollection, nativePrices: { status: 'invalid' },
    localIcons: () => new Promise(resolve => { respond = resolve; }),
    localHistory: ({ source }) => fullReply(source),
  });
  const icon = el => el.all().find(n => n.attrs.class === 'source-icon');
  const codex = 'iVBORw0KGgoAAAANSUhEUgAAAEAAAABAAAAA';
  const kimi = 'iVBORw0KGgoAAAANSUhEUgAAAEAAAABABBBB';
  for (const key of ['codex', 'antigravity_app', 'kimi']) {
    const slot = icon(get('stats-' + key));
    assert.equal(slot.tagName, 'SPAN');
    assert.equal(slot.attrs['data-state'], 'loading');
  }
  await act(async () => respond({ kimi, codex, antigravity_app: 'https://example.invalid/icon' }));
  for (const prefix of ['stats-', 'overview-']) {
    assert.equal(icon(get(prefix + 'codex')).attrs.src, 'data:image/png;base64,' + codex);
    assert.equal(icon(get(prefix + 'kimi')).attrs.src, 'data:image/png;base64,' + kimi);
    assert.equal(icon(get(prefix + 'antigravity_app')).attrs['data-state'], 'unavailable');
    assert.match(get(prefix + 'antigravity_app').textContent, /Antigravity App/);
  }
  await click('stats-codex');
  assert.equal(icon(get('stats-content')).attrs.src, 'data:image/png;base64,' + codex);
  assert.equal(requests('localHistory').length, 0);
  await click('stats-read');
  assert.equal(icon(get('overview-models')).attrs.src, 'data:image/png;base64,' + codex);
  assert.deepEqual(requests('localIcons'), [{ command: 'read_dashboard', query: 'localIcons' }]);
});

test('候选窗口固定三个来源，设置、导航、筛选和价格均无 IDE，重复读取也不会探测 IDE', async t => {
  const { root, click, get, find, requests } = await mount(t, {
    collection: localCollection, nativePrices: { status: 'ok', revision: 'a'.repeat(64), entries: [
      { scope: 'antigravity_ide', model: 'gemini-2.5-flash-lite', rates: null },
      { scope: 'codex', model: 'gpt-oss-120b', rates: null },
    ] },
    localHistory: ({ source }) => fullReply(source),
  });
  const sources = ['codex', 'antigravity_app', 'kimi'];
  const options = id => get(id).options.map(o => o.value);
  function checkSources() {
    const sidebar = get('mac-sidebar');
    assert.match(sidebar.textContent, /AUM.*Agent Usage Monitor/);
    assert.deepEqual(sidebar.all().filter(el => el.attrs['data-source']).map(el => el.attrs['data-source']), sources);
    assert.deepEqual(options('stats-client'), ['overview', ...sources]);
    assert.equal(find('stats-antigravity_ide'), undefined);
    assert.equal(find('overview-antigravity_ide'), undefined);
    assert.doesNotMatch(root.textContent, /Antigravity IDE/);
  }
  checkSources();
  for (let i = 0; i < 2; i++) {
    if (i) await click('stats-read');
    checkSources();
    assert.deepEqual(options('overview-client'), ['', ...sources]);
    assert.deepEqual(get('stats-overview').all().filter(el => el.attrs.class === 'overview-source')
      .map(el => el.attrs['data-client']), sources);
    assert.ok(get('stats-period').options.find(o => o.value === 'today')?.selected);
  }
  assert.deepEqual(requests('localOverview').map(r => r.id), [1, 2]);
  assert.equal(requests('localHistory').length, 0);
  assert.equal(requests('localSnapshot').length, 0);
  const priceButton = get('price-manager-open');
  assert.equal(priceButton.textContent, '');
  assert.ok(priceButton.all().some(el => el.tagName === 'SVG'));
  assert.equal(priceButton.attrs['aria-label'], '管理价格');
  assert.equal(priceButton.attrs.title, '管理价格');
  await click('price-manager-open');
  assert.deepEqual(options('price-scope'), ['all', ...sources]);
  const models = get('price-model').all().filter(el => el.tagName === 'OPTION').map(el => el.value);
  assert.ok(models.includes('gpt-oss-120b'));
  assert.ok(!models.includes('gemini-2.5-flash-lite'));
  checkSources();
});

test('单一来源全量统计默认今日，日期与概览同步，清空重置且不因切换日期重新读盘', async t => {
  const { click, get, find, change, requests } = await mount(t, {
    collection: localCollection,
    localHistory: ({ source }) => {
      const r = fullReply(source);
      r.asOfMs = Date.parse('2025-01-02T00:00:00+08:00');
      r.fields = ['12', '3', '8', '1', '20'].map(sum => ({ n: 1, sum }));
      r.days = [{ date: '2025-01-01', output: r.fields[2] }];
      r.history.breakdown = [{ ...group(r), model: 'gpt-5.4-mini' }];
      return r;
    },
  });
  await click('stats-codex');
  await click('stats-read');
  assert.ok(get('stats-period').options.find(o => o.value === 'today')?.selected);
  assert.equal(find('overview-client'), undefined);
  assert.equal(find('overview-models'), undefined);
  assert.equal(get('stats-history-details').attrs.open, undefined);
  assert.ok(get('stats-history-details').all().includes(get('stats-result')));
  await change('stats-period', 'all');
  assert.ok(get('overview-models'));
  assert.equal(requests('localHistory').length, 1);
  await click('stats-home');
  assert.ok(get('overview-models'));
  await click('stats-clear');
  await click('stats-codex');
  await click('stats-read');
  assert.ok(get('stats-period').options.find(o => o.value === 'today')?.selected);
  assert.equal(find('overview-models'), undefined);
  assert.equal(requests('localHistory').length, 2);
});

test('原生模型、今日总量、参考费用、分项和事件明细用同一份数据', async t => {
  const r = fullReply('antigravity_app');
  const values = ['60000','940000','300000',null,null];
  r.fields = values.map(sum => ({n:sum === null ? 0 : 1,sum}));
  const model = 'gemini-4-neon-xhigh';
  Object.assign(r.coverage, { primary:1, unique:1 });
  r.days = [{ date:'2025-01-01',output:r.fields[2] }];
  const event = {atMs:r.asOfMs, model, values, generationMs:null,firstMs:null};
  Object.assign(r.history,{nativeKeys:1, withUsage:1, events:[event],breakdown:[{...group(r),model,firstMs:null,firstCount:0,peakTenths:null}]});
  const {click,get,root} = await mount(t,{collection:localCollection,localHistory:()=>r});
  await click('stats-antigravity_app');
  await click('stats-read');
  assertCompact(get('overview-output'), '130万', '1,300,000');
  assertCompact(get('overview-uncached'), '6万', '60,000');
  assert.match(get('overview-models').textContent,/Gemini Neon \(XHigh\).*94\.0%.*\$4\.82/);
  await click('model-0');
  assert.match(get('overview-models').textContent,/缓存读取94万输出30万/);
  assert.match(root.textContent,/请求明细.*08:00:00.*Gemini Neon.*6万94万94\.0%30万130万/);
  const {validSnapshot} = await import('../../src/lib/local-stats.ts');
  for (const change of [{atMs:0},{model:'private'},{raw:'private'},{values:['0','0','1',null,null]},{firstMs:'5'},{multiResponseTurn:true}]) {
    assert.equal(validSnapshot({...r,history:{...r.history,events:[{...event,...change}]}},r.source,'all'),false);
  }
});

test('响应估算单独汇总，短响应仅参与均速，估算不回填首字，明细按请求去重', async t => {
  const r = fullReply('codex');
  const model = 'gpt-6.3-astra';
  Object.assign(r.coverage, { primary: 3, unique: 3, repeated: 0 });
  r.fields = ['900', '0', '600', '100', '1500'].map(sum => ({ n: 3, sum }));
  r.days[0].output = r.fields[2];
  const content = { tokens: '120', ms: '2000' };
  const event = { model, generationMs: null, firstMs: null };
  r.history.events = [
    { ...event, atMs: r.asOfMs, values: ['300', '0', '100', '0', '400'],
      estimate: { ms: '500', speedTenths: '2000' } },
    { ...event, atMs: r.asOfMs - 1000, values: ['300', '0', '300', '100', '600'],
      estimate: { ms: '3000', speedTenths: '1000' }, content, generationMs: '4000' },
    { ...event, atMs: r.asOfMs - 2000, values: ['300', '0', '200', '0', '500'] },
  ];
  r.history.breakdown = [{ ...group(r), model, firstCount: 0, firstMs: null,
    timed: 1, timedOutput: '300', generationMs: '4000', peakTenths: '750',
    content: { ...content, timed: 1, aggregateOnly: 0, peakTenths: '600' },
    estimate: { timed: 2, tokens: '400', ms: '3500', peakTenths: '1000' } }];
  const kimi = fullReply('kimi', '100');
  Object.assign(kimi.history.breakdown[0], { timed: 1, timedOutput: '100', generationMs: '1000',
    peakTenths: '1000', firstCount: 0, firstMs: null });
  const { click, get, change, root, requests } = await mount(t, { collection: localCollection,
    localHistory: ({ source }) => source === 'codex' ? r : source === 'kimi' ? kimi : fullReply(source) });
  assert.equal(get('overview-speed').textContent, '114.3 tok/s');
  assert.doesNotMatch(root.textContent, /Codex 含首字等待|计时显示有效条数|每个来源保留最近|只在本次窗口中保留统计|可从菜单栏手动刷新|概览前台每分钟刷新/);
  assert.equal(get('model-0').textContent, model);
  assert.equal(get('model-0').attrs['aria-expanded'], 'false');
  assert.match(get('overview-estimate').textContent, /响应估算114\.3 tok\/s计时 2\/3.*100\.0 tok\/s长响应峰值/);
  await click('stats-codex');
  assert.equal(get('overview-speed').textContent, '114.3 tok/s');
  assert.equal(get('overview-peak').textContent, '100.0 tok/s');
  assert.doesNotMatch(get('overview-results').textContent, /引擎|接入命令/);
  assert.match(get('overview-models').textContent, /平均首字.*响应估算/);
  assert.match(get('overview-models').textContent, /114\.3 tok\/s响应估算 2\/3.*100\.0 tok\/s长响应峰值/);
  await click('model-0');
  assert.equal(get('model-0').attrs['aria-expanded'], 'true');
  assert.match(get('overview-models').textContent, /正文计时 1 条.*均速 60\.0 tok\/s/);
  assert.match(get('overview-models').textContent, /响应估算 2 条.*包含推理和首字等待.*响应计时均速 75\.0 tok\/s/);
  assert.match(get('stats-result').textContent, /Codex 响应估算 114\.3 tok\/s.*覆盖 2 \/ 3 条/);
  assert.match(get('event-coverage').textContent, /匹配 3 条 · 可测速 2 条 · 有首字计时 0 条.*响应估算 2 \/ 3 条/);
  const table = () => root.all().find(e => e.attrs['aria-label'] === '请求计量明细').textContent;
  assert.match(table(), /200\.0 tok\/s响应估算.*100\.0 tok\/s响应估算.*响应 75\.0 tok\/s正文 60\.0 tok\/s/);
  for (const [key, count] of [['estimate', 2], ['speed', 2], ['first', 0], ['none', 1]]) {
    await change('event-timing', key);
    assert.equal(get('event-title').textContent, '请求明细 ' + count + ' 条');
  }
  assert.match(table(), /缺单次计时/);
  assert.equal(get('overview-output').textContent, '1,500');
  assert.equal(requests('localOverview').length, 1);
});

test('仅短响应有响应估算时不回填峰值，汇总按日期和型号筛选且独立于明细上限', async () => {
  const { summarize, speed } = await import('../../src/features/dashboard/stats-summary.ts');
  const snapshot = fullReply('codex');
  const bucket = (date, model, tokens, ms, peakTenths) => ({
    ...group(snapshot), date, model, estimate: { timed: 1, tokens, ms, peakTenths },
  });
  const base = 'gpt-6.3-astra';
  snapshot.history.breakdown = [
    bucket('2025-01-01', base, '100', '500', null),
    bucket('2024-12-31', base, '200', '2000', '1000'),
    bucket('2024-12-30', 'gpt-5.4-mini', '600', '1000', '6000'),
  ];
  snapshot.history.events = [];
  const summary = (period, model) => summarize({ codex: { snapshot, limit: 'all' } }, [], { period, model, start: '', end: '' });
  const today = summary('today');
  assert.equal(speed(today.combined.estimate), '200.0');
  assert.equal(today.combined.estimate.peak, null);
  assert.equal(today.rankings[0].estimate.peak, null);
  assert.equal(today.combined.timed, 0);
  assert.equal(today.combined.firstCount, 0);
  const model = summary('all', base);
  assert.equal(speed(model.sources.codex.estimate), '120.0');
  assert.equal(model.sources.codex.estimate.peak, 1000n);
  assert.equal(summary('all').combined.estimate.peak, 6000n);
});

test('同轮多响应可逐条匹配响应估算，Codex 刷新失败时不隐藏其他来源的请求', async t => {
  const codex = fullReply('codex');
  const model = 'gpt-6.3-astra';
  const values = ['300', '0', '100', '20', '400'];
  codex.fields = values.map(sum => ({ n: 2, sum: String(2 * Number(sum)) }));
  codex.days[0].output = codex.fields[2];
  Object.assign(codex.coverage, { primary: 2, unique: 2, repeated: 0 });
  const estimate = { ms: '500', speedTenths: '2000' };
  const common = { model, values, generationMs: null, firstMs: null, multiResponseTurn: true };
  codex.history.events = [
    { ...common, estimate, atMs: codex.asOfMs },
    { ...common, atMs: codex.asOfMs - 1000 },
  ];
  codex.history.breakdown = [{ ...group(codex), model, firstCount: 0, firstMs: null, peakTenths: null,
    estimate: { ms: estimate.ms, timed: 1, tokens: '100', peakTenths: null } }];
  const kimi = fullReply('kimi', '21');
  kimi.history.events = [{ model: null, values: kimi.fields.map(f => f.sum),
    atMs: kimi.asOfMs, generationMs: null, firstMs: null }];
  const batch = { codex, kimi, antigravity_app: fullReply('antigravity_app') };
  const { click, change, get, find, root } = await mount(t, { collection: localCollection, localOverview: () => batch });
  const table = () => root.all().find(e => e.attrs['aria-label'] === '请求计量明细').textContent;
  await click('stats-read');
  assert.equal(get('overview-speed').textContent, '200.0 tok/s');
  assert.equal(get('overview-peak').textContent, '—');
  assert.match(get('overview-models').textContent, /响应估算 1\/2—长响应峰值/);
  assert.match(get('event-coverage').textContent, /匹配 3 条 · 可测速 1 条 · 有首字计时 0 条.*响应估算 1 \/ 2 条/);
  assert.match(table(), /同轮多响应/);
  await change('event-timing', 'estimate');
  assert.match(table(), /200\.0 tok\/s响应估算/);
  assert.doesNotMatch(table(), /同轮多响应|Kimi Code/);
  batch.codex = null;
  await click('stats-read');
  assert.equal(find('overview-estimate'), undefined);
  assert.ok(!get('event-timing').options.some(o => o.value === 'estimate'));
  assert.match(table(), /Kimi Code/);
  assert.doesNotMatch(table(), /响应估算/);
  batch.codex = codex;
  await click('stats-read');
  assert.match(table(), /响应估算/);
  assert.doesNotMatch(table(), /同轮多响应|Kimi Code/);
});
