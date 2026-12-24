import { useMemo, useState } from "react";
import type { Client, RequestEvent } from "../../lib/local-stats";
import type { PriceBook } from "./reference-prices";
import { names } from "./monitor-format";
import { metrics, modelName } from "./token-metrics";
import { tokenAmount as amount } from "./TokenAmount";
import { modelKey, rate, speed, type DateFilter, type Readings } from "./stats-summary";
import { timingBasis } from "./timing-format";
import { SourceIcon } from "./SourceIcon";

type Props = {
  prices: PriceBook; readings: Readings; ready: Client[]; filter: DateFilter; interval: { start: string; end: string };
};
const fmt = new Intl.NumberFormat("zh-CN");
const clock = (at: number) => new Date(at + 8 * 3600_000).toISOString();
const pageSize = 15;

function hasSpeed(event: RequestEvent) {
  return !!event.estimate || event.generationMs !== null || !!event.content;
}

function TimingCell({ client, event }: { client: Client; event: RequestEvent }) {
  const first = event.firstMs === null ? null : "首字 " + (Number(event.firstMs) / 1000).toFixed(2) + " s";
  if (event.estimate) {
    const basis = timingBasis(client, false, true);
    const timedOutput = BigInt(event.values[2]!);
    const duration = fmt.format(BigInt(event.estimate.ms));
    return <td className="event-estimate" title={`${fmt.format(timedOutput)} Token / ${duration} 毫秒。\n${basis.note}`}>
      {rate(BigInt(event.estimate.speedTenths))} tok/s
      <small>{basis.label}</small>
      {first && <small>{first}</small>}
      {(event.generationMs || event.content) && <details>
        <summary>其他计时</summary>
        {event.generationMs && <small>响应 {speed({ timedOutput, ms: BigInt(event.generationMs) })} tok/s</small>}
        {event.content && <small>正文 {speed({
          timedOutput: BigInt(event.content.tokens), ms: BigInt(event.content.ms),
        })} tok/s</small>}
      </details>}
    </td>;
  }
  if (!hasSpeed(event)) {
    if (event.multiResponseTurn) return <td className="no-timing"
      title="同一轮有多次响应，缺少本次生成时长。可核对的正文计时只计入模型汇总。">
      同轮多响应{first && <small>{first}</small>}
    </td>;
    if (first) return <td><span className="no-timing">未测速</span><small>{first}</small></td>;
    if (client === "codex") return <td className="no-timing"
      title="没有可归属到这条请求的生成时长或正文计时。工具执行耗时不能用于测速。">缺单次计时</td>;
    return <td className="no-timing" title="没有可用于本次测速或首字统计的计时。">暂无计时</td>;
  }
  const basis = timingBasis(client, event.generationMs === null);
  const output = event.generationMs !== null ? event.values[2]! : event.content!.tokens;
  const duration = event.generationMs ?? event.content!.ms;
  // When both clocks exist they time different token sets. Never count either twice.
  return <td title={basis.label + " · " + basis.note}>
    {speed({ timedOutput: BigInt(output), ms: BigInt(duration) })} tok/s
    <small>{first ?? basis.label}</small>
    {event.generationMs !== null && event.content && <small>正文 {speed({
      timedOutput: BigInt(event.content.tokens), ms: BigInt(event.content.ms),
    })} tok/s</small>}
  </td>;
}

export function RequestEvents({ prices, readings, ready, filter, interval }: Props) {
  const [page, setPage] = useState(0);
  const [query, setQuery] = useState("");
  const [requestedTiming, setTiming] = useState("all");
  const selected = ready.filter(c => !filter.client || c === filter.client);
  const matched = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return ready.flatMap(client => {
      if (filter.client && filter.client !== client) return [];
      const history = readings[client]!.snapshot.history!;
      return (history.events ?? []).flatMap(event => {
        const day = clock(event.atMs).slice(0, 10);
        if ((interval.start && (day < interval.start || day > interval.end))
          || (filter.model && filter.model !== modelKey(event.model))) return [];
        const name = modelName(event.model);
        if (needle && ![name, event.model ?? "", names[client]].some(s => s.toLowerCase().includes(needle))) return [];
        return [{ client, event, name, native: !!history.nativeKeys }];
      });
    }).sort((a, b) => b.event.atMs - a.event.atMs);
  }, [readings, ready, filter, query, interval]);
  const codex = matched.filter(({ client }) => client === "codex");
  const estimateCount = codex.filter(({ event }) => event.estimate).length;
  // A refresh or filter change can remove all estimate samples. Never hide
  // the remaining rows behind an option the user cannot see.
  const timing = !estimateCount && requestedTiming === "estimate" ? "all" : requestedTiming;
  const rows = matched.filter(({ event }) => {
    if (timing === "speed") return hasSpeed(event);
    if (timing === "estimate") return !!event.estimate;
    if (timing === "first") return event.firstMs !== null;
    if (timing === "none") return !hasSpeed(event) && event.firstMs === null;
    return true;
  });
  const measured = matched.filter(({ event }) => hasSpeed(event)).length;
  const firstCount = matched.filter(({ event }) => event.firstMs !== null).length;
  const codexMeasured = codex.filter(({ event }) => hasSpeed(event)).length;
  const codexFirst = codex.filter(({ event }) => event.firstMs !== null).length;
  const last = Math.max(0, Math.ceil(rows.length / pageSize) - 1);
  const index = Math.min(page, last);
  const any = selected.some(c => readings[c]?.snapshot.history?.events?.length);
  return <>
    {any && <section className="stats-box overview-block request-events" aria-labelledby="event-title">
      <header><h3 id="event-title">请求明细 <span>{fmt.format(rows.length)} 条</span></h3>
        <div className="event-tools">
          <select id="event-timing" aria-label="筛选计时数据" value={timing}
            onChange={e => { setPage(0); setTiming(e.target.value); }}>
            <option value="all">全部请求</option><option value="speed">可测速</option>
            {estimateCount > 0 && <option value="estimate">响应估算</option>}
            <option value="first">有首字计时</option><option value="none">暂无计时</option>
          </select>
          <input type="search" id="event-search" placeholder="搜索模型或来源" aria-label="搜索模型或来源"
            value={query} onChange={e => { setPage(0); setQuery(e.target.value); }} />
        </div>
      </header>
      {matched.length > 0 && <p id="event-coverage" role="status">
        匹配 {fmt.format(matched.length)} 条 · 可测速 {fmt.format(measured)} 条 · 有首字计时 {fmt.format(firstCount)} 条
        {estimateCount > 0 && <> · Codex 响应估算 {fmt.format(estimateCount)} / {fmt.format(codex.length)} 条</>}
      </p>}
      {codex.length > 0 && <div id="event-codex-note">
        {codex.length < matched.length && <span>其中 Codex {fmt.format(codex.length)} 条 · 可测速 {fmt.format(codexMeasured)} 条 · 有首字计时 {fmt.format(codexFirst)} 条</span>}
        <details>
          <summary>Codex 计时说明</summary>
          <p>响应估算用输出 Token 数除以日志中可核对的请求耗时。输出含推理 Token，耗时包含等待首次输出的时间。整轮首字时间不分摊给单次请求。</p>
          <p>耗时不足 100 毫秒的请求不参与估算。均速按有效输出总量除以对应总耗时计算。峰值仅统计耗时至少 1 秒且输出至少 100 Token 的请求，短响应较快时均速可能超过峰值。</p>
          <p>正文计时单独统计持续至少 1 秒的正文。「同轮多响应」表示正文计时无法分给某一次响应，仍可计入模型汇总。「缺单次计时」表示日志不足以测速。缺少计时的请求仍计入 Token 用量。</p>
        </details>
      </div>}
      {rows.length ? <div className="overview-scroll" role="region" aria-label="请求计量明细" tabIndex={0}>
        <table><thead><tr><th scope="col">时间 · UTC+8</th><th scope="col">模型</th>
          <th scope="col">非缓存输入</th><th scope="col">缓存读取</th><th scope="col">命中率</th>
          <th scope="col">输出</th><th scope="col">总量</th><th scope="col">速度 / 首字</th>
          <th scope="col">参考费用</th>
        </tr></thead><tbody>{rows.slice(index * pageSize, (index + 1) * pageSize).map(({ client, event, name, native }, i) => {
          const stamp = clock(event.atMs);
          const item = metrics(client, native, event.values.map(sum => ({ sum, n: sum === null ? 0 : 1 })), 1, event.model, prices);
          return <tr key={[client, event.atMs, event.model, index, i].join("/")} data-client={client}>
            <th scope="row">{stamp.slice(11, 19)}<small>{stamp.slice(0, 10)}</small></th>
            <td><span className="event-model">{name}</span>
              <small className="table-source"><SourceIcon client={client} />{names[client]}</small></td>
            <td>{amount(item.input)}</td><td>{amount(item.cache)}</td>
            <td className={item.cacheHit ? "hit-rate" : undefined}>{item.cacheHit ?? "—"}</td>
            <td>{amount(item.output)}</td><td>{amount(item.total)}
              {client === "kimi" && item.total != null && BigInt(event.values[3] ?? event.values[4] ?? 0) > 0n
                && <small>含写入 {amount(BigInt(event.values[3] ?? event.values[4]!))}</small>}</td>
            <TimingCell client={client} event={event} />
            <td>{item.cost ?? "—"}</td>
          </tr>;
        })}</tbody></table>
      </div> : <p>当前筛选没有可显示的请求明细。</p>}
      {last > 0 && <div className="overview-pager">
        <button type="button" onClick={() => setPage(index - 1)} disabled={index === 0}>上一页</button>
        <span>{index + 1} / {last + 1}</span>
        <button type="button" onClick={() => setPage(index + 1)} disabled={index === last}>下一页</button>
      </div>}
    </section>}

  </>;
}
