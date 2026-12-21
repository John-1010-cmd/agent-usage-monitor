import { memo } from "react";
import type { History } from "../../lib/monitor";
import { clock } from "./monitor-format";
import { cost } from "./Overview";

const series = [
  ["newInput", "新增输入", ""], ["output", "输出", "7 3"], ["cacheRead", "缓存读取", "2 3"],
] as const;

// A single timestamp has no slope. Compare its individual token buckets
// on one linear scale instead of drawing coincident points.
function SinglePeriod({ bucket }: { bucket: History["trend"][number] }) {
  const { metrics } = bucket;
  const fields = [...series, ["cacheWrite", "缓存写入"]] as const;
  const max = Math.max(1, ...fields.map(([key]) => Number(metrics[key] ?? 0)));
  return <div className="period-bars">
    {fields.map(([key, label]) => {
      const amount = metrics[key];
      return <div key={key} className={`key-${key}`}>
        <span>{label}</span>
        <svg width="100%" height="10" role="img" aria-label={label + " " + (amount ?? "未知")}>
          <title>{label} {amount ?? "未知"}</title>
          <rect x="0" y="1" rx="4" width="100%" height="8" fill="var(--quiet)" />
          {amount !== null && <rect x="0" y="1" rx="4" width={100 * Number(amount) / max + "%"} height="8" fill="currentColor" />}
        </svg>
        <b>{amount ?? "—"}</b>
      </div>;
    })}
  </div>;
}

function axis(value: number) {
  if (!value) return "—";
  return value >= 1e6 || value < 0.001 ? value.toExponential(2) : String(Number(value.toPrecision(4)));
}

export const Trend = memo(function Trend({ history }: { history: History }) {
  const { snapshot, trend, hourly } = history;
  const single = trend.length === 1 ? trend[0] : undefined;
  const time = clock(snapshot.scope.zone);
  const labels = new Intl.DateTimeFormat("zh-CN", { timeZone: snapshot.scope.zone, ...(hourly
    ? { hour: "2-digit", minute: "2-digit", hourCycle: "h23", timeZoneName: "shortOffset" }
    : { month: "2-digit", day: "2-digit" }) });
  const width = 676;
  const step = width / Math.max(1, trend.length);
  const x = (i: number) => 76 + step * (i + 0.5);
  const tokenMax = trend.reduce((max, { metrics }) => Math.max(max, ...series.map(([k]) => Number(metrics[k]))), 0);
  const costMax = trend.reduce((max, { metrics }) => Math.max(max, Number(metrics.knownCostUsd)), 0);
  const y = (value: string, max: number) => 108 - Number(value) / (max || 1) * 92;
  const ticks = Math.ceil(trend.length / 5);
  return <section id="alpha-trend" className="alpha-card" aria-label="用量趋势">
    <div className="alpha-line">
      <h2>{hourly ? "小时" : "每日"}趋势</h2>
      {single ? <small>{labels.format(single.startMs)} · Token 分布 · {cost(single.metrics.knownCostUsd)}</small> : <>
        {series.map(([k, name]) => <span key={k} className={`key-${k}`}>{name}</span>)}
        <span className="key-cost">估价 · USD</span>
        <small>左轴 Token · 右轴费用 · 缺项留空</small>
      </>}
    </div>
    {!trend.length ? <p>当前范围暂无分桶数据</p> : <>
      {single ? <SinglePeriod bucket={single} /> : <div className="alpha-chart">
        <svg viewBox="0 0 842 140" role="img" aria-label="新增输入、输出、缓存读取三条曲线及估价柱，准确数值见下方分桶明细">
          {[16, 62, 108].map(h => <line key={h} x1="76" y1={h} x2="752" y2={h} stroke="var(--line)" />)}
          <text x="68" y="20" textAnchor="end">{axis(tokenMax)}</text>
          <text x="760" y="20">{axis(costMax)}</text>
          <text x="68" y="112" textAnchor="end">0</text><text x="760" y="112">0</text>
          {trend.map(({ startMs, metrics: m }, i) => {
            const bar = Math.min(step * 0.55, 32);
            return <g key={startMs}>
              {m.knownCostUsd !== null && <rect className="key-cost" x={x(i) - bar / 2} y={y(m.knownCostUsd, costMax)}
                width={bar} height={108 - y(m.knownCostUsd, costMax)} rx="2" fill="currentColor" opacity="0.42" />}
              {i % ticks === 0 && <text x={x(i)} y="130" textAnchor="middle">{labels.format(startMs)}</text>}
            </g>;
          })}
          {series.map(([key, , dash]) => <g key={key} className={`key-${key}`}>
            <path d={trend.map(({ metrics: m }, i) => {
              const value = m[key];
              if (value === null) return "";
              const command = trend[i - 1]?.metrics[key] == null ? "M" : "L";
              return `${command}${x(i)},${y(value, tokenMax)}`;
            }).join(" ")} stroke="currentColor" strokeWidth="2.5" strokeDasharray={dash || undefined} fill="none" />
            {trend.map(({ startMs, metrics: m }, i) => m[key] !== null && <circle key={startMs}
              cx={x(i)} cy={y(m[key], tokenMax)} r="3" fill="currentColor" />)}
          </g>)}
          {trend.map(({ startMs, metrics: m }, i) => <rect key={startMs} x={x(i) - step / 2} width={step} height="112" fill="transparent">
            <title>{time(startMs)} · 输入 {m.newInput ?? "—"} · 输出 {m.output ?? "—"} · 缓存读 {m.cacheRead ?? "—"} · {cost(m.knownCostUsd)}</title>
          </rect>)}
        </svg>
      </div>}
      <details><summary>分桶明细 · {trend.length} 桶（含 UTC 起点）</summary>
        <div className="table-scroll" role="region" aria-label="分桶明细" tabIndex={0}>
          <table className="usage-table"><thead><tr>{["起点", "记录", "已知 Token", "新增输入", "输出", "缓存读", "缓存写", "估价 · USD"].map(s => <th scope="col" key={s}>{s}</th>)}</tr></thead>
            <tbody>{trend.map(({ startMs, metrics: m }) => <tr key={startMs}>
              <td>{time(startMs)}<small>{new Date(startMs).toISOString()}</small></td>
              <td>{m.records}</td><td>{m.knownTokens ?? "—"}<small>{m.incompleteTokenRecords} 条缺项</small></td>
              <td>{m.newInput ?? "—"}</td><td>{m.output ?? "—"}</td><td>{m.cacheRead ?? "—"}</td><td>{m.cacheWrite ?? "—"}</td>
              <td>{cost(m.knownCostUsd)}<small>覆盖 {m.pricedRecords}/{m.records}</small></td>
            </tr>)}</tbody>
          </table>
        </div>
      </details>
    </>}
  </section>;
});
