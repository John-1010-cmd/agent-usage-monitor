import type { DashboardPage, DetailRow } from "../../lib/dashboard-types";
import { LocalTime, localTimeZone } from "./LocalTime";
import { names } from "./monitor-format";
import { Icon } from "./Workspace";

function integer(value: string | null) {
  return value === null ? "未知" : value.replace(/\B(?=(?:\d{3})+(?!\d))/gu, ",");
}

function cost(value: string | null) {
  if (value === null) return "未估价";
  const [whole = "", decimals] = value.split(".");
  return `$${integer(whole)}${decimals === undefined ? "" : `.${decimals}`}`;
}

function modelLabel(value: string | null) {
  if (value === null) return "未知";
  return /^[a-z0-9][a-z0-9._@+-]{0,95}$/iu.test(value) ? value : "模型标识未展示";
}

function UsageRow({ row }: { row: DetailRow }) {
  const mark = row.sessionMark && /^[a-z0-9-]{1,16}$/iu.test(row.sessionMark) ? row.sessionMark : null;
  return (
    <tr>
      <td className="row-time"><LocalTime milliseconds={row.occurredAtMs} /></td>
      <td>
        <span lang="en">{names[row.source]}</span>
        <span className="row-note">{mark ?? "会话未标记"}</span>
      </td>
      <td className="row-model">{modelLabel(row.rawModel)}</td>
      <td>
        <span className="numeric">{integer(row.knownTokens)}</span>
        <span className="row-note">{row.tokensComplete ? "总量完整" : "有缺项"}</span>
      </td>
      <td className="numeric" data-unpriced={row.costUsd === null}>{cost(row.costUsd)}</td>
      <td>
        <dl className="token-buckets">
          <div><dt>新增输入</dt><dd>{integer(row.newInput)}</dd></div>
          <div><dt>缓存读取</dt><dd>{integer(row.cacheRead)}</dd></div>
          <div><dt>缓存写入</dt><dd>{integer(row.cacheWrite)}</dd></div>
          <div><dt>输出</dt><dd>{integer(row.output)}</dd></div>
        </dl>
      </td>
    </tr>
  );
}

export function DashboardHistory({ data }: { data: DashboardPage }) {
  const { summary, rows, snapshot } = data;
  return (
    <>
      <section className="panel feedback" aria-labelledby="usage-title">
        <h2 id="usage-title">账本汇总</h2>
        <p className="panel-note">汇总覆盖当前筛选的全部已记账记录，不限本页。费用仅合计已估价的记录。</p>
        <dl className="metric-list">
          <div><dt>已记账记录</dt><dd id="record-count">{integer(String(summary.records))}</dd></div>
          <div><dt>已知 Token</dt><dd id="known-tokens">{integer(summary.knownTokens)}</dd></div>
          <div><dt>Token 缺项记录</dt><dd id="incomplete-count">{integer(String(summary.incompleteTokenRecords))}</dd></div>
          <div><dt>已知估算费用（USD）</dt><dd id="known-cost" data-unpriced={summary.knownCostUsd === null}>{cost(summary.knownCostUsd)}</dd></div>
          <div><dt>估价覆盖</dt><dd id="price-coverage">{`${integer(String(summary.pricedRecords))}/${integer(String(summary.records))}`}</dd></div>
        </dl>
      </section>

      <section className="panel feedback" aria-labelledby="rows-title">
        <h2 id="rows-title">逐笔明细</h2>
        <p className="panel-note">事件时间按本机时区显示（{localTimeZone}）。总量完整不表示四桶都已知。</p>
        {summary.records === 0 && (
          <p className="empty-note">
            <Icon name="records" />
            {snapshot.source === "all" ? "当前账本没有可展示的已记账记录。" : "没有符合当前来源筛选的已记账记录。"}
            不能据此判断实际用量。
          </p>
        )}
        {rows.length > 0 && <p className="scroll-note">窄窗口可左右滚动查看完整明细。</p>}
        <div className="table-scroll" role="region" aria-label="逐笔明细表" tabIndex={rows.length > 0 ? 0 : undefined}>
          <table className="usage-table" aria-labelledby="rows-title">
            <thead>
              <tr>
                <th scope="col">事件时间</th>
                <th scope="col">来源 / 会话标记</th>
                <th scope="col">模型</th>
                <th scope="col">已知 Token</th>
                <th scope="col">估算费用（USD）</th>
                <th scope="col">Token 四桶</th>
              </tr>
            </thead>
            <tbody id="usage-rows">{rows.map((row) => <UsageRow key={row.id} row={row} />)}</tbody>
          </table>
        </div>
      </section>
    </>
  );
}
