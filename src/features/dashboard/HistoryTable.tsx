import { useState } from "react";
import type { History, Metrics, Row, Tab } from "../../lib/monitor";
import { clock, mark, modelName, names } from "./monitor-format";
import { cost, rate, hit, speedNote } from "./Overview";

const tabs: Record<Tab, string> = { usage: "用量记录", sources: "来源统计", models: "模型统计" };

function Tokens({ value }: { value: Row | Metrics }) {
  return <td><b>{value.knownTokens ?? "—"}</b>
    <small>{"tokensComplete" in value ? (!value.tokensComplete && "有缺项") : `${value.incompleteTokenRecords} 条缺项`}</small>
    <small>新增输入 {value.newInput ?? "—"} / 输出 {value.output ?? "—"}</small>
    <small>缓存读 {value.cacheRead ?? "—"} / 写 {value.cacheWrite ?? "—"}</small>
  </td>;
}

function duration(value: string | null) {
  return value === null ? "—" : `${value} ms`;
}

export function HistoryTable({ data, navigate, disabled, children }: {
  data: History; navigate: (tab: Tab, page: number) => void; disabled: boolean; children: React.ReactNode;
}) {
  const { tab, page, pageCount } = data;
  const [target, setTarget] = useState("");
  const mayJump = !disabled && Number.isInteger(+target) && +target >= 1 && +target <= pageCount;
  function jump() {
    if (!mayJump) return;
    navigate(tab, +target);
    setTarget("");
  }
  const time = clock(data.snapshot.scope.zone);
  const columns = tab === "usage" ? ["事件时间", "来源 / 短标记", "模型", "已知 Token", "估价 · USD", "生成 / 首字等待"]
    : [tab === "models" ? "来源 / 模型" : "来源", "记录", "已知 Token", "命中率", "估价 · USD", "范围平均"];
  return <section className="alpha-card alpha-history" aria-label="历史查询">
    <div role="group" aria-label="历史视图" className="alpha-line">
      {(Object.keys(tabs) as Tab[]).map(key => <button key={key} id={`alpha-tab-${key}`}
        aria-pressed={tab === key} disabled={disabled} onClick={() => navigate(key, 1)}>{tabs[key]}</button>)}
      <small>每页 20 条 · — 表示未知</small>
    </div>
    {tab === "usage" && children}
    <div className="table-scroll" role="region" tabIndex={0} aria-label={`${tabs[tab]}，可横向滚动`}>
      <table className="usage-table" aria-label={tabs[tab]} data-view={tab}>
        <thead><tr>{columns.map(column => <th key={column} scope="col">{column}</th>)}</tr></thead>
        <tbody id="alpha-rows">{tab === "usage" ? data.rows.map(row => <tr key={`${row.source}:${row.id}`}>
          <td><time dateTime={new Date(row.occurredAtMs).toISOString()}>{time(row.occurredAtMs)}</time></td>
          <td>{names[row.source]}<small>会话 {mark(row.sessionMark)}</small><small>智能体 {mark(row.agentMark)}</small></td>
          <td className="row-model">{modelName(row.rawModel)}</td><Tokens value={row} />
          <td data-unpriced={row.costUsd === null}>{cost(row.costUsd)}</td><td>{duration(row.generationMs)}<small>首字 {duration(row.ttftMs)}</small></td>
        </tr>) : data.groups.map(({ source, rawModel, metrics: m }) => <tr key={JSON.stringify([source, rawModel])}>
          <td className="row-model">{names[source]}{tab === "models" && <small>{modelName(rawModel)}</small>}</td>
          <td>{m.records}</td><Tokens value={m} />
          <td>{hit(m.hit)}<small>覆盖 {m.hit.samples}/{m.records}</small></td>
          <td data-unpriced={m.knownCostUsd === null}>{cost(m.knownCostUsd)}<small>覆盖 {m.pricedRecords}/{m.records}</small></td>
          <td>{rate(m.averageTokS)}<small>{speedNote(m)}</small></td>
        </tr>)}</tbody>
      </table>
    </div>
    <nav className="pagination" aria-label="历史分页">
      <button disabled={disabled || page <= 1} onClick={() => navigate(tab, page - 1)}>上一页</button>
      <span aria-live="polite">第 {page} / {pageCount} 页</span>
      <button id="alpha-next" disabled={disabled || page >= pageCount} onClick={() => navigate(tab, page + 1)}>下一页</button>
      <input type="number" aria-label="目标页码" id="alpha-page" min={1} max={pageCount} value={target}
        onChange={e => setTarget(e.target.value)}
        onKeyDown={event => {
          if (event.key === "Enter" && !event.nativeEvent.isComposing && !event.repeat) {
            event.preventDefault();
            jump();
          }
        }} />
      <button id="alpha-jump" disabled={!mayJump} onClick={jump}>跳页</button>
    </nav>
  </section>;
}
