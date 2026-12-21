import { useState } from "react";
import { clients, errorKinds } from "../../lib/local-stats";
import { names } from "./monitor-format";
import type { Summary } from "./stats-summary";
import { modelName } from "./token-metrics";
import { amount, exactAmount } from "./TokenAmount";
import "./activity-details.css";

type Props = { summary: Summary };
const number = new Intl.NumberFormat("zh-CN");
const hh = (hour: number) => String(hour).padStart(2, "0");

export function HourlyTrend({ summary }: Props) {
  const [hover, setHover] = useState<number | null>(null);
  const { interval, hours, combined } = summary;
  if (!interval?.start || interval.start !== interval.end || !combined.total.n) return null;
  const available = hours.map((column, hour) => ({ ...column, hour })).filter(row => row.total.n);
  if (!available.length) return <p className="stats-footnote">当天的用量缺少可核对的小时信息。</p>;

  const peak = available.reduce((best, row) => row.total.tokens > best.total.tokens ? row : best);
  const covered = available.reduce((sum, row) => sum + row.total.n, 0);
  const sources = clients.filter(client => available.some(row => row[client].n));
  const focus = hover ?? peak.hour;
  const current = hours[focus]!;
  const label = (index: number) => {
    const row = hours[index]!;
    return [hh(index) + " 时", row.total.n ? exactAmount(row.total) + " Token" : "无可核对记录",
      ...sources.filter(c => row[c].n).map(c => names[c] + " " + exactAmount(row[c]))].join(" · ");
  };

  return <section id="overview-hourly" className="stats-box overview-block" aria-labelledby="hourly-title">
    <header>
      <h3 id="hourly-title">小时趋势</h3>
      <span>{interval.start} · UTC+8</span>
    </header>
    <div className="hourly-readout">
      <strong>{focus === peak.hour ? "峰值 " : ""}{hh(focus)} 时 · {current.total.n
        ? <>{amount(current.total)} Token</> : "无可核对记录"}</strong>
      <div className="overview-key">{sources.map(c => <span key={c} data-client={c}>
        <i aria-hidden="true" />{names[c]}
      </span>)}</div>
    </div>
    <ol className="overview-bars" aria-label="各小时 Token 用量" onMouseLeave={() => setHover(null)}>
      {hours.map((row, hour) => <li key={hour} title={label(hour)} aria-label={label(hour)}
        onMouseEnter={() => setHover(hour)} data-active={hour === focus}>
        <div className="overview-stack" aria-hidden="true">
          {sources.map(c => row[c].tokens > 0n && <i key={c} data-client={c}
            style={{ height: (Number(row[c].tokens) / Number(peak.total.tokens) * 98) + "%" }} />)}
          {row.total.n > 0 && !row.total.tokens && <span>0</span>}
        </div>
        {hour % 4 === 0 && <time aria-hidden="true">{hh(hour)}</time>}
      </li>)}
    </ol>
    {covered < combined.total.n && <p>有 {number.format(combined.total.n - covered)} 条用量缺少明确时刻，已计入当日总量。</p>}
    <details className="stats-daily">
      <summary>逐时明细 · 有用量记录的 {available.length} 个小时</summary>
      <div className="overview-scroll" tabIndex={0} role="region" aria-label="逐时分来源 Token 用量">
        <table><thead><tr>
          <th scope="col">小时</th>{sources.map(c => <th scope="col" key={c}>{names[c]}</th>)}
          <th scope="col">合计</th>
        </tr></thead>
        <tbody>{available.map(row => <tr key={row.hour}>
          <th scope="row">{hh(row.hour)} 时</th>{sources.map(c => <td key={c}>{amount(row[c])}</td>)}
          <td>{amount(row.total)}</td>
        </tr>)}</tbody></table>
      </div>
    </details>
  </section>;
}

const labels = { quota: "额度耗尽", rate_limit: "请求限流", cancelled: "已取消", other: "其他错误" };
const pageSize = 12;

export function ErrorSummary({ summary }: Props) {
  const [page, setPage] = useState(0);
  const { incidents } = summary;
  const counts = { quota: 0, rate_limit: 0, cancelled: 0, other: 0 };
  for (const row of incidents) counts[row.kind] += row.records;
  const total = errorKinds.reduce((sum, kind) => sum + counts[kind], 0);
  const pages = Math.ceil(incidents.length / pageSize);
  const current = Math.max(0, Math.min(page, pages - 1));
  const rows = [...incidents].sort((a, b) => (b.date ?? "").localeCompare(a.date ?? "")
    || b.records - a.records).slice(current * pageSize, (current + 1) * pageSize);

  return <details className="stats-box overview-block" id="overview-errors">
    <summary>请求异常与取消<span>{total ? "已核对 " + number.format(total) + " 条" : "暂无可核对记录"}</span></summary>
    {total > 0 && <>
      <dl className="incident-types">{errorKinds.map(kind => <div key={kind}>
        <dt>{labels[kind]}</dt><dd>{number.format(counts[kind])}</dd>
      </div>)}</dl>
      <div className="overview-scroll" tabIndex={0} role="region" aria-label="请求异常与取消明细">
        <table><thead><tr>
          <th scope="col">日期 · UTC+8</th><th scope="col">来源</th><th scope="col">模型</th>
          <th scope="col">类型</th><th scope="col">记录数</th>
        </tr></thead>
        <tbody>{rows.map(row => <tr key={[row.date, row.client, row.model, row.kind].join("/")}>
          <th scope="row">{row.date ?? "日期未知"}</th>
          <td>{names[row.client]}</td><td>{modelName(row.model)}</td><td>{labels[row.kind]}</td>
          <td>{number.format(row.records)}</td>
        </tr>)}</tbody></table>
      </div>
      {pages > 1 && <div className="overview-pager">
        <button type="button" disabled={!current} onClick={() => setPage(current - 1)}>上一页</button>
        <span>{current + 1} / {pages}</span>
        <button type="button" disabled={current + 1 >= pages} onClick={() => setPage(current + 1)}>下一页</button>
      </div>}
    </>}
    <p>只统计可核对归属的步骤或任务终态，无法据此计算请求失败率。未关联到模型请求的工具错误和通用错误不计入。</p>
  </details>;
}
