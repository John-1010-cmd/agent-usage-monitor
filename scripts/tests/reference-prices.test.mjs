import { test } from "node:test";
import assert from "node:assert/strict";
import {
  changePrice, defaultPrices, formatUsd, hasLongPrice, parseRate, priceFor, priceModels, quote, rateText,
} from "../../src/features/dashboard/reference-prices.ts";

const astra = "gpt-6.3-astra";
const neon = "gemini-4-neon-xhigh";
const prompt = { input: 72000n, cache: 199999n, write: 1n, output: 100n };

test("模型预设按准确名称和适用来源匹配，系列、未知型号、任务标记不会套用其他费率", () => {
  for (const key of [astra, "gpt-6.2-astra", "gpt-6.2-sol", "gpt-6.1-sol", "gpt-5.3-codex", "gpt-5-mini"]) {
    assert.equal(priceFor(defaultPrices, "codex", key).origin, "openai");
    assert.equal(priceFor(defaultPrices, "kimi", key).origin, "openai");
  }
  for (const model of [null, "gpt-6.3-family", "gpt-6.3-some", "codex-auto-review", "gpt-5-mini-private", "kimi-k2.7"]) {
    assert.equal(priceFor(defaultPrices, "codex", model), null);
  }
  assert.ok(priceModels.includes("kimi-k2.7"));
  assert.ok(priceModels.includes("codex-auto-review"));
  assert.equal(priceFor(defaultPrices, "antigravity_app", neon).base.cache, 150000n);
  assert.equal(priceFor(defaultPrices, "antigravity_ide", neon).base.cache, 150000n);
  assert.equal(priceFor(defaultPrices, "kimi", neon), null);
  assert.equal(priceFor(defaultPrices, "antigravity_app", neon + "-private"), null);
});

test("Claude Opus 5.5 仅为 App 已确认档位预设参考价，自定义覆盖与停用逐档独立", () => {
  const app = "antigravity_app";
  const high = "claude-opus-5-5-high";
  const medium = "claude-opus-5-5-medium";
  for (const model of [medium, high]) {
    assert.ok(priceModels.includes(model));
    assert.deepEqual(priceFor(defaultPrices, app, model), {
      origin: "powertools", base: { input: 4000000n, cache: 200000n, output: 20000000n, write: 5000000n },
    });
    for (const other of ["codex", "kimi", "antigravity_ide"]) {
      assert.equal(priceFor(defaultPrices, other, model), null);
    }
  }
  for (const model of ["claude-opus-5-5", "claude-opus-5-5-low", high + "-private", "claude-sonnet-5-5-high"]) {
    assert.equal(priceFor(defaultPrices, app, model), null);
  }
  const rates = { input: 10n, cache: 2n, output: 30n, write: 20n };
  const prices = changePrice(defaultPrices, "all", high, rates);
  assert.deepEqual(priceFor(prices, app, high), { base: rates, origin: "custom" });
  assert.equal(priceFor(changePrice(prices, app, high, null), app, high), null);
  assert.equal(priceFor(prices, app, medium).origin, "powertools");
});

test("按单次含读写缓存的总输入选长价，已分组数据可指定档位", () => {
  const cost = (usage, long) => quote(defaultPrices, "codex", astra, usage, long).cost;
  const short = 72000n * 8000000n + 199999n * 400000n + 10000000n + 100n * 40000000n;
  assert.equal(cost(prompt), short);
  assert.equal(cost({...prompt, write: 2n}), 72000n * 16000000n + 199999n * 800000n + 40000000n + 100n * 60000000n);
  assert.equal(cost({...prompt, input: 72001n}, false), short + 8000000n);
  assert.equal(cost({...prompt, input: 1n, cache: 0n, output: 0n, write: 0n}, true), 16000000n);
  assert.equal(cost({...prompt, output: 1000000n}), short + 999900n * 40000000n);
  assert.equal(hasLongPrice(defaultPrices, "codex", astra), true);
  assert.equal(hasLongPrice(defaultPrices, "codex", "gpt-5.4-mini"), false);
  assert.equal(quote(defaultPrices, "codex", astra, prompt).savings, 199999n * 7600000n);
});

test("缓存写入缺价时不估算非零写入，区分显式零价和停用", () => {
  assert.equal(quote(defaultPrices, "codex", "gpt-5.4", prompt), null);
  assert.ok(quote(defaultPrices, "codex", "gpt-5.4", {...prompt, write: 0n}));
  const free = { input: 0n, cache: 0n, write: 0n, output: 0n };
  const all = changePrice(defaultPrices, "all", astra, free);
  assert.equal(hasLongPrice(all, "codex", astra), false);
  const off = changePrice(all, "codex", astra, null);
  assert.equal(quote(off, "codex", astra, prompt), null);
  assert.deepEqual(quote(off, "kimi", astra, prompt), {cost: 0n, savings: 0n});
  const restored = changePrice(off, "codex", astra, undefined);
  assert.equal(quote(restored, "codex", astra, prompt).cost, 0n);
  assert.ok(quote(changePrice(restored, "all", astra, undefined), "codex", astra, prompt).cost > 0n);
  assert.equal(changePrice(all, "kimi", "gpt-6.3-family", free), all);
  assert.equal(changePrice(all, "kimi", "requested-gpt-6.3-astra", free), all);
  assert.equal(changePrice(all, "kimi", astra, {...free, input: -1n}), all);
  assert.equal(defaultPrices.size, 0);
});

test("自定义 Kimi 费率保留六位小数，按大整数累计后只舍入一次", () => {
  for (const text of ["", ".5", "1.", "1e-3", "-0.01", "1,200", "0.0000001", "1234567890123", "NaN"]) {
    assert.equal(parseRate(text), null);
  }
  assert.equal(parseRate("0"), 0n);
  assert.equal(rateText(parseRate("999999999999.999999")), "999999999999.999999");
  assert.equal(rateText(parseRate(" 2.300000 ")), "2.3");
  const prices = changePrice(defaultPrices, "kimi", "kimi-k2.7",
    {input: parseRate("0.000001"), cache: 2n, write: null, output: 4n});
  const exact = quote(prices, "kimi", "kimi-k2.7", {input: 9007199254740993n, cache: 3n, write: 0n, output: 7n});
  assert.deepEqual(exact, {cost: 9007199254741027n, savings: -3n});
  assert.equal(formatUsd(exact.cost), "$9007.20");
  assert.equal(formatUsd(0n), "$0.00");
  assert.equal(formatUsd(4900000000n), "<$0.01");
  assert.equal(formatUsd(5000000000n), "$0.01");
  assert.equal(formatUsd(-5000000000n), "−$0.01");
});
