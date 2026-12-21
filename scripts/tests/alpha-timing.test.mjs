import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

const probe = readFileSync(new URL('../../src-tauri/src/alpha_smoke.js', import.meta.url), 'utf8');

function check(phase, values, hidden = false) {
  const element = (textContent, shown = true) => ({
    getClientRects: () => shown ? [{}] : [],
    getBoundingClientRect: () => ({ height: 20, width: 40 }),
    textContent,
  });
  const rows = values.map(([rate, text, reason, shown]) => ({
    ...element(text + reason, shown), dataset: { rate }, querySelector: () => element(text),
  }));
  const document = {
    hidden, body: { textContent: '' }, getElementById: () => element(''),
    querySelectorAll: () => rows,
  };
  const getComputedStyle = () => ({ visibility: 'visible', display: 'block', opacity: '1' });
  return JSON.parse(JSON.stringify(runInNewContext(`${probe}(phase)`, { document, getComputedStyle, phase })));
}

test('实时窗口超时诊断只报告可见行、固定速率与无值分类，不输出未知文本', () => {
  const rows = [['60', '60 tok/s'], ['', '—', '来源未提供实时计数'], ['45', '45 tok/s']];
  assert.equal(check('no-counter', rows), true);
  assert.equal(check('trio', rows), false);
  assert.deepEqual(check('timing-diagnostic', rows), {
    hidden: false, panel: true, rows: 3, rates: [60, 45], waiting: 0, unsupported: 1,
  });
  rows.push(['SENTINEL', 'SENTINEL'], ['40', '40 tok/s', '', false], ['', '—', '等待有效样本']);
  assert.deepEqual(check('timing-diagnostic', rows, true), {
    hidden: true, panel: true, rows: 5, rates: [60, 45], waiting: 1, unsupported: 1,
  });
});
