import type { PreviewSummary } from "../../lib/dashboard-types";
import type { Tool } from "../../lib/monitor";
import { readSamplePreview } from "../../lib/usage-ipc";
export { createHistoryImport, type HistoryImportController, type HistoryImportSession } from "./history-import";

type SampleSource = Exclude<Tool, "claude">;
type Sample = { source: SampleSource; summary: PreviewSummary };
type Stage = "select" | "loading" | "preview" | "confirm" | "running" | "done" | "expired" | "cancelled" | "error";
type State = {
  phase: Stage;
  selected: readonly SampleSource[];
  items: readonly Sample[];
  completed: number;
  expiresAt: number | null;
};

const empty = { items: [], completed: 0, expiresAt: null };

// This rehearsal only folds packaged summaries. No handles, file names,
// application permissions or ledger mutations are part of this contract.
export function createRehearsal(read = readSamplePreview, now = Date.now) {
  let state: State = { ...empty, phase: "select", selected: [] };
  const listeners = new Set<() => void>();
  let generation = 0;

  function publish(next: Partial<State>) {
    state = { ...state, ...next };
    listeners.forEach(listener => listener());
  }
  function clear(phase: Stage) {
    generation++;
    publish({ ...empty, phase });
  }
  function expire() {
    if (state.expiresAt === null || now() < state.expiresAt) return false;
    clear("expired");
    return true;
  }

  return {
    getState: () => state,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    toggle(source: Tool) {
      if (source === "claude" || state.phase !== "select") return;
      publish({ selected: state.selected.includes(source)
        ? state.selected.filter(item => item !== source) : [...state.selected, source] });
    },
    async preview() {
      if (state.phase !== "select" || !state.selected.length) return;
      const token = ++generation;
      publish({ phase: "loading" });
      try {
        const reply = await read();
        if (token !== generation) return;
        if (reply.status !== "ready") return clear("error");
        const items: Sample[] = [];
        for (const source of state.selected) {
          const summary = reply.data[source];
          if (!summary) return clear("error");
          items.push({ source, summary });
        }
        publish({ phase: "preview", items, expiresAt: now() + 300_000 });
      } catch {
        if (token === generation) clear("error");
      }
    },
    review() {
      if (state.phase === "preview" && !expire()) publish({ phase: "confirm" });
    },
    confirm() {
      if (state.phase === "confirm" && !expire()) publish({ phase: "running" });
    },
    next() {
      if (state.phase !== "running" || expire()) return;
      const completed = state.completed + 1;
      if (completed === state.items.length) publish({ phase: "done", completed, expiresAt: null });
      else publish({ completed });
    },
    expire,
    edit() { clear("select"); },
    cancel() { if (["loading", "preview", "confirm", "running"].includes(state.phase)) clear("cancelled"); },
  };
}

export type RehearsalSession = ReturnType<typeof createRehearsal>;

// Only the isolated owner chooses private destinations, binds the preview
// to a ledger generation and revalidates at confirmation.
// The WebView cannot supply paths or execute commands via this interface.
export type MaintenanceRequest =
  | { kind: "savePrices"; document: string }
  | { kind: "backfill"; source: Tool }
  | { kind: "backup" }
  | { kind: "restore" }
  | { kind: "rebuild"; source: "codex" }
  | { kind: "rollback" }
  | { kind: "login"; enabled: boolean };

type Outcome = "completed" | "expired" | "cancelled" | "failed" | "uncertain";
export type Prepared = {
  confirm: () => Promise<Outcome>;
  cancel?: () => Promise<void>;
  expiresAt?: number;
  summary?: string;
  result?: string;
};
export type MaintenanceController = {
  [Key in MaintenanceRequest["kind"]]?: (request: Extract<MaintenanceRequest, { kind: Key }>) => Promise<Prepared | null>;
};

export async function prepareAction(controller: MaintenanceController, request: MaintenanceRequest): Promise<Prepared | null> {
  try {
    const prepare = controller[request.kind] as ((value: MaintenanceRequest) => Promise<Prepared | null>) | undefined;
    const prepared = await prepare?.(request);
    if (!prepared) return null;
    let used = false;
    return {
      summary: prepared.summary,
      expiresAt: prepared.expiresAt,
      get result() { return prepared.result; },
      async cancel() {
        if (used) return;
        used = true;
        try { await prepared.cancel?.(); } catch { /* The owner also expires unused plans. */ }
      },
      async confirm() {
        if (used) return "expired";
        used = true;
        try {
          const status = await prepared.confirm();
          return status === "completed" || status === "expired" || status === "cancelled" ? status : "failed";
        } catch { return "uncertain"; }
      },
    };
  } catch { return null; }
}
