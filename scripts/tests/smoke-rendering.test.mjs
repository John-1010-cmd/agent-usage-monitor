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
    getClientRects() { return this.rects; },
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

const baseSources = ['Kimi Code', 'Codex', 'Claude Code'];
const allSources = [...baseSources, 'Antigravity App', 'Antigravity IDE'];

test('Antigravity 合成采集的总额和逐笔金额都必须显示未估价', () => {
  const alpha = readFileSync(new URL('../../src-tauri/src/alpha_smoke.js', import.meta.url), 'utf8');
  const app = ['Antigravity App', 22];
  const ide = ['Antigravity IDE', 9];
  for (const [phase, source, records, output, known, incomplete] of [
    ['ag-ready', '', [app, ide], 16, 31, 1],
    ['ag-app-check', 'antigravity_app', [app], 7, 22, 0],
    ['ag-ide-check', 'antigravity_ide', [ide], 9, 9, 1],
    ['ag-append', 'antigravity_ide', [ide, ['Antigravity IDE', 5]], 14, 14, 2],
  ]) {
    const main = element(null);
    const body = element(main);
    body.rows = records.map(([label, tokens]) => {
      const row = element(body);
      const cells = ['', label, 'gemini-example', String(tokens), '未估价'].map(text => element(row, text));
      return Object.assign(row, { cells }, select({ '.row-model': [cells[2]], b: [element(cells[3], String(tokens))] }));
    });
    const ids = {
      'alpha-dashboard': main, 'alpha-source': { value: source }, 'alpha-rows': body,
      'alpha-records': element(main, String(records.length)), 'alpha-output': element(main, String(output)),
      'alpha-known': element(main, String(known)), 'alpha-incomplete': element(main, `${incomplete} 条缺项`),
      'alpha-cost': element(main, '未估价'), 'beta-scope': element(main, '暂不提供实时测速'),
    };
    const progress = {};
    for (const client of ['antigravity_app', 'antigravity_ide']) {
      const selector = `[data-tool="${client}"]`;
      progress[selector] = [{ dataset: { phase: 'following' } }];
      progress[selector + ' summary'] = [element(main, '增量跟进')];
    }
    const document = {
      ...select(progress), body, documentElement: { scrollWidth: 960 },
      getElementById: id => ids[id] ?? null,
    };
    const verify = () => runInNewContext(`${alpha}(phase)`,
      { phase, document, getComputedStyle, window: { innerWidth: 960 } }, { timeout: 1000 });
    assert.equal(verify(), true, phase);
    for (const cost of [ids['alpha-cost'], ...body.rows.map(row => row.cells[4])]) {
      cost.childNodes[0].textContent = '$0';
      assert.equal(verify(), false, phase);
      cost.childNodes[0].textContent = '未估价';
      cost.style.visibility = 'hidden';
      assert.equal(verify(), false, phase);
      delete cost.style.visibility;
    }
  }
});

function render({ dataset = { mode: 'local', source: 'all', status: 'notInitialized' },
                  names = dataset.status === 'notInitialized' ? allSources : baseSources, statuses = names.map(() => ['未观测']),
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
    'source-all': '全部', 'source-kimi': 'Kimi Code', 'source-codex': 'Codex',
    'source-antigravity_app': 'Antigravity App', 'source-antigravity_ide': 'Antigravity IDE' }).map(([id, text]) =>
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
    documentElement: { clientWidth: viewport.width, clientHeight: viewport.height, scrollWidth: viewport.width },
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

test('格式核对探针在两端用量、计时降级及补正前后都可见时才通过', () => {
  const summary = {
    'review-kimi': 'Kimi Code Desktop 1.7.1 macOS 参照版本 · 待验证 可核对用量1笔已知160Token1笔有缺项 · 1份输入 · 2条有效计量 · 1个独立响应键 文件内同键合并1条 · 跨文件复现0次 · 账本未变0笔 模型覆盖1/1计时覆盖0/1 流式时长仅为候选，未采信。估价覆盖 新增 0/1 与合成基线相比新增1笔 · 已知160Token · 模型1/1 · 1笔有缺项补正前0笔补正后0笔撤销0笔 待核对1项模型提示未配对1 未覆盖缺口0项',
    'review-codex': 'Codex Desktop 26.1215.22330 macOS 参照版本 · 待验证 可核对用量1笔已知200Token1份输入 · 2条有效计量 · 1个独立响应键 文件内同键合并1条 · 跨文件复现0次 · 账本未变0笔 模型覆盖1/1计时覆盖0/1任务耗时和首字等待均不作为生成时长。估价覆盖 补正前 0/1 · 补正后 0/1 与合成基线相比新增0笔补正前1笔 · 已知90Token · 模型0/1 · 1笔有缺项补正后1笔 · 已知200Token · 模型1/1撤销0笔 待核对1项本次计数未与响应配对1 未覆盖缺口0项',
  };
  const verify = change => render({ phase: 'review-check', dataset: { mode: 'preview' },
    dashboard: { heading: '导入预览', notice: '合成数据 · 只读演练', summary }, change });
  assert.equal(verify(), true);
  assert.equal(verify(({summary}) => { summary['review-kimi'].style.display = 'none'; }), false);
  for (const text of ['1份输入', '2条有效计量', '1个独立响应键', '同键合并1条', '跨文件复现0次', '账本未变0笔', '计时覆盖0/1', '补正前1笔', '已知200Token', '待验证']) {
    assert.equal(verify(({summary}) => {
      const node = summary['review-codex'].childNodes[0];
      node.textContent = node.textContent.replace(text, 'err');
    }), false);
  }
});

test('只在四张预览卡和具体异常原因可见且数据准确时退出预览', () => {
  const clicks = [];
  const summary = {
    'preview-kimi': 'Kimi Code 可计入1 笔已知 27 Token 1 笔有缺项 已合并 1 条重复计量 待核对1 项模型提示未配对1 未覆盖1 项格式或计量异常1',
    'preview-codex': 'Codex 可计入1 笔已知 73 Token 已合并 1 条重复计量 待核对3 项本次计数未与响应配对1 缺少独立归属或覆盖依据1 累计计数回退1 未覆盖1 项格式或计量异常1',
    'antigravity-preview': 'Google Antigravity · 合成预览 真实版本待验证。',
    'preview-antigravity_app': 'Antigravity App 可计入1 笔已知 22 Token 已合并 1 条重复计量 待核对0 项 未覆盖0 项',
    'preview-antigravity_ide': 'Antigravity IDE 可计入1 笔已知 9 Token 1 笔有缺项 · 已合并 0 条重复计量 待核对1 项缺少独立归属或覆盖依据1 未覆盖0 项',
  };
  const preview = change => render({ clicks, phase: 'preview-check', dataset: { mode: 'preview' },
    dashboard: { heading: '导入预览', notice: '合成数据 · 只读演练', summary }, change });
  assert.equal(preview(({ summary }) => { summary['preview-kimi'].style.visibility = 'hidden'; }), false);
  assert.equal(preview(({ summary }) => { summary['preview-codex'].childNodes[0].textContent = 'Codex 73'; }), false);
  for (const [id, label] of [['antigravity-preview', '真实版本待验证'], ['preview-antigravity_app', '22 Token'],
    ['preview-antigravity_ide', '有缺项'], ['preview-antigravity_ide', '缺少独立归属或覆盖依据']]) {
    assert.equal(preview(({ summary }) => {
      const node = summary[id].childNodes[0];
      node.textContent = node.textContent.replace(label, '错误');
    }), false);
  }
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

test('requires both Antigravity clients alongside the three original source labels and filters', () => {
  assert.equal(render(), true);
  assert.equal(render({ names: baseSources }), false);
  assert.equal(render({ change({ controls }) { controls['source-antigravity_app'].style.display = 'none'; } }), false);
});

test('does not mistake loading or an IPC failure for an absent ledger', () => {
  for (const status of ['loading', 'error', undefined]) {
    assert.equal(render({ dataset: { mode: 'local', source: 'all', status } }), false,
      'the M0 texts alone cannot prove an absent local ledger');
  }
});

test('rejects a renamed source despite five unobserved badges', () => {
  assert.equal(render({ names: [...baseSources, 'Antigravity App', 'Unknown Code'] }), false,
    'a renamed source must not be reported ready');
});

test('rejects duplicate source identities despite five unobserved badges', () => {
  assert.equal(render({ names: [...baseSources, 'Antigravity IDE', 'Antigravity IDE'] }), false,
    'each of the expected sources must appear exactly once');
});

test('rejects a source whose unobserved badge has moved to another row', () => {
  assert.equal(render({ statuses: [['未观测', '未观测'], [], ['未观测'], ['未观测'], ['未观测']] }), false,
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
