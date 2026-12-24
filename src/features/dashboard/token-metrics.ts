import type { Readings } from "./stats-summary";
import { clients, type Bucket, type Client, type Measure } from "../../lib/local-stats.ts";

import { defaultPrices, formatUsd, hasLongPrice, opus55Levels, priceFor, quote, type PriceBook } from "./reference-prices.ts";

const gemini = /^gemini-4-(neon|carbon|hydrogen|helium)(?:-(low|medium|high|xhigh))?$/u;
const title = (s: string) => s === "xhigh" ? "XHigh" : s.charAt(0).toUpperCase() + s.slice(1);

export function modelName(model: string | null): string {
  if (!model) return "未识别模型";
  if (model.startsWith("requested-")) return modelName(model.slice(10)) + " · 请求型号";
  const match = model.match(gemini);
  if (match) return "Gemini " + title(match[1]!) + (match[2] ? " (" + title(match[2]) + ")" : "");
  const level = opus55Levels.get(model);
  if (level) return "Claude Opus 5.5 (" + level + ")";
  if (model === "codex-auto-review") return "Codex Auto Review";
  if (model.endsWith("-family")) return model.slice(0, -7) + " 系列";
  return model;
}

// Raw wire fields are preserved for reconciliation. Only this projection
// changes inclusive inputs to the disjoint columns used in the UI.
function project(client: Client, native: boolean, fields: Measure[], records: number) {
  const read = (i: number) => {
    const m = fields[i];
    return m && records > 0 && m.n === records && m.sum != null ? BigInt(m.sum) : null;
  };
  const reported = read(0);
  const cache = read(1);
  const output = read(2);
  const kimi = client === "kimi";
  const steps = client.startsWith("antigravity_") && native;
  const input = kimi || steps ? reported
    : reported != null && cache != null && reported >= cache ? reported - cache : null;
  let total: bigint | null = null;
  let estimated = false;
  let cacheHit: string | null = null;
  if (input != null && cache != null) {
    const prompt = input + cache;
    if (prompt > 0n) {
      const tenths = (cache * 1000n + prompt / 2n) / prompt;
      cacheHit = String(tenths / 10n) + "." + (tenths % 10n) + "%";
    }
    if (output != null && steps) {
      total = prompt + output;
      estimated = true;
    } else if (output != null && kimi) {
      // Two simultaneously reported cache creation/write counters have no
      // verified additive relationship. Never count both or fill partials.
      const hasCreation = !!fields[3]?.n;
      const hasWrite = !!fields[4]?.n;
      const creation = read(3);
      const write = read(4);
      if ((!hasCreation && !hasWrite) || (creation != null && !hasWrite) || (write != null && !hasCreation)
        || (creation === 0n && write === 0n)) {
        const added = creation ?? write ?? 0n;
        total = prompt + output + added;
        estimated = true;
        if (added > 0n) {
          const all = prompt + added;
          const tenths = (cache * 1000n + all / 2n) / all;
          cacheHit = String(tenths / 10n) + "." + (tenths % 10n) + "%";
        }
      } else {
        cacheHit = null;
      }
    }
  }
  if (!kimi && !steps && reported != null && output != null && read(4) === reported + output
    && (cache == null || cache <= reported)) total = reported + output;
  return { input, cache, output, total, cacheHit, estimated };
}

export function metrics(client: Client, native: boolean, fields: Measure[], records: number, model: string | null, prices = defaultPrices, long?: boolean) {
  const row = project(client, native, fields, records);
  const charge = chargeFor(prices, client, native, row, model, records, long);
  return { ...row, cost: charge ? formatUsd(charge.cost) : null };
}

type Meter = {input: bigint | null; cache: bigint | null; output: bigint | null; total: bigint | null};
function chargeFor(prices: PriceBook, client: Client, native: boolean, row: Meter, model: string | null, records: number, long?: boolean) {
  const { input, cache, output, total } = row;
  if (input == null || cache == null || output == null || total == null || !model
    || (!native && priceFor(prices, client, model)?.origin === "powertools")
    || (records > 1 && long === undefined && hasLongPrice(prices, client, model))) return null;
  return quote(prices, client, model, {input, cache, output, write:total-input-cache-output}, long);
}

export function partitions(b: Bucket, client: Client, native: boolean, prices: PriceBook) {
  const parts = b.parts?.map(p => ({ hour:p.hour, long:p.long, records:p.records,
    fields:p.values.map(sum => ({ sum, n:sum === null ? 0 : p.records })) }))
    ?? [{hour:null, long:undefined, records:b.records, fields:b.fields}];
  return parts.map(({hour, long, records, fields}) => {
    const values = project(client, native, fields, records);
    const charge = chargeFor(prices, client, native, values, b.model, records, long);
    return { records, hour, values, charge };
  });
}

export function menuTotals(histories: Readings, failed: Client[], visible: boolean, prices?: PriceBook) {
  const ready = clients.filter(c => !failed.includes(c) && histories[c]?.limit === "all");
  const stamp = Math.max(0, ...ready.map(c => histories[c]!.snapshot.asOfMs));
  const local = new Date(stamp + 8 * 3600000);
  const today = local.toISOString().slice(0, 10);
  let sources = 0, priced = 0, timed = 0, records = 0;
  let sum = 0n, cost = 0n, ms = 0n, tokens = 0n;
  let estimateMs = 0n, estimateTokens = 0n, estimateTimed = 0;
  let contentMs = 0n, contentTokens = 0n, messages = 0, codex = 0;
  for (const client of ready) {
    const history = histories[client]!.snapshot.history!;
    let counted = false;
    for (const b of history.breakdown) {
      if (b.date !== today) continue;
      records += b.records;
      timed += b.timed ?? 0;
      ms += BigInt(b.generationMs ?? 0);
      tokens += BigInt(b.timedOutput ?? 0);
      if (client === "codex") {
        codex += b.records;
        if (b.estimate) {
          estimateTimed += b.estimate.timed;
          estimateTokens += BigInt(b.estimate.tokens);
          estimateMs += BigInt(b.estimate.ms);
        }
        if (b.content) {
          messages += b.content.timed;
          contentTokens += BigInt(b.content.tokens);
          contentMs += BigInt(b.content.ms);
        }
      }
      for (const p of partitions(b, client, !!history.nativeKeys, prices ?? defaultPrices)) {
        if (p.values.total != null) {
          counted = true;
          sum += p.values.total;
        }
        if (p.charge) { priced += p.records; cost += p.charge.cost; }
      }
    }
    if (counted) sources++;
  }
  const detail = prices && sources && visible ? {
    minute: local.getUTCHours() * 60 + local.getUTCMinutes(), records, priced, timed,
    cost: priced ? String(cost) : null, speed: ms ? String((tokens * 10000n + ms / 2n) / ms) : null,
    ...(estimateMs ? { estimate: { timed: estimateTimed, records: codex,
      speed: String((estimateTokens * 10000n + estimateMs / 2n) / estimateMs) } } : {}),
    ...(contentMs ? { content: { timed: messages, records: codex,
      speed: String((contentTokens * 10000n + contentMs / 2n) / contentMs) } } : {}),
  } : undefined;
  return { sources, output: visible && sources ? String(sum) : null, ...(detail ? {detail} : {}) };
}
