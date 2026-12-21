import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const hooks = registerHooks({
  resolve(specifier, context, resolve) {
    return resolve(specifier === './dashboard-types' ? './dashboard-types.ts' : specifier, context);
  },
});
const { readSamplePreview } = await import('../../src/lib/usage-ipc.ts');
hooks.deregister();

function sample() {
  const review = JSON.parse(readFileSync(new URL('../../src-tauri/tests/fixtures/b2/preview.json', import.meta.url), 'utf8'));
  return { kimi: review.kimi.summary, codex: review.codex.summary, review };
}

test('Antigravity 合成预览必须成对出现，仅接受现有摘要字段，兼容旧回包', async t => {
  t.after(() => { delete globalThis.window; });
  let reply = sample();
  globalThis.window = { __TAURI__: { core: { invoke: async () => reply } } };
  const app = reply.kimi;
  const ide = reply.codex;
  for (const original of [sample(), { kimi: app, codex: ide }]) {
    reply = original;
    assert.deepEqual(await readSamplePreview(), { status: 'ready', data: original });
    reply = { ...original, antigravity_app: app, antigravity_ide: ide };
    assert.deepEqual(await readSamplePreview(), { status: 'ready', data: reply });
    for (const extra of [
      { antigravity_app: app }, { antigravity_ide: ide },
      { antigravity_app: app, antigravity_ide: { ...ide, path: 'SENTINEL' } },
      { antigravity_app: { ...app, knownTokens: 101 }, antigravity_ide: ide },
      { antigravity_app: null, antigravity_ide: ide },
      { antigravity_app: app, antigravity_ide: ide, antigravity_cli: ide },
    ]) {
      reply = { ...original, ...extra };
      assert.deepEqual(await readSamplePreview(), { status: 'unavailable' });
    }
  }
});

test('内置格式核对使用原空参数命令，拒绝未登记能力、非法覆盖、明细或断开的补正', async t => {
  t.after(() => { delete globalThis.window; });
  let reply = sample();
  const calls = [];
  globalThis.window = { __TAURI__: { core: { invoke: async (...args) => { calls.push(args); return reply; } } } };
  assert.deepEqual(await readSamplePreview(), { status: 'ready', data: reply });
  assert.deepEqual(calls, [['read_sample_preview', {}]]);
  for (const mutate of [
    r => { r.kimi.release = 'supported'; },
    r => { r.codex.version = '/private/SENTINEL'; },
    r => { r.kimi.timed = 1; },
    r => { r.kimi.withModel = 2; },
    r => { delete r.kimi.coverage; },
    r => { r.kimi.coverage.path = 'SENTINEL'; },
    r => { r.kimi.coverage.snapshots = 0; },
    r => { r.kimi.coverage.snapshots = 2; },
    r => { r.kimi.coverage.acceptedMeters = 3; },
    r => { r.codex.coverage.acceptedMeters = '2'; },
    r => { r.kimi.coverage.distinctKeys = 2; r.kimi.coverage.acceptedMeters = 3; },
    r => { r.kimi.coverage.foldedWithin = 0; r.kimi.coverage.acceptedMeters = 1; },
    r => { r.codex.coverage.repeatedAcross = 1; r.codex.coverage.acceptedMeters = 3; },
    r => { r.codex.coverage.unchanged = 2; },
    r => { r.codex.coverage.unchanged = -1; },
    r => { r.codex.coverage.unchanged = 0.5; },
    r => { r.codex.coverage.unchanged = 1; },
    r => { r.kimi.added = r.kimi.removed; },
    r => { r.codex.correctedBefore = r.codex.correctedAfter = r.codex.added; },
    r => { r.codex.summary = null; },
    r => { r.codex.correctedAfter = r.codex.added; },
    r => { r.kimi.added.knownTokens = 160; },
    r => { r.codex.correctedBefore.withModel = -1; },
    r => { r.kimi.added.estimated = 2; },
    r => { delete r.codex.correctedAfter.estimated; },
    r => { r.kimi.removed.knownTokens = '0'; },
    r => { r.kimi.rawModel = 'SENTINEL'; },
    r => { delete r.codex; },
  ]) {
    reply = sample();
    mutate(reply.review);
    assert.deepEqual(await readSamplePreview(), { status: 'unavailable' }, String(mutate));
  }
});
