import { useState } from "react";
import { clients } from "../../lib/local-stats";
import { names } from "./monitor-format";
import type { Summary, TrendQuantity } from "./stats-summary";
import { amount, exactAmount } from "./TokenAmount";
import { formatUsd } from "./reference-prices";
import { UsageFlow, type FlowProps, type Metric } from "./UsageFlow";
import "./usage-charts.css";

type Mode = "flow" | "trend";
const hh = (hour: number) => String(hour).padStart(2, "0");
const dayLabel = (date: string) => date.slice(5).replace("-", "/");
const periodLabel = (a: string, b: string) => a === b ? a : a + " 至 " + b;
const proportion = (a: bigint, b: bigint) => b ? Number(a) / Number(b) : 0;
const count = new Intl.NumberFormat("zh-CN");

function value(q: TrendQuantity, metric: Metric, exact = false) {
  if (metric === "cost") return q.priced ? formatUsd(q.cost) : "—";
  return exact ? exactAmount(q) + (q.n ? " Token" : "") : amount(q);
}

function Timeline({ summary, metric }: { summary: Summary; metric: Metric }) {
  const [page, setPage] = useState(0);
  const [hover, setHover] = useState<number>();
  const { hours, interval, bars, daily, span, combined } = summary;
  const hourly = !!interval?.start && interval.start === interval.end;
  const points = hourly ? hours.map((values, i) => ({ label: hh(i) + " 时", axis: i % 4 ? "" : hh(i), values }))
    : bars.map(({ start, end, values }) => ({ label: periodLabel(start, end),
      axis: bars.length <= 7 ? dayLabel(start) : "", values }));
  const all = hourly ? points.filter(p => p.values.total.n) : daily.map(d => ({ label: d.date, values: d.values }));
  if (!all.length) return <p className="chart-empty">{hourly ? "当天的用量缺少可核对的小时信息。" : "区间内没有已注明日期的用量。"}</p>;
  const defined = (q: TrendQuantity) => metric === "cost" ? q.priced : q.n;
  const peak = points.reduce((best, p, i) => defined(p.values.total) &&
    (best < 0 || p.values.total[metric] > points[best]!.values.total[metric]) ? i : best, -1);
  const focus = hover !== undefined && points[hover] ? hover : peak;
  const current = points[focus];
  const max = points[peak]?.values.total[metric] ?? 0n;
  const sources = clients.filter(c => all.some(p => p.values[c].n));
  const index = Math.min(page, Math.ceil(all.length / 14) - 1);
  const end = all.length - index * 14;
  const covered = all.reduce((sum, row) => sum + row.values.total.n, 0);
  const label = (i: number) => {
    const { values, label } = points[i]!;
    return [label, value(values.total, metric, true), ...sources.filter(c => values[c].n)
      .map(c => names[c] + " " + value(values[c], metric, true))].join(" · ");
  };
  const unit = hourly ? "时" : "日";
  return <div id={hourly ? "overview-hourly" : "overview-trend"}>
    <div className="hourly-readout">
      <strong>{current ? <>{focus === peak ? "峰值 " : ""}{current.label} · {defined(current.values.total)
        ? <>{value(current.values.total, metric)}{metric === "tokens" && " Token"}</> : "暂无数据"}</> : "暂无可核对的费用"}</strong>
      <div className="overview-key">{sources.map(c => <span key={c} data-client={c}>
        <i aria-hidden="true" />{names[c]}{current && <b> {value(current.values[c], metric)}</b>}
      </span>)}</div>
    </div>
    <ol className="overview-bars" aria-label={`按来源逐${unit}${metric === "tokens" ? "用量" : "费用"}`}
      onMouseLeave={() => setHover(undefined)}>
      {points.map(({ axis, values }, i) => <li key={i} title={label(i)} aria-label={label(i)} tabIndex={0}
        onFocus={() => setHover(i)} onBlur={() => setHover(undefined)} onMouseEnter={() => setHover(i)} data-active={i === focus}>
        <div className="overview-stack" aria-hidden="true">
          {sources.map(c => values[c][metric] > 0n && <i key={c} data-client={c}
            style={{ height: 98 * proportion(values[c][metric], max) + "%" }} />)}
          {defined(values.total) > 0 && !values.total[metric] && <span>0</span>}
        </div>
        {axis && <time aria-hidden="true">{axis}</time>}
      </li>)}
    </ol>
    {!hourly && bars.length > 7 && <div className="overview-axis" aria-hidden="true">
      {[0, Math.floor(bars.length / 2), bars.length - 1].map(i => <span key={i}>{dayLabel(bars[i]!.start)}</span>)}
    </div>}
    {span > 1 && <p>每组 {span} 天，展开明细可查看每日数据。</p>}
    {hourly && covered < combined.total.n && <p>有 {count.format(combined.total.n - covered)} 条用量缺少明确时刻，已计入当日总量。</p>}
    {!hourly && <details className="stats-daily">
      <summary>逐日明细 · 有用量记录的 {all.length} 天</summary>
      <div className="overview-scroll" tabIndex={0} role="region" aria-label="逐日分来源明细">
        <table><thead><tr><th scope="col">日期</th>
          {sources.map(c => <th key={c} scope="col">{names[c]}</th>)}<th scope="col">合计</th></tr></thead>
          <tbody>{all.slice(Math.max(0, end - 14), end).reverse().map(({ label, values }) => <tr key={label}>
            <th scope="row">{label}</th>{sources.map(c => <td key={c}>{value(values[c], metric)}</td>)}<td>{value(values.total, metric)}</td>
          </tr>)}</tbody>
        </table>
      </div>
      {all.length > 14 && <div className="overview-pager">
        <button type="button" disabled={end <= 14} onClick={() => setPage(index + 1)}>更早</button>
        <span>{index + 1} / {Math.ceil(all.length / 14)}</span>
        <button type="button" disabled={!index} onClick={() => setPage(index - 1)}>更新</button>
      </div>}
    </details>}
  </div>;
}

export function UsageCharts(props: FlowProps) {
  const { summary } = props;
  const [mode, setMode] = useState<Mode>("flow");
  const [metric, setMetric] = useState<Metric>("tokens");
  if (!summary.combined.total.n) return null;
  const hourly = !!summary.interval?.start && summary.interval.start === summary.interval.end;
  const priced = mode === "flow" ? summary.combined.priced
    : (hourly ? summary.hours : summary.bars.map(b => b.values)).reduce((n, c) => n + c.total.priced, 0);
  const options = { flow: "用量流向", trend: hourly ? "小时趋势" : "用量趋势" };
  return <section id="usage-charts" className="stats-box overview-block" aria-label="用量分析">
    <header>
      <div className="chart-segment" role="group" aria-label="图表类型">
        {(Object.keys(options) as Mode[]).map(k => <button type="button" key={k} id={"chart-" + k}
          aria-pressed={mode === k} onClick={() => setMode(k)}>{options[k]}</button>)}
      </div>
      <div className="chart-segment" role="group" aria-label="图表指标">
        {(["tokens", "cost"] as const).map(k => <button type="button" key={k} id={"chart-" + k}
          aria-pressed={metric === k} onClick={() => setMetric(k)}>{k === "tokens" ? "Token" : "参考费用"}</button>)}
      </div>
    </header>
    {mode === "flow" ? <UsageFlow {...props} metric={metric} /> : <Timeline key={summary.interval?.start + "/" + summary.interval?.end} summary={summary} metric={metric} />}
    {metric === "cost" && <p>仅计已估价的记录 · {count.format(priced)} / {count.format(summary.combined.records)} 条</p>}
  </section>;
}
