import { gapReasons, pendingReasons } from "./dashboard-types";
import type { DashboardReply, DashboardRequest, PreviewSummary, SamplePreview, SyncStatusReply } from "./dashboard-types";

declare global {
  interface Window {
    __TAURI__?: {
      core?: {
        invoke<T>(command: "read_dashboard", args: { request: DashboardRequest }): Promise<T>;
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
      (["kimi", "codex", "claude"] as const).every((key) => {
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

function validSummary(value: PreviewSummary) {
  return value && [value.ready, value.incomplete, value.folded].every(n => Number.isSafeInteger(n) && n >= 0)
    && value.incomplete <= value.ready
    && (value.ready === 0 ? value.knownTokens === null : typeof value.knownTokens === "string" && /^(0|[1-9]\d{0,38})$/u.test(value.knownTokens))
    && reasonCounts(value.pending, pendingReasons) && reasonCounts(value.uncovered, gapReasons);
}

export async function readSamplePreview(): Promise<{ status: "ready"; data: SamplePreview } | { status: "unavailable" }> {
  try {
    const reply = await window.__TAURI__?.core?.invoke<SamplePreview>("read_sample_preview", {});
    if (reply && validSummary(reply.kimi) && validSummary(reply.codex)) return { status: "ready", data: reply };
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
        reply.data.snapshot?.mode === request.mode && reply.data.snapshot.source === request.source)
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
