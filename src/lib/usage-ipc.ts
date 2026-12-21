import { antigravitySources, gapReasons, pendingReasons } from "./dashboard-types";
import type { ChangeTotals, DashboardReply, DashboardRequest, FormatReview, PreviewSummary, SamplePreview, SyncStatusReply } from "./dashboard-types";

declare global {
  interface Window {
    __TAURI__?: {
      core?: {
        invoke<C extends keyof import('../features/dashboard/price-storage').PriceCommands>(
          command: C, args: { request: import('../features/dashboard/price-storage').PriceCommands[C] }
        ): Promise<unknown>;
        invoke<C extends keyof import('./beta-ipc').BetaCommands>(
          command: C, args: { request: import('./beta-ipc').BetaCommands[C] }
        ): Promise<unknown>;
        invoke<T>(command: "read_dashboard", args: { request: DashboardRequest | import('./monitor').MonitorRequest }): Promise<T>;
        invoke<T>(command: "read_sync_status" | "read_sample_preview", args: Record<string, never>): Promise<T>;
      };
    };
  }
}

export async function readSyncStatus(): Promise<SyncStatusReply | { status: "unavailable" }> {
  try {
    const reply = await window.__TAURI__?.core?.invoke<SyncStatusReply>("read_sync_status", {});
    if (reply?.status === "notInitialized") return reply;
    if (reply?.status === "ready" && reply.lastSuccessMs &&
      (["kimi", "codex", "claude", ...antigravitySources.filter(key => Object.hasOwn(reply.lastSuccessMs, key))] as const).every((key) => {
        const time = reply.lastSuccessMs[key];
        return time === null || (typeof time === "string" && /^(0|[1-9]\d{0,15})$/u.test(time)
          && Number.isFinite(new Date(Number(time)).getTime()));
      })) return reply;
  } catch {
    return { status: "unavailable" };
  }
  return { status: "unavailable" };
}

function reasonCounts(value: unknown, allowed: readonly string[]) {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    && Object.entries(value).every(([key, count]) => allowed.includes(key) && Number.isSafeInteger(count) && count > 0);
}

function fields(value: object, keys: string[]) {
  return value && typeof value === 'object' && !Array.isArray(value)
    && Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key));
}

function coverage(value: number, records: number) {
  return Number.isSafeInteger(value) && value >= 0 && value <= records;
}

function validTotals(records: number, incomplete: number, known: string | null) {
  return Number.isSafeInteger(records) && records >= 0 && coverage(incomplete, records)
    && (records === 0 ? known === null : typeof known === 'string' && /^(0|[1-9]\d{0,38})$/u.test(known));
}

function validSummary(value: PreviewSummary) {
  return fields(value, ['ready', 'knownTokens', 'incomplete', 'folded', 'pending', 'uncovered'])
    && validTotals(value.ready, value.incomplete, value.knownTokens)
    && Number.isSafeInteger(value.folded) && value.folded >= 0
    && reasonCounts(value.pending, pendingReasons) && reasonCounts(value.uncovered, gapReasons);
}

function validChange(value: ChangeTotals) {
  return fields(value, ['records', 'knownTokens', 'incomplete', 'withModel', 'estimated'])
    && validTotals(value.records, value.incomplete, value.knownTokens) && coverage(value.withModel, value.records)
    && coverage(value.estimated, value.records);
}

function validSampleCoverage({ coverage: counts, summary, added, correctedAfter }: FormatReview) {
  // Each packaged source has one input. Gaps and unbound hints are not meters.
  if (!fields(counts, ['snapshots', 'acceptedMeters', 'distinctKeys', 'foldedWithin', 'repeatedAcross', 'unchanged'])) return false;
  const { snapshots, acceptedMeters, distinctKeys, foldedWithin, repeatedAcross, unchanged } = counts;
  return snapshots === 1 && repeatedAcross === 0 && Number.isSafeInteger(acceptedMeters)
    && distinctKeys === summary.ready && foldedWithin === summary.folded
    && acceptedMeters === distinctKeys + foldedWithin + repeatedAcross
    && (distinctKeys > 0 || acceptedMeters === 0)
    && coverage(unchanged, distinctKeys) && unchanged + added.records + correctedAfter.records === distinctKeys;
}

function validReview(value: FormatReview, version: string) {
  return fields(value, ['version', 'release', 'summary', 'coverage', 'withModel', 'timed', 'added', 'correctedBefore', 'correctedAfter', 'removed'])
    && value.version === version && value.release === 'unverified' && value.timed === 0
    && validSummary(value.summary) && coverage(value.withModel, value.summary.ready)
    && [value.added, value.correctedBefore, value.correctedAfter, value.removed].every(validChange)
    && value.correctedBefore.records === value.correctedAfter.records && validSampleCoverage(value);
}

function validPreview(reply: SamplePreview) {
  if (!validSummary(reply.kimi) || !validSummary(reply.codex)) return false;
  const keys = ['kimi', 'codex'];
  if (antigravitySources.some(key => Object.hasOwn(reply, key))) {
    if (!antigravitySources.every(key => reply[key] && validSummary(reply[key]))) return false;
    keys.push(...antigravitySources);
  }
  if (reply.review === undefined) return fields(reply, keys);
  return fields(reply, [...keys, 'review']) && fields(reply.review, ['kimi', 'codex'])
    && validReview(reply.review.kimi, '1.7.1') && validReview(reply.review.codex, '26.1215.22330');
}

export async function readSamplePreview(): Promise<{ status: "ready"; data: SamplePreview } | { status: "unavailable" }> {
  try {
    const reply = await window.__TAURI__?.core?.invoke<SamplePreview>("read_sample_preview", {});
    if (reply && validPreview(reply)) return { status: "ready", data: reply };
  } catch {
    return { status: "unavailable" };
  }
  return { status: "unavailable" };
}

export type DashboardError =
  | "invalid_request"
  | "snapshot_expired"
  | "ledger_unavailable"
  | "incompatible_schema";

type ReadResult =
  | { ok: true; reply: DashboardReply }
  | { ok: false; code: DashboardError };

export async function readDashboard(request: DashboardRequest): Promise<ReadResult> {
  try {
    const reply = await window.__TAURI__?.core?.invoke<DashboardReply>("read_dashboard", { request });
    if (reply?.mode === request.mode && (
      (reply.status === "notInitialized" && request.mode === "local") ||
      (reply.status === "ready" && reply.data?.page === request.page &&
        reply.data.snapshot?.mode === request.mode && reply.data.snapshot.source === request.source &&
        reply.data.rows.every(row => ['kimi', 'codex', ...antigravitySources].includes(row.source)))
    )) {
      return { ok: true, reply };
    }
  } catch (error) {
    if (error === "invalid_request" || error === "snapshot_expired" || error === "incompatible_schema") {
      return { ok: false, code: error };
    }
  }
  return { ok: false, code: "ledger_unavailable" };
}
