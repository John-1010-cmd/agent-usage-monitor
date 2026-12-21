import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { test } from 'node:test';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';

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
const { createHistoryImport, createRehearsal, prepareAction } = await import('../../src/features/dashboard/beta-tools.ts');
const { BetaTools, HistoryImport, Rehearsal, Maintenance } = await import('../../src/features/dashboard/BetaTools.tsx');
const { initialDraft } = await import('../../src/features/dashboard/pricing-draft.ts');
const { readCollection } = await import('../../src/lib/monitor.ts');
const { createBetaBridge } = await import('../../src/lib/beta-ipc.ts');
hooks.deregister();

const summary = { ready: 1, incomplete: 0, knownTokens: '9007199254740993', pending: {}, uncovered: {}, folded: 1 };
const data = { kimi: summary, codex: summary, antigravity_app: summary,
  antigravity_ide: { ...summary, knownTokens: '9', incomplete: 1, pending: { missingEvidence: 1 } } };
const sample = async () => ({ status: 'ready', data });
const show = (view, props) => renderToStaticMarkup(createElement(view, props));
const render = session => show(Rehearsal, { session });

test('首次使用不读取个人日志，不代选来源，不默认授予权限', async () => {
  let reads = 0;
  const session = createRehearsal(async () => { reads++; return sample(); });
  assert.match(show(BetaTools, { draft: initialDraft() }), /beta-open-import.*beta-open-maintenance/u);
  const html = render(session);
  assert.match(html, /真实版本待验证/u);
  assert.match(html, /beta-pick-claude"[^>]*disabled/u);
  assert.match(html, /beta-preview"[^>]*disabled/u);
  assert.doesNotMatch(html, /checked=""/u);
  session.toggle('claude');
  await session.preview();
  assert.equal(reads, 0);
  assert.deepEqual(session.getState().selected, []);
});

test('演练只调用既有只读预览并按来源推进，保留超大计量和缺项', async t => {
  const prior = globalThis.window;
  t.after(() => { globalThis.window = prior; });
  const calls = [];
  globalThis.window = { __TAURI__: { core: { invoke: async (...args) => { calls.push(args); return data; } } } };
  const session = createRehearsal();
  session.toggle('antigravity_app');
  session.toggle('antigravity_ide');
  await session.preview();
  assert.deepEqual(calls, [['read_sample_preview', {}]]);
  assert.match(render(session), /Antigravity App.*9,007,199,254,740,993.*Antigravity IDE.*缺少独立归属/u);
  assert.doesNotMatch(render(session), /Kimi Code|Codex/u);
  session.confirm();
  assert.equal(session.getState().phase, 'preview');
  session.review();
  assert.equal(session.getState().phase, 'confirm');
  session.confirm();
  session.confirm();
  assert.match(render(session), /<progress.*0 \/ 2/u);
  session.next();
  assert.equal(session.getState().completed, 1);
  session.next();
  session.next();
  assert.equal(session.getState().phase, 'done');
  assert.match(render(session), /beta-result.*9,007,199,254,741,002.*未写入账本/u);
  assert.equal(calls.length, 1);
});

test('取消使迟到回包失效，旧版回包缺失所选来源时禁止部分确认', async () => {
  const pending = Promise.withResolvers();
  const session = createRehearsal(() => pending.promise);
  session.toggle('kimi');
  const read = session.preview();
  session.cancel();
  pending.resolve(await sample());
  await read;
  assert.equal(session.getState().phase, 'cancelled');
  const old = createRehearsal(async () => ({ status: 'ready', data: { kimi: summary, codex: summary } }));
  old.toggle('kimi');
  old.toggle('antigravity_ide');
  await old.preview();
  old.review();
  assert.equal(old.getState().phase, 'error');
  assert.doesNotMatch(render(old), /beta-confirm|9,007/u);
});

test('五分钟后禁止确认或继续，取消丢弃中间结果，修改范围需重读', async () => {
  for (const end of ['confirm', 'next', 'cancel', 'edit']) {
    let now = 0;
    const session = createRehearsal(sample, () => now);
    session.toggle('kimi');
    session.toggle('codex');
    await session.preview();
    session.review();
    if (end === 'cancel' || end === 'next') { session.confirm(); session.next(); }
    now = 300_000;
    session[end]();
    const state = session.getState();
    assert.equal(state.phase, end === 'edit' ? 'select' : end === 'cancel' ? 'cancelled' : 'expired');
    assert.equal(state.completed, 0);
    assert.deepEqual(state.items, []);
    assert.doesNotMatch(render(session), /9,007/u);
  }
});

test('维护默认禁用，准备与确认隔离，控制器失败时不展示原始异常', async () => {
  const html = show(Maintenance, { draft: initialDraft() });
  for (const key of ['savePrices', 'backfill', 'backup', 'restore', 'rebuild', 'rollback', 'login']) {
    assert.match(html, new RegExp('id="beta-action-' + key + '"[^>]*disabled'));
  }
  const request = { kind: 'backfill', source: 'antigravity_app' };
  assert.equal(await prepareAction({}, request), null);
  assert.equal(await prepareAction({ backfill: async () => { throw Error('PRIVATE'); } }, request), null);
  let calls = 0;
  const provider = { backfill: async req => {
    assert.deepEqual(req, request);
    return { confirm: async () => { calls++; return 'completed'; } };
  } };
  const action = await prepareAction(provider, request);
  assert.equal(calls, 0);
  assert.equal(await action.confirm(), 'completed');
  assert.equal(await action.confirm(), 'expired');
  assert.equal(calls, 1);
});

function historyFixture() {
  const calls = [];
  const client = { source: 'antigravity_app', version: '1.5.2', scope: 'selected', history: true, follow: true };
  const controller = {
    clients: [client, { ...client, source: 'codex', follow: false }, { ...client, source: 'kimi', history: false }],
    async authorizeRead(gate) {
      calls.push(['read', gate.source]);
      return { ...gate, kind: 'read', groups: 2, id: 'PRIVATE-' + gate.source, expiresAt: 800000 };
    },
    async preview(group, progress) {
      calls.push(['preview', group.read.source, group.index]);
      progress({ completed: 2, total: 4 });
      return { kind: 'historyPreview', grant: group.read.id, index: group.index, token: 'PRIVATE-' + calls.length,
        expiresAt: 700000, added: 3, corrected: 1, removed: 0, pending: 2, gaps: 1 };
    },
    async commit(request) {
      assert.equal(request.authorize, true);
      calls.push(['commit', request.token]);
      return { kind: 'committed', token: request.token, added: 1, corrected: 0, removed: 0 };
    },
    async receipt() { return null; },
    async authorizeFollow(gate) {
      calls.push(['follow', gate.source]);
      return { ...gate, kind: 'following', expiresAt: 60000 };
    },
  };
  return { controller, calls };
}

test('个人来源默认无权限，逐来源核验版本、范围，跟读和只读预览使用独立授权', async () => {
  const offline = createHistoryImport();
  assert.match(show(HistoryImport, { session: offline }), /未接入.*未授权/u);
  const { controller, calls } = historyFixture();
  const session = createHistoryImport(controller, () => 0);
  await session.authorize('kimi');
  await session.authorize('claude');
  await session.follow('codex');
  await session.preview();
  assert.deepEqual(calls, []);
  await session.authorize('antigravity_app');
  await session.authorize('codex');
  assert.equal(session.getState().reads.length, 2);
  assert.match(show(HistoryImport, { session }), /1\.5\.2.*指定文件/u);
  await session.follow('antigravity_app');
  assert.deepEqual(calls, [['read', 'antigravity_app'], ['read', 'codex'], ['follow', 'antigravity_app']]);
  assert.doesNotMatch(show(HistoryImport, { session }), /PRIVATE/u);
  const denied = createHistoryImport({ ...controller, authorizeRead: async gate => ({
    ...gate, version: '2.0', kind: 'read', id: 'private', groups: 1, expiresAt: 100,
  }) }, () => 0);
  await denied.authorize('codex');
  assert.equal(denied.getState().reads.length, 0);
});

test('分组串行确认，每次重新生成预览，结果只能来自正式回执', async () => {
  const { controller, calls } = historyFixture();
  const session = createHistoryImport(controller, () => 0);
  await session.authorize('antigravity_app');
  await session.authorize('codex');
  for (let i = 0; i < 4; i++) {
    await session.preview();
    await session.commit();
    assert.equal(session.getState().receipts.length, i);
    session.review();
    await Promise.all([session.commit(), session.commit()]);
    assert.equal(session.getState().receipts.length, i + 1);
  }
  assert.equal(session.getState().phase, 'done');
  assert.deepEqual(calls.filter(([op]) => op === 'preview'), [
    ['preview', 'antigravity_app', 1], ['preview', 'antigravity_app', 2],
    ['preview', 'codex', 1], ['preview', 'codex', 2],
  ]);
  assert.equal(calls.filter(([op]) => op === 'commit').length, 4);
  const html = show(HistoryImport, { session });
  assert.match(html, /已提交.*新增 1 笔/u);
  assert.doesNotMatch(html, /PRIVATE|新增 3 笔/u);
});

test('正式提交取消后等待后端回执，迟到的已提交组不得回滚，剩余组可重新预览', async () => {
  const { controller } = historyFixture();
  const pending = Promise.withResolvers();
  let active;
  controller.commit = (request, progress, signal) => {
    active = { request, signal };
    progress({ completed: 1, total: 4 });
    return pending.promise;
  };
  const session = createHistoryImport(controller, () => 0);
  await session.authorize('codex');
  await session.preview();
  session.review();
  const writing = session.commit();
  assert.match(show(HistoryImport, { session }), /1 \/ 4/u);
  session.cancel();
  assert.equal(active.signal.aborted, true);
  assert.equal(session.getState().phase, 'cancelling');
  pending.resolve({ kind: 'committed', token: active.request.token, added: 2, corrected: 0, removed: 0 });
  await writing;
  assert.equal(session.getState().receipts.length, 1);
  await session.preview();
  session.cancel();
  assert.equal(session.getState().phase, 'cancelled');
  assert.equal(session.getState().receipts.length, 1);
  assert.match(show(HistoryImport, { session }), /已提交.*不会回滚/u);
});

test('提交不确定时只读核对，拒绝合成或不匹配回执，不自动重写', async () => {
  const { controller } = historyFixture();
  let writes = 0;
  controller.commit = async () => { writes++; return sample(); };
  controller.receipt = async () => ({ kind: 'committed', token: 'wrong', added: 1, corrected: 0, removed: 0 });
  const session = createHistoryImport(controller, () => 0);
  await session.authorize('codex');
  await session.preview();
  session.review();
  await session.commit();
  await session.verify();
  await session.preview();
  await session.commit();
  assert.equal(writes, 1);
  assert.equal(session.getState().phase, 'uncertain');
  assert.equal(session.getState().receipts.length, 0);
  controller.receipt = async token => ({ kind: 'committed', token, added: 2, corrected: 0, removed: 0 });
  await session.verify();
  assert.equal(session.getState().receipts.length, 1);
});

test('只读预览的取消、超时重做及授权失效，绝不复用旧确认', async () => {
  const { controller, calls } = historyFixture();
  let time = 0;
  const session = createHistoryImport(controller, () => time);
  await session.authorize('codex');
  await session.preview();
  session.review();
  time = 300000;
  await session.commit();
  assert.equal(session.getState().phase, 'expired');
  await session.preview();
  assert.equal(session.getState().phase, 'preview');
  session.cancel();
  const read = Promise.withResolvers();
  controller.preview = () => read.promise;
  const preparing = session.preview();
  session.cancel();
  read.resolve(await sample());
  await preparing;
  assert.equal(session.getState().phase, 'cancelled');
  time = 800000;
  await session.preview();
  assert.equal(calls.filter(([op]) => op === 'preview').length, 2);
  assert.equal(calls.filter(([op]) => op === 'commit').length, 0);
});

test('来源登记有歧义时拒绝，合成回包和已消费的预览标记不得用于正式导入', async () => {
  const { controller, calls } = historyFixture();
  controller.clients.push({ ...controller.clients[0], version: '1.6.0' });
  const session = createHistoryImport(controller, () => 0);
  await session.authorize('antigravity_app');
  assert.deepEqual(calls, []);
  await session.authorize('codex');
  const plan = controller.preview;
  controller.preview = sample;
  await session.preview();
  assert.equal(session.getState().phase, 'error');
  controller.preview = async (...args) => ({ ...await plan(...args), token: 'repeated' });
  await session.preview();
  session.review();
  controller.commit = async ({ token }) => ({ kind: 'expired', token });
  await session.commit();
  assert.equal(session.getState().phase, 'expired');
  await session.preview();
  assert.equal(session.getState().phase, 'error');
  assert.equal(session.getState().receipts.length, 0);
});

test('仅采集回包中的显式 beta 布尔标志可以启用隔离服务', async t => {
  const prior = globalThis.window;
  t.after(() => { globalThis.window = prior; });
  for (const flag of [undefined, false, true, 'true', 1, null]) {
    const collection = { enabled: true, version: '0', sources: [], ...(flag === undefined ? {} : { beta: flag }) };
    globalThis.window = { __TAURI__: { core: { invoke: async (command, args) => {
      assert.equal(command, 'read_dashboard');
      assert.deepEqual(args, { request: { query: 'collection' } });
      return collection;
    } } } };
    assert.equal((await readCollection()).ok, flag === undefined || typeof flag === 'boolean');
  }
});

function bridgeFixture(t) {
  const calls = [];
  let enabled = true, refreshed = 0;
  const clients = ['kimi', 'codex', 'antigravity_app', 'antigravity_ide'].map(source => ({
    source, version: 'synthetic-v1', history: true, follow: true,
    scope: source === 'codex' ? 'currentAndArchive' : 'current',
  }));
  const status = { clients, paused: false, following: [], generation: '1'.repeat(32), loginPreference: 'unchanged' };
  const token = 'a'.repeat(32), grant = 'b'.repeat(32);
  const replies = {
    beta_status: () => status,
    beta_authorize_read: ({ source, scope, version }) =>
      ({ kind: 'read', id: grant, source, scope, version, expiresAt: Date.now() + 200000, groups: 1 }),
    beta_authorize_follow: ({ source, scope, version }) =>
      ({ kind: 'following', source, scope, version, expiresAt: Date.now() + 200000 }),
    beta_preview_import: ({ grant, index }) =>
      ({ kind: 'historyPreview', token, grant, index, expiresAt: Date.now() + 200000, added: 1, corrected: 0, removed: 0, pending: 0, gaps: 0 }),
    beta_confirm_import: () => ({ kind: 'committed', token, added: 1, corrected: 0, removed: 0 }),
    beta_read_receipt: () => null,
    beta_cancel_operation: () => true,
    beta_control_collection: () => status,
    beta_prepare_maintenance: ({ kind }) => ({ kind, token, summary: '核对 1 笔', expiresAt: Date.now() + 200000 }),
    beta_cancel_maintenance: () => null,
    beta_save_prices: () => ({ status: 'completed', summary: '已保存' }),
  };
  const prior = globalThis.window;
  t.after(() => { globalThis.window = prior; });
  globalThis.window = { __TAURI__: { core: { invoke: async (command, args) => {
    calls.push([command, args]);
    assert.deepEqual(Object.keys(args), ['request']);
    return replies[command](args.request);
  } } } };
  const bridge = createBetaBridge(() => enabled, () => { refreshed++; });
  return { calls, bridge, replies, status, token, grant, refreshed: () => refreshed, disable: () => { enabled = false; } };
}

test('隔离模式仅接受四个明确来源、每项权限与固定合成版本，失去标记立即停止发送', async t => {
  const { bridge, calls, status, replies, disable } = bridgeFixture(t);
  assert.deepEqual(await bridge.status(), status);
  assert.deepEqual(calls[0], ['beta_status', { request: {} }]);
  for (const wrong of [
    { ...status, path: '/private' }, { ...status, following: ['codex', 'codex'] },
    { ...status, loginPreference: true }, { ...status, loginPreference: 'enabled' },
    { ...status, clients: status.clients.slice(1) },
    { ...status, clients: status.clients.map(c => ({ ...c, version: '1.2' })) },
    { ...status, clients: status.clients.map(c => ({ ...c, scope: 'current' })) },
  ]) {
    replies.beta_status = () => wrong;
    await assert.rejects(bridge.status());
  }
  const before = calls.length;
  disable();
  await assert.rejects(bridge.status());
  await assert.rejects(bridge.control({ action: 'pause' }));
  assert.equal(calls.length, before);
});

test('固定来源授权与确认仅携带已绑定标记，取消请求使用对应操作号，错误回执进入待核对', async t => {
  const { bridge, calls, status, replies, token, refreshed } = bridgeFixture(t);
  const session = createHistoryImport(bridge.history(status));
  await session.authorize('antigravity_app');
  await session.preview();
  session.review();
  const pending = Promise.withResolvers();
  replies.beta_confirm_import = () => pending.promise;
  const submitting = session.commit();
  session.cancel();
  const operations = calls.slice(0, 3).map(([, { request }]) => request.operation);
  assert.equal(calls[0][1].request.generation, status.generation);
  assert.equal(new Set(operations).size, 3);
  for (const op of operations) assert.match(op, /^[a-f0-9]{32}$/u);
  assert.deepEqual(calls[3], ['beta_cancel_operation', { request: { operation: operations[2] } }]);
  pending.resolve({ kind: 'committed', token: 'c'.repeat(32), added: 1, corrected: 0, removed: 0 });
  await submitting;
  assert.equal(session.getState().phase, 'uncertain');
  replies.beta_read_receipt = () => ({ kind: 'committed', token, added: 1, corrected: 0, removed: 0 });
  await session.verify();
  assert.equal(session.getState().phase, 'done');
  assert.ok(refreshed() > 0);
  assert.equal(calls.filter(([cmd]) => cmd === 'beta_confirm_import').length, 1);
});

test('采集与维护只允许固定参数，价格文档禁止额外字段、路径和不合法计量来源', async t => {
  const { bridge, calls, replies, token } = bridgeFixture(t);
  for (const control of [{ action: 'stop', source: 'claude' }, { action: 'pause', path: '/private' }, { action: 'stop' }]) {
    await assert.rejects(bridge.control(control));
  }
  for (const document of ['{"path":"/private"}', '{"entries":[{"source":"kimi","model":"/private","delete":true}]}']) {
    assert.equal(await prepareAction(bridge.maintenance, { kind: 'savePrices', document }), null);
  }
  assert.equal(calls.length, 0);
  const plan = await prepareAction(bridge.maintenance, { kind: 'savePrices', document: '{"entries":[]}' });
  assert.equal(await plan.confirm(), 'completed');
  assert.equal(await plan.confirm(), 'expired');
  assert.deepEqual(calls.at(-1), ['beta_save_prices', { request: { token, authorize: true } }]);
  const cancelled = await prepareAction(bridge.maintenance, { kind: 'backup' });
  await cancelled.cancel();
  assert.equal(await cancelled.confirm(), 'expired');
  assert.deepEqual(calls.at(-1), ['beta_cancel_maintenance', { request: { token } }]);
  replies.beta_prepare_maintenance = () => ({ kind: 'backup', token, summary: '/Users/private', expiresAt: Date.now() + 10_000 });
  assert.equal(await prepareAction(bridge.maintenance, { kind: 'backup' }), null);
});

test('授权始终绑定读取状态时的账本代，已生成的预览须单独撤销', async t => {
  const { bridge, calls, status, replies, token } = bridgeFixture(t);
  const history = bridge.history(status);
  const generation = status.generation;
  status.generation = '2'.repeat(32);
  const signal = new AbortController().signal;
  await history.authorizeRead(status.clients[0], signal);
  await history.authorizeFollow(status.clients[0], signal);
  for (const [, { request }] of calls) {
    assert.equal(request.generation, generation);
    assert.deepEqual(Object.keys(request).sort(), ['authorize', 'generation', 'operation', 'scope', 'source', 'version']);
  }
  replies.beta_cancel_import = () => ({ kind: 'cancelled', token });
  assert.deepEqual(await history.cancelImport(token), { kind: 'cancelled', token });
  assert.deepEqual(calls.at(-1), ['beta_cancel_import', { request: { token } }]);
});

test('所有维护命令逐项确认且不得复用标记，异常后的账本切换状态重新读取', async t => {
  const { bridge, calls, replies, token, refreshed } = bridgeFixture(t);
  for (const [task, command] of [
    [{ kind: 'login', enabled: true }, 'beta_login_preference'],
    [{ kind: 'backup' }, 'beta_backup'], [{ kind: 'backfill', source: 'kimi' }, 'beta_backfill'],
    [{ kind: 'rollback' }, 'beta_rollback'], [{ kind: 'rebuild', source: 'codex' }, 'beta_rebuild'],
    [{ kind: 'restore' }, 'beta_restore'],
  ]) {
    const plan = await prepareAction(bridge.maintenance, task);
    replies[command] = () => ({ status: 'completed', summary: '操作完成' });
    assert.equal(await plan.confirm(), 'completed');
    assert.equal(plan.result, '操作完成');
    assert.deepEqual(calls.at(-1), [command, { request: { token, authorize: true } }]);
  }
  const plan = await prepareAction(bridge.maintenance, { kind: 'restore' });
  replies.beta_restore = () => ({ status: 'completed', summary: 'PRIVATE' });
  assert.equal(await plan.confirm(), 'uncertain');
  assert.equal(plan.result, undefined);
  assert.equal(await plan.confirm(), 'expired');
  assert.equal(refreshed(), 7);
});
