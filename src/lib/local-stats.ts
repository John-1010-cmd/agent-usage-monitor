export const clients = ["codex", "antigravity_app", "kimi"] as const;
export type Client = typeof clients[number];
export type Measure = { n: number; sum: string | null };
const counts = ["candidates", "read", "held", "tooLarge", "changed", "skipped", "mismatch", "missing",
  "problems", "lines", "invalid", "partial", "primary", "unique", "repeated", "conflicts", "unkeyed",
  "secondary", "counters", "roleRows", "unknownSource", "responseRows", "modelRows"] as const;
export type Coverage = Record<typeof counts[number], number>;
export type Day = { date: string; output: Measure };
const historyCounts = ["archiveFiles", "agentFiles", "forkFiles", "agentKeys", "forkKeys", "inherited",
  "oversizeLines", "scanned", "heldRows", "withUsage", "nativeKeys"] as const;
export const errorKinds = ["quota", "rate_limit", "cancelled", "other"] as const;
export type RequestError = { date: string | null; model: string | null; kind: typeof errorKinds[number]; records: number };
export type Part = { hour: number | null; long: boolean; records: number; values: (string | null)[] };
export type Bucket = {
  content?: { timed: number; aggregateOnly: number; tokens: string; ms: string; peakTenths: string };
  estimate?: { timed: number; tokens: string; ms: string; peakTenths: string | null };
  parts?: Part[]; skippedTiming?: number;
  date: string | null; model: string | null; records: number; fields: Measure[];
  timed: number; timedOutput: string | null; generationMs: string | null;
  firstMs?: string | null; firstCount?: number; peakTenths?: string | null;
};
export type RequestEvent = {
  content?: { tokens: string; ms: string };
  estimate?: { ms: string; speedTenths: string };
  multiResponseTurn?: true;
  atMs: number; model: string | null; values: (string | null)[];
  generationMs: string | null; firstMs: string | null;
};
type HistoryCoverage = Record<typeof historyCounts[number], number> & { bytes: string; breakdown: Bucket[]; events?: RequestEvent[]; errors?: RequestError[] };
export type LocalSnapshot = {
  source: Client; asOfMs: number; coverage: Coverage; fields: Measure[]; days: Day[];
  history: HistoryCoverage;
};

// Codex defers all non-independent meters in the same counter, including
// known replay rows. Report those separately from ambiguous ownership.
export function unresolvedRows({ source, history }: LocalSnapshot) {
  return Math.max(0, history.heldRows - (source === "codex" ? history.inherited : 0));
}

function exact(obj: object, keys: readonly string[]) {
  return !!obj && typeof obj === "object" && Object.keys(obj).length === keys.length
    && keys.every(key => Object.hasOwn(obj, key));
}

const count = (n: number) => Number.isSafeInteger(n) && n >= 0;
const decimal = (s: string | null) => typeof s === "string" && /^(0|[1-9]\d{0,38})$/u.test(s);
const measure = (m: Measure) => exact(m, ["n", "sum"]) && count(m.n) && (m.n === 0 ? m.sum === null
  : decimal(m.sum));

export function validDay(date: string) {
  return typeof date === "string" && /^\d{4}-\d\d-\d\d$/u.test(date) && Number.isFinite(Date.parse(date))
    && new Date(date).toISOString().slice(0, 10) === date;
}

const validModel = (v: string | null) => v === null || (typeof v === "string" && /^[a-z0-9._-]{1,64}$/u.test(v));
function validErrors(errors: RequestError[], lines: number) {
  let total = 0;
  const seen = new Set<string>();
  if (!Array.isArray(errors)) return false;
  for (const row of errors) {
    if (!exact(row, ["date", "model", "kind", "records"]) || !validModel(row.model)
      || (row.date !== null && !validDay(row.date)) || !errorKinds.includes(row.kind)
      || !count(row.records) || !row.records || (total += row.records) > lines) return false;
    const key = [row.date, row.model, row.kind].join("/");
    if (seen.has(key)) return false;
    seen.add(key);
  }
  return true;
}

function validParts(b: Bucket, client: Client, native: boolean) {
  if (!Array.isArray(b.parts) || b.parts.length > b.records || !count(b.skippedTiming!)
    || b.skippedTiming! + b.timed > b.records
    || (client !== "kimi" && !(client === "antigravity_app" && native) && b.skippedTiming)) return false;
  const fields = b.fields.map(() => ({ n: 0, sum: 0n }));
  let n = 0;
  const seen = new Set<string>();
  for (const part of b.parts) {
    if (!exact(part, ["hour", "long", "records", "values"]) || typeof part.long !== "boolean"
      || !count(part.records) || !part.records || (n += part.records) > b.records
      || (part.hour !== null && (!b.date || !count(part.hour) || part.hour > 23))
      || !Array.isArray(part.values) || part.values.length !== 5
      || !part.values.every(v => v === null || decimal(v))) return false;
    const key = [part.hour, part.long, ...part.values.map(v => Number(v !== null))].join("/");
    if (seen.has(key)) return false;
    seen.add(key);
    const [i, c, , creation, write] = part.values;
    const prompt = BigInt(i ?? 0) + (client === "kimi" || native ? BigInt(c ?? 0) : 0n)
      + (client === "kimi" ? BigInt(creation ?? write ?? 0) : 0n);
    if (part.long !== (prompt > 272000n * BigInt(part.records))) return false;
    part.values.forEach((v, j) => {
      if (v !== null) { fields[j]!.sum += BigInt(v); fields[j]!.n += part.records; }
    });
  }
  return n === b.records && fields.every((f, j) => f.n === b.fields[j]!.n && f.sum === BigInt(b.fields[j]!.sum ?? 0));
}

function estimateRemainder(t: NonNullable<Bucket["estimate"]>) {
  return {
    timed: t.timed, tokens: BigInt(t.tokens), ms: BigInt(t.ms),
    peak: t.peakTenths === null ? null : BigInt(t.peakTenths), peakFound: false,
  };
}

const earliestMs = 946684800000, endMs = 4102444800000;
const maxDurationMs = BigInt(endMs - earliestMs - 1);
const estimateRate = (tokens: bigint, ms: bigint) => (tokens * 10000n + ms / 2n) / ms;
const peakEligible = (tokens: bigint, ms: bigint) => ms >= 1000n && tokens >= 100n;

// Reconcile the full bucket and what remains beyond the recent-event limit.
// A fast but short response may raise the average above the eligible peak.
function validEstimate(t: ReturnType<typeof estimateRemainder>, output: { n: number; sum: bigint }) {
  if (!t.timed) return !t.tokens && !t.ms && (t.peak === null || t.peakFound);
  const n = BigInt(t.timed);
  if (t.timed > output.n || t.tokens > output.sum || (t.timed === output.n && t.tokens !== output.sum)
    || t.tokens < n || t.ms < 100n * n || t.ms > n * maxDurationMs) return false;
  if (t.timed === 1) {
    if (!peakEligible(t.tokens, t.ms)) return t.peak === null || t.peakFound;
    const rate = estimateRate(t.tokens, t.ms);
    return t.peak !== null && (t.peakFound ? rate <= t.peak : rate === t.peak);
  }
  // Unless already confirmed by an event, the peak must be possible with
  // at least 1 token and 100 ms left for each of the other samples.
  if (t.peak !== null && !t.peakFound) {
    const maxTokens = t.tokens - (n - 1n);
    const maxMs = t.ms - 100n * (n - 1n);
    if (!peakEligible(maxTokens, maxMs) || t.peak > estimateRate(maxTokens, 1000n)
      || t.peak < estimateRate(100n, maxMs)) return false;
  }
  return true;
}

function validEvents(events: RequestEvent[], groups: Bucket[], unique: number, client: Client) {
  if (!Array.isArray(events) || events.length > Math.min(unique, 4096)) return false;
  const remaining = new Map(groups.map(g => [g.date + "/" + (g.model ?? ""), {
    records: g.records, fields: g.fields.map(f => ({ n: f.n, sum: BigInt(f.sum ?? 0) })),
    timed: g.timed, ms: BigInt(g.generationMs ?? 0), timedOutput: BigInt(g.timedOutput ?? 0),
    first: g.firstCount ?? 0, firstMs: BigInt(g.firstMs ?? 0),
    content: g.content?.timed ?? 0, aggregateOnly: g.content?.aggregateOnly ?? 0,
    tokens: BigInt(g.content?.tokens ?? 0),
    contentMs: BigInt(g.content?.ms ?? 0), peak: BigInt(g.content?.peakTenths ?? 0),
    estimate: g.estimate && estimateRemainder(g.estimate),
  }]));
  let previous = Infinity;
  for (const event of events) {
    if (!exact(event, ["atMs", "model", "values", "generationMs", "firstMs",
      ...(event?.content === undefined ? [] : ["content"]), ...(event?.estimate === undefined ? [] : ["estimate"]),
      ...(event?.multiResponseTurn === undefined ? [] : ["multiResponseTurn"])])
      || (event.multiResponseTurn !== undefined && (client !== "codex" || event.multiResponseTurn !== true
        || event.generationMs !== null || event.content !== undefined || !event.model))
      || !count(event.atMs) || event.atMs < earliestMs || event.atMs >= endMs || event.atMs > previous
      || !validModel(event.model) || !Array.isArray(event.values) || event.values.length !== 5
      || !event.values.every(v => v === null || decimal(v)) || event.values.every(v => v === null)) return false;
    previous = event.atMs;
    const date = new Date(event.atMs + 8 * 3600000).toISOString().slice(0, 10);
    const row = remaining.get(date + "/" + (event.model ?? ""));
    if (!row || --row.records < 0) return false;
    for (const [i, v] of event.values.entries()) {
      const field = row.fields[i]!;
      if (v !== null && (--field.n < 0 || (field.sum -= BigInt(v)) < 0n)) return false;
      if (field.n > row.records || (!field.n && field.sum !== 0n)) return false;
    }
    if (event.generationMs !== null) {
      const out = BigInt(event.values[2] ?? 0);
      if (!decimal(event.generationMs) || BigInt(event.generationMs) < 100n || !out || --row.timed < 0
        || (row.ms -= BigInt(event.generationMs)) < 0n || (row.timedOutput -= out) < 0n) return false;
    }
    if (event.firstMs !== null && (!decimal(event.firstMs) || --row.first < 0 || (row.firstMs -= BigInt(event.firstMs)) < 0n)) return false;
    const estimate = row.estimate;
    if (event.estimate !== undefined) {
      const sample = event.estimate;
      if (!estimate || !estimate.timed || !exact(sample, ["ms", "speedTenths"])
        || !decimal(sample.ms) || !decimal(sample.speedTenths)) return false;
      const ms = BigInt(sample.ms), tokens = BigInt(event.values[2] ?? 0);
      if (!tokens || ms < 100n || ms > maxDurationMs) return false;
      const rate = estimateRate(tokens, ms);
      if (rate !== BigInt(sample.speedTenths)) return false;
      if (peakEligible(tokens, ms)) {
        if (estimate.peak === null || rate > estimate.peak) return false;
        if (rate === estimate.peak) estimate.peakFound = true;
      }
      estimate.timed--;
      estimate.tokens -= tokens;
      estimate.ms -= ms;
    }
    if (estimate && !validEstimate(estimate, row.fields[2]!)) return false;
    if (event.content !== undefined) {
      const sample = event.content;
      if (!exact(sample, ["tokens", "ms"]) || !decimal(sample.tokens) || !decimal(sample.ms)
        || event.values[2] == null || event.values[3] == null) return false;
      const tokens = BigInt(sample.tokens), ms = BigInt(sample.ms);
      if (!tokens || ms < 1000n || tokens > BigInt(event.values[2]) - BigInt(event.values[3])
        || --row.content < 0 || (row.tokens -= tokens) < 0n || (row.contentMs -= ms) < 0n
        || (tokens * 10000n + ms / 2n) / ms > row.peak) return false;
    }
    // A turn with several metered responses has no per-request mapping.
    // These messages must remain in the aggregate even for a full event list.
    if (row.content < row.aggregateOnly || row.content - row.aggregateOnly > row.records
      || row.tokens < BigInt(row.content) || row.contentMs < BigInt(row.content) * 1000n
      || (!row.content && (row.tokens || row.contentMs))) return false;
    if (row.timed > row.records || row.first > row.records || (!row.first && row.firstMs)
      || (!row.timed && (row.ms || row.timedOutput))) return false;
  }
  return true;
}

// Only display exact, reconciled group totals. The native report has no
// response identifiers, so a second bucket with the same key is ambiguous.
function validGroups(groups: Bucket[], { coverage, fields, days, source, history }: LocalSnapshot) {
  const keys = new Set<string>();
  const totals = fields.map(() => ({ n: 0, sum: 0n }));
  const dates = new Map(days.map(d => [d.date, { n: d.output.n, sum: BigInt(d.output.sum!) }]));
  let records = 0;
  for (const b of groups) {
    const basic = ["date", "model", "records", "fields", "timed", "timedOutput", "generationMs"];
    if (!exact(b, basic) && (!exact(b, [...basic, "peakTenths", "firstMs", "firstCount",
      ...(b?.parts === undefined ? [] : ["parts", "skippedTiming"]), ...(b?.content === undefined ? [] : ["content"]),
      ...(b?.estimate === undefined ? [] : ["estimate"])])
      || !count(b.firstCount!) || b.firstCount! > b.records
      || (b.firstCount ? !decimal(b.firstMs!) : b.firstMs !== null)
      || (b.timed ? !decimal(b.peakTenths!) : b.peakTenths !== null))) return false;
    if (!validModel(b.model)
      || (b.date !== null && !validDay(b.date))
      || !count(b.records) || b.records < 1 || (records += b.records) > coverage.unique
      || !Array.isArray(b.fields) || b.fields.length !== 5
      || !b.fields.every(f => measure(f) && f.n <= b.records) || !count(b.timed)) return false;
    if (b.parts !== undefined && !validParts(b, source, !!history?.nativeKeys)) return false;
    if (b.content !== undefined) {
      const t = b.content;
      if (source !== "codex" || !b.date || !b.model || b.model.endsWith("-family")
        || !exact(t, ["timed", "aggregateOnly", "tokens", "ms", "peakTenths"])
        || !count(t.aggregateOnly) || t.aggregateOnly > t.timed
        || !count(t.timed) || !t.timed || t.timed > Math.min(b.fields[2]!.n, b.fields[3]!.n)
        || !decimal(t.tokens) || !decimal(t.ms) || !decimal(t.peakTenths)) return false;
      const tokens = BigInt(t.tokens), ms = BigInt(t.ms), peak = BigInt(t.peakTenths);
      if (tokens < BigInt(t.timed) || ms < BigInt(t.timed) * 1000n || tokens > BigInt(b.fields[2]!.sum!) - BigInt(b.fields[3]!.sum!)
        || peak < (tokens * 10000n + ms / 2n) / ms || (t.timed === 1 && peak !== (tokens * 10000n + ms / 2n) / ms)) return false;
    }
    const key = (b.date ?? "") + "/" + (b.model ?? "");
    if (keys.has(key)) return false;
    keys.add(key);
    const output = b.fields[2]!;
    if (b.estimate !== undefined) {
      const t = b.estimate;
      if (source !== "codex" || !b.date || !exact(t, ["timed", "tokens", "ms", "peakTenths"])
        || !count(t.timed) || !t.timed || !decimal(t.tokens) || !decimal(t.ms)
        || (t.peakTenths !== null && !decimal(t.peakTenths))
        || !validEstimate(estimateRemainder(t), { n: output.n, sum: BigInt(output.sum ?? 0) })) return false;
    }
    if (b.timed === 0 ? b.timedOutput !== null || b.generationMs !== null
      : b.timed > output.n || !decimal(b.timedOutput) || !decimal(b.generationMs) || b.generationMs === "0"
        || BigInt(b.timedOutput!) > BigInt(output.sum!)) return false;
    for (const [i, field] of b.fields.entries()) {
      totals[i]!.n += field.n;
      totals[i]!.sum += BigInt(field.sum ?? 0);
    }
    if (b.date && output.n) {
      const day = dates.get(b.date);
      if (!day) return false;
      day.n -= output.n;
      day.sum -= BigInt(output.sum!);
    }
  }
  return records === coverage.unique && totals.every((v, i) => v.n === fields[i]!.n && v.sum === BigInt(fields[i]!.sum ?? 0))
    && Array.from(dates.values()).every(d => !d.n && !d.sum);
}

export function validSnapshot(data: LocalSnapshot, client: Client) {
  const keys = ["source", "asOfMs", "coverage", "fields", "days", "history"];
  if (!clients.includes(client) || !exact(data, keys) || data.source !== client
    || !count(data.asOfMs) || data.asOfMs >= Date.UTC(10000, 0) - 8 * 3600_000) return false;
  const { coverage: c, fields, days, history } = data;
  if (!exact(c, counts) || !counts.every(key => count(c[key])) || c.read > c.candidates
    || c.unique > c.primary || c.primary > c.lines || c.invalid > c.lines
    || !Array.isArray(fields) || !Array.isArray(days) || days.length > c.unique) return false;
  const ag = client === "antigravity_app";
  if (!history || !exact(history, [...historyCounts, "bytes", "breakdown", ...(history.events === undefined ? [] : ["events"]), ...(history.errors === undefined ? [] : ["errors"])]) || !decimal(history.bytes)
    || (history.errors !== undefined && !validErrors(history.errors, c.lines))
    || !Array.isArray(history.breakdown) || history.breakdown.length > c.unique
    || !historyCounts.every(key => count(history[key]))
    || history.archiveFiles > c.read || history.agentFiles + history.forkFiles > c.read
    || history.agentKeys + history.forkKeys > c.unique || history.inherited > c.lines
    || (client !== "codex" && (history.archiveFiles || history.forkFiles || history.forkKeys))
    || (ag && (history.agentFiles || history.agentKeys || history.inherited))
    || history.oversizeLines > c.invalid || history.scanned < c.read || history.scanned > c.candidates
    || history.withUsage > c.lines || history.heldRows > c.lines
    || (history.nativeKeys > 0 && (!ag || history.nativeKeys !== c.unique))) return false;
  if (fields.length === 0) return !days.length && !c.unique && (!c.read || ag)
    && !history.breakdown.length && (history.events === undefined || (Array.isArray(history.events) && !history.events.length));
  if (fields.length !== 5 || !fields.every(m => measure(m) && m.n <= c.unique)) return false;
  // The comparison total is a presentation metric, never a wire field.
  if (history.nativeKeys && (fields[3]!.n || fields[4]!.n)) return false;
  let last = "";
  let dated = 0;
  let output = 0n;
  for (const d of days) {
    if (!exact(d, ["date", "output"]) || !validDay(d.date) || d.date <= last
      || !measure(d.output) || !d.output.n) return false;
    last = d.date;
    dated += d.output.n;
    output += BigInt(d.output.sum!);
  }
  const total = BigInt(fields[2]!.sum ?? "0");
  return dated <= fields[2]!.n && output <= total && (dated < fields[2]!.n || output === total)
    && validGroups(history.breakdown, data)
    && (history.events === undefined || validEvents(history.events, history.breakdown, c.unique, client));
}

export async function readLocalSnapshot(id: number, source: Client) {
  if (!clients.includes(source)) return null;
  try {
    const reply = await window.__TAURI__?.core?.invoke<LocalSnapshot>("read_dashboard",
      { request: { query: "localHistory", id, source } });
    if (reply && validSnapshot(reply, source)) return reply;
  } catch { /* Native diagnostics and personal paths stay outside the view. */ }
  return null;
}

type Overview = Record<Client, LocalSnapshot | null>;
export type OverviewRequest = { query: "localOverview"; id: number; menuTicket?: number }
  | { query: "localCached" } | { query: "localProgress"; id: number };

// Cached and in-flight data must pass the same checks as the final response.
async function overviewReply(request: OverviewRequest): Promise<Overview> {
  const result: Overview = { codex: null, antigravity_app: null, kimi: null };
  try {
    const reply = await window.__TAURI__?.core?.invoke<Overview>("read_dashboard", { request });
    if (!reply || !exact(reply, clients)) return result;
    for (const client of clients) {
      try {
        const report = reply[client];
        if (report && validSnapshot(report, client)) result[client] = report;
      } catch { /* A malformed report must not discard other clients. */ }
    }
  } catch { /* Do not forward native diagnostics to the view. */ }
  return result;
}

export function readLocalOverview(id: number, menuTicket?: number) {
  return overviewReply({ query: "localOverview", id, ...(menuTicket === undefined ? {} : { menuTicket }) });
}

export const readCachedOverview = () => overviewReply({ query: "localCached" });
export const readOverviewProgress = (id: number) => overviewReply({ query: "localProgress", id });

export async function clearLocalCache(): Promise<boolean> {
  try {
    return await window.__TAURI__?.core?.invoke("read_dashboard", { request: { query: "localClear" } }) === true;
  } catch { return false; }
}

export async function cancelLocalSnapshot(id: number) {
  try {
    await window.__TAURI__?.core?.invoke("read_dashboard", { request: { query: "localCancel", id } });
  } catch { /* A response racing with cancellation is discarded by the owner. */ }
}
