import { useState } from "react";
import { errorKinds } from "../../lib/local-stats";
import { names } from "./monitor-format";
import type { Summary } from "./stats-summary";
import { modelName } from "./token-metrics";
import "./activity-details.css";

type Props = { summary: Summary };
const number = new Intl.NumberFormat("zh-CN");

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
