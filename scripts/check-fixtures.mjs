import { createHash } from "node:crypto";
import { lstatSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const scenarioSources = ["kimi", "codex", "claude"];
const desktopClients = new Map([["antigravity_app", "Google Antigravity App"],
  ["antigravity_ide", "Google Antigravity IDE"]]);
const sources = [...scenarioSources, ...desktopClients.keys()];
const repoRoot = fileURLToPath(new URL("../", import.meta.url));
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

class FixtureError extends Error {}

function requireThat(condition, location, message) {
  if (!condition) throw new FixtureError(`${location}：${message}`);
}

function readSafely(location, message, operation) {
  try {
    return operation();
  } catch {
    throw new FixtureError(`${location}：${message}`);
  }
}

function readFixtureBytes(parts, location) {
  const segments = ["src-tauri", "tests", "fixtures", ...parts];
  let path = repoRoot;
  for (const [index, segment] of segments.entries()) {
    path = join(path, segment);
    const info = readSafely(location, "夹具路径不存在或不可访问", () => lstatSync(path));
    requireThat(!info.isSymbolicLink(), location, "夹具路径不能含符号链接");
    if (index === segments.length - 1) {
      requireThat(info.isFile(), location, "夹具文件必须是普通文件");
    } else {
      requireThat(info.isDirectory(), location, "夹具路径的中间部分必须是目录");
    }
  }
  return readSafely(location, "不能读取夹具文件", () => readFileSync(path));
}

function decodeFixture(bytes, location) {
  return readSafely(location, "必须是有效 UTF-8", () => decoder.decode(bytes));
}

function readFixture(parts, location) {
  return decodeFixture(readFixtureBytes(parts, location), location);
}

const isObject = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const isText = (value) => typeof value === "string" && value.trim() !== "";
const isList = (value) => Array.isArray(value) && value.length > 0;
const isCount = (value) => Number.isSafeInteger(value) && value >= 0;

function checkFiles(source, files, hashes, location) {
  requireThat(isList(files), location, "files 必须是非空数组");
  requireThat(isObject(hashes) && Object.keys(hashes).length === files.length,
    `${location}.sha256`, "必须且只能覆盖所有声明的原始文件");
  const checked = new Map();
  for (const [index, file] of files.entries()) {
    const where = `${location}.files[${index}]`;
    requireThat(isText(file) && file.endsWith(".jsonl") && !/[\\:\p{Cc}<>|?*"]/u.test(file),
      where, "必须是使用 / 分隔的相对 .jsonl 路径");
    const parts = file.split("/");
    requireThat(parts.every((part) => part && !/[ .]$/u.test(part)),
      where, "路径不能含空段、点段或以空格、点结尾的段");
    requireThat(!checked.has(file), where, "文件重复声明");

    const bytes = readFixtureBytes([source, ...parts], where);
    const text = decodeFixture(bytes, where);
    requireThat(Object.hasOwn(hashes, file) && hashes[file] === createHash("sha256").update(bytes).digest("hex"),
      where, "缺少原始文件的 SHA-256 或与清单不符");
    const lines = text.split("\n");
    if (lines.at(-1) === "") lines.pop();
    requireThat(lines.length > 0, where, "JSONL 不能为空");
    const records = lines.map((line, index) =>
      readSafely(`${where} 第 ${index + 1} 行`, "不是有效 JSON", () => JSON.parse(line)));
    checked.set(file, { bytes, records });
  }
  return checked;
}

function checkArchiveCopy(archive, files, where) {
  requireThat(isObject(archive) && files.has(archive.original) && files.has(archive.copy)
    && archive.original !== archive.copy, where, "原文件和归档副本必须引用两个不同的已声明文件");
  requireThat(files.get(archive.original).bytes.equals(files.get(archive.copy).bytes), where,
    "归档副本与原文件必须逐字节一致");
}

function checkLineNumber(line, lineCount, where) {
  requireThat(Number.isSafeInteger(line) && line >= 1 && line <= lineCount,
    where, "必须是文件范围内从 1 开始的整数行号");
}

function checkLineReferences(value, files, where) {
  if (Array.isArray(value)) {
    for (const [index, child] of value.entries()) checkLineReferences(child, files, `${where}[${index}]`);
  } else if (isObject(value)) {
    const single = Object.hasOwn(value, "line");
    const multiple = Object.hasOwn(value, "lines");
    if (Object.hasOwn(value, "file") || single || multiple) {
      requireThat(files.has(value.file), `${where}.file`, "必须引用已声明的文件");
      requireThat(single !== multiple, where, "文件行引用须且只能指定 line 或 lines 之一");
      const lineCount = files.get(value.file).records.length;
      if (single) {
        checkLineNumber(value.line, lineCount, `${where}.line`);
      } else {
        requireThat(isList(value.lines), `${where}.lines`, "必须是非空数组");
        for (const [index, line] of value.lines.entries()) checkLineNumber(line, lineCount, `${where}.lines[${index}]`);
      }
    }
    for (const [field, child] of Object.entries(value)) checkLineReferences(child, files, `${where}.${field}`);
  }
}

function recordAt(ref, files, where) {
  requireThat(isObject(ref) && Object.hasOwn(ref, "line"), where, "必须引用文件中的单行");
  return files.get(ref.file).records[ref.line - 1];
}

function indexClaudeMessageKeys(files) {
  const keys = new Set();
  const keysByRequest = new Map();
  for (const { records } of files.values()) {
    for (const record of records) {
      const key = record?.message?.id;
      if (!isText(key)) continue;
      keys.add(key);
      const { requestId } = record;
      if (!isText(requestId)) continue;
      if (!keysByRequest.has(requestId)) keysByRequest.set(requestId, new Set());
      keysByRequest.get(requestId).add(key);
    }
  }
  return { keys, keysByRequest };
}

function checkClaudeAssociations(associations, files, expectedEvents, location) {
  const where = `${location}.evidence.associations`;
  requireThat(isList(associations), where, "必须有非空的补证关联数组");
  const eventKeys = new Set(expectedEvents.map((event) => event.key));
  const { keys, keysByRequest } = indexClaudeMessageKeys(files);
  for (const [index, association] of associations.entries()) {
    const at = `${where}[${index}]`;
    requireThat(association?.matchField === "requestId" && association.keyField === "message.id", at,
      "合成补证须声明 requestId 匹配与 message.id 消息键");
    const fragmentAt = `${at}.fragment`;
    const proofAt = `${at}.proof`;
    const fragment = recordAt(association.fragment, files, fragmentAt);
    const proof = recordAt(association.proof, files, proofAt);
    requireThat(association.fragment.file !== association.proof.file || association.fragment.line !== association.proof.line,
      at, "片段与补证须引用不同的行");
    requireThat(isText(fragment?.requestId) && fragment.requestId === proof?.requestId, proofAt,
      "片段与补证行必须有相同的非空 requestId");
    const proofKey = proof?.message?.id;
    requireThat(isText(proofKey) && eventKeys.has(proofKey), proofAt, "补证行须提供预期事件的非空 message.id");
    const fragmentKey = fragment?.message?.id;
    requireThat(fragmentKey == null || fragmentKey === proofKey, fragmentAt, "已有的 message.id 须与补证行一致");
    if (Object.hasOwn(association, "targetKey")) {
      requireThat(association.targetKey === proofKey, `${at}.targetKey`, "必须与补证行的 message.id 一致");
    } else {
      requireThat(keysByRequest.get(proof.requestId).size === 1, at,
        "同一 requestId 对应多个不同的 message.id，必须显式提供 targetKey");
    }
  }
  for (const [index, { key }] of expectedEvents.entries()) {
    requireThat(keys.has(key), `${location}.expected.events[${index}].key`, "预期键须有夹具原始行中的 message.id 证据");
  }
}

function checkKimiCoverage(inputs, where) {
  const declared = new Set();
  requireThat(isList(inputs?.responses), `${where}.responses`, "必须声明响应");
  for (const [index, response] of inputs.responses.entries()) {
    const at = `${where}.responses[${index}].key`;
    requireThat(isText(response?.key) && !declared.has(response.key), at, "响应键必须非空且不重复");
    declared.add(response.key);
  }
  const keys = inputs.coverage?.completeResponseKeys;
  const listAt = `${where}.coverage.completeResponseKeys`;
  requireThat(isList(keys), listAt, "封闭响应清单必须是非空数组");
  const included = new Set();
  for (const [index, key] of keys.entries()) {
    const at = `${listAt}[${index}]`;
    requireThat(declared.has(key), at, "必须引用已声明的响应键");
    requireThat(!included.has(key), at, "封闭响应清单中的键不能重复");
    included.add(key);
  }
}

function checkRuns(runs, files, location) {
  requireThat(Array.isArray(runs) && runs.length >= 2, location, "至少需要两个 runs");
  const ids = new Set();
  const schedules = new Set();
  let hasRestart = false;

  for (const [index, run] of runs.entries()) {
    const where = `${location}.runs[${index}]`;
    requireThat(isObject(run) && isText(run.id), where, "run 必须有非空 id");
    requireThat(!ids.has(run.id), where, "run id 重复");
    ids.add(run.id);
    requireThat(isList(run.steps), where, "steps 必须是非空数组");

    const covered = new Map([...files.keys()].map((file) => [file, new Set()]));
    const schedule = [];
    for (const [stepIndex, step] of run.steps.entries()) {
      const stepAt = `${where}.steps[${stepIndex}]`;
      requireThat(isObject(step), stepAt, "step 必须是对象");
      const actions = ["read", "restart", "rescan"].filter((action) => Object.hasOwn(step, action));
      requireThat(actions.length === 1, stepAt, "每步须且只能指定 read、restart、rescan 之一");
      const [action] = actions;
      if (action !== "read") {
        requireThat(step[action] === true, stepAt, "restart 或 rescan 必须为 true");
        hasRestart ||= action === "restart";
        continue;
      }

      const { read } = step;
      requireThat(isObject(read) && isList(read.lines), `${stepAt}.read`, "read.lines 必须是非空数组");
      const seen = covered.get(read.file);
      const firstReads = [];
      for (const line of read.lines) {
        if (!seen.has(line)) {
          seen.add(line);
          firstReads.push(line);
        }
      }
      // 只有显式交付的新行定义输入轨迹；重扫、重启和重复投递不补齐遗漏的行。
      if (firstReads.length > 0) schedule.push([read.file, firstReads]);
    }

    let fileIndex = 0;
    for (const [file, { records }] of files) {
      requireThat(covered.get(file).size === records.length, where, `没有交付 files[${fileIndex}] 的全部行`);
      fileIndex += 1;
    }
    schedules.add(JSON.stringify(schedule));
  }

  requireThat(schedules.size >= 2, location, "至少需要两种不同的新行交付顺序或分批");
  requireThat(hasRestart, location, "至少需要一个 restart 步骤");
  return schedules.size;
}

function checkOracle(expected, location) {
  requireThat(isObject(expected) && Array.isArray(expected.events), location, "expected.events 必须是数组");
  requireThat(isCount(expected.totalOutputTokens), location, "expected.totalOutputTokens 必须是非负安全整数");

  const keys = new Set();
  let knownTotal = 0;
  let unknownOutputs = 0;
  for (const [index, event] of expected.events.entries()) {
    const where = `${location}.expected.events[${index}]`;
    requireThat(isObject(event) && isText(event.key), where, "事件必须有非空 key");
    requireThat(!keys.has(event.key), where, "同一来源的事件 key 重复");
    keys.add(event.key);
    if (!Object.hasOwn(event, "outputTokens") || event.outputTokens === null) {
      unknownOutputs += 1;
    } else {
      requireThat(isCount(event.outputTokens), where, "outputTokens 必须为非负安全整数、null 或未报");
      knownTotal += event.outputTokens;
      requireThat(isCount(knownTotal), where, "已知输出合计超出安全整数范围");
    }
  }
  requireThat(knownTotal === expected.totalOutputTokens, location, "expected.totalOutputTokens 不等于已知 outputTokens 之和");
  return `${keys.size} 个预期唯一事件，已知输出小计 ${knownTotal}（${unknownOutputs} 个事件输出未知）`;
}

function checkScenario(source, scenarioIds) {
  const location = `${source}/scenario.json`;
  const text = readFixture([source, "scenario.json"], location);
  const manifest = readSafely(location, "不是有效 JSON", () => JSON.parse(text));
  requireThat(isObject(manifest) && manifest.schemaVersion === 1, location, "schemaVersion 必须为 1");
  requireThat(manifest.source === source, location, "source 与固定来源目录不一致");
  requireThat(manifest.synthetic === true && manifest.clientVersion === null, location,
    "必须声明 synthetic: true 与 clientVersion: null");
  requireThat(isText(manifest.id) && !scenarioIds.has(manifest.id), location, "scenario id 必须非空且不重复");
  scenarioIds.add(manifest.id);
  requireThat(isList(manifest.assumptions) && manifest.assumptions.every(isText), location,
    "assumptions 必须含非空说明，区分事实输入、合成假设和推导结果");

  const files = checkFiles(source, manifest.files, manifest.sha256, location);
  checkLineReferences(manifest, files, location);
  if (source === "codex") checkArchiveCopy(manifest.evidence?.archiveCopy, files, `${location}.evidence.archiveCopy`);
  if (source === "kimi") checkKimiCoverage(manifest.inputs, `${location}.inputs`);
  const scheduleCount = checkRuns(manifest.runs, files, location);
  const oracle = checkOracle(manifest.expected, location);
  if (source === "claude") {
    checkClaudeAssociations(manifest.evidence?.associations, files, manifest.expected.events, location);
  }
  return `${files.size} 个合成 JSONL 文件，${manifest.runs.length} 个 runs / ${scheduleCount} 种交付，含重启；${oracle}`;
}

function checkCapabilities() {
  const where = "capabilities.json";
  const text = readFixture([where], where);
  const registry = readSafely(where, "不是有效 JSON", () => JSON.parse(text));
  requireThat(registry?.schemaVersion === 1 && isList(registry.records), where, "缺少版本或记录");
  const releaseStatuses = ["unverified", "supported", "unsupported"];
  const allowedStatuses = {
    historicalUsage: releaseStatuses,
    completionTiming: ["unverified", "measured", "estimated", "unsupported"],
    liveSpeed: releaseStatuses,
    parentChildAttribution: releaseStatuses,
  };
  const keys = new Set();
  const registered = new Set();
  for (const [index, record] of registry.records.entries()) {
    const at = `${where}.records[${index}]`;
    requireThat(isObject(record) && sources.includes(record.source), at, "未识别的来源");
    if (desktopClients.has(record.source)) {
      requireThat(record.client === desktopClients.get(record.source), at, "客户端名称不匹配");
    }
    requireThat(record.clientVersion === null || isText(record.clientVersion), at, "版本须为非空字符串或 null");
    const key = JSON.stringify([record.source, record.clientVersion, record.platform]);
    requireThat(!keys.has(key), at, "同来源、版本、平台的登记重复");
    keys.add(key);
    registered.add(record.source);
    const { observation, staticCheck } = record;
    if (staticCheck !== undefined) {
      const atCheck = `${at}.staticCheck`;
      requireThat(isObject(staticCheck) && staticCheck.kind === "single_file"
        && staticCheck.versionBasis === "user_reported" && isText(record.clientVersion) && isText(record.platform)
        && Object.keys(staticCheck).every(key => ["kind", "versionBasis", "date", "lines", "invalid", "partialTail"].includes(key)),
      atCheck, "单文件静态检查仅登记指定版本、日期和聚合覆盖");
      const { date, lines, invalid, partialTail } = staticCheck;
      const parsed = typeof date === "string" && /^\d{4}-\d{2}-\d{2}$/u.test(date) ? new Date(`${date}T00:00:00Z`) : null;
      requireThat(parsed && Number.isFinite(parsed.getTime()) && parsed.toISOString().slice(0, 10) === date
        && isCount(lines) && isCount(invalid) && invalid <= lines && typeof partialTail === "boolean",
      atCheck, "须登记有效日期、完整行数、未解析行数和尾行状态");
    }
    requireThat(isObject(observation) && ["not_observed", "observed"].includes(observation.status),
      `${at}.observation.status`, "必须为 not_observed 或 observed");
    requireThat(["not_authorized", "authorized"].includes(observation.authorization),
      `${at}.observation.authorization`, "必须为 not_authorized 或 authorized");
    const unobserved = observation.status === "not_observed";
    if (!unobserved) {
      requireThat(isText(record.clientVersion) && isText(record.platform), at, "已观察须登记实际客户端版本和平台");
      requireThat(observation.authorization === "authorized" && isText(observation.authorizedScope),
        `${at}.observation`, "已观察须获授权并登记授权范围");
      const date = observation.date;
      const parsed = typeof date === "string" && /^\d{4}-\d{2}-\d{2}$/u.test(date)
        ? new Date(`${date}T00:00:00Z`) : null;
      requireThat(parsed && Number.isFinite(parsed.getTime()) && parsed.toISOString().slice(0, 10) === date,
        `${at}.observation.date`, "须登记有效的 YYYY-MM-DD 观察日期");
      requireThat(isText(observation.observer), `${at}.observation.observer`, "须登记观察者");
      requireThat(isText(record.originalRoute), `${at}.originalRoute`, "须登记未改动的原路由类别");
    }
    for (const [field, allowed] of Object.entries(allowedStatuses)) {
      const itemAt = `${at}.release.${field}`;
      const item = record.release?.[field];
      requireThat(isObject(item) && isText(item.reason) && isText(item.fallback), itemAt,
        "须有能力状态、依据及降级规则");
      requireThat(allowed.includes(item.status), `${itemAt}.status`, `必须为 ${allowed.join(" / ")}`);
      requireThat(!unobserved || item.status === "unverified", `${itemAt}.status`, "未观察的能力只能待验证");
      let hasDecision = item.status !== "unverified";
      if (field === "liveSpeed") {
        for (const subField of ["activityBeforeTerminal", "outputCountsBeforeTerminal"]) {
          const status = item[subField];
          const subAt = `${itemAt}.${subField}`;
          requireThat(["unverified", "verified", "unsupported"].includes(status), subAt,
            "必须为 unverified / verified / unsupported");
          requireThat(!unobserved || status === "unverified", subAt, "未观察的能力只能待验证");
          hasDecision ||= status !== "unverified";
        }
      }
      if (!hasDecision) continue;
      const { evidence } = item;
      const evidenceAt = `${itemAt}.evidence`;
      requireThat(isObject(evidence), evidenceAt, "已下结论的能力必须登记聚合证据");
      for (const dimension of ["source", "clientVersion", "platform"]) {
        requireThat(evidence[dimension] === record[dimension],
          `${evidenceAt}.${dimension}`, "证据须与登记的来源、版本和平台一致");
      }
      requireThat(evidence.kind === "authorized_original_route", `${evidenceAt}.kind`,
        "须来自授权原路由观察，不能以合成回放代替");
      requireThat(isText(evidence.summary), `${evidenceAt}.summary`, "须有非空聚合证据摘要");
      const coverage = observation.sampleCoverage?.[field];
      requireThat(isObject(coverage) && isCount(coverage.n) && isCount(coverage.N)
        && coverage.n > 0 && coverage.n <= coverage.N, `${at}.observation.sampleCoverage.${field}`,
        "本项结论须有覆盖 n/N（安全整数，1 ≤ n ≤ N）");
      if (field === "historicalUsage" && item.status === "supported") {
        requireThat(isList(evidence.usageFields) && evidence.usageFields.every(isText),
          `${evidenceAt}.usageFields`, "须列出至少一个已证用量字段名，不含字段值");
        requireThat(isText(evidence.cacheSemantics), `${evidenceAt}.cacheSemantics`,
          "须说明缓存包含关系，未知时明确留未知");
      }
      if (["historicalUsage", "parentChildAttribution"].includes(field) && item.status === "supported") {
        requireThat(isText(evidence.identityBasis), `${evidenceAt}.identityBasis`,
          field === "historicalUsage" ? "须说明独立计量和稳定事件键的依据" : "须摘要说明父子和事件的归属依据");
        requireThat(isText(evidence.replayBasis), `${evidenceAt}.replayBasis`, "须摘要说明如何区分重放与新事件");
      }
      if (field === "completionTiming" && item.status === "measured") {
        requireThat(["source_duration", "source_timestamps"].includes(evidence.timingBasis),
          `${evidenceAt}.timingBasis`, "实测须有源生成时长或源生成起止时间");
      }
      if (field === "completionTiming" && item.status === "estimated") {
        requireThat(evidence.timingBasis === "session_timeline", `${evidenceAt}.timingBasis`, "估算须标明会话时间线依据");
      }
      if (field === "completionTiming" && ["measured", "estimated"].includes(item.status)) {
        requireThat(evidence.timingScope === "response_generation", `${evidenceAt}.timingScope`,
          "计时须限定于单响应生成区间，不能使用整项任务时长或首字等待");
      }
    }
    const { liveSpeed } = record.release;
    const liveStates = [liveSpeed.activityBeforeTerminal, liveSpeed.outputCountsBeforeTerminal];
    const liveStatusAt = `${at}.release.liveSpeed.status`;
    requireThat(liveSpeed.status !== "supported" || liveStates.every((state) => state === "verified"),
      liveStatusAt, "只有终态前活跃与输出计数都已证实时才能放行");
    requireThat(liveSpeed.status !== "unsupported" || liveStates.includes("unsupported"),
      liveStatusAt, "至少有一项终态前子能力已证实不支持，才能宣布不支持实时测速");
    const verifyActivity = liveSpeed.activityBeforeTerminal === "verified";
    const verifyCounts = liveSpeed.outputCountsBeforeTerminal === "verified";
    if (!verifyActivity && !verifyCounts) continue;
    const liveAt = `${at}.release.liveSpeed.evidence`;
    const { readMode, terminal, activity, counts } = liveSpeed.evidence;
    requireThat(readMode === "online_follow", `${liveAt}.readMode`, "须取自在线实际跟读，不接受历史补扫或 mtime");
    requireThat(isObject(terminal) && isCount(terminal.sourceTimeMs), `${liveAt}.terminal.sourceTimeMs`,
      "须登记终态发生的源时间（相对毫秒）");
    if (terminal.firstReadTimeMs !== undefined) {
      requireThat(isCount(terminal.firstReadTimeMs) && terminal.firstReadTimeMs >= terminal.sourceTimeMs,
        `${liveAt}.terminal.firstReadTimeMs`, "终态首次读取时间须为不早于终态源时间的相对毫秒");
    }
    const { responseAlias } = terminal;
    requireThat(isText(responseAlias), `${liveAt}.terminal.responseAlias`, "须用匿名代号标明响应归属");
    if (verifyActivity) {
      requireThat(isObject(activity) && activity.responseAlias === responseAlias,
        `${liveAt}.activity.responseAlias`, "活跃必须属于同一响应");
      requireThat(isCount(activity.firstReadTimeMs) && activity.firstReadTimeMs < terminal.sourceTimeMs,
        `${liveAt}.activity.firstReadTimeMs`, "活跃须在终态实际发生前已读到");
      if (activity.sourceTimeMs !== undefined) {
        requireThat(isCount(activity.sourceTimeMs) && activity.sourceTimeMs <= activity.firstReadTimeMs,
          `${liveAt}.activity.sourceTimeMs`, "活跃源时间须为不晚于首次读取的相对毫秒");
      }
    }
    if (!verifyCounts) continue;
    requireThat(Array.isArray(counts) && counts.length >= 2, `${liveAt}.counts`,
      "须至少有两个终态前已读到的计数点");
    let previous;
    for (const [index, point] of counts.entries()) {
      const pointAt = `${liveAt}.counts[${index}]`;
      requireThat(isObject(point) && isCount(point.sourceTimeMs) && (!previous || point.sourceTimeMs > previous.sourceTimeMs),
        `${pointAt}.sourceTimeMs`, "计数的源时间须为严格递增的相对毫秒");
      requireThat(point.responseAlias === responseAlias, `${pointAt}.responseAlias`, "计数必须属于同一响应");
      requireThat(isText(point.counterSegment) && (!previous || point.counterSegment === previous.counterSegment),
        `${pointAt}.counterSegment`, "计数必须属于同一连续计数段");
      requireThat(isCount(point.firstReadTimeMs) && point.sourceTimeMs <= point.firstReadTimeMs
        && point.firstReadTimeMs < terminal.sourceTimeMs, `${pointAt}.firstReadTimeMs`,
        "首次实际读到计数须不早于其源时间、且严格早于终态发生，补读不算");
      requireThat(isCount(point.cumulativeOutputTokens)
        && (!previous || point.cumulativeOutputTokens >= previous.cumulativeOutputTokens),
        `${pointAt}.cumulativeOutputTokens`, "累计输出 Token 须为非负安全整数且不得回退");
      previous = point;
    }
    if (liveSpeed.status === "supported") {
      const hasLivePair = counts.some(({ firstReadTimeMs: now }, index) => {
        // 源时间已严格递增，遇到窗外点即可停止；迟到点则跳过。
        for (let i = index - 1; i >= 0 && counts[i].sourceTimeMs > now - 5000; i--) {
          if (counts[i].firstReadTimeMs <= now) return true;
        }
        return false;
      });
      requireThat(hasLivePair, `${liveAt}.counts`, "须有按序读到的两个计数点在后点首次读到时同处最近五秒内");
    }
  }
  requireThat(registered.size === sources.length, where, "五种来源须分别登记");
  console.log(`[静态通过] 五来源能力登记，共 ${keys.size} 条，未观察的能力未放行`);
  if (process.argv.length > 2) {
    const [flag, source, version, platform] = process.argv.slice(2);
    requireThat(process.argv.length === 6 && flag === "--capabilities" && sources.includes(source)
      && isText(version) && isText(platform), where, "用法：--capabilities 来源 客户端版本 平台");
    const match = registry.records.find((record) => record.source === source && record.clientVersion === version
      && record.platform === platform);
    const status = match?.observation.status === "observed" ? "已登记观察"
      : match?.staticCheck ? "仅静态取证" : "无匹配观察";
    const states = Object.keys(allowedStatuses).map((field) => `${field}=${match?.release[field].status ?? "unverified"}`);
    console.log(`[${status}] ${states.join(" ")}`);
  }
}

console.log("M0 静态夹具检查（仅合成数据的契约与预期算术）");
try {
  checkCapabilities();
} catch (error) {
  console.error(`[静态失败] ${error instanceof FixtureError ? error.message : "能力登记检查失败"}`);
  process.exitCode = 1;
}
const scenarioIds = new Set();
for (const source of scenarioSources) {
  try {
    const summary = checkScenario(source, scenarioIds);
    console.log(`[静态通过] ${source}：${summary}`);
  } catch (error) {
    const message = error instanceof FixtureError ? error.message : `${source}/scenario.json：检查未完成`;
    console.error(`[静态失败] ${message}`);
    process.exitCode = 1;
  }
}
for (const [source, client] of desktopClients) {
  try {
    const app = source === "antigravity_app";
    const raw = readFixture(["antigravity", app ? "app.jsonl" : "ide.jsonl"], client);
    const lines = raw.split("\n");
    requireThat(lines.length === 3 && lines.pop() === "", client, "须有两条完整合成行");
    const [first, second] = lines.map(line => readSafely(client, "无效 JSON", () => JSON.parse(line)));
    requireThat([first, second].every(r => r?.type === "aum.antigravity.response.v1"
      && r.source === source && r.conversationId === "demo-session"), client, "合成来源不匹配");
    requireThat(first.responseId === "demo-first" && first.modelName === "gemini-example"
      && first.usage.output === (app ? 7 : 9), client, "响应计量与约定不符");
    if (app) {
      const {newInput, cacheRead, cacheWrite, totalInput} = first.usage;
      requireThat([newInput, cacheRead, cacheWrite].every(isCount)
        && newInput + cacheRead + cacheWrite === totalInput && totalInput === 15
        && lines[0] === lines[1], client, "输入桶或重放不一致");
    } else {
      requireThat(Object.keys(first.usage).length === 1 && second.responseId === "unattested",
        client, "缺项或未证记录发生变化");
    }
    console.log(`[静态通过] ${client} 独立合成响应与预览边界`);
  } catch (error) {
    console.error(`[静态失败] ${error instanceof FixtureError ? error.message : client + " 合成输入异常"}`);
    process.exitCode = 1;
  }
}
console.log("[未验收] 不执行 Adapter 或账本重放，不证明收敛、断点恢复、实际客户端字段、计时或刷盘。AC0-01/02 仍须另行授权取证。");
