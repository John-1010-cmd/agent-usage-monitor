import assert from "node:assert/strict";
import { test } from "node:test";
import { localPrices, samePrices } from "../../src/features/dashboard/price-storage.ts";
import { changePrice, defaultPrices, priceFor, priceModels, quote } from "../../src/features/dashboard/reference-prices.ts";

const astra = "gpt-6.3-astra";
const revision = "ab".repeat(32);
const rates = { input: "999999999999999999", cache: "0", write: null, output: "1" };
const entry = { scope: "all", model: astra, rates };
const empty = { status: "ok", revision: null, entries: [] };
const saved = { status: "ok", revision, entries: [entry] };
const money = { input: 999999999999999999n, cache: 0n, write: null, output: 1n };
const book = changePrice(defaultPrices, "all", astra, money);
const load = () => localPrices({ action: "load" });
const save = (prices, current = null) => localPrices({ action: "save", prices, revision: current });
const remove = current => localPrices({ action: "remove", revision: current });

function candidate(t, invoke) {
  t.after(() => { delete globalThis.window; });
  const calls = [];
  globalThis.window = {
    location: { protocol: "tauri:", host: "localhost" },
    __TAURI__: { core: { invoke: async (command, args) => {
      calls.push([command, args]);
      return structuredClone(await invoke(command, args.request));
    } } },
  };
  return calls;
}

test("每次启动只读取本机价格，显式确认后按原版本保存、覆盖、停用和移除", async t => {
  let file = empty;
  const calls = candidate(t, (_, request) => {
    if (request.action === "save") file = {
      status: "ok", revision: file.revision ? "f".repeat(64) : revision, entries: [...request.entries].reverse(),
    };
    if (request.action === "remove") file = empty;
    return file;
  });
  assert.deepEqual(await load(), { status: "ok", prices: defaultPrices, revision: null });
  assert.deepEqual(calls, [["beta_status", { request: { action: "load" } }]]);
  const first = await save(book);
  assert.deepEqual(first, { status: "ok", prices: book, revision });
  assert.deepEqual(calls[1], ["beta_save_prices", { request: { action: "save", entries: [entry], revision: null } }]);
  const off = changePrice(book, "codex", astra, null);
  const second = await save(off, first.revision);
  assert.equal(second.status, "ok");
  assert.equal(calls[2][1].request.revision, revision);
  assert.deepEqual(calls[2][1].request.entries[1], { scope: "codex", model: astra, rates: null });
  const restored = await load();
  assert.equal(restored.revision, second.revision);
  assert.equal(samePrices(restored.prices, off), true);
  assert.equal(samePrices(restored.prices, book), false);
  assert.equal(priceFor(restored.prices, "codex", astra), null);
  assert.deepEqual(priceFor(restored.prices, "kimi", astra).base, money);
  assert.equal(quote(restored.prices, "kimi", astra, { input: 1n, cache: 1n, write: 0n, output: 1n }).cost, 1000000000000000000n);
  assert.equal(quote(restored.prices, "kimi", astra, { input: 1n, cache: 1n, write: 1n, output: 1n }), null);
  assert.deepEqual(await remove(second.revision), { status: "ok", prices: defaultPrices, revision: null });
  assert.deepEqual(calls[4], ["beta_save_prices", { request: { action: "remove", revision: second.revision } }]);
  assert.equal((await load()).revision, null);
  assert.equal(restored.prices.size, 2);
});

test("只接收公开型号及规范微美元，整份拒绝损坏或重复的本机规则", async t => {
  let reply;
  const calls = candidate(t, () => reply);
  for (const bad of [undefined, null, {}, { ...saved, version: 1 }, { ...saved, revision: "X".repeat(64) },
    { ...saved, revision: null }, { ...saved, entries: [] }, { ...saved, entries: [entry, entry] },
    ...[{ scope: "wrong" }, { model: "private-alias" }, { model: "requested-" + astra },
      { model: "gpt-6.3-family" }, { model: "gpt-6.3-secret" }, { model: "claude-opus-5-5-high-private" }, { path: "PRIVATE" },
      { rates: { ...rates, extra: "PRIVATE" } }, { rates: { ...rates, cache: -1 } },
      ...["", "-1", "1.5", "1e3", " 1", "01", "1000000000000000000", 1, null].map(input => ({ rates: { ...rates, input } })),
    ].map(change => ({ ...saved, entries: [entry, { ...entry, scope: "kimi", ...change }] })),
  ]) {
    reply = bad;
    assert.deepEqual(await load(), { status: "invalid" });
  }
  reply = { ...saved, entries: [...priceModels, "claude-sonnet-4-6-thinking", "gemini-3.5-flash", "o3-mini"]
    .map(model => ({ ...entry, model })) };
  assert.equal((await load()).prices.size, reply.entries.length);
  assert.ok(calls.every(([cmd]) => cmd === "beta_status"));
});

test("发送前拒绝未知来源、私有名称、额外字段、无效版本和超量规则", async t => {
  const calls = candidate(t, () => empty);
  for (const [key, value] of [
    ["other/" + astra, money], ["all/private", null], ["all/" + astra + "/secret", null],
    ["all/" + astra, { ...money, trace: "PRIVATE" }], ["all/" + astra, { ...money, cache: -1n }],
    ["all/" + astra, { ...money, output: 1000000000000000000n }], ["all/" + astra, { ...money, write: 0 }],
  ]) assert.deepEqual(await save(new Map([[key, value]])), { status: "invalid" });
  const scopes = ["all", "kimi", "codex", "antigravity_app", "antigravity_ide"];
  const large = new Map(scopes.flatMap(scope => priceModels.map(m => [scope + "/" + m, null])));
  assert.ok(large.size > 256);
  assert.deepEqual(await save(large), { status: "invalid" });
  assert.deepEqual(await save(defaultPrices), { status: "invalid" });
  assert.deepEqual(await save(book, ""), { status: "invalid" });
  assert.deepEqual(await remove(null), { status: "invalid" });
  assert.deepEqual(await remove(revision.toUpperCase()), { status: "invalid" });
  assert.deepEqual(calls, []);
});

test("仅候选源能操作价格，拒绝冲突、错配回包和含个人数据的底层异常", async t => {
  let reply = saved;
  const calls = candidate(t, () => {
    if (reply instanceof Error) throw reply;
    return reply;
  });
  for (const location of [{ protocol: "https:", host: "localhost" }, { protocol: "tauri:", host: "untrusted" }]) {
    window.location = location;
    assert.deepEqual(await load(), { status: "unavailable" });
    assert.deepEqual(await save(book), { status: "unavailable" });
    assert.deepEqual(await remove(revision), { status: "unavailable" });
  }
  assert.equal(calls.length, 0);
  window.location = { protocol: "tauri:", host: "localhost" };
  assert.deepEqual(await save(changePrice(book, "all", astra, null)), { status: "invalid" });
  assert.deepEqual(await remove(revision), { status: "invalid" });
  reply = { status: "conflict" };
  assert.deepEqual(await save(book, revision), { status: "conflict" });
  reply = new Error("PRIVATE");
  assert.deepEqual(await remove(revision), { status: "unavailable" });
  assert.equal(calls.length, 4);
});
