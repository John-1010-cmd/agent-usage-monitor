import assert from "node:assert/strict";
import { test } from "node:test";
import { metrics, modelName } from "../../src/features/dashboard/token-metrics.ts";

const fields = (...values) => values.map(n => n === null ? {n:0, sum:null} : {n:1, sum:String(n)});
test("原生 Gemini 的档位、计量、命中和分项估价，与通用响应的含缓存输入区分", () => {
  const model = "gemini-4-neon-xhigh";
  assert.equal(modelName(model), "Gemini Neon (XHigh)");
  assert.equal(modelName("gemini-4-carbon-high"), "Gemini Carbon (High)");
  assert.equal(modelName("gemini-4-helium-xhigh"), "Gemini Helium (XHigh)");
  assert.equal(metrics("antigravity_app", true, fields(17,83,10,null,null), 1, "gemini-4-helium-private").cost, null);
  const native = metrics("antigravity_app", true, fields(60000, 940000, 300000, null, null), 1, model);
  assert.deepEqual(native, { input:60000n, cache:940000n, output:300000n, total:1300000n, estimated:true, cacheHit:"94.0%", cost:"$4.82" });
  assert.equal(metrics("antigravity_app", true, fields(17,83,10,null,null), 1, null).cost, null);
  const general = metrics("antigravity_app", false, fields(100,83,10,3,110), 1, model);
  assert.deepEqual(general, { input:17n, cache:83n, output:10n, total:110n, estimated:false, cacheHit:"83.0%", cost:null });
});
test("Claude Opus 5.5 保留档位，只有原生 App 计量使用预设参考价", () => {
  for (const level of ["Medium", "High"]) {
    const model = "claude-opus-5-5-" + level.toLowerCase();
    assert.equal(modelName(model), "Claude Opus 5.5 (" + level + ")");
    assert.equal(metrics("antigravity_app", true, fields(100000, 200000, 10000, null, null), 1, model).cost, "$0.64");
    assert.equal(metrics("antigravity_app", false, fields(300000, 200000, 10000, 0, 310000), 1, model).cost, null);
  }
});
test("Codex 缓存和推理不重复计入，缺失和真实零分开", () => {
  const value = metrics("codex", false, fields(100,91,9,4,109),1,"gpt-6.3-astra");
  assert.equal(value.input,9n);
  assert.equal(value.total,109n);
  assert.equal(value.cacheHit,"91.0%");
  assert.equal(metrics("codex", false, fields(0,0,0,0,0),1,null).total,0n);
  assert.equal(metrics("codex", false, fields(0,0,0,0,0),1,null).cacheHit,null);
  assert.equal(metrics("codex", false, fields(100,91,9,4,200),1,null).total,null);
  assert.equal(metrics("codex", false, fields(100,91,9,4,109),2,null).total,null);
});
test("Kimi 保留大整数和缓存创建，不把重复字段相加", () => {
  const total = (c,w) => metrics("kimi",false,fields(7,90,9007199254740993n,c,w),1,null).total;
  assert.equal(total(3,null),9007199254741093n);
  assert.equal(total(null,3),9007199254741093n);
  assert.equal(total(3,3),null);
  assert.equal(total(0,0),9007199254741090n);
  assert.equal(total(3,4),null);
});
