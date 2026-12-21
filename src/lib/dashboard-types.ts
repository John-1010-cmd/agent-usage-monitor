export const antigravitySources = ['antigravity_app', 'antigravity_ide'] as const;
type AntigravitySource = typeof antigravitySources[number];
export type Dataset = 'local' | 'sample';
export type SyncTimes = Record<'kimi' | 'codex' | 'claude', string | null>
  & Partial<Record<AntigravitySource, string | null>>;
export type SyncStatusReply =
  | { status: 'notInitialized' }
  | { status: 'ready'; lastSuccessMs: SyncTimes };
export type Source = 'all' | 'kimi' | 'codex' | AntigravitySource;

export const pendingReasons = ['unpairedModel', 'unpairedCount', 'missingEvidence', 'counterRollback', 'coverageGap', 'conflict'] as const;
export const gapReasons = ['invalidRecord', 'tooLarge', 'partialTail', 'windowLimit'] as const;
export type PendingReason = typeof pendingReasons[number];
export type GapReason = typeof gapReasons[number];

export interface PreviewSummary {
  ready: number;
  knownTokens: string | null;
  incomplete: number;
  folded: number;
  pending: Partial<Record<PendingReason, number>>;
  uncovered: Partial<Record<GapReason, number>>;
}

export interface ChangeTotals {
  records: number;
  knownTokens: string | null;
  incomplete: number;
  withModel: number;
  estimated: number;
}

export interface FormatReview {
  version: string;
  release: 'unverified';
  summary: PreviewSummary;
  coverage: {
    snapshots: number;
    acceptedMeters: number;
    distinctKeys: number;
    foldedWithin: number;
    repeatedAcross: number;
    unchanged: number;
  };
  withModel: number;
  timed: number;
  added: ChangeTotals;
  correctedBefore: ChangeTotals;
  correctedAfter: ChangeTotals;
  removed: ChangeTotals;
}

export type SamplePreview = Record<'kimi' | 'codex', PreviewSummary> & Partial<Record<AntigravitySource, PreviewSummary>> & {
  review?: Record<'kimi' | 'codex', FormatReview>;
};

export interface Snapshot {
  mode: Dataset;
  source: Source;
  watermark: string;
  revision: string;
  digest: string;
}

export interface DashboardRequest {
  mode: Dataset;
  source: Source;
  page: number;
  snapshot: Snapshot | null;
}

export interface DashboardSummary {
  records: number;
  knownTokens: string;
  incompleteTokenRecords: number;
  knownCostUsd: string | null;
  pricedRecords: number;
}

export interface DetailRow {
  id: string;
  source: Exclude<Source, 'all'>;
  occurredAtMs: string;
  sessionMark: string | null;
  rawModel: string | null;
  knownTokens: string;
  tokensComplete: boolean;
  newInput: string | null;
  cacheRead: string | null;
  cacheWrite: string | null;
  output: string | null;
  costUsd: string | null;
}

export interface DashboardPage {
  snapshot: Snapshot;
  page: number;
  pageCount: number;
  summary: DashboardSummary;
  rows: DetailRow[];
}

export type DashboardReply =
  | { status: 'notInitialized'; mode: 'local' }
  | { status: 'ready'; mode: Dataset; data: DashboardPage };
