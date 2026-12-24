import type { DashboardError } from './usage-ipc';

const originalTools = ['kimi', 'codex', 'claude'] as const;
const tools = [...originalTools, 'antigravity_app', 'antigravity_ide'] as const;
export type Tool = typeof tools[number];
export type Model = { source: Tool; name: string | null };
export type Range = { kind: 'today' } | { kind: 'last24h' } | { kind: 'days'; days: 7 | 14 | 30 }
  | { kind: 'custom'; start: string; end: string | null };
export type Scope = { range: Range; zone: string; source: Tool | null; model: Model | null };
export type Tab = 'usage' | 'sources' | 'models';
export type Snapshot = {
  scope: Scope; asOfMs: number; startMs: number; endMs: number;
  generation: string; revision: string; watermark: string; digest: string;
};
export type HistoryRequest = { scope: Scope; tab: Tab; page: number; snapshot: Snapshot | null };
export type HitRate = { read: string; input: string; percent: number | null; samples: number };
export type Metrics = {
  records: number; knownTokens: string | null; incompleteTokenRecords: number;
  newInput: string | null; output: string | null; cacheRead: string | null; cacheWrite: string | null;
  hit: HitRate; knownCostUsd: string | null; pricedRecords: number;
  averageTokS: number | null; speedSamples: number; estimated: boolean;
};
export type Bucket = { startMs: number; metrics: Metrics };
export type Group = { source: Tool; rawModel: string | null; metrics: Metrics };
export type Row = {
  id: string; source: Tool; occurredAtMs: number; sessionMark: string | null; agentMark: string | null;
  rawModel: string | null; knownTokens: string | null; tokensComplete: boolean;
  newInput: string | null; output: string | null; cacheRead: string | null; cacheWrite: string | null;
  costUsd: string | null; generationMs: string | null; ttftMs: string | null;
};
export type History = {
  snapshot: Snapshot; tab: Tab; page: number; pageCount: number; summary: Metrics;
  kimiFiveMinutes: HitRate | null; hourly: boolean; trend: Bucket[];
  sources: Tool[]; models: Model[]; rows: Row[]; groups: Group[];
};
export type Phase = 'idle' | 'scanning' | 'following' | 'partial' | 'failed' | 'cancelled';
export type Problem = 'notFound' | 'permissionDenied' | 'unsupported' | 'partialLine' | 'changed' | 'storage' | 'readFailed' | 'gap';
export type SourceProgress = {
  source: Tool; phase: Phase; problem: Problem | null; files: number; finished: number;
  lines: string; gaps: string; lastSuccessMs: number | null;
};
export type Collection = {
  enabled: boolean; version: string; sources: SourceProgress[];
  localStats?: true;
  beta?: boolean;
  paused?: boolean;
  prices?: 'builtin' | 'local' | 'retained' | 'unavailable';
};
export type Active = {
  source: Tool; sessionMark: string; agentMark: string; responseMark: string; rawModel: string | null;
  sourceMs: number; observedMs: number; tokS: number | null; reason: 'waiting' | 'unsupported' | 'stale' | null;
};
export type Completion = {
  samples: number; medianTokS: number; completedMs: number; observedMs: number; estimated: boolean;
};
export type LiveView = { asOfMs: number; active: Active[]; recent: Completion | null };
export type MonitorRequest = { query: 'collection' } | { query: 'live'; scope: Scope } | ({ query: 'history' } & HistoryRequest)
  | { query: 'localIcons' }
  | { query: 'localHistory'; id: number; source: import('./local-stats').Client }
  | import('./local-stats').OverviewRequest
  | { query: 'localClear' }
  | { query: 'localMenu'; busy: boolean; sources: number; output: string | null }
  | { query: 'localCancel'; id: number };
export type Result<T> = { ok: true; data: T } | { ok: false; code: DashboardError };

async function read<T>(request: MonitorRequest, valid: (data: T) => boolean): Promise<Result<T>> {
  try {
    const data = await window.__TAURI__?.core?.invoke<T>('read_dashboard', { request });
    if (data && valid(data)) return { ok: true, data };
  } catch (error) {
    if (error === 'snapshot_expired' || error === 'incompatible_schema' || error === 'invalid_request') {
      return { ok: false, code: error };
    }
  }
  return { ok: false, code: 'ledger_unavailable' };
}

const tool = (s: Tool) => tools.includes(s);
const count = (n: number) => Number.isSafeInteger(n) && n >= 0;
const time = (n: number) => Number.isSafeInteger(n) && Math.abs(n) <= 8640000000000000;
const decimal = (s: string) => typeof s === 'string' && /^(0|[1-9]\d{0,38})$/u.test(s);
const amount = (s: string | null) => s === null || (typeof s === 'string' && /^(0|[1-9]\d*)(\.\d+)?$/u.test(s));
const label = (s: string | null) => s === null || (typeof s === 'string' && /^[a-z\d][a-z\d.@+_-]{0,95}$/iu.test(s));
const mark = (s: string) => typeof s === 'string' && /^[a-z\d_-]{1,32}$/iu.test(s);
const rate = (n: number | null) => n === null || (Number.isFinite(n) && n >= 0);
const hit = (v: HitRate) => decimal(v.input) && decimal(v.read) && count(v.samples) && rate(v.percent);
const buckets = (v: Row | Metrics) => [v.knownTokens, v.newInput, v.output, v.cacheRead, v.cacheWrite]
  .every(s => s === null || decimal(s));
const metrics = (v: Metrics) => buckets(v) && count(v.records) && count(v.incompleteTokenRecords)
  && amount(v.knownCostUsd) && count(v.pricedRecords) && rate(v.averageTokS) && count(v.speedSamples) && hit(v.hit);

function sameScope(a: Scope, b: Scope) {
  return a.zone === b.zone && a.source === b.source && a.model?.source === b.model?.source
    && a.model?.name === b.model?.name && a.range.kind === b.range.kind
    && (a.range.kind !== 'days' || (b.range.kind === 'days' && a.range.days === b.range.days))
    && (a.range.kind !== 'custom' || (b.range.kind === 'custom' && a.range.start === b.range.start && a.range.end === b.range.end));
}

export function readCollection() {
  return read<Collection>({ query: 'collection' }, data => typeof data.enabled === 'boolean' && decimal(data.version)
    && (!('beta' in data) || typeof data.beta === 'boolean')
    && (!('localStats' in data) || (data.localStats === true && !data.enabled && !data.beta && !data.sources.length))
    && (!('paused' in data) || typeof data.paused === 'boolean')
    && (data.prices === undefined || ['builtin', 'local', 'retained', 'unavailable'].includes(data.prices))
    && Array.isArray(data.sources) && data.sources.every(s => tool(s.source) && count(s.files) && count(s.finished)
      && decimal(s.lines) && decimal(s.gaps) && (s.lastSuccessMs === null || time(s.lastSuccessMs))
      && ['idle', 'scanning', 'following', 'partial', 'failed', 'cancelled'].includes(s.phase)
      && (s.problem === null || ['notFound', 'permissionDenied', 'unsupported', 'partialLine', 'changed', 'storage', 'readFailed', 'gap'].includes(s.problem))));
}
export function readHistory(request: HistoryRequest) {
  return read<History>({ query: 'history', ...request }, data => data.tab === request.tab && data.page === request.page
    && count(data.pageCount) && data.pageCount >= data.page && sameScope(data.snapshot.scope, request.scope)
    && time(data.snapshot.asOfMs) && time(data.snapshot.startMs) && time(data.snapshot.endMs)
    && (!request.snapshot || request.snapshot.digest === data.snapshot.digest)
    && metrics(data.summary) && (data.kimiFiveMinutes === null || hit(data.kimiFiveMinutes))
    && data.sources.every(tool) && data.models.every(m => tool(m.source) && label(m.name))
    && data.rows.every(row => tool(row.source) && time(row.occurredAtMs) && label(row.rawModel) && buckets(row)
      && amount(row.costUsd) && [row.sessionMark, row.agentMark].every(s => s === null || mark(s))
      && [row.generationMs, row.ttftMs].every(s => s === null || decimal(s)))
    && data.groups.every(g => tool(g.source) && label(g.rawModel) && metrics(g.metrics))
    && data.trend.every(b => time(b.startMs) && metrics(b.metrics)));
}
export function readLive(scope: Scope) {
  return read<LiveView>({ query: 'live', scope }, data => time(data.asOfMs)
    && data.active.every(a => originalTools.some(source => source === a.source)
      && [a.responseMark, a.agentMark, a.sessionMark].every(mark)
      && time(a.sourceMs) && time(a.observedMs) && rate(a.tokS) && label(a.rawModel)
      && (a.reason === null || ['waiting', 'unsupported', 'stale'].includes(a.reason)))
    && (data.recent === null || (count(data.recent.samples) && time(data.recent.completedMs) && time(data.recent.observedMs)
      && Number.isFinite(data.recent.medianTokS) && data.recent.medianTokS > 0)));
}
