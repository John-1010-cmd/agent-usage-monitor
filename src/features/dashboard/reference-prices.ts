import type { Client } from "../../lib/local-stats";

// Rates are integer microdollars per million tokens. All products and all
// sums therefore share one exact unit, 10^-12 USD. Round only for display.
export type Rates = Readonly<{ input: bigint; cache: bigint | null; write: bigint | null; output: bigint }>;
export type PriceBook = ReadonlyMap<string, Rates | null>;
// Preserve retired scopes when reading and re-saving existing price books.
export type PriceScope = Client | "all" | "antigravity_ide";
export const defaultPrices: PriceBook = new Map();
export const longContextLimit = 272_000n;
type Price = { base: Rates; long?: Rates; origin: "openai" | "powertools" | "custom" };
type Usage = { input: bigint; cache: bigint; write: bigint; output: bigint };

export function parseRate(text: string): bigint | null {
  const match = /^(\d{1,12})(?:\.(\d{1,6}))?$/u.exec(text.trim());
  return match ? BigInt(match[1]!) * 1_000_000n + BigInt((match[2] ?? "").padEnd(6, "0")) : null;
}

export function rateText(rate: bigint | null): string {
  if (rate === null) return "";
  const fraction = String(rate % 1_000_000n).padStart(6, "0").replace(/0+$/u, "");
  return String(rate / 1_000_000n) + (fraction ? "." + fraction : "");
}

export function formatUsd(value: bigint) {
  const n = value < 0n ? -value : value;
  const cents = (n + 5_000_000_000n) / 10_000_000_000n;
  if (cents === 0n && n > 0n) return value < 0n ? ">−$0.01" : "<$0.01";
  return (value < 0n ? "−$" : "$") + cents / 100n + "." + String(cents % 100n).padStart(2, "0");
}

// Pricing table order follows the provider's input, cached input, output,
// and (when available) 30-minute cache write columns.
function units(input: string, cache: string | null, output: string, write?: string): Rates {
  const checked = (text: string) => {
    const value = parseRate(text);
    if (value === null) throw new Error("无效的内置参考单价");
    return value;
  };
  return { input: checked(input), cache: cache === null ? null : checked(cache),
    output: checked(output), write: write === undefined ? null : checked(write) };
}

// The supplied Powertools reference sheet lists the same rate across levels.
const gemini = new Map([
  ["neon", units("3", "0.15", "15")],
  ["carbon", units("4", "0.2", "20")],
  ["hydrogen", units("1.5", "0.075", "7.5")],
  ["helium", units("1.5", "0.075", "7.5")],
]);
// Only the two levels corroborated by the App are public model IDs.
export const opus55Levels: ReadonlyMap<string, string> = new Map([
  ["claude-opus-5-5-medium", "Medium"],
  ["claude-opus-5-5-high", "High"],
]);
const opus55Rates = units("4", "0.2", "20", "5");

// https://developers.openai.com/api/docs/pricing — standard API reference.
// Only exact listed models have presets. Never price a family or an alias
// by falling back to a nearby version.
function standard(base: Rates, long?: Rates): Price {
  return { base, long, origin: "openai" };
}
const openai = new Map<string, Price>([
  ["gpt-6.3-astra", standard(units("8", "0.4", "40", "10"), units("16", "0.8", "60", "20"))],
  ["gpt-6.2-astra", standard(units("8", "0.4", "40", "10"), units("16", "0.8", "60", "20"))],
  ["gpt-6.2-sol", standard(units("2", "0.1", "10", "2.5"), units("4", "0.2", "15", "5"))],
  ["gpt-6.1-sol", standard(units("2", "0.1", "10", "2.5"), units("4", "0.2", "15", "5"))],
  ["gpt-6.1-terra", standard(units("1", "0.05", "5", "1.25"), units("2", "0.1", "7.5", "2.5"))],
  ["gpt-6-luna", standard(units("0.1", "0.01", "0.5", "0.125"), units("0.2", "0.02", "0.75", "0.25"))],
  ["gpt-5.5", standard(units("5", "0.5", "30"), units("10", "1", "45"))],
  ["gpt-5.4", standard(units("2.5", "0.25", "15"), units("5", "0.5", "22.5"))],
  ["gpt-5.4-mini", standard(units("0.75", "0.075", "4.5"))],
  ["gpt-5.4-nano", standard(units("0.2", "0.02", "1.25"))],
  ["gpt-5.3-codex", standard(units("1.75", "0.175", "14"))],
  ["gpt-5.2", standard(units("1.75", "0.175", "14"))],
  ["gpt-5.2-codex", standard(units("1.75", "0.175", "14"))],
  ["gpt-5.1", standard(units("1.25", "0.125", "10"))],
  ["gpt-5", standard(units("1.25", "0.125", "10"))],
  ["gpt-5-codex", standard(units("1.25", "0.125", "10"))],
  ["gpt-5-mini", standard(units("0.25", "0.025", "2"))],
  ["gpt-5-nano", standard(units("0.05", "0.005", "0.4"))],
]);

export const priceModels = [...new Set([
  ...openai.keys(), "codex-auto-review", "gpt-5.1-codex", "gpt-4.1", "gpt-4o", "gpt-4o-mini",
  "kimi-for-coding", "kimi-code", "kimi-k2", "kimi-k2.5", "kimi-k2.6", "kimi-k2.7",
  "kimi-k2-thinking", "kimi-k2-thinking-turbo", "kimi-k2-0711-preview", "kimi-k2-0905-preview",
  "kimi-k2-turbo-preview",
  ...Array.from(gemini.keys()).flatMap(name =>
    ["", "-low", "-medium", "-high", "-xhigh"].map(level => "gemini-4-" + name + level)),
  ...opus55Levels.keys(),
])];

export function exactModel(model: string | null): model is string {
  return typeof model === "string" && /^[a-z0-9][a-z0-9._-]{0,63}$/u.test(model)
    && !model.startsWith("requested-") && !model.endsWith("-family");
}

export function overrideFor(prices: PriceBook, scope: PriceScope, model: string) {
  return prices.get(scope + "/" + model);
}

/** null disables lookup, undefined removes only this override. */
export function changePrice(prices: PriceBook, scope: PriceScope, model: string, rates: Rates | null | undefined): PriceBook {
  if (!exactModel(model) || (rates && Object.values(rates).some(v => v !== null && v < 0n))) return prices;
  const updated = new Map(prices);
  const key = scope + "/" + model;
  if (rates === undefined) updated.delete(key);
  else updated.set(key, rates);
  return updated;
}

export function priceFor(prices: PriceBook, scope: PriceScope, model: string | null): Price | null {
  if (!exactModel(model)) return null;
  const specific = overrideFor(prices, scope, model);
  const custom = specific === undefined ? overrideFor(prices, "all", model) : specific;
  if (custom !== undefined) return custom === null ? null : { base: custom, origin: "custom" };
  if ((scope === "all" || scope === "antigravity_app") && opus55Levels.has(model)) {
    return { base: opus55Rates, origin: "powertools" };
  }
  if (scope === "all" || scope === "antigravity_app" || scope === "antigravity_ide") {
    const name = /^gemini-4-(neon|carbon|hydrogen|helium)(?:-(?:low|medium|high|xhigh))?$/u.exec(model)?.[1];
    const base = name && gemini.get(name);
    if (base) return { base, origin: "powertools" };
  }
  return openai.get(model) ?? null;
}

export function hasLongPrice(prices: PriceBook, client: Client, model: string | null) {
  return !!priceFor(prices, client, model)?.long;
}

/** Pass an explicit tier when pricing a pre-grouped bucket. A single
 * request can use its own inclusive prompt count to select the tier. */
export function quote(prices: PriceBook, client: Client, model: string | null, usage: Usage, long?: boolean) {
  const entry = priceFor(prices, client, model);
  const { input, cache, write, output } = usage;
  if (!entry || input < 0n || cache < 0n || write < 0n || output < 0n) return null;
  const over = long ?? (input + cache + write > longContextLimit);
  const price = over && entry.long ? entry.long : entry.base;
  if ((cache && price.cache === null) || (write && price.write === null)) return null;
  const cost = input * price.input + cache * (price.cache ?? 0n)
    + write * (price.write ?? 0n) + output * price.output;
  const savings = cache * (price.input - (price.cache ?? 0n));
  return { cost, savings };
}
