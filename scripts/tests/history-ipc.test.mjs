import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

async function measure(invoke) {
  const code = readFileSync(new URL('../../src-tauri/examples/support/history_ipc.js', import.meta.url), 'utf8');
  let tick = 0;
  return runInNewContext(code, {
    window: { __TAURI__: { core: { invoke } } },
    performance: { now: () => tick++ * 3 },
  });
}

test('历史基准逐次等待完整回包，首查、预热与热查询互不复用', async () => {
  const calls = [];
  let active = false;
  const result = await measure(async (command, args) => {
    assert.equal(active, false);
    active = true;
    calls.push([command, structuredClone(args)]);
    await Promise.resolve();
    active = false;
    return { snapshot: { watermark: '100000' } };
  });
  const query = { query: 'history', scope: { range: { kind: 'days', days: 30 },
    zone: 'Asia/Shanghai', source: null, model: null }, tab: 'usage', page: 1, snapshot: null };
  assert.deepEqual(calls, Array(111).fill(['read_dashboard', { request: query }]));
  assert.deepEqual(structuredClone(result), {
    first: { snapshot: { watermark: '100000' } },
    cold: 3, warmup: Array(10).fill(3), hot: Array(100).fill(3),
  });
});

test('预热及最后一条热查询的明细变化均拒绝出具结果，异常不重试', async () => {
  for (const at of [2, 11, 12, 111]) {
    let count = 0;
    await assert.rejects(measure(async () => ({
      summary: { records: 100000 },
      rows: [{ id: ++count === at ? 'changed' : 'same' }],
    })), /mismatch/);
    assert.equal(count, at);
  }
  let count = 0;
  await assert.rejects(measure(async () => {
    count++;
    throw new Error('rejected');
  }), /rejected/);
  assert.equal(count, 1);
});
