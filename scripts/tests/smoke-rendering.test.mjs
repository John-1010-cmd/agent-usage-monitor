import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

const probe = readFileSync(new URL('../../src-tauri/src/dashboard_smoke.js', import.meta.url), 'utf8');
const assertion = `${probe}(scenario, phase)`;

function select(matches) {
  return {
    querySelectorAll(selector) {
      assert.ok(Object.hasOwn(matches, selector), `unexpected selector: ${selector}`);
      return matches[selector];
    },
    querySelector(selector) {
      return this.querySelectorAll(selector)[0] ?? null;
    },
  };
}

function element(parentElement, textContent = '') {
  const el = {
    parentElement,
    style: {},
    rects: [{ left: 16, right: 96, top: 32, bottom: 60, width: 80, height: 28 }],
    childNodes: [],
    get textContent() { return this.childNodes.map(node => node.textContent).join(''); },
    getBoundingClientRect() { return this.rects[0] ?? { width: 0, height: 0 }; },
  };
  if (textContent) el.childNodes.push({ parentElement: el, data: textContent, textContent });
  return el;
}

function* textNodes(el) {
  for (const node of el.childNodes) {
    if ('data' in node) yield node;
    else yield* textNodes(node);
  }
}

function getComputedStyle(el) {
  return {
    visibility: el.style.visibility ?? (el.parentElement ? getComputedStyle(el.parentElement).visibility : 'visible'),
    opacity: el.style.opacity ?? '1',
    display: el.style.display ?? 'block',
  };
}

function render({ names = ['Kimi Code', 'Codex', 'Claude Code'], statuses = names.map(() => ['未观测']),
                  dataset = { mode: 'local', source: 'all', status: 'notInitialized' },
                  dashboard, clicks = [], scenario = 'empty', phase = 'start', syncClock,
                  viewport = { width: 960, height: 640 }, change = () => {} } = {}) {
  const main = Object.assign(element(null), { dataset });
  const title = element(element(main), dashboard?.heading ?? '未运行采集');
  const list = element(main);
  const rows = names.map(() => element(list));
  const labels = rows.map((row, i) => element(element(row), names[i]));
  const badges = rows.map((row, i) => statuses[i].map(text => element(row, text)));
  rows.forEach((row, i) => {
    const value = element(row);
    if ((['rollout', 'meters'].includes(scenario) && names[i] === 'Codex') || (scenario === 'nested' && names[i] === 'Kimi Code')) {
      const dateTime = '2025-01-02T00:12:03.456Z';
      const timestamp = new Date(dateTime);
      const local = [timestamp.getFullYear(), timestamp.getMonth() + 1, timestamp.getDate(),
        timestamp.getHours(), timestamp.getMinutes(), timestamp.getSeconds()].join(' ');
      const clock = Object.assign(element(value, syncClock ?? local), { dateTime });
      value.childNodes.push(clock);
      Object.assign(value, select({ time: [clock] }));
    } else value.childNodes.push(element(value, '尚无成功记录'));
    Object.assign(row, select({
      '.source-label [lang="en"]': [labels[i]],
      '.source-status': badges[i],
      '.sync-time': [value],
    }));
  });
  const summary = Object.fromEntries(Object.entries(dashboard?.summary ?? {}).map(([id, text]) =>
    [id, element(main, text)]));
  const body = element(main);
  body.rows = (dashboard?.models ?? []).map((model, index) => {
    const row = element(body);
    const modelCell = element(row, model);
    const detail = dashboard?.details?.[index];
    if (!detail) return Object.assign(row, { cells: [modelCell] });
    const sourceCell = element(row);
    const source = element(sourceCell, detail.source);
    sourceCell.childNodes.push(source);
    const tokenCell = element(row);
    const tokens = element(tokenCell, detail.tokens);
    tokenCell.childNodes.push(tokens, element(tokenCell, '总量完整'));
    const cost = element(row, detail.cost);
    const bucketCell = element(row);
    const buckets = Object.entries(detail.buckets).map(([label, value]) => {
      const bucket = element(bucketCell);
      const term = element(bucket, label);
      const count = element(bucket, value);
      bucket.childNodes.push(term, count);
      bucketCell.childNodes.push(bucket);
      return Object.assign(bucket, select({ dt: [term], dd: [count] }));
    });
    return Object.assign(row, { cells: [sourceCell, modelCell, tokenCell, cost, bucketCell] }, select({
      '.row-model': [modelCell], 'td [lang="en"]': [source], 'td > .numeric': [tokens], 'td.numeric': [cost],
      '.token-buckets div': buckets,
    }));
  });
  const controls = Object.fromEntries(Object.entries({ 'open-sample': '查看样例', 'back-local': '返回本机',
    'open-preview': '合成导入预览', 'close-preview': '返回本机账本',
    'source-all': '全部', 'source-kimi': 'Kimi Code', 'source-codex': 'Codex' }).map(([id, text]) =>
    [id, Object.assign(element(main, text), { click: () => clicks.push(id) })]));
  const ids = { ...summary, ...controls, 'usage-rows': dashboard && body,
    'refresh-status': dataset.mode === 'local' && dashboard ? element(main, '刷新状态') : null };
  const document = {
    ...select({
      main: [main],
      'main h1': [title],
      'main .source-list': dataset.mode === 'sample' ? [] : [Object.assign(list, { children: rows })],
      'main h1, main h2, main p': [title, element(main, dashboard?.notice ?? '')],
    }),
    getElementById(id) { return ids[id] ?? null; },
    documentElement: { clientWidth: viewport.width, clientHeight: viewport.height },
    createTreeWalker(el) {
      const nodes = textNodes(el);
      return { nextNode: () => nodes.next().value ?? null };
    },
    createRange() {
      let text;
      return {
        selectNodeContents(node) { text = node; },
        getClientRects() { return text.parentElement.rects; },
      };
    },
  };
  change({ title, rows, labels, badges, summary, controls, body });
  const window = { innerWidth: viewport.width, innerHeight: viewport.height };
  return runInNewContext(assertion, {
    scenario, phase, document, getComputedStyle, NodeFilter: { SHOW_TEXT: 4 }, window, ...window,
  }, { timeout: 1000 });
}

const sampleAll = {
  summary: {
    'record-count': '4 条', 'known-tokens': '1,149 Tokens', 'known-cost': 'US$ 0.0006066',
    'price-coverage': '2／4 条', 'incomplete-count': '1 条',
  },
  notice: '合成样例，不含个人数据',
  models: ['sample-codex-output', 'sample-codex', 'sample-kimi-cache', 'sample-kimi'],
};

const sampleCodex = {
  ...sampleAll,
  summary: { ...sampleAll.summary, 'record-count': '2', 'known-tokens': '571',
    'known-cost': '未估价', 'price-coverage': '0/2' },
  models: ['sample-codex-output', 'sample-codex'],
};
const responseDetail = {
  source: 'Codex', tokens: '46', cost: '未估价',
  buckets: { 新增输入: '未知', 缓存读取: '0', 缓存写入: '未知', 输出: '12' },
};
const rolloutDashboard = {
  heading: '已记账历史',
  summary: { 'record-count': '2', 'known-tokens': '92', 'known-cost': '未估价',
    'price-coverage': '0/2', 'incomplete-count': '0' },
  models: ['synthetic-codex', 'synthetic-codex'],
  details: [responseDetail, responseDetail],
};

function samplePhase(source, phase, dashboard, extra = {}) {
  return render({ dataset: { mode: 'sample', source, status: 'ready' }, phase, dashboard, ...extra });
}

test('只在两张预览卡和具体异常原因可见且数据准确时退出预览', () => {
  const clicks = [];
  const summary = {
    'preview-kimi': 'Kimi Code 可计入1 笔已知 27 Token 1 笔有缺项 已合并 1 条重复计量 待核对1 项模型提示未配对1 未覆盖1 项格式或计量异常1',
    'preview-codex': 'Codex 可计入1 笔已知 73 Token 已合并 1 条重复计量 待核对3 项本次计数未与响应配对1 缺少独立归属或覆盖依据1 累计计数回退1 未覆盖1 项格式或计量异常1',
  };
  const preview = change => render({ clicks, phase: 'preview-check', dataset: { mode: 'preview' },
    dashboard: { heading: '导入预览', notice: '合成数据 · 只读演练', summary }, change });
  assert.equal(preview(({ summary }) => { summary['preview-kimi'].style.visibility = 'hidden'; }), false);
  assert.equal(preview(({ summary }) => { summary['preview-codex'].childNodes[0].textContent = 'Codex 73'; }), false);
  assert.deepEqual(clicks, []);
  assert.equal(preview(), true);
  assert.deepEqual(clicks, ['close-preview']);
});

test('requires rendered preview values and newest-first models before clicking Kimi', () => {
  const clicks = [];
  assert.equal(samplePhase('all', 'sample-all', sampleAll, { clicks }), true);
  assert.deepEqual(clicks, ['source-kimi']);
  for (const dashboard of [undefined, { ...sampleAll, models: [...sampleAll.models].reverse() },
    { ...sampleAll, summary: { ...sampleAll.summary, 'known-tokens': '1,148 Tokens' } }]) {
    clicks.length = 0;
    assert.equal(samplePhase('all', 'sample-all', dashboard, { clicks }), false);
    assert.deepEqual(clicks, []);
  }
});

test('checks each source filter, unknown cost and the return to an empty local ledger', () => {
  const kimi = {
    ...sampleAll,
    summary: { ...sampleAll.summary, 'record-count': '2', 'known-tokens': '578',
      'price-coverage': '2 / 2 条', 'incomplete-count': '0' },
    models: ['sample-kimi-cache', 'sample-kimi'],
  };
  const clicks = [];
  assert.equal(samplePhase('all', 'sample-kimi', kimi, { clicks }), false, 'wait for the selected source');
  assert.equal(samplePhase('kimi', 'sample-kimi', kimi, { clicks }), true);
  assert.equal(samplePhase('codex', 'sample-codex', { ...sampleCodex,
    summary: { ...sampleCodex.summary, 'known-cost': '$0' } }, { clicks }), false, 'unknown is not zero');
  assert.equal(samplePhase('codex', 'sample-codex', sampleCodex, { clicks }), true);
  assert.equal(samplePhase('all', 'sample-all-again', sampleAll, { clicks }), true);
  assert.equal(render({ phase: 'return', clicks }), true);
  assert.deepEqual(clicks, ['source-codex', 'source-all', 'back-local']);
});

test('opens preview from, and returns to, the distinct stored Codex ledger', () => {
  const dashboard = {
    heading: '本机已记账历史',
    summary: { 'record-count': '1', 'known-tokens': '43 Tokens', 'known-cost': '—',
      'price-coverage': '0 / 1', 'incomplete-count': '0' },
    models: ['stored-codex'],
  };
  const clicks = [];
  const opts = { dataset: { mode: 'local', source: 'all', status: 'ready' },
    scenario: 'stored', dashboard, clicks };
  assert.equal(render(opts), true);
  assert.equal(render({ ...opts, phase: 'return' }), true);
  assert.equal(render({ ...opts, phase: 'return', dashboard: sampleAll }), false);
  assert.equal(render({ scenario: 'stored', phase: 'return' }), false);
  assert.deepEqual(clicks, ['open-sample']);
});

function rolloutPhase(source, phase, dashboard = rolloutDashboard, extra = {}) {
  return render({ dataset: { mode: 'local', source, status: 'ready' },
    scenario: 'rollout', phase, dashboard, ...extra });
}

test('enters preview from the local rollout Codex filter and returns to the rollout ledger', () => {
  const clicks = [];
  const preview = { scenario: 'rollout', clicks };
  assert.equal(rolloutPhase('all', 'start', rolloutDashboard, { clicks }), true);
  assert.equal(rolloutPhase('all', 'local-codex', rolloutDashboard, { clicks }), false);
  assert.equal(rolloutPhase('codex', 'local-codex', rolloutDashboard, { clicks }), true);
  assert.equal(samplePhase('codex', 'sample-codex-entry', sampleCodex, preview), true);
  assert.equal(samplePhase('all', 'sample-all', sampleAll, preview), true);
  assert.equal(samplePhase('all', 'sample-all-again', sampleAll, preview), true);
  assert.equal(rolloutPhase('all', 'return', { ...sampleAll, heading: rolloutDashboard.heading }, { clicks }), false);
  assert.equal(rolloutPhase('all', 'return', rolloutDashboard, { clicks }), true);
  assert.deepEqual(clicks, ['source-codex', 'open-sample', 'source-all', 'source-kimi', 'back-local']);
});

test('requires each rollout row to visibly report Codex, 46 tokens, 12 output and no estimate', () => {
  const clicks = [];
  for (const [detail, reason] of [
    [{ ...responseDetail, tokens: '45' }, 'summary is not a substitute for the per-row total'],
    [{ ...responseDetail, buckets: { ...responseDetail.buckets, 新增输入: '12', 输出: '11' } },
      '12 in another bucket is not 12 output tokens'],
    [{ ...responseDetail, cost: '$0' }, 'a zero price is not unestimated'],
    [{ ...responseDetail, source: 'Kimi Code' }, 'the row itself must be from Codex'],
  ]) {
    const dashboard = { ...rolloutDashboard, details: [responseDetail, detail] };
    assert.equal(rolloutPhase('codex', 'local-codex', dashboard, { clicks }), false, reason);
  }
  assert.equal(rolloutPhase('all', 'return', rolloutDashboard, { clicks, change({ body }) {
    const output = body.rows[1].querySelectorAll('.token-buckets div').at(-1);
    output.querySelector('dd').style.visibility = 'hidden';
  } }), false, 'an invisible output value is not evidence after returning from preview');
  assert.deepEqual(clicks, []);
});

test('accepts the M0 page with all three named sources', () => {
  assert.equal(render(), true);
});

test('does not mistake loading or an IPC failure for an absent ledger', () => {
  for (const status of ['loading', 'error', undefined]) {
    assert.equal(render({ dataset: { mode: 'local', source: 'all', status } }), false,
      'the M0 texts alone cannot prove an absent local ledger');
  }
});

test('rejects a renamed source despite three unobserved badges', () => {
  assert.equal(render({ names: ['Kimi Code', 'Codex', 'Unknown Code'] }), false,
    'a renamed source must not be reported ready');
});

test('rejects duplicate source identities despite three unobserved badges', () => {
  assert.equal(render({ names: ['Kimi Code', 'Codex', 'Codex'] }), false,
    'each of the three expected sources must appear exactly once');
});

test('rejects a source whose unobserved badge has moved to another row', () => {
  assert.equal(render({ statuses: [['未观测', '未观测'], [], ['未观测']] }), false,
    'each named source must have its own unobserved badge');
});

test('rejects a title hidden by visibility despite its layout height', () => {
  assert.equal(render({ change({ title }) { title.parentElement.style.visibility = 'hidden'; } }), false,
    'the heading text must be visible even when a hidden section has layout');
});

test('rejects a source name inside a fully transparent ancestor', () => {
  assert.equal(render({ change({ labels }) { labels[2].parentElement.style.opacity = '0'; } }), false,
    'a label with its own opacity 1 is still invisible under opacity 0');
});

test('rejects a badge whose text is display:none even if its shell still has a box', () => {
  assert.equal(render({ change({ badges }) {
    const badge = badges[1][0];
    const hidden = element(badge, '未观测');
    hidden.style.display = 'none';
    hidden.rects = [];
    badge.childNodes = [hidden];
  } }), false, 'laid-out badge chrome is not evidence of rendered text');
});

test('accepts a scrollable source row below the fold at a narrow window size', () => {
  assert.equal(render({ viewport: { width: 360, height: 300 }, change({ rows, labels, badges }) {
    const belowFold = [{ left: 16, right: 96, top: 520, bottom: 548, width: 80, height: 28 }];
    rows[2].rects = labels[2].rects = badges[2][0].rects = belowFold;
  } }), true, 'rendered text does not need to intersect the initial viewport');
});

test('the rollout probe requires the rendered clock, not just the right history or a timestamp attribute', () => {
  assert.equal(rolloutPhase('all', 'return', rolloutDashboard, { syncClock: '尚无成功记录' }), false);
  assert.equal(rolloutPhase('all', 'return', rolloutDashboard, { syncClock: '2000/01/03 08:00:01' }), false);
  assert.equal(rolloutPhase('all', 'return', rolloutDashboard, { syncClock: '2025/01/02 08:12:04' }), false);
});

const nestedDashboard = {
  heading: '已记账历史',
  summary: { 'record-count': '1', 'known-tokens': '66', 'known-cost': '未估价',
    'price-coverage': '0/1', 'incomplete-count': '1' },
  models: ['synthetic-loop'],
  details: [{ source: 'Kimi Code', tokens: '66', cost: '未估价',
    buckets: { 新增输入: '36', 缓存读取: '12', 缓存写入: '未知', 输出: '18' } }],
};

test('nested Kimi import needs one visible step, its model, unknown write and Kimi sync time', () => {
  const clicks = [];
  const local = (source, phase, dashboard = nestedDashboard) => render({
    dataset: { mode: 'local', source, status: 'ready' }, scenario: 'nested', dashboard, phase, clicks,
  });
  assert.equal(local('all', 'start'), true);
  assert.equal(local('kimi', 'local-kimi'), true);
  assert.equal(samplePhase('kimi', 'sample-kimi-entry', { ...sampleAll,
    summary: { ...sampleAll.summary, 'record-count': '2', 'known-tokens': '578',
      'price-coverage': '2 / 2 条', 'incomplete-count': '0' },
    models: ['sample-kimi-cache', 'sample-kimi'],
  }, { scenario: 'nested', clicks }), true);
  const detail = nestedDashboard.details[0];
  for (const bad of [{ ...detail, source: 'Codex' }, { ...detail, tokens: '84' },
    { ...detail, cost: '$0' }, { ...detail, buckets: { ...detail.buckets, 缓存写入: '0' } }]) {
    assert.equal(local('all', 'return', { ...nestedDashboard, details: [bad] }), false);
  }
  assert.equal(local('all', 'return'), true);
  assert.deepEqual(clicks, ['source-kimi', 'open-sample', 'source-all']);
});

test('three Codex meter forms resolve to two visible, unpriced calls, not three charges', () => {
  const clicks = [];
  const call = { source: 'Codex', tokens: '50', cost: '未估价',
    buckets: { 新增输入: '未知', 缓存读取: '16', 缓存写入: '未知', 输出: '10' } };
  const dashboard = { ...rolloutDashboard, summary: { ...rolloutDashboard.summary, 'known-tokens': '100' },
    models: ['synthetic-meters', 'synthetic-meters'], details: [call, call] };
  const local = (source, phase, overrides = {}) => render({
    dataset: { mode: 'local', source, status: 'ready' }, scenario: 'meters',
    phase, dashboard: { ...dashboard, ...overrides }, clicks,
  });
  assert.equal(local('all', 'start'), true);
  assert.equal(local('codex', 'local-codex'), true);
  assert.equal(samplePhase('codex', 'sample-codex-entry', sampleCodex, { scenario: 'meters', clicks }), true);
  for (const bad of [{ ...call, tokens: '69' }, { ...call, cost: '$0' },
    { ...call, buckets: { ...call.buckets, 输出: '13' } },
    { ...call, buckets: { ...call.buckets, 缓存读取: '0' } },
    { ...call, buckets: { ...call.buckets, 缓存写入: '0' } }]) {
    assert.equal(local('all', 'return', { details: [bad, call] }), false);
  }
  assert.equal(local('all', 'return'), true);
  assert.deepEqual(clicks, ['source-codex', 'open-sample', 'source-all']);
});
