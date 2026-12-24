import { clients } from "../../lib/local-stats.ts";
import { exactModel, priceModels, type PriceBook, type PriceScope, type Rates } from "./reference-prices.ts";

// No storage in the WebView. A separate, revision-checked native document
// contains only explicit overrides. null rates mean "disable this estimate".
type RateStrings = { input: string; output: string; cache: string | null; write: string | null };
type Entry = { scope: PriceScope; model: string; rates: RateStrings | null };
type Revision = string | null;
export type PriceCommands = {
  beta_status: { action: "load" };
  beta_save_prices: { action: "save"; revision: Revision; entries: Entry[] }
    | { action: "remove"; revision: string };
};
export type SavedPrices = { prices: PriceBook; revision: Revision };
export type PriceFailure = "conflict" | "invalid" | "unavailable";
type Result = ({ status: "ok" } & SavedPrices) | { status: PriceFailure };

const maxEntries = 256;
const revision = (value: unknown): value is string => typeof value === "string" && /^[0-9a-f]{64}$/u.test(value);
const amount = (value: unknown): value is string => typeof value === "string" && /^(?:0|[1-9]\d{0,17})$/u.test(value);
const scope = (value: unknown): value is PriceScope => value === "all" || value === "antigravity_ide" || clients.some(c => c === value);
function fields(value: unknown, keys: string[]): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    && Object.keys(value).length === keys.length && keys.every(k => Object.hasOwn(value, k));
}

// Mirror the public labels accepted by usage_breakdown::app_model_label. Models
// discovered from a reading may be editable even without a built-in rate.
function publicModel(value: unknown): value is string {
  return typeof value === "string" && exactModel(value) && (priceModels.includes(value)
    || /^(?:o1(?:-mini)?|o3(?:-mini|-pro)?|o4-mini|gpt-oss-(?:120b|20b))$/u.test(value)
    || /^gpt-(?:4\.1|5(?:\.[1-6])?|6(?:\.[1-3])?)(?:-mini|-nano|-pro|-codex(?:-mini|-max|-spark)?)?$/u.test(value)
    || /^gemini-(?:1\.5|2\.[05]|3(?:\.[0158])?)-(?:pro(?:-high|-xhigh|-low|-preview)?|flash(?:-lite(?:-preview)?|-preview|-high|-xhigh|-low)?)$/u.test(value)
    || /^claude-(?:opus|sonnet|haiku)-4(?:[.-][1567])?(?:-thinking)?$/u.test(value));
}

function rateStrings(value: unknown): value is RateStrings {
  return fields(value, ["input", "output", "cache", "write"]) && amount(value.input) && amount(value.output)
    && (value.cache === null || amount(value.cache)) && (value.write === null || amount(value.write));
}

function decode(data: unknown): Result {
  if (fields(data, ["status"]) && (data.status === "unavailable" || data.status === "conflict" || data.status === "invalid")) {
    return { status: data.status };
  }
  if (!fields(data, ["status", "revision", "entries"]) || data.status !== "ok"
    || !Array.isArray(data.entries) || data.entries.length > maxEntries
    || (data.revision !== null && !revision(data.revision))
    || (data.revision === null) !== (data.entries.length === 0)) return { status: "invalid" };
  const prices = new Map<string, Rates | null>();
  for (const item of data.entries) {
    if (!fields(item, ["scope", "model", "rates"]) || !scope(item.scope) || !publicModel(item.model)) return { status: "invalid" };
    const key = item.scope + "/" + item.model;
    const r = item.rates;
    if (prices.has(key) || (r !== null && !rateStrings(r))) return { status: "invalid" };
    prices.set(key, r === null ? null : {
      input: BigInt(r.input), output: BigInt(r.output),
      cache: r.cache === null ? null : BigInt(r.cache), write: r.write === null ? null : BigInt(r.write),
    });
  }
  return { status: "ok", prices, revision: data.revision };
}

function encode(prices: PriceBook): Entry[] | null {
  if (!prices.size || prices.size > maxEntries) return null;
  const entries: Entry[] = [];
  for (const [key, value] of prices) {
    const split = key.indexOf("/");
    const client = key.slice(0, split);
    const model = key.slice(split + 1);
    if (split <= 0 || !scope(client) || !publicModel(model)) return null;
    if (value === null) {
      entries.push({ scope: client, model, rates: null });
      continue;
    }
    if (!fields(value, ["input", "output", "cache", "write"])
      || typeof value.input !== "bigint" || typeof value.output !== "bigint"
      || (value.cache !== null && typeof value.cache !== "bigint")
      || (value.write !== null && typeof value.write !== "bigint")) return null;
    const rates = { input: String(value.input), output: String(value.output),
      cache: value.cache?.toString() ?? null, write: value.write?.toString() ?? null };
    if (!rateStrings(rates)) return null;
    entries.push({ scope: client, model, rates });
  }
  return entries;
}

export function samePrices(a: PriceBook, b: PriceBook) {
  if (a.size !== b.size) return false;
  for (const [key, x] of a) {
    const y = b.get(key);
    if (x !== y && (!x || !y || x.input !== y.input || x.output !== y.output || x.cache !== y.cache || x.write !== y.write)) return false;
  }
  return true;
}

type Operation = { action: "load" } | { action: "save"; prices: PriceBook; revision: Revision }
  | { action: "remove"; revision: Revision };

export async function localPrices(operation: Operation): Promise<Result> {
  try {
    const api = window.__TAURI__?.core;
    if (window.location?.protocol !== "tauri:" || window.location.host !== "localhost" || !api) return { status: "unavailable" };
    if (operation.action === "load") return decode(await api.invoke("beta_status", { request: { action: "load" } }));
    const current = operation.revision;
    if (current !== null && !revision(current)) return { status: "invalid" };
    let request: PriceCommands["beta_save_prices"];
    if (operation.action === "remove" && current !== null) {
      request = { action: "remove", revision: current };
    } else if (operation.action === "save") {
      const entries = encode(operation.prices);
      if (!entries) return { status: "invalid" };
      request = { action: "save", revision: current, entries };
    } else return { status: "invalid" };
    const result = decode(await api.invoke("beta_save_prices", { request }));
    if (result.status === "ok" && (operation.action === "save"
      ? !samePrices(result.prices, operation.prices) : result.revision !== null)) return { status: "invalid" };
    return result;
  } catch {
    // Do not surface native diagnostics, paths, or the rejected payload.
    return { status: "unavailable" };
  }
}
