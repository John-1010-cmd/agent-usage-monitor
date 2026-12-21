import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';

// Use the real React view without launching a WebView or adding a DOM package.
const src = new URL('../../src/', import.meta.url).href;
const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (context.parentURL?.startsWith(src) && specifier.startsWith('.')) {
      const url = new URL(specifier, context.parentURL);
      for (const extension of ['.ts', '.tsx']) {
        const candidate = new URL(url.href + extension);
        if (existsSync(candidate)) return nextResolve(candidate.href, context);
      }
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (!url.startsWith(src) || !/\.tsx?$/u.test(url)) return nextLoad(url, context);
    const { outputText } = ts.transpileModule(readFileSync(new URL(url), 'utf8'), {
      compilerOptions: {
        module: ts.ModuleKind.ESNext,
        target: ts.ScriptTarget.ES2022,
        jsx: ts.JsxEmit.ReactJSX,
        verbatimModuleSyntax: true,
      },
      fileName: fileURLToPath(url),
    });
    return { format: 'module', source: outputText, shortCircuit: true };
  },
});

const { App } = await import('../../src/App.tsx');
const { DashboardScreen } = await import('../../src/features/dashboard/DashboardScreen.tsx');
const { createDashboard } = await import('../../src/features/dashboard/dashboard-state.ts');

function show(dashboard) {
  return renderToStaticMarkup(createElement(DashboardScreen, { dashboard }));
}

function assertReloadButton(html) {
  // The refresh glyph is decorative. Keep the full action name and the
  // requirement that the user can still activate it after a failed read.
  assert.match(html, /<button type="button" class="control reload-page"><svg[^>]*aria-hidden="true"[^>]*><path[^>]*><\/path><\/svg>重新加载第 1 页<\/button>/u);
}

function nativeHistory(t, history) {
  native(t, (command, args) => command === 'read_sync_status' ? Promise.resolve(times()) : history(command, args));
}

function native(t, invoke) {
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'window');
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: { __TAURI__: { core: { invoke } } },
  });
  t.after(() => {
    if (previous) Object.defineProperty(globalThis, 'window', previous);
    else delete globalThis.window;
  });
}

function firstPage(mode, source = 'all') {
  return { mode, source, page: 1, snapshot: null };
}

function ready(request, overrides = {}) {
  const { mode, source, page, snapshot } = request;
  return {
    status: 'ready', mode,
    data: {
      page, pageCount: 1, rows: [],
      snapshot: snapshot ?? { mode, source, watermark: '9', revision: '1', digest: 'test-snapshot' },
      summary: { records: 0, knownTokens: '0', incompleteTokenRecords: 0, knownCostUsd: null, pricedRecords: 0 },
      ...overrides,
    },
  };
}

const oneRowSummary = {
  records: 1, knownTokens: '9007199254740993', incompleteTokenRecords: 0, knownCostUsd: '0', pricedRecords: 1,
};

function row(overrides = {}) {
  return {
    id: 'internal-row-id-never-visible', source: 'kimi', occurredAtMs: '1735689600000',
    sessionMark: 'k-7c9e', rawModel: 'z-test-model', knownTokens: '9007199254740993',
    tokensComplete: true, newInput: '9007199254740980', cacheRead: '8', cacheWrite: '5', output: '0',
    costUsd: '0', ...overrides,
  };
}

test.after(() => hooks.deregister());

test('首次读取本机账本前不猜测状态，仍提供合成样例入口', () => {
  const html = renderToStaticMarkup(createElement(App));
  assert.match(html, /id="open-sample"[^>]*>查看合成样例/u);
  assert.match(html, /正在读取本机账本/u);
  assert.doesNotMatch(html, /未运行采集|data-status=|id="record-count"/u);
});

// The same actions used by the main-window controls, with only the public Tauri bridge replaced.
test('从本机未初始化进入并退出样例：用原生响应展示精确汇总和逐条原序明细', async (t) => {
  const dashboard = createDashboard();
  const calls = [];
  native(t, (command, args) => {
    assert.equal(command, 'read_dashboard');
    calls.push(args);
    return Promise.resolve(args.request.mode === 'local'
      ? { status: 'notInitialized', mode: 'local' }
      : ready(args.request, {
        summary: { records: 3, knownTokens: '9007199254740994', incompleteTokenRecords: 1,
          knownCostUsd: '0.000000000001001', pricedRecords: 2 },
        rows: [row(), row({ id: 'second-internal-id', source: 'codex', occurredAtMs: '1735689660000',
          sessionMark: null, rawModel: 'a-test-model', knownTokens: '1', tokensComplete: false,
          newInput: null, cacheRead: null, cacheWrite: null, output: '1', costUsd: null })],
      }));
  });

  await dashboard.refresh();
  const local = show(dashboard);
  assert.match(local, /data-mode="local" data-source="all" data-status="notInitialized"/u);
  assert.match(local, /<h1[^>]*>未运行采集<\/h1>/u);
  assert.deepEqual([...local.matchAll(/<li class="source">.*?lang="en">([^<]+)<\/span>.*?class="source-status">([^<]+)<\/span>/gu)]
    .map(([, name, status]) => [name, status]), [['Kimi Code', '未观测'], ['Codex', '未观测'], ['Claude Code', '未观测'],
      ['Antigravity App', '未观测'], ['Antigravity IDE', '未观测']]);

  await dashboard.selectMode('sample');
  const sample = show(dashboard);
  assert.match(sample, /data-mode="sample" data-source="all" data-status="ready"/u);
  assert.match(sample, /合成样例 · 非个人数据/u);
  assert.match(sample, /id="back-local"[^>]*>返回本机账本/u);
  assert.match(sample, /id="record-count"[^>]*>3</u);
  assert.match(sample, /id="known-tokens"[^>]*>9,007,199,254,740,994</u);
  assert.match(sample, /id="incomplete-count"[^>]*>1</u);
  assert.match(sample, /id="known-cost"[^>]*>\$0\.000000000001001</u);
  assert.match(sample, /id="price-coverage"[^>]*>2\/3</u);
  assert.match(sample, /本机时区/u);
  const tbody = /<tbody id="usage-rows">(.*?)<\/tbody>/u.exec(sample)?.[1];
  assert.ok(tbody, 'ready view contains row text');
  assert.match(tbody, /k-7c9e.*z-test-model.*9,007,199,254,740,993.*\$0<.*a-test-model.*有缺项.*未估价/u);
  assert.match(tbody, /新增输入.*9,007,199,254,740,980.*缓存读取.*>8<.*缓存写入.*>5<.*输出.*>0</u);
  assert.doesNotMatch(sample, /internal-row-id-never-visible|second-internal-id/u);

  await dashboard.selectMode('local');
  assert.match(show(dashboard), /data-status="notInitialized"/u);
  assert.deepEqual(calls, [firstPage('local'), firstPage('sample'), firstPage('local')].map(request => ({ request })));
});

test('分页沿用冻结快照；切换来源或模式从第 1 页读取新快照', async (t) => {
  const dashboard = createDashboard();
  const frozen = { mode: 'local', source: 'all', watermark: '26', revision: '4', digest: 'frozen-local-all' };
  const calls = [];
  nativeHistory(t, (command, { request }) => {
    assert.equal(command, 'read_dashboard');
    calls.push(request);
    return Promise.resolve(request.mode === 'local' && request.source === 'all'
      ? ready(request, { pageCount: 2, snapshot: frozen, rows: [row({ rawModel: request.page === 1 ? 'first-page-model' : 'second-page-model' })],
        summary: { records: 21, knownTokens: '32', incompleteTokenRecords: 1, knownCostUsd: '0', pricedRecords: 20 } })
      : ready(request));
  });

  await dashboard.refresh();
  const pageOne = show(dashboard);
  assert.match(pageOne, /id="source-all"[^>]*aria-pressed="true"/u);
  assert.match(pageOne, /id="source-kimi"/u);
  assert.match(pageOne, /id="source-codex"/u);
  assert.match(pageOne, /第 1 \/ 2 页/u);
  assert.match(pageOne, /aria-disabled="true"[^>]*>上一页/u);

  await dashboard.movePage(1);
  const pageTwo = show(dashboard);
  assert.match(pageTwo, /第 2 \/ 2 页/u);
  assert.match(pageTwo, /aria-disabled="true"[^>]*>下一页/u);
  assert.match(pageTwo, /second-page-model/u);
  assert.doesNotMatch(pageTwo, /first-page-model/u);
  assert.match(pageTwo, /id="record-count"[^>]*>21</u);
  await dashboard.movePage(-1);
  assert.match(show(dashboard), /first-page-model/u);
  await dashboard.movePage(1);

  await dashboard.selectSource('codex');
  const empty = show(dashboard);
  assert.match(empty, /data-mode="local" data-source="codex" data-status="ready"/u);
  assert.match(empty, /id="source-codex"[^>]*aria-pressed="true"/u);
  assert.match(empty, /没有符合当前来源筛选的已记账记录。不能据此判断实际用量。/u);
  assert.match(empty, /id="known-cost"[^>]*>未估价</u);
  assert.match(empty, /<tbody id="usage-rows"><\/tbody>/u);
  assert.doesNotMatch(empty, /未运行采集|second-page-model/u);

  await dashboard.selectMode('sample');
  assert.match(show(dashboard), /data-mode="sample" data-source="codex" data-status="ready".*合成样例 · 非个人数据/u);
  assert.deepEqual(calls, [
    firstPage('local'),
    { ...firstPage('local'), page: 2, snapshot: frozen },
    { ...firstPage('local'), snapshot: frozen },
    { ...firstPage('local'), page: 2, snapshot: frozen },
    firstPage('local', 'codex'),
    firstPage('sample', 'codex'),
  ]);
});

test('翻页时保持原页；冻结快照失效不拼接新版、不跳页，用户可重新加载', async (t) => {
  const dashboard = createDashboard();
  const calls = [];
  nativeHistory(t, (command, { request }) => {
    assert.equal(command, 'read_dashboard');
    calls.push(request);
    return request.page === 2 ? Promise.reject('snapshot_expired')
      : Promise.resolve(ready(request, { pageCount: 3, rows: [row()], summary: { ...oneRowSummary, records: 42 } }));
  });
  await dashboard.refresh();
  const failedPage = dashboard.movePage(1);
  const busy = show(dashboard);
  assert.match(busy, /正在读取本机账本第 2 页/u);
  assert.match(busy, /z-test-model/u, 'the current page stays readable during a frozen page turn');
  await failedPage;
  const expired = show(dashboard);
  assert.match(expired, /role="alert"[^>]*>.*冻结快照已过期/u);
  assert.match(expired, /第 2 页未读取/u);
  assertReloadButton(expired);
  assert.match(expired, /仍显示第 1 \/ 3 页/u);
  assert.match(expired, /z-test-model/u, 'the frozen first page is kept until the user explicitly reloads');
  assert.doesNotMatch(expired, /data-status="ready"|未运行采集/u);
  assert.equal(calls.length, 2, 'there was no automatic retry or page change');

  await dashboard.refresh();
  assert.deepEqual(calls[2], firstPage('local'));
  const reloaded = show(dashboard);
  assert.match(reloaded, /data-status="ready".*第 1 \/ 3 页/u);
  assert.doesNotMatch(reloaded, /冻结快照已过期/u);
});

test('快速改变筛选和模式时，不发布过时的成功或错误', async (t) => {
  const dashboard = createDashboard();
  const pending = [];
  nativeHistory(t, (command, { request }) => {
    assert.equal(command, 'read_dashboard');
    const wait = Promise.withResolvers();
    pending.push({ request, ...wait });
    return wait.promise;
  });

  const local = dashboard.refresh();
  const kimi = dashboard.selectSource('kimi');
  const sample = dashboard.selectMode('sample');
  assert.deepEqual(pending.map(({ request }) => request), [
    firstPage('local'), firstPage('local', 'kimi'), firstPage('sample', 'kimi'),
  ]);
  assert.match(show(dashboard), /合成样例 · 非个人数据.*正在读取合成样例/u);
  assert.doesNotMatch(show(dashboard), /data-status=|id="record-count"/u);

  pending[2].resolve(ready(pending[2].request, { rows: [row({ rawModel: 'latest-model' })], summary: oneRowSummary }));
  await sample;
  const latest = show(dashboard);
  assert.match(latest, /data-mode="sample" data-source="kimi" data-status="ready".*latest-model/u);
  pending[1].reject('incompatible_schema');
  pending[0].resolve({ status: 'notInitialized', mode: 'local' });
  await Promise.all([local, kimi]);
  assert.equal(show(dashboard), latest);
});

test('非契约错误不显示路径，也不把读不到的账本报成未初始化或 $0', async (t) => {
  const dashboard = createDashboard();
  const calls = [];
  nativeHistory(t, (command, { request }) => {
    assert.equal(command, 'read_dashboard');
    calls.push(request);
    return calls.length === 1
      ? Promise.reject(new Error('test-only /PRIVATE/ledger.sqlite3 could not be opened'))
      : Promise.resolve(ready(request));
  });

  await dashboard.refresh();
  const error = show(dashboard);
  assert.match(error, /role="alert"[^>]*>.*无法读取当前账本/u);
  assertReloadButton(error);
  assert.doesNotMatch(error, /PRIVATE|ledger\.sqlite3|未运行采集|record-count|\$0|data-status=/u);
  await dashboard.refresh();
  const empty = show(dashboard);
  assert.match(empty, /data-mode="local" data-source="all" data-status="ready"/u);
  assert.match(empty, /当前账本没有可展示的已记账记录。不能据此判断实际用量。/u);
  assert.deepEqual(calls, [firstPage('local'), firstPage('local')]);
});

test('逐笔明细不展示误入相关字段的本机路径或原生会话长标识', async (t) => {
  const dashboard = createDashboard();
  nativeHistory(t, (_command, { request }) => Promise.resolve(ready(request, {
    summary: oneRowSummary,
    rows: [row({ rawModel: '/PRIVATE/project/model', sessionMark: 'fdd6bcaa-9ea5-11ef-9373-abcdef012345' })],
  })));
  await dashboard.refresh();
  const html = show(dashboard);
  assert.match(html, /data-status="ready"/u);
  assert.match(html, /<tbody id="usage-rows"><tr>/u);
  assert.doesNotMatch(html, /PRIVATE|fdd6bcaa/u);
});

test('没有正式 Tauri 桥时，本机与样例均报告读取失败而不伪造读数', async () => {
  const dashboard = createDashboard();
  await dashboard.refresh();
  assert.match(show(dashboard), /role="alert"[^>]*>.*无法读取当前账本/u);
  await dashboard.selectMode('sample');
  const sample = show(dashboard);
  assert.match(sample, /合成样例 · 非个人数据.*无法读取当前账本/u);
  assert.doesNotMatch(sample, /未运行采集|record-count|usage-rows|data-status=/u);
});

function times(overrides = {}) {
  return { status: 'ready', lastSuccessMs: { kimi: null, codex: null, claude: null, ...overrides } };
}

test('本机来源状态只取各自的成功时间，0 是有效时刻，样例不查询也不展示本机状态', async (t) => {
  const dashboard = createDashboard();
  const calls = [];
  native(t, async (command, args) => {
    calls.push([command, args]);
    if (command === 'read_sync_status') return times({ codex: '1735776723456', claude: '0' });
    return ready(args.request, { rows: [row()], summary: oneRowSummary });
  });
  await dashboard.refresh();
  const local = show(dashboard);
  assert.deepEqual(calls, [['read_dashboard', { request: firstPage('local') }], ['read_sync_status', {}]]);
  assert.match(local, /最近成功同步/u);
  assert.match(local, /id="sync-kimi"[^>]*>尚无成功记录</u);
  assert.match(local, /id="sync-codex"[^>]*><time dateTime="2025-01-02T00:12:03.456Z">/u);
  assert.match(local, /id="sync-claude"[^>]*><time dateTime="1970-01-01T00:00:00.000Z">/u);
  assert.doesNotMatch(local, /上次新增|同步成功率|正在采集/u);
  await dashboard.selectMode('sample');
  assert.doesNotMatch(show(dashboard), /最近成功同步|id="sync-|2025-01-02T00:12:03/u);
  assert.deepEqual(calls.slice(2), [['read_dashboard', { request: firstPage('sample') }]]);
  await dashboard.selectMode('local');
  assert.equal(calls.filter(([name]) => name === 'read_sync_status').length, 2);
});

test('在冻结的第二页只刷新来源状态，不重读历史、不改筛选；状态失败保留明细且不显示原始错误', async (t) => {
  const dashboard = createDashboard();
  const history = [];
  let attempts = 0;
  native(t, async (command, args) => {
    if (command === 'read_sync_status') {
      attempts += 1;
      if (attempts === 2) throw new Error('SENTINEL /Users/private/usage.sqlite3');
      return attempts === 1 ? times() : times({ kimi: '1735689600000' });
    }
    history.push(args.request);
    return ready(args.request, { pageCount: 2, rows: [row()], summary: oneRowSummary });
  });
  await dashboard.refresh();
  await dashboard.movePage(1);
  assert.equal(attempts, 1);
  assert.equal(show(dashboard).match(/尚无成功记录/gu)?.length, 3);
  const frozen = dashboard.getState().request;
  await dashboard.refreshStatus();
  const failed = show(dashboard);
  assert.match(failed, /暂时无法读取来源状态/u);
  assert.match(failed, /id="refresh-status"[^>]*>刷新状态</u);
  assert.doesNotMatch(failed, /SENTINEL|private|尚无成功记录|未运行采集/u);
  assert.match(failed, /z-test-model.*第 2 \/ 2 页/u);
  await dashboard.refreshStatus();
  assert.match(show(dashboard), /id="sync-kimi"[^>]*><time dateTime="2025-01-01T00:00:00.000Z">/u);
  assert.equal(history.length, 2);
  assert.equal(dashboard.getState().request, frozen);
});

test('状态响应迟到不会污染样例或覆盖返回本机后读到的新时间', async (t) => {
  const dashboard = createDashboard();
  const old = Promise.withResolvers();
  const started = Promise.withResolvers();
  let syncCalls = 0;
  native(t, (command, args) => {
    if (command === 'read_dashboard') return Promise.resolve(ready(args.request));
    if (++syncCalls === 1) { started.resolve(); return old.promise; }
    return Promise.resolve(times({ kimi: '1735689600000' }));
  });
  const first = dashboard.refresh();
  await started.promise;
  assert.match(show(dashboard), /正在读取来源状态/u);
  assert.doesNotMatch(show(dashboard), /尚无成功记录/u);
  await dashboard.selectMode('sample');
  await dashboard.refreshStatus();
  assert.equal(syncCalls, 1);
  assert.doesNotMatch(show(dashboard), /来源状态|刷新状态/u);
  await dashboard.selectMode('local');
  const current = show(dashboard);
  old.resolve(times({ codex: '0' }));
  await first;
  assert.equal(show(dashboard), current);
  assert.match(current, /id="sync-kimi"[^>]*><time dateTime="2025-01-01T00:00:00.000Z">/u);
});

function samplePreview() {
  return {
    kimi: { ready: 1, knownTokens: '27', incomplete: 1, folded: 1,
      pending: { unpairedModel: 1 }, uncovered: { invalidRecord: 1 } },
    codex: { ready: 1, knownTokens: '9007199254740993', incomplete: 0, folded: 1,
      pending: { missingEvidence: 1, unpairedCount: 1, counterRollback: 1 }, uncovered: { invalidRecord: 1 } },
  };
}

test('Antigravity App 与 IDE 的时间、筛选和明细保持独立，进入旧样例时清除不适用的来源', async t => {
  const dashboard = createDashboard();
  const calls = [];
  native(t, async (command, { request }) => {
    if (command === 'read_sync_status') return times({ antigravity_app: '0', antigravity_ide: null });
    calls.push(request);
    return ready(request, { rows: request.source === 'all' ? [] : [row({ source: request.source })] });
  });
  await dashboard.refresh();
  const html = show(dashboard);
  assert.match(html, /id="sync-antigravity_app"[^>]*><time dateTime="1970-01-01T00:00:00.000Z">/u);
  assert.match(html, /id="sync-antigravity_ide"[^>]*>尚无成功记录/u);
  for (const [key, label] of [['antigravity_app', 'Antigravity App'], ['antigravity_ide', 'Antigravity IDE']]) {
    await dashboard.selectSource(key);
    assert.deepEqual(calls.at(-1), firstPage('local', key));
    const selected = show(dashboard);
    assert.match(selected, new RegExp('id="source-' + key + '"[^>]*aria-pressed="true"', 'u'));
    assert.ok(/<tbody id="usage-rows">(.*?)<\/tbody>/u.exec(selected)?.[1].includes(label));
    assert.match(selected, /真实版本待验证/u);
  }
  await dashboard.selectMode('sample');
  assert.deepEqual(calls.at(-1), firstPage('sample'));
  assert.doesNotMatch(show(dashboard), /id="source-antigravity/u);
});

test('Antigravity 时间字段可按来源省略，损坏时间不能显示', async t => {
  const dashboard = createDashboard();
  let reply = times({ antigravity_ide: '0' });
  native(t, async (command, { request }) => command === 'read_sync_status' ? reply : ready(request));
  await dashboard.refresh();
  assert.match(show(dashboard), /id="sync-antigravity_ide"/u);
  assert.doesNotMatch(show(dashboard), /id="sync-antigravity_app"/u);
  reply = times({ antigravity_app: 'SENTINEL' });
  await dashboard.refreshStatus();
  assert.match(show(dashboard), /暂时无法读取来源状态/u);
  assert.doesNotMatch(show(dashboard), /SENTINEL/u);
});

test('只读预览独立展示 Antigravity 两端的合成计量、合并与待核对，不与既有样例相加', async t => {
  const dashboard = createDashboard();
  const data = samplePreview();
  const calls = [];
  native(t, async (...args) => {
    calls.push(args);
    return { ...data, review: formatReview(), antigravity_app: { ...data.kimi, knownTokens: '101' },
      antigravity_ide: { ...data.codex, knownTokens: '202', pending: { missingEvidence: 2 } } };
  });
  await dashboard.openPreview();
  const html = show(dashboard);
  assert.deepEqual(calls, [['read_sample_preview', {}]]);
  assert.match(html, /id="preview-kimi".*27 Token.*id="preview-codex".*9,007,199,254,740,993 Token/u);
  assert.match(html, /id="antigravity-preview".*真实版本待验证/u);
  assert.match(html, /id="preview-antigravity_app".*Antigravity App.*101 Token.*合并 1 条/u);
  assert.match(html, /id="preview-antigravity_ide".*Antigravity IDE.*202 Token.*待核对.*2 项/u);
  assert.doesNotMatch(html, /303 Token|tok\/s/u);
});

const noChange = { records: 0, knownTokens: null, incomplete: 0, withModel: 0, estimated: 0 };

function formatReview() {
  return JSON.parse(readFileSync(new URL('../../src-tauri/tests/fixtures/b2/preview.json', import.meta.url), 'utf8'));
}

async function showReview(t, review = formatReview()) {
  const dashboard = createDashboard();
  const calls = [];
  native(t, async (command, args) => {
    calls.push([command, args]);
    return { ...samplePreview(), review };
  });
  await dashboard.openPreview();
  const html = show(dashboard);
  assert.deepEqual(calls, [['read_sample_preview', {}]]);
  return html;
}

test('合成预览将两个待验证版本放在独立的格式核对折叠区，原样例保持可见', async (t) => {
  const html = await showReview(t);
  const details = /<details[^>]*id="format-review"[^>]*>.*?<\/details>/u.exec(html)?.[0];
  assert.ok(details, '有格式核对折叠区');
  assert.doesNotMatch(details, /<details[^>]*\bopen\b/u);
  assert.match(details, /<summary[^>]*>.*格式核对.*仅合成演练.*<\/summary>/u);
  assert.match(details, /id="review-kimi".*Kimi Code.*1\.7\.1.*macOS.*待验证/u);
  assert.match(details, /id="review-codex".*Codex.*26\.1215\.22330.*macOS.*待验证/u);
  assert.match(html.replace(details, ''), /原有样例.*id="preview-kimi".*27 Token.*id="preview-codex".*9,007,199,254,740,993 Token/u);
});

function reviewText(html, source) {
  const card = new RegExp(`id="review-${source}"[^>]*>(.*?)</section>`, 'u').exec(html)?.[1];
  assert.ok(card, `${source} 格式核对`);
  return card.replace(/<[^>]+>/gu, ' ').replace(/\s+/gu, ' ');
}

test('逐来源核对合成用量、重放与未配对项，明确计时降级且不推算速度或金额', async (t) => {
  const html = await showReview(t);
  const kimi = reviewText(html, 'kimi');
  const codex = reviewText(html, 'codex');
  assert.match(kimi, /可核对用量 1 笔 已知 160 Token 1 笔有缺项/u);
  assert.match(codex, /可核对用量 1 笔 已知 200 Token/u);
  for (const text of [kimi, codex]) {
    assert.match(text, /1 份输入 · 2 条有效计量 · 1 个独立响应键/u);
    assert.match(text, /文件内同键合并 1 条 · 跨文件复现 0 次 · 账本未变 0 笔/u);
    assert.match(text, /模型覆盖 1\/1.*计时覆盖 0\/1/u);
    assert.match(text, /待核对 1 项.*缺口 0 项/u);
  }
  assert.match(kimi, /模型提示未配对 1/u);
  assert.match(codex, /本次计数未与响应配对 1/u);
  assert.match(kimi, /流式时长.*候选.*未采信/u);
  assert.match(codex, /任务耗时.*首字等待.*不.*生成时长/u);
  assert.match(html, /补读.*不.*在线速度/u);
  assert.doesNotMatch(html, /\$|USD|tok(?:en)?\/s|Token\/秒/iu);
});

test('与合成基线逐项对照：Kimi 新增一笔，Codex 只补正原记录，空变动只报笔数', async (t) => {
  const html = await showReview(t);
  const kimi = reviewText(html, 'kimi');
  const codex = reviewText(html, 'codex');
  assert.match(kimi, /与合成基线相比 新增 1 笔 · 已知 160 Token · 模型 1\/1 · 1 笔有缺项/u);
  assert.match(kimi, /补正前 0 笔 补正后 0 笔 撤销 0 笔/u);
  assert.match(codex, /与合成基线相比 新增 0 笔 补正前 1 笔 · 已知 90 Token · 模型 0\/1/u);
  assert.match(codex, /补正后 1 笔 · 已知 200 Token · 模型 1\/1 撤销 0 笔/u);
  assert.match(kimi, /估价覆盖 新增 0\/1/u);
  assert.match(codex, /估价覆盖 补正前 0\/1.*补正后 0\/1/u);
  assert.doesNotMatch(html, /已知 0 Token/u);
});

test('核对组没有可计量记录时覆盖率留空，仍能核对缺口和撤销的精确用量', async (t) => {
  const review = formatReview();
  review.kimi = {
    ...review.kimi, withModel: 0, added: noChange,
    coverage: { snapshots: 1, acceptedMeters: 0, distinctKeys: 0, foldedWithin: 0, repeatedAcross: 0, unchanged: 0 },
    summary: { ready: 0, knownTokens: null, incomplete: 0, folded: 0, pending: {}, uncovered: { partialTail: 2 } },
    removed: { records: 2, knownTokens: '9007199254740995', incomplete: 1, withModel: 1, estimated: 1 },
  };
  const kimi = reviewText(await showReview(t, review), 'kimi');
  assert.match(kimi, /可核对用量 0 笔 暂无可计量/u);
  assert.match(kimi, /1 份输入 · 0 条有效计量 · 0 个独立响应键/u);
  assert.match(kimi, /模型覆盖 — 计时覆盖 —/u);
  assert.match(kimi, /撤销 2 笔 · 已知 9,007,199,254,740,995 Token · 模型 1\/2 · 1 笔有缺项/u);
  assert.match(kimi, /缺口 2 项 末行尚未写完 2/u);
  assert.match(kimi, /估价覆盖 撤销 1\/2/u);
  assert.doesNotMatch(kimi, /0 Token|0\/0|NaN/u);
});

test('账本原有响应与文件内的同键合并分开计数，冲突不增加有效用量', async (t) => {
  const review = formatReview();
  review.kimi.added = noChange;
  review.kimi.coverage.unchanged = 1;
  review.kimi.summary.pending.conflict = 1;
  const kimi = reviewText(await showReview(t, review), 'kimi');
  assert.match(kimi, /2 条有效计量 · 1 个独立响应键/u);
  assert.match(kimi, /文件内同键合并 1 条 · 跨文件复现 0 次 · 账本未变 1 笔/u);
  assert.match(kimi, /新增 0 笔.*待核对 2 项.*同一标识的计量冲突 1/u);
});

test('预览拒绝损坏的计数和未登记的原因，不显示原始错误或假零', async (t) => {
  const dashboard = createDashboard();
  const bad = [
    { knownTokens: '/PRIVATE/receipt' }, { knownTokens: null }, { incomplete: 2 }, { ready: -1 },
    { pending: { '/PRIVATE/receipt': 2 } }, { uncovered: { invalidRecord: -1 } }, { folded: '1' },
  ];
  native(t, async command => {
    if (command === 'read_dashboard') return { mode: 'local', status: 'notInitialized' };
    const value = samplePreview();
    return { ...value, codex: { ...value.codex, ...bad.shift() } };
  });
  await dashboard.refresh();
  while (bad.length) {
    await dashboard.openPreview();
    const html = show(dashboard);
    assert.match(html, /无法读取合成预览/u);
    assert.doesNotMatch(html, /PRIVATE|已知 0 Token|可计入/u);
    dashboard.closePreview();
  }
});

test('未建账时可以预览，关闭后迟到的预览不能盖住本机或重新打开的结果', async (t) => {
  const old = Promise.withResolvers();
  const dashboard = createDashboard();
  let count = 0;
  native(t, async command => command === 'read_dashboard' ? { mode: 'local', status: 'notInitialized' }
    : ++count === 1 ? old.promise : samplePreview());
  await dashboard.refresh();
  const local = show(dashboard);
  assert.match(local, /未运行采集.*合成导入预览/u);
  const inFlight = dashboard.openPreview();
  assert.match(show(dashboard), /正在核对合成数据/u);
  dashboard.closePreview();
  assert.equal(show(dashboard), local);
  await dashboard.openPreview();
  const current = show(dashboard);
  old.reject(new Error('private error'));
  await inFlight;
  assert.equal(show(dashboard), current);
});

test('合成导入预览单独展示已知量与异常，关闭后回到原来源、快照、分页和同步状态', async (t) => {
  const dashboard = createDashboard();
  const calls = [];
  native(t, async (command, args) => {
    calls.push([command, args]);
    if (command === 'read_sync_status') return times({ codex: '0' });
    if (command === 'read_sample_preview') return samplePreview();
    return ready(args.request, { pageCount: 2, rows: [row()], summary: oneRowSummary });
  });
  await dashboard.refresh();
  await dashboard.selectSource('kimi');
  await dashboard.movePage(1);
  const original = show(dashboard);
  const before = calls.length;
  assert.match(original, /id="open-preview"[^>]*>合成导入预览/u);
  await dashboard.openPreview();
  const html = show(dashboard);
  assert.match(html, /合成数据.*不读取个人日志.*不写入账本/u);
  assert.match(html, /Kimi Code.*可计入.*1 笔.*27 Token.*有缺项.*待核对.*模型提示未配对.*未覆盖.*格式或计量异常/u);
  assert.match(html, /Codex.*9,007,199,254,740,993 Token.*累计计数回退/u);
  assert.match(html, /id="close-preview"[^>]*>返回本机账本/u);
  assert.doesNotMatch(html, /z-test-model|账本汇总|同步状态|usage-rows/u);
  dashboard.closePreview();
  assert.equal(show(dashboard), original);
  assert.deepEqual(calls.slice(before), [['read_sample_preview', {}]]);
});

test('账本消失或状态返回值损坏不冒充无成功记录，历史仍然可读', async (t) => {
  const dashboard = createDashboard();
  const status = [{ status: 'notInitialized' }, times({ kimi: '/PRIVATE/usage.sqlite3' }),
    times({ codex: '9999999999999999' }), { status: 'ready', lastSuccessMs: { kimi: null, codex: null } }];
  native(t, async (command, args) => command === 'read_dashboard'
    ? ready(args.request, { rows: [row()], summary: oneRowSummary }) : status.shift());
  await dashboard.refresh();
  assert.match(show(dashboard), /未找到本机账本，请重新加载/u);
  while (status.length) {
    await dashboard.refreshStatus();
    const html = show(dashboard);
    assert.match(html, /暂时无法读取来源状态/u);
    assert.doesNotMatch(html, /PRIVATE|尚无成功记录|未运行采集/u);
    assert.match(html, /z-test-model/u);
  }
});
