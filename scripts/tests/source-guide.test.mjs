import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { test } from 'node:test';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';

const folder = new URL('../../src/features/dashboard/', import.meta.url);
const hooks = registerHooks({
  resolve(name, context, next) {
    if (context.parentURL?.startsWith(folder.href) && name.startsWith('./')) {
      return next(new URL(name + '.ts', folder).href, context);
    }
    return next(name, context);
  },
  load(url, context, next) {
    if (!url.startsWith(folder.href) || !url.endsWith('.tsx')) return next(url, context);
    const source = ts.transpileModule(readFileSync(new URL(url), 'utf8'), {
      fileName: new URL(url).pathname,
      compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX },
    }).outputText;
    return { format: 'module', source, shortCircuit: true };
  },
});
const { SourceGuide } = await import('../../src/features/dashboard/SourceGuide.tsx');
hooks.deregister();

const fixture = JSON.parse(readFileSync('src-tauri/tests/fixtures/alpha/bridge.json', 'utf8'));
const data = fixture.ready.collection;
function show(selected, collection) {
  return renderToStaticMarkup(createElement(SourceGuide, {
    collection, selected, zone: 'UTC', initialSource: 'kimi', onSelect: assert.fail, onPreview: assert.fail,
  }));
}

test('来源与导入初始收起，展开时只读选中来源并明确合成样例的边界', () => {
  const closed = show(null, data);
  assert.match(closed, /<summary>来源与导入/u);
  assert.doesNotMatch(closed, /source-guide-report|source-guide-preview/u);
  const codex = show('codex', data);
  assert.match(codex, /id="source-guide-codex"[^>]*aria-pressed="true"/u);
  assert.match(codex, /0 \/ 1.*末行.*未写完/u);
  assert.match(codex, /暂无记录/u);
  assert.doesNotMatch(codex, /2025-01-01/u);
  assert.match(codex, /source-guide-preview.*合成导入预览/u);
  assert.match(codex, /不读取个人日志.*不写入账本/u);
  const kimi = show('kimi', data);
  assert.match(kimi, /1 \/ 1.*2025-01-01 00:00:10 GMT/u);
  assert.doesNotMatch(kimi, /末行.*未写完/u);
  assert.match(show('claude', data), /仅支持离线合成回放/u);
});

test('Antigravity 两个来源独立呈现，未返回合成进度时不借用其他来源的成功时间', () => {
  const onlyApp = { ...data, sources: [{ ...data.sources[0], source: 'antigravity_app' }] };
  const app = show('antigravity_app', onlyApp);
  assert.match(app, /source-guide-antigravity_app"[^>]*aria-pressed="true".*Antigravity App/u);
  assert.match(app, /1 \/ 1.*2025-01-01 00:00:10 GMT/u);
  const ide = show('antigravity_ide', onlyApp);
  assert.match(ide, /source-guide-antigravity_ide"[^>]*aria-pressed="true".*Antigravity IDE/u);
  assert.match(ide, /真实版本待验证.*未接入合成采集/u);
  assert.match(ide, /AI Credits.*不读取个人日志/u);
  assert.doesNotMatch(ide, /2025-01-01|<dd>|0 \/ 0/u);
});

test('失联、未启用和遗漏来源均不回填进度或成功时间，大数与缺口逐项保留', () => {
  for (const [state, reason] of [
    [undefined, /无法读取采集状态/u],
    [{ ...data, enabled: false }, /未运行采集/u],
    [{ ...data, sources: [data.sources[1]] }, /没有返回该来源/u],
  ]) {
    const html = show('kimi', state);
    assert.match(html, reason);
    assert.doesNotMatch(html, /2025-01-01|<dd>|0 \/ 0/u);
  }
  const changed = { ...data.sources[0], lines: '9007199254740993', gaps: '42', problem: null };
  const html = show('kimi', { ...data, sources: [changed] });
  assert.match(html, /9007199254740993.*42.*缺口/u);
  assert.doesNotMatch(html, /已全部|已完成导入/u);
});

test('来源诊断根据错误给出处理建议，不泄漏回包中的其他字段', () => {
  for (const [problem, advice] of Object.entries({
    notFound: '目录', permissionDenied: '读取权限', unsupported: '格式', partialLine: '换行',
    changed: '下一轮', storage: '可用空间', readFailed: '读取失败', gap: '缺口',
  })) {
    const source = { ...data.sources[0], problem, phase: 'partial', detail: 'PRIVATE_SENTINEL' };
    const html = show('kimi', { ...data, sources: [source] });
    assert.ok(html.includes(advice), problem);
    assert.doesNotMatch(html, /PRIVATE_SENTINEL/u);
  }
});

test('手动暂停时引导说明菜单入口，保留暂停前的文件进度与最后成功时间', () => {
  const html = show('kimi', { ...data, paused: true });
  assert.match(html, /采集已暂停.*暂停前.*1 \/ 1.*2025-01-01 00:00:10 GMT/u);
  assert.match(html, /macOS.*「采集」.*暂停采集.*恢复采集.*立即补扫/u);
  assert.doesNotMatch(html, /跟进新增记录|本轮处理行数/u);
});
