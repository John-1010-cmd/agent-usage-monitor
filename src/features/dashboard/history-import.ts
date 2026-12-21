import type { Tool } from "../../lib/monitor";
import { sources } from "./pricing-draft";

export type Client = {
  source: Tool;
  version: string;
  scope: "selected" | "current" | "currentAndArchive";
  history: boolean;
  follow: boolean;
};
type Bound = Pick<Client, "source" | "version" | "scope"> & { expiresAt: number };
export type ReadGrant = Bound & { kind: "read"; id: string; groups: number };
export type FollowGrant = Bound & { kind: "following" };
type Group = { read: ReadGrant; index: number };
type Changes = { added: number; corrected: number; removed: number };
export type Plan = Changes & {
  kind: "historyPreview"; grant: string; index: number; token: string;
  pending: number; gaps: number; expiresAt: number;
};
export type Receipt = { token: string } & (
  | ({ kind: "committed" } & Changes)
  | { kind: "cancelled" | "expired" | "denied" }
);
type Progress = { completed: number; total: number };
type Report = (progress: Progress) => void;

// The owner resolves file selections, version/platform gates and native
// consent. An opaque read grant binds the ordered groups for one selection.
// Each plan token must bind the exact group, snapshot and deadline. Native
// code rechecks these at commit, even if the UI timer has not fired. Cancelling
// a write is advisory. Only the commit or receipt lookup can settle its outcome.
export interface HistoryImportController {
  clients: readonly Client[];
  authorizeRead(client: Client, signal: AbortSignal): Promise<ReadGrant | null>;
  preview(group: Group, progress: Report, signal: AbortSignal): Promise<Plan | null>;
  commit(request: { token: string; authorize: true }, progress: Report, signal: AbortSignal): Promise<Receipt>;
  receipt(token: string): Promise<Receipt | null>;
  cancelImport?(token: string): Promise<Receipt>;
  authorizeFollow(client: Client, signal: AbortSignal): Promise<FollowGrant | null>;
}

type Phase = "select" | "authorizing" | "reading" | "preview" | "confirm" | "submitting" | "cancelling"
  | "cancelled" | "expired" | "error" | "uncertain" | "verifying" | "next" | "done";
type State = {
  phase: Phase;
  clients: readonly Client[];
  reads: readonly ReadGrant[];
  follows: readonly FollowGrant[];
  receipts: readonly (Changes & { source: Tool; index: number })[];
  cursor: number;
  progress?: Progress;
  plan?: Plan;
  denied?: Tool;
};

const count = (n: number) => Number.isSafeInteger(n) && n >= 0;
const counts = (c: Changes) => count(c.added) && count(c.corrected) && count(c.removed);
const validId = (id: string) => typeof id === "string" && id.length > 0 && id.length <= 512;

export function currentGroup(state: State): Group | undefined {
  let index = state.cursor + 1;
  for (const read of state.reads) {
    if (index <= read.groups) return { read, index };
    index -= read.groups;
  }
}

export function createHistoryImport(owner?: HistoryImportController, now = Date.now) {
  const clients = owner?.clients.filter(c => sources.includes(c.source)
    && owner.clients.filter(other => other.source === c.source).length === 1
    && typeof c.version === "string" && (c.version === "synthetic-v1" || /^\d+(?:\.\d+){1,5}$/u.test(c.version))
    && ["selected", "current", "currentAndArchive"].includes(c.scope)) ?? [];
  let state: State = { phase: "select", clients, reads: [], follows: [], receipts: [], cursor: 0 };
  let operation: AbortController | undefined;
  const listeners = new Set<() => void>();
  const used = new Set<string>();
  const publish = (patch: Partial<State>) => {
    state = { ...state, ...patch };
    listeners.forEach(listener => listener());
  };
  function stop(phase: Phase) {
    operation = undefined;
    publish({ phase, plan: undefined, progress: undefined });
  }
  const validUntil = (n: number) => Number.isSafeInteger(n) && n > now() && n <= 8_640_000_000_000_000;
  const validBinding = (client: Client, grant: Bound) => grant.source === client.source && grant.version === client.version
    && grant.scope === client.scope && validUntil(grant.expiresAt);
  async function grant(source: Tool, mode: "history" | "follow") {
    const client = clients.find(c => c.source === source);
    if (!owner || !client || client[mode] !== true || state.phase !== "select") return;
    if (mode === "history" && state.reads.some(read => read.source === source)) return;
    const active = operation = new AbortController();
    publish({ phase: "authorizing", denied: undefined });
    try {
      const result = mode === "history" ? await owner.authorizeRead(client, active.signal)
        : await owner.authorizeFollow(client, active.signal);
      if (operation !== active) return;
      operation = undefined;
      if (result && validBinding(client, result)) {
        if (mode === "history" && result.kind === "read" && validId(result.id)
          && count(result.groups) && result.groups > 0 && result.groups <= 1_000_000
          && !state.reads.some(r => r.id === result.id || r.source === source)) {
          publish({ phase: "select", reads: [...state.reads, result] });
          return;
        }
        if (mode === "follow" && result.kind === "following") {
          publish({ phase: "select", follows: [...state.follows.filter(r => r.source !== source), result] });
          return;
        }
      }
    } catch {
      if (operation !== active) return;
      operation = undefined;
    }
    publish({ phase: "select", denied: source });
  }
  function report(active: AbortController): Report {
    return ({ completed, total }) => {
      if (operation === active && !active.signal.aborted && count(total) && total > 0 && count(completed) && completed <= total) {
        publish({ progress: { completed, total } });
      }
    };
  }
  function expired() {
    if (state.phase !== "preview" && state.phase !== "confirm") return false;
    if (state.plan && validUntil(state.plan.expiresAt)) return false;
    stop("expired");
    return true;
  }
  function settle(reply: Receipt | null) {
    const group = currentGroup(state);
    operation = undefined;
    if (reply && group && state.plan && reply.token === state.plan.token) {
      if (reply.kind === "committed" && counts(reply)) {
        const { added, corrected, removed } = reply;
        const receipts = [...state.receipts, { source: group.read.source, index: group.index, added, corrected, removed }];
        const cursor = state.cursor + 1;
        publish({ phase: currentGroup({ ...state, cursor }) ? "next" : "done", receipts, cursor,
          plan: undefined, progress: undefined });
        return;
      }
      if (reply.kind === "cancelled" || reply.kind === "expired") return stop(reply.kind);
      if (reply.kind === "denied") return stop("error");
    }
    // A timeout, malformed reply, abort or channel loss is not proof of rollback.
    publish({ phase: "uncertain", progress: undefined });
  }
  function cancel() {
    const previous = operation;
    if ((state.phase === "preview" || state.phase === "confirm") && state.plan && owner?.cancelImport) {
      const { token } = state.plan;
      publish({ phase: "cancelling" });
      void owner.cancelImport(token).then(reply => {
        stop(reply.token === token && reply.kind === "cancelled" ? "cancelled" : "error");
      }, () => stop("error"));
      return;
    }
    if (state.phase === "submitting") publish({ phase: "cancelling" });
    else if (state.phase === "authorizing") stop("select");
    else if (["reading", "preview", "confirm", "next"].includes(state.phase)) stop("cancelled");
    else return;
    previous?.abort();
  }
  return {
    getState: () => state,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    authorize: (source: Tool) => grant(source, "history"),
    follow: (source: Tool) => grant(source, "follow"),
    remove(source: Tool) {
      if (state.phase === "select") publish({ reads: state.reads.filter(r => r.source !== source) });
    },
    restart() {
      if (["expired", "error", "cancelled", "done", "next"].includes(state.phase)) {
        publish({ phase: "select", reads: [], cursor: 0, denied: undefined });
      }
    },
    async preview() {
      if (!owner || !["select", "next", "expired", "cancelled", "error"].includes(state.phase)) return;
      const group = currentGroup(state);
      if (!group) return;
      if (!validUntil(group.read.expiresAt)) return stop("expired");
      const active = operation = new AbortController();
      publish({ phase: "reading", denied: undefined });
      try {
        const plan = await owner.preview(group, report(active), active.signal);
        if (operation !== active) return;
        if (!plan || plan.kind !== "historyPreview" || !validId(plan.token) || used.has(plan.token)
          || plan.grant !== group.read.id || plan.index !== group.index || !counts(plan)
          || !count(plan.pending) || !count(plan.gaps)) return stop("error");
        used.add(plan.token);
        const expiresAt = Math.min(group.read.expiresAt, plan.expiresAt, now() + 300_000);
        if (!validUntil(plan.expiresAt) || !validUntil(expiresAt)) return stop("expired");
        operation = undefined;
        publish({ phase: "preview", plan: { ...plan, expiresAt }, progress: undefined });
      } catch {
        if (operation === active) stop("error");
      }
    },
    expire: expired,
    review() {
      if (state.phase === "preview" && !expired()) publish({ phase: "confirm" });
    },
    async commit() {
      if (!owner || state.phase !== "confirm" || !state.plan || expired()) return;
      const { token } = state.plan;
      const active = operation = new AbortController();
      publish({ phase: "submitting" });
      try {
        settle(await owner.commit({ token, authorize: true }, report(active), active.signal));
      } catch { settle(null); }
    },
    async verify() {
      if (!owner || state.phase !== "uncertain" || !state.plan) return;
      const { token } = state.plan;
      publish({ phase: "verifying" });
      try { settle(await owner.receipt(token)); } catch { settle(null); }
    },
    cancel,
  };
}

export type HistoryImportSession = ReturnType<typeof createHistoryImport>;
