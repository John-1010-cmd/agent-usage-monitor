import type { DashboardPage, DashboardReply, DashboardRequest, Dataset, Source } from "../../lib/dashboard-types";
import { readDashboard, readSamplePreview, readSyncStatus } from "../../lib/usage-ipc";
import type { DashboardError } from "../../lib/usage-ipc";
import { isAntigravity } from "./monitor-format";

export type SyncView = Awaited<ReturnType<typeof readSyncStatus>> | { status: "loading" };

export type PreviewView = Awaited<ReturnType<typeof readSamplePreview>> | { status: "loading" };

type DashboardState = { request: DashboardRequest; sync?: SyncView; preview?: PreviewView } & (
  | { phase: "loading"; retained?: DashboardPage }
  | { phase: "success"; reply: DashboardReply }
  | { phase: "error"; code: DashboardError; retained?: DashboardPage }
);

export function createDashboard() {
  let state: DashboardState = {
    phase: "loading",
    request: { mode: "local", source: "all", page: 1, snapshot: null },
  };
  let generation = 0;
  let previewGeneration = 0;
  const listeners = new Set<() => void>();

  function publish(next: DashboardState) {
    state = { preview: state.preview, ...next };
    listeners.forEach((listener) => listener());
  }

  let syncGeneration = 0;
  async function refreshStatus() {
    if (state.request.mode !== "local" || !state.sync) return;
    const id = ++syncGeneration;
    if (state.sync.status !== "loading") publish({ ...state, sync: { status: "loading" } });
    const sync = await readSyncStatus();
    if (id === syncGeneration) publish({ ...state, sync });
  }

  async function load(request: DashboardRequest, reloadStatus = false) {
    const current = ++generation;
    const reset = reloadStatus || request.mode !== state.request.mode;
    if (reset) syncGeneration += 1;
    const retained = request.snapshot && state.phase === "success" && state.reply.status === "ready"
      ? state.reply.data : undefined;
    publish({ phase: "loading", request, retained, sync: reset ? undefined : state.sync });
    const result = await readDashboard(request);
    if (current !== generation) return;
    if (!result.ok) {
      publish({ phase: "error", request, code: result.code, retained, sync: state.sync });
      return;
    }
    const local = request.mode === "local" && result.reply.status === "ready";
    if (!local) syncGeneration += 1;
    const loadStatus = local && !state.sync;
    publish({ phase: "success", request, reply: result.reply,
      sync: loadStatus ? { status: "loading" } : local ? state.sync : undefined });
    if (loadStatus) await refreshStatus();
  }

  return {
    getState: () => state,
    refreshStatus,
    async openPreview() {
      if (state.request.mode !== "local" || state.preview) return;
      const id = ++previewGeneration;
      publish({ ...state, preview: { status: "loading" } });
      const preview = await readSamplePreview();
      if (id === previewGeneration) publish({ ...state, preview });
    },
    closePreview() {
      previewGeneration += 1;
      publish({ ...state, preview: undefined });
    },
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    cancel() { generation += 1; syncGeneration += 1; previewGeneration += 1; },
    refresh() {
      return load({ ...state.request, page: 1, snapshot: null }, true);
    },
    selectMode(mode: Dataset) {
      if (mode !== state.request.mode) {
        const source = mode === "sample" && isAntigravity(state.request.source) ? "all" : state.request.source;
        return load({ ...state.request, source, mode, page: 1, snapshot: null });
      }
    },
    selectSource(source: Source) {
      if (source !== state.request.source) {
        return load({ ...state.request, source, page: 1, snapshot: null });
      }
    },
    movePage(delta: -1 | 1) {
      if (state.phase !== "success" || state.reply.status !== "ready") return;
      const { page, pageCount, snapshot } = state.reply.data;
      const next = page + delta;
      if (next >= 1 && next <= pageCount) {
        return load({ ...state.request, page: next, snapshot });
      }
    },
  };
}

export type Dashboard = ReturnType<typeof createDashboard>;
