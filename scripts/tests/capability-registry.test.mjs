import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { checkFixtureCopy } from "./fixture-cli.mjs";

function checkRegistry(change, args) {
  return checkFixtureCopy((fixtures) => {
    const path = join(fixtures, "capabilities.json");
    const registry = JSON.parse(readFileSync(path, "utf8"));
    change(registry);
    writeFileSync(path, JSON.stringify(registry));
  }, args);
}

function checkObserved(change, args) {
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
  }, args);
}

test("按来源、版本和平台只展示通过登记校验的独立能力", () => {
  const check = (...args) => checkObserved((record) => {
    declareHistorical(record);
  }, ["--capabilities", ...args]);
  const result = check("kimi", "test-client-1", "macOS");
  assert.equal(result.status, 0);
  assert.match(result.stdout, /historicalUsage=supported completionTiming=unverified liveSpeed=unverified parentChildAttribution=unverified/u);
  for (const args of [["kimi", "other", "macOS"], ["codex", "test-client-1", "macOS"], ["kimi", "test-client-1", "Windows"]]) {
    const missing = check(...args);
    assert.match(missing.stdout, /historicalUsage=unverified/u);
    assert.doesNotMatch(missing.stdout, /historicalUsage=supported/u);
  }
  const broken = checkObserved((record) => { record.release.liveSpeed.status = "supported"; }, ["--capabilities", "kimi", "test-client-1", "macOS"]);
  assert.equal(broken.status, 1);
  assert.doesNotMatch(broken.stdout, /liveSpeed=/u);
});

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

test("若登记活跃源时间，须为不晚于首次读取的相对毫秒", () => {
  const check = (sourceTimeMs) => checkObserved((record) => {
    declareLive(record).activity.sourceTimeMs = sourceTimeMs;
  });
  assertAccepted(check(55));
  for (const value of [56, -1, "55", null]) {
    assertRejected(check(value), /\.activity\.sourceTimeMs：/u);
  }
});

test("若登记终态首次读取时间，须为不早于终态源时间的相对毫秒", () => {
  const check = (firstReadTimeMs) => checkObserved((record) => {
    declareLive(record).terminal.firstReadTimeMs = firstReadTimeMs;
  });
  assertAccepted(check(400));
  assertAccepted(check(550));
  for (const value of [399, 400.5, "400", null]) {
    assertRejected(check(value), /\.terminal\.firstReadTimeMs：/u);
  }
});

test("后点读到时前点恰满五秒，可证终态前计数，但不能放行实时测速", () => {
  const check = (status) => checkObserved((record) => {
    declareHistorical(record);
    const { terminal, counts } = declareLive(record);
    terminal.sourceTimeMs = 6000;
    counts[1].firstReadTimeMs = 5120;
    record.release.liveSpeed.status = status;
  }, ["--capabilities", "kimi", "test-client-1", "macOS"]);

  const pending = check("unverified");
  assertAccepted(pending);
  assert.match(pending.stdout, /historicalUsage=supported .*liveSpeed=unverified/u);
  const released = check("supported");
  assertRejected(released, /\.liveSpeed\.evidence\.counts：/u);
  assert.doesNotMatch(released.stdout, /liveSpeed=/u);
});

test("后两点可在同一毫秒首次读到，读取倒序的两点不能配对", () => {
  const check = (secondRead) => checkObserved((record) => {
    const { terminal, counts } = declareLive(record);
    terminal.sourceTimeMs = 6000;
    counts[1].firstReadTimeMs = secondRead;
    counts.push({ ...counts[1], sourceTimeMs: 5209, firstReadTimeMs: 5209, cumulativeOutputTokens: 9 });
  });

  assertAccepted(check(5209));
  assertRejected(check(5210), /\.liveSpeed\.evidence\.counts：/u);
});

test("中间计数迟到时，首次读取守序且同窗的首尾两点仍可测速", () => {
  const result = checkObserved((record) => {
    const { terminal, counts } = declareLive(record);
    terminal.sourceTimeMs = 6000;
    counts[1].firstReadTimeMs = 5500;
    counts.push({ ...counts[1], sourceTimeMs: 300, firstReadTimeMs: 320, cumulativeOutputTokens: 9 });
  }, ["--capabilities", "kimi", "test-client-1", "macOS"]);
  assertAccepted(result);
  assert.match(result.stdout, /liveSpeed=supported/u);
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
    ["historicalUsage", "identityBasis"],
    ["historicalUsage", "replayBasis"],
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

test("任务级耗时不能仅靠 source_duration 标签放行单响应计时", () => {
  const result = checkObserved(record => {
    Object.assign(record.release.completionTiming, {
      status: "measured",
      evidence: { ...evidenceFor(record, "仅观察到任务总耗时"), timingBasis: "source_duration", timingScope: "task" },
    });
  });
  assertRejected(result, /\.completionTiming\.evidence\.timingScope/u);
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
      identityBasis: "已证实终态输出属于单次独立响应，按来源和响应键识别",
      replayBasis: "归档副本保留原键，另一等量调用有独立键",
    },
  });
}

function assertAccepted({ status, stderr, stdout }) {
  assert.equal(status, 0, `${stderr}${stdout}`);
  assert.match(stdout, /\[静态通过\] 五来源能力登记/u);
  assert.equal(stderr, "");
}

test("五来源可分别保持未观察，不要求提交观察附件", () => {
  assertAccepted(checkFixtureCopy());
});

test("Antigravity App 和 IDE 分开登记，合成样例不得授权桌面版计量", () => {
  for (const source of ["antigravity_app", "antigravity_ide"]) {
    const result = checkFixtureCopy(undefined, ["--capabilities", source, "1.2.3", "macOS"]);
    assertAccepted(result);
    assert.match(result.stdout, /无匹配观察.*historicalUsage=unverified/u);
    assertRejected(checkRegistry(({records}) => {
      records.find(r => r.source === source).release.historicalUsage.status = "supported";
    }), /未观察的能力只能待验证/u);
  }
  assertRejected(checkRegistry(({records}) => {
    records.find(r => r.source === "antigravity_ide").client = "Google Antigravity App";
  }), /客户端名称不匹配/u);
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
          status, evidence: { ...evidenceFor(record, summary), timingBasis, timingScope: "response_generation" },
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


test("单次静态取证按版本独立列出，仍无原路由放行", () => {
  const run = (version, invalid = 1) => checkRegistry(({ records }) => {
    const record = structuredClone(records.find(r => r.source === "kimi" && r.clientVersion === null));
    record.clientVersion = "static-test";
    record.platform = "macOS";
    record.staticCheck = { kind: "single_file", versionBasis: "user_reported", date: "2026-12-17", lines: 3, invalid, partialTail: false };
    records.push(record);
  }, ["--capabilities", "kimi", version, "macOS"]);
  const current = run("static-test");
  assert.equal(current.status, 0);
  assert.match(current.stdout, /仅静态取证.*historicalUsage=unverified completionTiming=unverified liveSpeed=unverified parentChildAttribution=unverified/u);
  assert.match(run("unknown").stdout, /无匹配观察/u);
  assertRejected(run("static-test", 4), /staticCheck/u);
});
