import type { History, HitRate, Metrics } from "../../lib/monitor";
import { clock } from "./monitor-format";
import { Icon } from "./Workspace";

export function rate(value: number | null) {
  return value === null ? "—" : `${value} tok/s`;
}

export function cost(value: string | null) {
  return value === null ? "未估价" : `$${value}`;
}

export function hit(value: HitRate) {
  return value.percent === null ? "—" : `${value.percent.toFixed(1)}%`;
}

export function speedNote(m: Metrics) {
  return `覆盖 ${m.speedSamples}/${m.records}${m.estimated ? " · 含会话估算" : ""}`;
}

export function Overview({ history }: { history: History }) {
  const { summary: m, snapshot: { scope } } = history;
  const time = clock(scope.zone);
  const source = scope.model?.source ?? scope.source;
  const open = scope.range.kind !== "custom" || scope.range.end === null;
  const kimi = open && (!source || source === "kimi") ? history.kimiFiveMinutes : null;
  return <section className="alpha-card" aria-label="历史总览">
    {m.records === 0 && <p className="alpha-warning mac-empty"><Icon name="records" />当前范围没有匹配的已记账记录。请核对采集进度与筛选，不能据此判断实际用量。</p>}
    <dl className="alpha-metrics">
      <div><dt><Icon name="records" />已记账记录</dt><dd id="alpha-records">{m.records}</dd></div>
      <div><dt><Icon name="tokens" />已知 Token</dt><dd id="alpha-known">{m.knownTokens ?? "—"}</dd><dd id="alpha-incomplete">{m.incompleteTokenRecords} 条缺项</dd></div>
      <div><dt><Icon name="cost" />估算费用 · USD</dt><dd id="alpha-cost" data-unpriced={m.knownCostUsd === null}>{cost(m.knownCostUsd)}</dd><dd>覆盖 {m.pricedRecords}/{m.records}</dd></div>
      <div><dt><Icon name="speed" />范围平均</dt><dd id="alpha-average">{rate(m.averageTokS)}</dd><dd>{speedNote(m)}</dd></div>
      <div><dt><Icon name="hit" />缓存命中率</dt><dd>{hit(m.hit)}</dd><dd>覆盖 {m.hit.samples}/{m.records}</dd></div>
    </dl>
    <dl className="alpha-breakdown">
      <div><dt>新增输入</dt><dd>{m.newInput ?? "—"}</dd></div>
      <div><dt>输出</dt><dd id="alpha-output">{m.output ?? "—"}</dd></div>
      <div><dt>缓存读取</dt><dd>{m.cacheRead ?? "—"}</dd></div>
      <div><dt>缓存写入</dt><dd>{m.cacheWrite ?? "—"}</dd></div>
      {kimi && <div><dt>Kimi 近 5 分钟命中率</dt><dd>{hit(kimi)} · {kimi.samples} 条</dd></div>}
    </dl>
    <details>
      <summary>快照范围 [{time(history.snapshot.startMs)}, {time(history.snapshot.endMs)})</summary>
      <p>UTC：[{new Date(history.snapshot.startMs).toISOString()}, {new Date(history.snapshot.endMs).toISOString()})</p>
      <p>缓存读取 / 同批总输入：{m.hit.read} / {m.hit.input}{kimi && ` · Kimi 近 5 分钟：${kimi.read} / ${kimi.input}`}</p>
      <p>费用仅合计可估价记录，{m.records - m.pricedRecords} 条无法估价。范围平均按合格输出与生成时长计算。</p>
    </details>
  </section>;
}
