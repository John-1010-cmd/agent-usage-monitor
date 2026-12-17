import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { checkFixtureCopy } from "./fixture-cli.mjs";

function checkRegistry(change) {
  return checkFixtureCopy((fixtures) => {
    const path = join(fixtures, "capabilities.json");
    const registry = JSON.parse(readFileSync(path, "utf8"));
    change(registry);
    writeFileSync(path, JSON.stringify(registry));
  });
}

function checkObserved(change) {
  // 只在 CLI 隔离副本模拟一份授权登记；这里没有真实取证。
  return checkRegistry(({ records }) => {
    const record = structuredClone(records.find(({ source }) => source === "kimi"));
    record.clientVersion = "test-client-1";
    record.platform = "macOS";
    record.originalRoute = "测试用的原路由类别，不含地址";
    record.observation = {
      status: "observed",
      authorization: "authorized",
      authorizedScope: "测试用的普通任务范围",
      date: "2024-02-29",
      observer: "test-reviewer",
      sampleCoverage: {
        historicalUsage: { n: 1, N: 2 },
        completionTiming: { n: 1, N: 2 },
        liveSpeed: { n: 1, N: 2 },
        parentChildAttribution: { n: 1, N: 2 },
      },
    };
    change(record);
    records.push(record);
  });
}

function evidenceFor({ source, clientVersion, platform }, summary = "测试用的字段与可归属结论") {
  return { source, clientVersion, platform, kind: "authorized_original_route", summary };
}

function assertRejected({ status, stderr, stdout }, diagnostic) {
  assert.equal(status, 1, `CLI 没有拒绝这份登记：\n${stderr}${stdout}`);
  assert.match(stderr, diagnostic);
}

test("标为已观察不等于可以无证据宣称支持历史用量", () => {
  const result = checkObserved((record) => {
    record.release.historicalUsage.status = "supported";
  });
  assertRejected(result, /\.historicalUsage\.evidence/u);
});

test("能力状态使用有限枚举，完成计时不能只说 supported", async (t) => {
  for (const [field, status] of [
    ["completionTiming", "supported"],
    ["historicalUsage", "partly_supported"],
    ["parentChildAttribution", "verified"],
    ["liveSpeed", "measured"],
  ]) {
    await t.test(field, () => {
      const result = checkObserved((record) => {
        Object.assign(record.release[field], { status, evidence: evidenceFor(record) });
      });
      assertRejected(result, new RegExp(`\\.release\\.${field}\\.status`, "u"));
    });
  }
  for (const field of ["activityBeforeTerminal", "outputCountsBeforeTerminal"]) {
    await t.test(field, () => {
      const result = checkObserved((record) => {
        record.release.liveSpeed[field] = "supported";
      });
      assertRejected(result, new RegExp(`\\.liveSpeed\\.${field}`, "u"));
    });
  }
  await t.test("authorization", () => {
    const result = checkRegistry(({ records }) => {
      records[0].observation.authorization = "unknown";
    });
    assertRejected(result, /\.observation\.authorization/u);
  });
});

test("结论只接受同源同版同平台的授权原路由聚合证据", async (t) => {
  for (const [field, key, value] of [
    ["historicalUsage", "source", "codex"],
    ["parentChildAttribution", "clientVersion", "test-client-other"],
    ["liveSpeed", "platform", "Windows"],
    ["historicalUsage", "kind", "synthetic_replay"],
    ["completionTiming", "summary", "  "],
  ]) {
    await t.test(`${field} 的 ${key}`, () => {
      const result = checkObserved((record) => {
        Object.assign(record.release[field], {
          status: field === "completionTiming" ? "estimated" : "supported",
          evidence: { ...evidenceFor(record), [key]: value },
        });
      });
      assertRejected(result, new RegExp(`\\.${field}\\.evidence\\.${key}`, "u"));
    });
  }
});

test("授权观察须登记有效日期、观察者和原路由", async (t) => {
  const mutations = [
    ["observation.date", (record) => { record.observation.date = "2025-02-29"; }],
    ["observation.observer", (record) => { delete record.observation.observer; }],
    ["originalRoute", (record) => { record.originalRoute = " "; }],
  ];
  for (const [field, mutate] of mutations) {
    await t.test(field, () => {
      const result = checkObserved((record) => {
        Object.assign(record.release.historicalUsage, { status: "supported", evidence: evidenceFor(record) });
        mutate(record);
      });
      assertRejected(result, new RegExp(`\\.${field.replaceAll(".", "\\.")}：`, "u"));
    });
  }
});

test("放行须有本项非空且有效的 n/N 覆盖", async (t) => {
  for (const [label, field, coverage] of [
    ["不能借用其他能力的覆盖", "parentChildAttribution", undefined],
    ["n 不能为 0", "historicalUsage", { n: 0, N: 2 }],
    ["n 不能超过 N", "historicalUsage", { n: 3, N: 2 }],
    ["N 不能为 0", "historicalUsage", { n: 1, N: 0 }],
    ["不能用任意文本代替分子分母", "historicalUsage", "1/2"],
  ]) {
    await t.test(label, () => {
      const result = checkObserved((record) => {
        Object.assign(record.release[field], { status: "supported", evidence: evidenceFor(record) });
        record.observation.sampleCoverage[field] = coverage;
      });
      assertRejected(result, new RegExp(`\\.observation\\.sampleCoverage\\.${field}：`, "u"));
    });
  }
});

test("实时结论不能越过两个终态前子状态", async (t) => {
  for (const [label, status, activityBeforeTerminal, outputCountsBeforeTerminal] of [
    ["活跃未证实", "supported", "unverified", "verified"],
    ["计数未证实", "supported", "verified", "unverified"],
    ["计数已证不支持", "supported", "verified", "unsupported"],
    ["没有子项证实不支持", "unsupported", "unverified", "unverified"],
  ]) {
    await t.test(label, () => {
      const result = checkObserved((record) => {
        Object.assign(record.release.liveSpeed, {
          status, activityBeforeTerminal, outputCountsBeforeTerminal, evidence: evidenceFor(record),
        });
      });
      assertRejected(result, /\.liveSpeed\.status：/u);
    });
  }
});

test("实时总体待验证时，已下结论的子项也须有证据", async (t) => {
  for (const [field, status] of [
    ["activityBeforeTerminal", "verified"],
    ["outputCountsBeforeTerminal", "unsupported"],
  ]) {
    await t.test(`${field}: ${status}`, () => {
      const result = checkObserved((record) => {
        record.release.liveSpeed[field] = status;
      });
      assertRejected(result, /\.liveSpeed\.evidence：/u);
    });
  }
});

function declareLive(record) {
  const evidence = {
    ...evidenceFor(record, "测试用：同一响应的活跃、持续累计输出和结束可读时序"),
    readMode: "online_follow",
    terminal: { responseAlias: "sample-a", sourceTimeMs: 400 },
    activity: { responseAlias: "sample-a", firstReadTimeMs: 55 },
    counts: [
      { responseAlias: "sample-a", counterSegment: "segment-a", sourceTimeMs: 120, firstReadTimeMs: 170, cumulativeOutputTokens: 0 },
      { responseAlias: "sample-a", counterSegment: "segment-a", sourceTimeMs: 210, firstReadTimeMs: 230, cumulativeOutputTokens: 8 },
    ],
  };
  Object.assign(record.release.liveSpeed, {
    status: "supported",
    activityBeforeTerminal: "verified",
    outputCountsBeforeTerminal: "verified",
    evidence,
  });
  return evidence;
}

test("两个子状态都已证实也不能省略至少两个实时计数点", async (t) => {
  for (const [label, length] of [["没有计数点", 0], ["只有一个计数点", 1]]) {
    await t.test(label, () => {
      const result = checkObserved((record) => {
        declareLive(record).counts.length = length;
      });
      assertRejected(result, /\.liveSpeed\.evidence\.counts：/u);
    });
  }
});

test("实时只认实际终态前读到的带源时间计数", async (t) => {
  const mutations = [
    ["缺少终态源时间", (evidence) => { delete evidence.terminal.sourceTimeMs; }, /\.terminal\.sourceTimeMs：/u],
    ["活跃在终态后才读到", (evidence) => { evidence.activity.firstReadTimeMs = 401; }, /\.activity\.firstReadTimeMs：/u],
    ["只有读取时间没有源时间", (evidence) => { delete evidence.counts[1].sourceTimeMs; }, /\.counts\[1\]\.sourceTimeMs：/u],
    ["只有源时间没有读取时刻", (evidence) => { delete evidence.counts[1].firstReadTimeMs; }, /\.counts\[1\]\.firstReadTimeMs：/u],
    ["补扫读到旧源时间", (evidence) => { evidence.counts[1].firstReadTimeMs = 401; }, /\.counts\[1\]\.firstReadTimeMs：/u],
    ["首次读到恰在终态", (evidence) => { evidence.counts[1].firstReadTimeMs = 400; }, /\.counts\[1\]\.firstReadTimeMs：/u],
    ["首次读时间早于其源时间", (evidence) => { evidence.counts[1].firstReadTimeMs = 209; }, /\.counts\[1\]\.firstReadTimeMs：/u],
  ];
  for (const [label, mutate, diagnostic] of mutations) {
    await t.test(label, () => {
      assertRejected(checkObserved((record) => mutate(declareLive(record))), diagnostic);
    });
  }
});

test("活跃、终态和所有计数须能归给同一响应", async (t) => {
  const mutations = [
    ["终态无响应归属", (evidence) => { delete evidence.terminal.responseAlias; }, /\.terminal\.responseAlias：/u],
    ["活跃属于别的响应", (evidence) => { evidence.activity.responseAlias = "sample-b"; }, /\.activity\.responseAlias：/u],
    ["第二个计数属于并发响应", (evidence) => { evidence.counts[1].responseAlias = "sample-b"; }, /\.counts\[1\]\.responseAlias：/u],
  ];
  for (const [label, mutate, diagnostic] of mutations) {
    await t.test(label, () => {
      assertRejected(checkObserved((record) => mutate(declareLive(record))), diagnostic);
    });
  }
});

test("实时计数必须是同一连续段、严格递增源时间的累计输出", async (t) => {
  const mutations = [
    ["缺少连续段依据", (points) => { delete points[0].counterSegment; }, /\.counts\[0\]\.counterSegment：/u],
    ["不跨计数段", (points) => { points[1].counterSegment = "segment-b"; }, /\.counts\[1\]\.counterSegment：/u],
    ["同一源时间不能作两点", (points) => { points[1].sourceTimeMs = 120; }, /\.counts\[1\]\.sourceTimeMs：/u],
    ["源时间不能倒序", (points) => { points[1].sourceTimeMs = 119; }, /\.counts\[1\]\.sourceTimeMs：/u],
    ["计数回退不可冒充延续", (points) => { points[0].cumulativeOutputTokens = 9; }, /\.counts\[1\]\.cumulativeOutputTokens：/u],
    ["缺报不等于零", (points) => { delete points[1].cumulativeOutputTokens; }, /\.counts\[1\]\.cumulativeOutputTokens：/u],
  ];
  for (const [label, mutate, diagnostic] of mutations) {
    await t.test(label, () => {
      assertRejected(checkObserved((record) => mutate(declareLive(record).counts)), diagnostic);
    });
  }
});

test("历史用量和父子放行需写明本项聚合依据", async (t) => {
  for (const [field, evidenceField] of [
    ["historicalUsage", "usageFields"],
    ["historicalUsage", "cacheSemantics"],
    ["parentChildAttribution", "identityBasis"],
    ["parentChildAttribution", "replayBasis"],
  ]) {
    await t.test(evidenceField, () => {
      const result = checkObserved((record) => {
        const evidence = {
          ...evidenceFor(record),
          usageFields: ["output_count"],
          cacheSemantics: "本次只证实输出，缓存是否含于输入未知",
          identityBasis: "父子逻辑标识和分叉标记可以配对",
          replayBasis: "同逻辑键的父前缀重投不记为子消耗",
        };
        delete evidence[evidenceField];
        Object.assign(record.release[field], { status: "supported", evidence });
      });
      assertRejected(result, new RegExp(`\\.${field}\\.evidence\\.${evidenceField}：`, "u"));
    });
  }
});

test("完成计时实测和估算必须对应不同依据", async (t) => {
  for (const [status, timingBasis] of [
    ["measured", "session_timeline"],
    ["estimated", "source_duration"],
    ["measured", undefined],
  ]) {
    await t.test(`${status} 不接受 ${timingBasis}`, () => {
      const result = checkObserved((record) => {
        Object.assign(record.release.completionTiming, { status, evidence: { ...evidenceFor(record), timingBasis } });
      });
      assertRejected(result, /\.completionTiming\.evidence\.timingBasis：/u);
    });
  }
});

test("实时读到的证据不能由历史全扫或 mtime 代替", async (t) => {
  for (const readMode of [undefined, "historical_rescan", "file_mtime"]) {
    await t.test(String(readMode), () => {
      const result = checkObserved((record) => { declareLive(record).readMode = readMode; });
      assertRejected(result, /\.liveSpeed\.evidence\.readMode：/u);
    });
  }
});

function declareHistorical(record) {
  Object.assign(record.release.historicalUsage, {
    status: "supported",
    evidence: {
      ...evidenceFor(record, "测试用：可按稳定的响应键归集已报告的终态输出"),
      usageFields: ["output_count"],
      cacheSemantics: "只证实输出，输入和缓存留未知",
    },
  });
}

function assertAccepted({ status, stderr, stdout }) {
  assert.equal(status, 0, `${stderr}${stdout}`);
  assert.match(stdout, /\[静态通过\] 三来源能力登记/u);
  assert.equal(stderr, "");
}

test("原登记三来源仍可保持未观察，不要求提交观察附件", () => {
  assertAccepted(checkFixtureCopy());
});

test("无计时和父子证据时仍可放行已证历史用量", () => {
  assertAccepted(checkObserved((record) => {
    declareHistorical(record);
    record.observation.sampleCoverage = { historicalUsage: { n: 1, N: 4 } };
  }));
});

test("同版本同平台的完整聚合登记可放行，不需要日志、路径或正文", async (t) => {
  for (const [status, timingBasis, summary] of [
    ["measured", "source_duration", "测试用：直接时长字段只覆盖生成"],
    ["measured", "source_timestamps", "测试用：源时间标记可识别生成开始和结束"],
    ["estimated", "session_timeline", "测试用：会话相邻生成事件推算，已排除工具等待"],
  ]) {
    await t.test(`${status} / ${timingBasis}`, () => {
      assertAccepted(checkObserved((record) => {
        declareHistorical(record);
        declareLive(record);
        Object.assign(record.release.completionTiming, {
          status, evidence: { ...evidenceFor(record, summary), timingBasis },
        });
        Object.assign(record.release.parentChildAttribution, {
          status: "supported",
          evidence: {
            ...evidenceFor(record, "测试用：父等待不计为子独立生成"),
            identityBasis: "按响应和分叉标记判断归属",
            replayBasis: "按稳定逻辑键区分父前缀重放与子后缀",
          },
        });
      }));
    });
  }
});

test("经授权证实无终态前计数时可保留活跃并降级", () => {
  assertAccepted(checkObserved((record) => {
    declareHistorical(record);
    const evidence = declareLive(record);
    delete evidence.counts;
    evidence.summary = "测试用：在线能读到活跃，输出计数仅在终态后读到";
    record.release.liveSpeed.status = "unsupported";
    record.release.liveSpeed.outputCountsBeforeTerminal = "unsupported";
    Object.assign(record.release.completionTiming, {
      status: "unsupported",
      evidence: evidenceFor(record, "测试用：已观察格式没有可信的生成时长或区间"),
    });
  }));
});

test("未经观察不能擅自声明支持或不支持", async (t) => {
  for (const [field, status] of [
    ["historicalUsage", "supported"], ["completionTiming", "unsupported"],
  ]) {
    await t.test(`${field}: ${status}`, () => {
      const result = checkRegistry(({ records }) => {
        records[0].release[field].status = status;
      });
      assertRejected(result, new RegExp(`\\.${field}\\.status：未观察`, "u"));
    });
  }
});
