import type { Tool } from "../../lib/monitor";

const defaultMultipliers: Record<Tool, string> = {
  kimi: "", codex: "", claude: "", antigravity_app: "", antigravity_ide: "",
};
export const sources = Object.keys(defaultMultipliers) as readonly Tool[];
export const priceBuckets = [
  ["newInput", "新增输入"], ["cacheRead", "缓存读"], ["cacheWrite", "缓存写"], ["output", "输出"],
] as const;
export type DraftRow = {
  id: number;
  source: Tool;
  model: string;
  mode: "rates" | "delete";
  rates: string[];
};
export type PricingDraft = { rows: DraftRow[]; multipliers: Record<Tool, string> };

// Mirrors the only built-in rule in the isolated Alpha runtime. No active
// model names or current local overrides are read into this editor.
const builtin = ["2", "0.2", "2.5", "10"];
export function initialDraft(): PricingDraft {
  return {
    rows: [{ id: 0, source: "kimi", model: "alpha", mode: "rates", rates: [...builtin] }],
    multipliers: { ...defaultMultipliers },
  };
}

const maxCoefficient = (1n << 128n) - 1n;
const maxBytes = 1024 * 1024;
const utf8 = new TextEncoder();
type Decimal = { value: bigint; scale: number };

function decimal(text: string): Decimal | undefined {
  const parts = /^([0-9]+)(?:\.([0-9]+))?$/u.exec(text);
  if (!parts) return;
  const fraction = parts[2] ?? "";
  let scale = fraction.length;
  while (scale && fraction[scale - 1] === "0") scale--;
  if (scale > 38) return;
  const digits = (parts[1]! + fraction.slice(0, scale)).replace(/^0+/u, "");
  if (digits.length > 39) return;
  const value = BigInt(digits || "0");
  if (value <= maxCoefficient) return { value, scale };
}

function normalize(value: bigint, scale: number): Decimal | undefined {
  if (value > maxCoefficient) return;
  while (scale && value % 10n === 0n) {
    value /= 10n;
    scale--;
  }
  if (scale <= 38) return { value, scale };
}

// Match the Rust loader's one-token-per-bucket check, including checked
// multiplication before scale reduction and checked addition at a common scale.
function unitTotal(rates: Decimal[], multiplier: Decimal): Decimal | undefined {
  let sum: Decimal = { value: 0n, scale: 0 };
  for (const rate of rates) {
    const cost = normalize(rate.value * multiplier.value, rate.scale + multiplier.scale + 6);
    if (!cost) return;
    const scale = Math.max(cost.scale, sum.scale);
    const atScale = (d: Decimal) => d.value * 10n ** BigInt(scale - d.scale);
    const next = normalize(atScale(sum) + atScale(cost), scale);
    if (!next) return;
    sum = next;
  }
  return sum;
}

const invalid = (field: string, message: string) => ({ ok: false as const, field, message });

export function draftDocument({ rows, multipliers }: PricingDraft) {
  const factors = new Map<Tool, Decimal>();
  const overrides: Partial<Record<Tool, string>> = {};
  for (const source of sources) {
    const text = multipliers[source];
    const factor = decimal(text === "" ? "1" : text);
    if (!factor) return invalid("multiplier-" + source, "倍率请填写精度范围内的非负十进制数，留空使用默认倍率。");
    factors.set(source, factor);
    if (text !== "") overrides[source] = text;
  }
  const seen = new Set<string>();
  const entries = [];
  let free = 0, deleted = 0;
  for (const [index, { id, source, model, mode, rates }] of rows.entries()) {
    const error = (key: string, message: string) => invalid(id + "-" + key, "第 " + (index + 1) + " 行 · " + message);
    if (!sources.includes(source)) return error("source", "请选择合成来源。");
    if (!model || /^\p{White_Space}|\p{White_Space}$|[\p{Cc}\p{Cs}]/u.test(model) || utf8.encode(model).length > 256) {
      return error("model", "模型名需为 1–256 个 UTF-8 字节，不能有首尾空白或控制字符。");
    }
    const key = source + "/" + model;
    if (seen.has(key)) return error("model", "同一来源的模型只能设置一条规则。");
    seen.add(key);
    if (mode === "delete") {
      entries.push({ source, model, delete: true });
      deleted++;
      continue;
    }
    if (mode !== "rates" || rates.length !== priceBuckets.length) return error("mode", "需要四项单价。");
    const prices: Decimal[] = [];
    for (const [i, [field, label]] of priceBuckets.entries()) {
      const price = decimal(rates[i]!);
      if (!price) return error(field, label + "单价需为精度范围内的非负十进制数，未知价格请选停用估价。");
      prices.push(price);
    }
    const total = unitTotal(prices, factors.get(source)!);
    if (!total) return error("mode", "单价与来源倍率组合超出精度范围，请降低数值或小数位数。");
    if (total.value === 0n) free++;
    entries.push({ source, model, rates });
  }
  if (!seen.has("kimi/alpha") && !unitTotal(builtin.map(rate => decimal(rate)!), factors.get("kimi")!)) {
    return invalid("multiplier-kimi", "Kimi 倍率与合成内置价组合超出精度范围。");
  }
  const config = Object.keys(overrides).length ? { entries, multipliers: overrides } : { entries };
  const json = JSON.stringify(config, null, 2);
  if (utf8.encode(json).length > maxBytes) return invalid("document", "配置超过 1 MiB，请精简条目。");
  return { ok: true as const, json, free, deleted };
}
