import { readCollection, readHistory } from "../../lib/monitor";
import type { Collection, History, Scope, Tab } from "../../lib/monitor";
import type { DashboardError } from "../../lib/usage-ipc";

type View = {
  scope: Scope;
  tab: Tab;
  history?: History;
  models?: History["models"];
  error?: DashboardError;
  loading: boolean;
  frozen: boolean;
  newer: boolean;
  collection?: Collection;
};

export function createMonitor(initial: Collection) {
  const local = Intl.DateTimeFormat().resolvedOptions().timeZone;
  const zone = local === "UTC" || local === "America/New_York" ? local : "Asia/Shanghai";
  let state: View = {
    scope: { zone, range: { kind: "today" }, source: null, model: null },
    tab: "usage", frozen: false, loading: false, newer: false, collection: initial,
  };
  const listeners = new Set<() => void>();
  let generation = 0;
  let version = initial.version;
  let checked = initial.version;

  function publish(patch: Partial<View>) {
    state = { ...state, ...patch };
    listeners.forEach(listener => listener());
  }

  // The collection version is a notification, never a substitute for a history token.
  function reconcile() {
    if (state.loading || version === checked || state.error === "snapshot_expired") return;
    if (state.frozen && state.history) {
      publish({ newer: true });
      void load(state.tab, state.history.page, "probe");
    } else void load(state.tab, 1, "fresh");
  }

  async function load(tab: Tab, page: number, kind: "fresh" | "navigate" | "probe") {
    const id = ++generation;
    const atStart = version;
    const snapshot = kind === "fresh" ? null : state.history?.snapshot ?? null;
    publish({ loading: true });
    const reply = await readHistory({ scope: state.scope, tab, page, snapshot });
    if (id !== generation) return;
    if (kind !== "navigate") checked = atStart;
    if (!reply.ok) {
      publish({ error: reply.code, loading: false, frozen: state.frozen || reply.code === "snapshot_expired" });
    } else if (kind === "probe") {
      publish({ loading: false, error: undefined });
    } else {
      publish({ history: reply.data, models: reply.data.models, tab, loading: false, error: undefined,
        frozen: kind === "navigate", newer: kind === "navigate" && state.newer });
    }
    reconcile();
  }

  function freeze() {
    if (!state.history || state.frozen) return;
    generation++;
    publish({ frozen: true, loading: false });
    reconcile();
  }

  function start() {
    let active = true;
    let busy = false;
    async function observe() {
      if (busy) return;
      busy = true;
      const reply = await readCollection();
      busy = false;
      if (!active) return;
      if (reply.ok) version = reply.data.version;
      publish({ collection: reply.ok ? reply.data : undefined });
      reconcile();
    }
    if (!state.frozen) void load(state.tab, 1, "fresh");
    void observe();
    const timer = setInterval(observe, 750);
    return () => {
      active = false;
      clearInterval(timer);
      generation++;
      publish({ loading: false });
    };
  }

  return {
    getState: () => state,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    start,
    poll() {
      if (!state.frozen && !state.loading) void load(state.tab, 1, "fresh");
    },
    refresh() { void load(state.tab, 1, "fresh"); },
    filter(scope: Scope) {
      const sameParents = scope.source === state.scope.source && scope.range === state.scope.range && scope.zone === state.scope.zone;
      publish({ scope, models: sameParents ? state.models : undefined, history: undefined,
        frozen: false, newer: false, error: undefined });
      void load(state.tab, 1, "fresh");
    },
    freeze,
    navigate(tab: Tab, page: number) {
      if (!state.history || !Number.isInteger(page) || page < 1 || page > state.history.pageCount) return;
      freeze();
      void load(tab, page, "navigate");
    },
  };
}
