import { useState } from "react";
import type { Collection, Phase, Problem, Tool } from "../../lib/monitor";
import { clock, isAntigravity, names } from "./monitor-format";
import { PricingDraft, type DraftEditor } from "./PricingDraft";

const priceLabels: Record<NonNullable<Collection["prices"]>, string> = {
  builtin: "合成内置价",
  local: "本地配置已生效",
  retained: "本地配置读取失败，沿用最后有效版",
  unavailable: "无有效价，暂不估算",
};

export function PriceStatus({ prices, paused, draft, setDraft, connected }: Pick<Collection, "prices" | "paused"> & DraftEditor) {
  const [expanded, setExpanded] = useState(false);
  if (!prices) return null;
  return <details id="beta-prices" data-prices={prices} open={expanded} onToggle={e => setExpanded(e.currentTarget.open)}>
    <summary><span role="status">{paused ? "暂停前价目" : "价目"} · {priceLabels[prices]}</span></summary>
    {connected ? <p>在「维护与设置」核对并保存草稿。新价仅影响后续估价，已有金额保持不变。</p>
      : <p>隔离数据目录中的 <code>model-pricing.json</code> {paused ? "会在恢复采集后自动重读" : "会在每轮采集前自动重读"}。已估价历史保留原金额。</p>}
    <PricingDraft expanded={expanded} draft={draft} setDraft={setDraft} connected={connected} />
  </details>;
}

export function ScopeNotice({ collection, source }: { collection?: Collection; source: Tool | null }) {
  const incomplete = collection?.sources.some(s => (!source || s.source === source)
    && (s.problem === "notFound" || s.problem === "permissionDenied"));
  if (!incomplete && source !== "claude" && !isAntigravity(source)) return null;
  return <small id="beta-scope" role="status">
    {source ? names[source] : "全部来源"}
    {source === "claude" && " · 仅离线合成回放"}
    {isAntigravity(source) && " · 真实版本待验证，暂不提供实时测速"}
    {incomplete && " · 统计覆盖不完整"}
  </small>;
}

const phases: Record<Phase, string> = {
  idle: "未运行", scanning: "扫描中", following: "增量跟进", partial: "部分覆盖", failed: "采集失败", cancelled: "已取消",
};
const problems: Record<Problem, string> = {
  notFound: "目录不存在", permissionDenied: "无读取权限", unsupported: "暂不支持此格式", partialLine: "等待完整行",
  changed: "文件已变化", storage: "存储异常", readFailed: "读取失败", gap: "存在覆盖缺口",
};

export function Progress({ collection, zone }: { collection?: Collection; zone: string }) {
  if (!collection) return <p role="status" className="alpha-warning">暂时无法读取采集状态，稍后自动重试。</p>;
  const { paused, sources } = collection;
  if (!collection.enabled || (!paused && !sources.length)) return <p role="status" className="alpha-warning">当前未运行采集</p>;
  const time = clock(zone);
  return <section className="alpha-progress" aria-label="采集进度与诊断">
    {paused && <p id="alpha-paused" role="status">
      <strong>采集已暂停</strong> · 仍可查看历史。请在 macOS 菜单栏选择「采集」→「恢复采集」。
    </p>}
    {sources.map(s => <details key={s.source} data-tool={s.source} data-phase={paused ? "paused" : s.phase}>
      <summary><b>{names[s.source]}</b><span>{paused ? "暂停前进度" : phases[s.phase]}{s.problem && ` · ${problems[s.problem]}`}</span></summary>
      <p>文件 {s.finished} / {s.files} · {s.lines} 行 · 缺口 {s.gaps}</p>
      <p>最近成功 {s.lastSuccessMs === null ? "暂无记录" : time(s.lastSuccessMs)}</p>
    </details>)}
  </section>;
}
