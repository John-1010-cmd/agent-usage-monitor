import assert from 'node:assert/strict';
import { test } from 'node:test';
import { draftDocument, initialDraft } from '../../src/features/dashboard/pricing-draft.ts';

function valid(draft) {
  const result = draftDocument(draft);
  assert.ok(result.ok, result.message);
  return { ...result, parsed: JSON.parse(result.json) };
}

function reject(draft, field) {
  const result = draftDocument(draft);
  assert.equal(result.ok, false);
  assert.equal(result.field, field);
  assert.equal('json' in result, false);
}

test('Antigravity 的 App 和 IDE 可使用不同倍率，互不屏蔽同名模型', () => {
  const draft = initialDraft();
  draft.rows = [
    { ...draft.rows[0], source: 'antigravity_app', model: 'shared' },
    { ...draft.rows[0], source: 'antigravity_ide', model: 'shared', id: 1, mode: 'delete' },
  ];
  draft.multipliers.antigravity_app = '2.25';
  draft.multipliers.antigravity_ide = '0';
  assert.deepEqual(valid(draft).parsed, {
    entries: [
      { source: 'antigravity_app', model: 'shared', rates: ['2', '0.2', '2.5', '10'] },
      { source: 'antigravity_ide', model: 'shared', delete: true },
    ],
    multipliers: { antigravity_app: '2.25', antigravity_ide: '0' },
  });
  draft.multipliers.antigravity_app = '-1';
  reject(draft, 'multiplier-antigravity_app');
});

test('价目草稿保留四桶次序、原始精度和倍率，和上一次编辑相互独立', () => {
  const draft = initialDraft();
  assert.deepEqual(valid(draft).parsed, {
    entries: [{source: 'kimi', model: 'alpha', rates: ['2', '0.2', '2.5', '10']}],
  });
  draft.rows[0].rates[3] = '9007199254740993.0100';
  draft.multipliers.kimi = '1.25';
  assert.deepEqual(valid(draft).parsed, {
    entries: [{source: 'kimi', model: 'alpha', rates: ['2', '0.2', '2.5', '9007199254740993.0100']}],
    multipliers: {kimi: '1.25'},
  });
  assert.equal(initialDraft().rows[0].rates[3], '10');
});

test('同名不同来源可并存，屏蔽价格、移除草稿、完整零价和零倍率区分处理', () => {
  const draft = initialDraft();
  draft.rows.push(
    {...draft.rows[0], id: 1, source: 'codex', mode: 'delete', rates: ['', '', '', '']},
    {...draft.rows[0], id: 2, source: 'claude', rates: ['0', '0.000', '00', '0.00']},
  );
  draft.multipliers.kimi = '0';
  const { parsed, free, deleted } = valid(draft);
  assert.equal(free, 2);
  assert.equal(deleted, 1);
  assert.deepEqual(parsed.entries[1], {source: 'codex', model: 'alpha', delete: true});
  assert.deepEqual(parsed.multipliers, {kimi: '0'});
  draft.rows.splice(1, 1);
  assert.equal(valid(draft).deleted, 0);
  draft.rows.push({...draft.rows[0], id: 3, mode: 'delete'});
  reject(draft, '3-model');
});

test('缺价不补零，不接受符号、指数、非数字、非法来源、缺桶或错误倍率', () => {
  const draft = initialDraft();
  for (const input of ['', '1.', '.1', '-1', ' 0', '+1', '1e1', '1\n', '零', 'NaN', '1,200']) {
    draft.rows[0].rates[2] = input;
    reject(draft, '0-cacheWrite');
  }
  draft.rows[0].rates.pop();
  reject(draft, '0-mode');
  draft.rows[0] = {...initialDraft().rows[0], source: 'unknown'};
  reject(draft, '0-source');
  draft.rows[0].source = 'kimi';
  draft.multipliers.codex = '-0.1';
  reject(draft, 'multiplier-codex');
});

test('模型名以 UTF-8 字节限制，拒绝控制字符、残缺 Unicode 与首尾空白', () => {
  const draft = initialDraft();
  for (const model of ['', ' x', 'x ', 'x\u0085y', 'x\n', 'x\0', '\udc00', '价'.repeat(86)]) {
    draft.rows[0].model = model;
    reject(draft, '0-model');
  }
  draft.rows[0].model = '价'.repeat(85) + 'a';
  assert.equal(valid(draft).parsed.entries[0].model, draft.rows[0].model);
});

test('按 Rust u128 上限和 38 位小数验证四桶单位试算、进位和内置价回退', () => {
  const draft = initialDraft();
  const max = 2n ** 128n - 1n;
  const row = draft.rows[0];
  row.rates = [String(max), '0', '0', '0'];
  valid(draft);
  row.rates[1] = '1';
  reject(draft, '0-mode');
  row.rates = [String(max + 1n), '0', '0', '0'];
  reject(draft, '0-newInput');
  row.rates[0] = String(max);
  draft.multipliers.kimi = '2';
  reject(draft, '0-mode');
  draft.multipliers.kimi = '0';
  valid(draft);
  row.rates[0] = '0.' + '0'.repeat(37) + '100';
  valid(draft);
  draft.multipliers.kimi = '';
  reject(draft, '0-mode');
  row.rates[0] = '0.' + '0'.repeat(31) + '10';
  valid(draft);
  draft.rows = [];
  draft.multipliers.kimi = String(max);
  reject(draft, 'multiplier-kimi');
  draft.rows.push({...row, mode: 'delete'});
  valid(draft);
});

test('文件体积按实际格式化后的 JSON 限制，超过一 MiB 不显示可用配置', () => {
  const draft = initialDraft();
  draft.rows[0].rates[0] = '0'.repeat(1024 * 1024);
  reject(draft, 'document');
});
