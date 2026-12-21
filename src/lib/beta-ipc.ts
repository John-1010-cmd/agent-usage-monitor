import type { Tool } from "./monitor";
import type { MaintenanceController, MaintenanceRequest, Prepared } from "../features/dashboard/beta-tools";
import type { Client, FollowGrant, HistoryImportController, Plan, ReadGrant, Receipt } from "../features/dashboard/history-import";
import { draftDocument, initialDraft } from "../features/dashboard/pricing-draft";

type Source = Exclude<Tool, "claude">;
const sources: readonly Source[] = ["kimi", "codex", "antigravity_app", "antigravity_ide"];
export type BetaStatus = {
  clients: Client[];
  paused: boolean;
  following: Source[];
  generation: string;
  loginPreference: "unchanged" | "enable" | "disable" | null;
};
export type Control = { action: "pause" | "resume" | "refresh" } | { action: "stop"; source: Source };
type Permission = Pick<Client, "source" | "scope" | "version"> & { operation: string; generation: string; authorize: true };
type Confirm = { token: string; authorize: true };
const confirmations = {
  savePrices: "beta_save_prices", backfill: "beta_backfill", backup: "beta_backup", restore: "beta_restore",
  rebuild: "beta_rebuild", rollback: "beta_rollback", login: "beta_login_preference",
} as const;
type Confirmation = typeof confirmations[keyof typeof confirmations];
export type BetaCommands = Record<Confirmation, Confirm> & {
  beta_status: Record<string, never>;
  beta_authorize_read: Permission;
  beta_authorize_follow: Permission;
  beta_preview_import: { grant: string; index: number; operation: string };
  beta_confirm_import: Confirm & { operation: string };
  beta_read_receipt: { token: string };
  beta_cancel_import: { token: string };
  beta_cancel_operation: { operation: string };
  beta_control_collection: Control;
  beta_prepare_maintenance: MaintenanceRequest;
  beta_cancel_maintenance: { token: string };
};

function check(ok: unknown): asserts ok {
  if (!ok) throw new Error("invalid_beta_message");
}
function fields(value: unknown, keys: string): value is Record<string, unknown> {
  const expected = keys.split(" ");
  return !!value && typeof value === "object" && !Array.isArray(value)
    && Object.keys(value).length === expected.length && expected.every(key => Object.hasOwn(value, key));
}
const validSource = (s: unknown): s is Source => sources.some(source => s === source);
const count = (n: unknown): n is number => typeof n === "number" && Number.isSafeInteger(n) && n >= 0;
const expiry = (n: unknown) => count(n) && n > 0 && n <= 8_640_000_000_000_000;
const hex = (token: unknown) => typeof token === "string" && /^[a-f0-9]{32}$/u.test(token);
const summary = (s: unknown): s is string => typeof s === "string" && /^[\u4e00-\u9fff0-9. ，。]{1,256}$/u.test(s);
const changes = (v: Record<string, unknown>) => count(v.added) && count(v.corrected) && count(v.removed);
const scope = (source: Tool) => source === "codex" ? "currentAndArchive" : "current";
function client(value: unknown): value is Client {
  return fields(value, "source version scope history follow") && validSource(value.source)
    && value.version === "synthetic-v1" && value.scope === scope(value.source)
    && typeof value.history === "boolean" && typeof value.follow === "boolean";
}
function status(value: unknown) {
  check(fields(value, "clients paused following generation loginPreference") && typeof value.paused === "boolean"
    && (value.loginPreference === null || value.loginPreference === "unchanged"
      || value.loginPreference === "enable" || value.loginPreference === "disable")
    && hex(value.generation)
    && Array.isArray(value.clients) && value.clients.length === sources.length && value.clients.every(client)
    && new Set(value.clients.map(c => c.source)).size === sources.length
    && Array.isArray(value.following) && value.following.every(validSource)
    && value.following.length === new Set(value.following).size);
  return value as BetaStatus;
}
function receipt(value: unknown, token: string) {
  check(((fields(value, "kind token added corrected removed") && value.kind === "committed" && changes(value))
    || (fields(value, "kind token") && (value.kind === "cancelled" || value.kind === "expired" || value.kind === "denied")))
    && value.token === token);
  return value as Receipt;
}

// Round-trip only the supported pricing schema. Never forward arbitrary JSON,
// filesystem paths, unknown metadata, or values rejected by the draft editor.
function prices(document: string) {
  check(typeof document === "string" && new TextEncoder().encode(document).length <= 1024 * 1024);
  const parsed: unknown = JSON.parse(document);
  check((fields(parsed, "entries") || fields(parsed, "entries multipliers")) && Array.isArray(parsed.entries));
  const draft = initialDraft();
  if (Object.hasOwn(parsed, "multipliers")) {
    const factors = parsed.multipliers;
    check(factors && typeof factors === "object" && !Array.isArray(factors));
    for (const [key, amount] of Object.entries(factors)) {
      check(validSource(key) && typeof amount === "string" && amount.length > 0);
      draft.multipliers[key] = amount;
    }
  }
  draft.rows = parsed.entries.map((entry: unknown, id) => {
    check((fields(entry, "source model delete") && entry.delete === true
      || fields(entry, "source model rates") && Array.isArray(entry.rates) && entry.rates.length === 4
        && entry.rates.every(rate => typeof rate === "string"))
      && validSource(entry.source) && typeof entry.model === "string" && /^[a-z0-9][a-z0-9.@+_-]{0,95}$/iu.test(entry.model));
    return { id, source: entry.source, model: entry.model, mode: entry.delete === true ? "delete" : "rates",
      rates: entry.delete === true ? [] : entry.rates as string[] };
  });
  const result = draftDocument(draft);
  check(result.ok);
  return result.json;
}

function maintenanceRequest(task: MaintenanceRequest): MaintenanceRequest {
  switch (task.kind) {
    case "savePrices":
      check(fields(task, "kind document"));
      return { kind: task.kind, document: prices(task.document) };
    case "backfill": check(fields(task, "kind source") && validSource(task.source)); break;
    case "rebuild": check(fields(task, "kind source") && task.source === "codex"); break;
    case "login": check(fields(task, "kind enabled") && typeof task.enabled === "boolean"); break;
    case "backup": case "restore": case "rollback": check(fields(task, "kind")); break;
    default: throw new Error("invalid_beta_action");
  }
  return task;
}

export function createBetaBridge(enabled: () => boolean, applied: (changeGeneration?: boolean) => void) {
  async function send<C extends keyof BetaCommands>(command: C, request: BetaCommands[C]) {
    check(enabled() === true);
    const api = window.__TAURI__?.core;
    check(api);
    try { return await api.invoke<C>(command, { request }); }
    catch { throw new Error("beta_unavailable"); }
  }

  async function cancellable(signal: AbortSignal, run: (operation: string) => Promise<unknown>) {
    check(!signal.aborted);
    const operation = Array.from(crypto.getRandomValues(new Uint8Array(16)), byte => byte.toString(16).padStart(2, "0")).join("");
    const abort = () => {
      void send("beta_cancel_operation", { operation }).then(ok => check(typeof ok === "boolean")).catch(() => {});
    };
    signal.addEventListener("abort", abort, { once: true });
    try { return await run(operation); }
    finally { signal.removeEventListener("abort", abort); }
  }

  function history(snapshot: BetaStatus): HistoryImportController {
    const { clients, generation } = status(snapshot);
    async function authorize(c: Client, signal: AbortSignal, kind: "read" | "follow") {
      const flag = kind === "read" ? "history" : "follow";
      check(client(c) && c[flag] && clients.some(item => item.source === c.source && item[flag]));
      const { source, scope, version } = c;
      const result = await cancellable(signal, operation => send(
        kind === "read" ? "beta_authorize_read" : "beta_authorize_follow",
        { source, version, scope, generation, authorize: true, operation },
      ));
      check(fields(result, kind === "read" ? "kind id groups source version scope expiresAt" : "kind source version scope expiresAt")
        && result.source === source && result.version === version && result.scope === scope && expiry(result.expiresAt));
      return result;
    }
    return {
      clients,
      async authorizeRead(c, signal) {
        const result = await authorize(c, signal, "read");
        check(result.kind === "read" && hex(result.id) && count(result.groups) && result.groups > 0 && result.groups <= 1_000_000);
        return result as ReadGrant;
      },
      async authorizeFollow(c, signal) {
        try {
          const result = await authorize(c, signal, "follow");
          check(result.kind === "following");
          return result as FollowGrant;
        } finally { applied(); }
      },
      async preview({ read, index }, _progress, signal) {
        check(hex(read.id) && count(index) && index > 0 && index <= read.groups);
        const result = await cancellable(signal, operation => send("beta_preview_import", { grant: read.id, index, operation }));
        check(fields(result, "kind grant index token pending gaps expiresAt added corrected removed")
          && result.kind === "historyPreview" && result.grant === read.id && result.index === index
          && hex(result.token) && count(result.pending) && count(result.gaps) && expiry(result.expiresAt) && changes(result));
        return result as Plan;
      },
      async commit(request, _progress, signal) {
        check(fields(request, "token authorize") && request.authorize === true && hex(request.token));
        const { token } = request;
        const result = receipt(await cancellable(signal, operation =>
          send("beta_confirm_import", { token, authorize: true, operation })), token);
        if (result.kind === "committed") applied();
        return result;
      },
      async receipt(token) {
        check(hex(token));
        const result = await send("beta_read_receipt", { token });
        if (result === null) return null;
        const found = receipt(result, token);
        if (found.kind === "committed") applied();
        return found;
      },
      async cancelImport(token) {
        check(hex(token));
        const result = receipt(await send("beta_cancel_import", { token }), token);
        check(result.kind === "cancelled");
        return result;
      },
    };
  }

  async function prepare(task: MaintenanceRequest): Promise<Prepared> {
    const reply = await send("beta_prepare_maintenance", maintenanceRequest(task));
    check(fields(reply, "token kind expiresAt summary") && hex(reply.token) && reply.kind === task.kind
      && expiry(reply.expiresAt) && summary(reply.summary));
    const token = reply.token as string;
    const expiresAt = reply.expiresAt as number;
    const command = confirmations[task.kind];
    let used = false;
    const handle: Prepared = {
      summary: reply.summary, expiresAt,
      async cancel() {
        if (used) return;
        used = true;
        check(await send("beta_cancel_maintenance", { token }) === null);
      },
      async confirm() {
        if (used || Date.now() >= expiresAt) return "expired";
        used = true;
        try {
          const result = await send(command, { token, authorize: true });
          check(fields(result, "status summary") && summary(result.summary)
            && (result.status === "completed" || result.status === "expired" || result.status === "cancelled" || result.status === "failed"));
          handle.result = result.summary;
          return result.status;
        } finally {
          // A failed activation can also retire the owner. Always re-read.
          applied(["restore", "rebuild", "rollback"].includes(task.kind));
        }
      },
    };
    return handle;
  }
  const maintenance: MaintenanceController = {
    savePrices: prepare, backfill: prepare, backup: prepare, restore: prepare, rebuild: prepare, rollback: prepare, login: prepare,
  };

  return {
    status: async () => status(await send("beta_status", {})),
    history,
    maintenance,
    async control(action: Control) {
      check((fields(action, "action source") && action.action === "stop" && validSource(action.source))
        || (fields(action, "action") && (action.action === "pause" || action.action === "resume" || action.action === "refresh")));
      return status(await send("beta_control_collection", action));
    },
  };
}
