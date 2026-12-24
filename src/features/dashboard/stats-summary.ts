import { clients, validDay, type Bucket, type Client, type RequestError } from "../../lib/local-stats.ts";
import type { Reading } from "./StatsReport";
import { defaultPrices, formatUsd, type PriceBook } from "./reference-prices.ts";
import { metrics, partitions } from "./token-metrics.ts";

export type Readings = Partial<Record<Client, Reading>>;
export const periods = { today: "今日", week: "近 7 天", month: "本月", recent: "近 30 天", all: "全部历史", custom: "自定义" };
export type DateFilter = { period: keyof typeof periods; start: string; end: string; client?: Client; model?: string };
// An empty selection means every model. Validated model IDs cannot contain @.
export const modelKey = (model: string | null) => model ?? "@unknown";

// These are hidden only from the model picker. Keep all usage and errors.
const hiddenModels = new Set([modelKey(null), "gemini-3.8-flash-high", "gpt-6.1-sol", "gpt-6.2-astra"]);
const canSelectModel = (key: string) => !hiddenModels.has(key.replace(/^requested-/, ""));
const isAutoReview = (model: string | null) => model === "codex-auto-review" || model === "requested-codex-auto-review";
const reviewLast = (a: string | null, b: string | null) => Number(isAutoReview(a)) - Number(isAutoReview(b));
const geminiOrder = ["neon", "carbon"].flatMap(family =>
  ["-xhigh", "-high", "-medium", "-low", ""].flatMap(level => {
    const id = "gemini-4-" + family + level;
    return [id, "requested-" + id];
  }));

function modelOptions(keys: Set<string>) {
  const options = new Set<string>();
  // Insert both families at their first occurrence, preserving all other ordering.
  const grouped = geminiOrder.filter(key => keys.has(key));
  for (const key of [...keys].sort(reviewLast)) {
    if (options.has(key) || !canSelectModel(key)) continue;
    if (grouped.includes(key)) {
      for (const id of grouped) options.add(id);
    } else options.add(key);
  }
  return options;
}

export function availableModel(model: string | undefined, readings: Readings, errors: Client[], source?: Client) {
  if (!model || !canSelectModel(model)) return undefined;
  const matches = (row: { model: string | null }) => modelKey(row.model) === model;
  for (const client of clients) {
    const reading = readings[client];
    if ((source && client !== source) || errors.includes(client) || reading?.limit !== "all") continue;
    const history = reading.snapshot.history;
    if (history.breakdown.some(matches) || history.errors?.some(matches)) return model;
  }
  return undefined;
}

type Interval = { start: string; end: string };
const dayMs = 86_400_000;
const day = (ms: number) => new Date(ms).toISOString().slice(0, 10);
export const offsetDay = (date: string, days: number) => day(Date.parse(date) + dayMs * days);

export function bounds(filter: DateFilter, today: string): Interval | null {
  switch (filter.period) {
    case "today": return { start: today, end: today };
    case "week": return { start: offsetDay(today, -6), end: today };
    case "recent": return { start: offsetDay(today, -29), end: today };
    case "month": return { start: today.slice(0, 8) + "01", end: today };
    case "all": return { start: "", end: "" };
    case "custom": return validDay(filter.start) && validDay(filter.end) && filter.start <= filter.end
      ? { start: filter.start, end: filter.end } : null;
  }
}

function count() {
  return { n: 0, tokens: 0n };
}
function clockTotals() {
  return { timed: 0, timedOutput: 0n, ms: 0n, peak: null as bigint | null };
}

export function timingTotals() {
  return {
    ...clockTotals(), firstMs: 0n, firstCount: 0, skippedTiming: 0,
    content: { ...clockTotals(), aggregateOnly: 0 },
    estimate: clockTotals(),
  };
}

function addClock(target: ReturnType<typeof clockTotals>, timed: number, output: string | null,
  ms: string | null, peakTenths?: string | null) {
  target.timed += timed;
  target.timedOutput += BigInt(output ?? 0);
  target.ms += BigInt(ms ?? 0);
  if (peakTenths != null) {
    const peak = BigInt(peakTenths);
    if (target.peak === null || peak > target.peak) target.peak = peak;
  }
}

// Response estimates include first-output waiting. Never mix them with
// generation durations or visible-text timing, even for the same response.
export function addTiming(target: ReturnType<typeof timingTotals>, bucket: Bucket) {
  addClock(target, bucket.timed, bucket.timedOutput, bucket.generationMs, bucket.peakTenths);
  target.firstMs += BigInt(bucket.firstMs ?? 0);
  target.firstCount += bucket.firstCount ?? 0;
  target.skippedTiming += bucket.skippedTiming ?? 0;
  const { content, estimate } = bucket;
  if (content) {
    addClock(target.content, content.timed, content.tokens, content.ms, content.peakTenths);
    target.content.aggregateOnly += content.aggregateOnly;
  }
  if (estimate) {
    addClock(target.estimate, estimate.timed, estimate.tokens, estimate.ms, estimate.peakTenths);
  }
  return target;
}

function totals() {
  return { priced: 0, costSum: 0n, savings: 0n, ...timingTotals(),
    records: 0, output: count(), input: count(), cache: count(), total: count(), writes: 0n, estimated: false };
}
function modelTotals() {
  return { ...totals(), fields: Array.from({ length: 5 }, count) };
}
type ModelTotals = ReturnType<typeof modelTotals>;
export type Quantity = ReturnType<typeof count>;
type Ranking = ModelTotals & { client: Client; model: string | null; cacheHit: string | null; cost: string | null };
const number = new Intl.NumberFormat("zh-CN");
export function rate(tenths: bigint | null) {
  if (tenths === null) return "—";
  return tenths === 0n ? "< 0.1" : number.format(tenths / 10n) + "." + (tenths % 10n);
}
export function speed({ timedOutput, ms }: Pick<ModelTotals, "timedOutput" | "ms">) {
  return ms ? rate((timedOutput * 10_000n + ms / 2n) / ms) : "—";
}
function add(target: Quantity, amount: Quantity) {
  target.n += amount.n;
  target.tokens += amount.tokens;
}

export type TrendQuantity = Quantity & { cost: bigint; priced: number };
function addTrend(target: TrendQuantity, amount: TrendQuantity) {
  add(target, amount);
  target.cost += amount.cost;
  target.priced += amount.priced;
}

function column() {
  const value = (): TrendQuantity => ({ ...count(), cost: 0n, priced: 0 });
  return { total: value(), kimi: value(), codex: value(), antigravity_app: value() };
}
type Column = ReturnType<typeof column>;
function trend(rows: Map<string, Column>, interval: Interval) {
  const daily = Array.from(rows, ([date, values]) => ({ date, values })).sort((a, b) => a.date.localeCompare(b.date));
  const first = interval.start || daily[0]?.date;
  const last = interval.end || daily.at(-1)?.date;
  if (!first || !last || !daily.length) return { daily, bars: [], span: 0 };
  // Bound layout work even when a custom range spans years of sparse history.
  const days = 1 + (Date.parse(last) - Date.parse(first)) / dayMs;
  const span = Math.ceil(days / 31);
  const bars = Array.from({ length: Math.ceil(days / span) }, (_, i) => ({
    start: offsetDay(first, i * span), end: offsetDay(first, Math.min(days, (i + 1) * span) - 1), values: column(),
  }));
  for (const { date, values } of daily) {
    const index = Math.floor((Date.parse(date) - Date.parse(first)) / (dayMs * span));
    const target = bars[index]!.values;
    for (const client of clients) addTrend(target[client], values[client]);
    addTrend(target.total, values.total);
  }
  return { daily, bars, span };
}

export function summarize(readings: Readings, errors: Client[], filter: DateFilter, prices: PriceBook = defaultPrices) {
  const available = clients;
  const ready = available.filter(c => !errors.includes(c) && readings[c]?.limit === "all");
  const stamp = Math.max(0, ...ready.map(c => readings[c]!.snapshot.asOfMs));
  // Relative ranges stay anchored to the latest snapshot across midnight.
  const today = day((stamp || Date.now()) + 8 * 3600_000);
  const interval = bounds(filter, today);
  const sources = { kimi: totals(), codex: totals(), antigravity_app: totals() };
  const combined = totals();
  let undated = 0;
  const byDay = new Map<string, Column>();
  const hours = Array.from({length:24}, column);
  const incidents: (RequestError & {client:Client})[] = [];
  const rankings: Ranking[] = [];
  const models = new Set<string>();
  const selected = filter.client ? available.filter(c => c === filter.client) : available;
  const selectedSources = new Set<Client>();
  for (const client of ready) {
    if (!selected.includes(client)) continue;
    const byModel = new Map<string | null, ModelTotals>();
    const history = readings[client]!.snapshot.history;
    const native = !!history.nativeKeys;
    for (const event of history.errors ?? []) {
      const key = modelKey(event.model);
      models.add(key);
      if (filter.model && filter.model !== key) continue;
      selectedSources.add(client);
      if (interval && (!interval.start || (event.date && event.date >= interval.start && event.date <= interval.end))) {
        incidents.push({client,...event});
      }
    }
    for (const bucket of history.breakdown) {
      const { date, model, fields, records } = bucket;
      const key = modelKey(model);
      models.add(key);
      if (filter.model && filter.model !== key) continue;
      selectedSources.add(client);
      if (!date) undated += records;
      if (!interval || (interval.start && (!date || date < interval.start || date > interval.end))) continue;
      const row = byModel.get(model) ?? modelTotals();
      byModel.set(model, row);
      const targets = [row, sources[client], combined];
      for (const target of targets) {
        target.records += records;
        addTiming(target, bucket);
      }
      fields.forEach((f, i) => add(row.fields[i]!, { n: f.n, tokens: BigInt(f.sum ?? 0) }));
      for (const part of partitions(bucket, client, native, prices)) {
        const { values, charge, hour, records:n } = part;
        for (const target of targets) {
          target.estimated ||= values.estimated;
          if (client === "kimi" && values.total !== null) {
            target.writes += values.total - values.input! - values.cache! - values.output!;
          }
          if (charge) {
            target.costSum += charge.cost;
            target.savings += charge.savings;
            target.priced += n;
          }
          for (const key of ["input", "cache", "output", "total"] as const) {
            const tokens = values[key];
            if (tokens !== null) add(target[key], { n, tokens });
          }
        }
        if (date && values.total !== null) {
          const daily = byDay.get(date) ?? column();
          const value = { n, tokens: values.total, cost: charge?.cost ?? 0n, priced: charge ? n : 0 };
          addTrend(daily[client], value);
          addTrend(daily.total, value);
          byDay.set(date, daily);
          if (hour !== null) {
            addTrend(hours[hour]![client], value);
            addTrend(hours[hour]!.total, value);
          }
        }
      }
    }
    // Use summed counters for the ratio and price, without per-day rounding.
    for (const [model, row] of byModel) {
      const fields = row.fields.map(({ n, tokens }) => ({ n, sum: n ? String(tokens) : null }));
      const { cacheHit } = metrics(client, native, fields, row.records, model, prices);
      const cost = row.priced ? formatUsd(row.costSum) : null;
      rankings.push({ ...row, client, model, cacheHit, cost });
    }
  }
  rankings.sort((a, b) => reviewLast(a.model, b.model) || Number(!!b.total.n) - Number(!!a.total.n)
    || Number(b.total.tokens - a.total.tokens) || b.records - a.records);
  const visible = selected.filter(c => !filter.model || selectedSources.has(c));
  return { today, interval, ready, available, sources, combined, undated, rankings, visible, modelOptions: modelOptions(models), hours, incidents,
    ...trend(byDay, interval ?? { start: "", end: "" }) };
}

export type Summary = ReturnType<typeof summarize>;
