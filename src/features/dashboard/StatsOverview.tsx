import { Fragment, useMemo, useState } from "react";
import { clients, unresolvedRows, type Client } from "../../lib/local-stats";
import { names } from "./monitor-format";
import { availableModel, rate, offsetDay, periods, speed, summarize, type DateFilter, type Quantity, type Readings, type Summary } from "./stats-summary";
import { modelName as labelFor } from "./token-metrics";
import { ErrorSummary } from "./ActivityDetails";
import { formatUsd, type PriceBook } from "./reference-prices";
import { RequestEvents } from "./RequestEvents";
import { amount, tokenAmount, TokenHint } from "./TokenAmount";
import { UsageCharts } from "./UsageCharts";
import { AppIcon, Icon } from "./Workspace";
import { SourceIcon } from "./SourceIcon";
import { timingBasis } from "./timing-format";

export type { Readings, DateFilter } from "./stats-summary";
const fmt = new Intl.NumberFormat("zh-CN");
const stamp = new Intl.DateTimeFormat("zh-CN", { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit",
  hourCycle: "h23", timeZone: "Asia/Shanghai" });

type Props = {
  client?: Client; prices: PriceBook; readings: Readings; busy: boolean; errors: Client[];
  showingPrevious?: boolean;
  filter: DateFilter; setFilter: (f: DateFilter) => void; open: (client: Client) => void;
};

function SourceList({ summary, readings, busy, errors, open }: Props & { summary: Summary }) {
  return <section className="stats-box overview-list" aria-label="按来源查看明细">
    {summary.visible.map(client => {
      const snapshot = readings[client]?.snapshot;
      const row = summary.sources[client];
      const c = snapshot?.coverage;
      const label = errors.includes(client) ? snapshot ? "未更新 · 查看上次结果" : "读取失败"
        : !c ? "未读取" : !c.read ? c.missing && !c.candidates ? "目录不存在" : "没有读入文件"
        : !c.unique ? "无可核对计量" : !row.records ? "区间内无记录"
        : fmt.format(row.records) + " 条" + (c.conflicts || c.unkeyed || c.changed || c.held || c.invalid || c.partial
          || c.problems || c.mismatch || c.unknownSource || (snapshot && unresolvedRows(snapshot)) ? " · 有缺口" : "");
      const when = snapshot ? stamp.format(snapshot.asOfMs) : "";
      return <button key={client} type="button" className="overview-source" id={"overview-" + client}
        disabled={busy} onClick={() => open(client)} data-client={client}>
        <span className="overview-source-name"><SourceIcon client={client} />{names[client]}</span>
        <span className="overview-label">{label}{when && " · " + when}</span>
        <strong>{amount(row.total, true)}</strong><Icon name="back" />
      </button>;
    })}
  </section>;
}

// Select a complete clock. A missing peak must never borrow another basis.
function clock(row: Summary["combined"], client: Client) {
  const estimated = row.estimate.timed > 0;
  const textOnly = !estimated && !row.timed && row.content.timed > 0;
  return {
    timing: estimated ? row.estimate : textOnly ? row.content : row,
    basis: timingBasis(client, textOnly, estimated), estimated, textOnly,
  };
}

function TokenSummary({ combined, periodLabel }: { combined: Summary["combined"]; periodLabel: string }) {
  const { input, cache, output, total, writes, records } = combined;
  // Only draw a composition when all segments describe the same set of records.
  const complete = total.n === records && input.n === records && cache.n === records && output.n === records
    && input.tokens + cache.tokens + output.tokens + writes === total.tokens && total.tokens > 0n;
  const prompt = input.tokens + cache.tokens + writes;
  const hit = complete && prompt ? (cache.tokens * 1000n + prompt / 2n) / prompt : null;
  const segments = [
    { id: "uncached", label: "非缓存输入", quantity: input },
    { id: "cache", label: "缓存读取", quantity: cache },
    { id: "generated", label: "输出", quantity: output },
    ...(writes ? [{ id: "writes", label: "创建与写入", quantity: { n: total.n, tokens: writes } }] : []),
  ];
  return <section className="stats-box token-panel" aria-label="Token 与费用">
    <div className="token-heading">
      <h3><Icon name="tokens" />{periodLabel} Token 总量</h3>
      <span>{fmt.format(records)} 条记录</span>
    </div>
    <div className="token-highlight">
      <strong id="overview-output">{amount(total)}</strong>
      {hit !== null && <span>缓存命中 <b>{String(hit / 10n)}.{String(hit % 10n)}%</b></span>}
    </div>
    {complete && <div id="token-composition" aria-hidden="true">{segments.map(({ id, quantity }) =>
      quantity.tokens > 0n && <i key={id} data-part={id}
        style={{ width: 100 * Number(quantity.tokens) / Number(total.tokens) + "%" }} />)}</div>}
    <dl className="token-parts">{segments.map(({ id, label, quantity }) =>
      <div key={id} data-part={id}><dt>{label}</dt><dd id={"overview-" + id}>{amount(quantity)}</dd></div>)}</dl>
    <dl className="dashboard-cost">
      <div><dt>参考费用</dt><dd id="overview-cost">{combined.priced ? formatUsd(combined.costSum) : "—"}</dd>
        <small>已估 {fmt.format(combined.priced)} / {fmt.format(combined.records)} 条</small></div>
      <div><dt>缓存节省</dt><dd>{combined.priced ? formatUsd(combined.savings) : "—"}</dd>
        <small>对比非缓存输入</small></div>
    </dl>
  </section>;
}

function Performance({ summary }: { summary: Summary }) {
  const { sources } = summary;
  const active = summary.visible.filter(c => sources[c].records);
  const main = active.find(c => sources[c].estimate.timed || sources[c].timed)
    ?? active.find(c => sources[c].content.timed) ?? active[0];
  return <section className="stats-box speed-panel" aria-label="各来源 Token 生成速度">
    <div className="speed-row speed-heading"><h3>Token 生成速度</h3><span>均速</span><span>峰值</span></div>
    {!main && <div className="speed-row"><span>暂无记录</span><span id="overview-speed">—</span><span id="overview-peak">—</span></div>}
    {active.map(client => {
      const row = sources[client];
      const { timing, basis, estimated, textOnly } = clock(row, client);
      const explanation = estimated ? "含首字等待和推理，峰值仅统计至少 1 秒且输出至少 100 Token 的响应。" : basis.note;
      return <div key={client} className="speed-row" data-client={client} title={timing.timed ? explanation : undefined}
        id={estimated ? "overview-estimate" : undefined}>
        <div><strong><SourceIcon client={client} />{names[client]}</strong>
          <small>{timing.timed ? basis.label : "暂无计时"}</small></div>
        <div><strong id={client === main ? "overview-speed" : undefined}>{speed(timing)}{timing.timed > 0 && " tok/s"}</strong>
          <small>计时 {fmt.format(timing.timed)}/{fmt.format(row.records)}</small></div>
        <div><strong id={client === main ? "overview-peak" : undefined}>{rate(timing.peak)}{timing.peak !== null && " tok/s"}</strong>
          <small>{estimated ? "长响应峰值" : textOnly ? "仅正文" : row.skippedTiming ? "已排除短流" : timing.timed ? "单次峰值" : "—"}</small></div>
      </div>;
    })}
  </section>;
}

function Ranking({ rankings }: Pick<Summary, "rankings">) {
  const [showAll, setShowAll] = useState(false);
  const [expanded, setExpanded] = useState<string>();
  const shown = showAll ? rankings : rankings.slice(0, 8);
  if (!rankings.length) return null;
  return <section id="overview-models" className="stats-box overview-block" aria-label="按来源与模型汇总">
    <header><h3>模型用量</h3><span>点按模型查看分项</span></header>
    <div className="overview-scroll" tabIndex={0} role="region" aria-label="模型计量明细">
      <table><thead><tr><th scope="col">模型与来源</th>
        <th scope="col">记录数</th><th scope="col">Token 总量</th><th scope="col">缓存命中</th>
        <th scope="col">参考费用</th>
        <th scope="col">平均首字</th>
        <th scope="col">平均速度</th><th scope="col">峰值速度</th>
      </tr></thead><tbody>
        {shown.map((row, index) => {
          const id = row.client + "/" + (row.model ?? "");
          const open = id === expanded;
          const { timing, basis, estimated } = clock(row, row.client);
          return <Fragment key={id}>
            <tr data-client={row.client}><th scope="row">
              <button type="button" className="model-disclosure" id={"model-" + index}
                aria-expanded={open} onClick={() => setExpanded(open ? undefined : id)}>
                {labelFor(row.model)}
              </button>
              <small className="table-source"><SourceIcon client={row.client} />{names[row.client]}</small>
            </th>
            <td>{fmt.format(row.records)}</td>
            <td><strong>{amount(row.total)}</strong>{row.total.n > 0 && row.total.n < row.records && <small>覆盖 {row.total.n} 条</small>}</td>
            <td className={row.cacheHit ? "hit-rate" : undefined}>{row.cacheHit ?? "—"}</td>
            <td>{row.cost ?? "—"}{row.priced < row.records && <small>{row.priced ? row.priced + "/" + row.records
              : row.model?.startsWith("requested-") ? "仅请求型号" : !row.model ? "缺型号" : "缺价或计量"}</small>}</td>
            <td>{row.firstCount ? <>{(Number(row.firstMs) / row.firstCount / 1000).toFixed(2)} s
              <small>计时 {fmt.format(row.firstCount)}/{fmt.format(row.records)}</small></>
              : <span title="没有可核对的逐次首字时间">—</span>}</td>
            <td title={timing.timed ? basis.note : undefined}>{speed(timing)}{timing.timed > 0 && " tok/s"}
              <small>{timing.timed ? (estimated ? "响应估算 " : "计时 ") + fmt.format(timing.timed) + "/" + fmt.format(row.records)
                : row.skippedTiming ? "时长不足" : "缺生成计时"}</small></td>
            <td title={estimated ? "长响应峰值仅含持续至少 1 秒、输出至少 100 Token 的响应" : timing.timed ? basis.note : undefined}>{rate(timing.peak)}{timing.peak !== null && " tok/s"}
              {timing.timed > 0 && <small>{estimated ? "长响应峰值" : basis.label}</small>}</td>
            </tr>
            {open && <tr className="model-detail"><td colSpan={8}>
              <dl>{([["非缓存输入", row.input], ["缓存读取", row.cache], ["输出", row.output],
                ...(row.client === "kimi" ? [["缓存创建", row.fields[3]], ["缓存写入", row.fields[4]]]
                  : [["其中推理输出", row.fields[3]]])] as [string, Quantity][]).map(([label, value]) =>
                  <div key={label}><dt>{label}</dt><dd>{amount(value)}</dd></div>)}</dl>
              <p>{row.model && !row.model.endsWith("-family") && row.model !== labelFor(row.model) && <>型号 {row.model} · </>}
                首字计时 {fmt.format(row.firstCount)} 条 · {timingBasis(row.client, false).label} {fmt.format(row.timed)} 条 · 估价 {fmt.format(row.priced)} 条
                {row.priced > 0 && <> · 缓存节省 {formatUsd(row.savings)}</>}</p>
              {estimated && <p>响应估算 {fmt.format(row.estimate.timed)} 条 · {tokenAmount(row.estimate.timedOutput)} Token ·
                包含推理和首字等待。峰值仅统计至少 1 秒且输出至少 100 Token 的响应。</p>}
              {estimated && row.timed > 0 && <p>响应计时均速 {speed(row)} tok/s · 峰值 {rate(row.peak)}{row.peak !== null && " tok/s"}</p>}
              {row.content.timed > 0 && <p>正文计时 {fmt.format(row.content.timed)} 条 · {tokenAmount(row.content.timedOutput)} Token ·
                均速 {speed(row.content)} tok/s · 峰值 {rate(row.content.peak)} tok/s
                {row.content.aggregateOnly > 0 && <> · 其中 {fmt.format(row.content.aggregateOnly)} 条仅计入汇总</>}</p>}
            </td></tr>}
          </Fragment>;
        })}
      </tbody></table>
    </div>
    {rankings.length > 8 && <button type="button" aria-expanded={showAll} onClick={() => setShowAll(!showAll)}>
      {showAll ? "仅看前 8 组" : "显示全部 " + rankings.length + " 组"}</button>}
  </section>;
}

export function StatsOverview(props: Props) {
  const { readings, filter, setFilter, errors } = props;
  const summary = useMemo(() => summarize(readings, errors, filter, props.prices), [readings, errors, filter, props.prices]);
  const { today, interval, ready, undated, combined, available } = summary;
  const chooseSource = (client?: Client) =>
    setFilter({ ...filter, client, model: availableModel(filter.model, readings, errors, client) });
  const started = ready.length > 0;
  const valid = ready.filter(c => readings[c]!.snapshot.coverage.unique > 0).length;
  // A skipped file has no trusted model or date. Do not filter this warning
  // by the set of models that happened to survive the scan.
  const omitted = ready.flatMap(c => {
    const changed = readings[c]!.snapshot.coverage.changed;
    return changed && (!filter.client || filter.client === c) ? [names[c] + " " + fmt.format(changed) + " 份"] : [];
  });
  return <article id="stats-overview" aria-labelledby="overview-title">
    <header className="stats-meta"><h2 id="overview-title">{props.client ? names[props.client] : "用量概览"}</h2>
      {started && <div className="overview-filters">
        {!props.client && <select id="overview-client" aria-label="筛选来源" value={filter.client ?? ""}
          onChange={e => chooseSource(clients.find(c => e.target.value === c))}>
          <option value="">所有来源</option>
          {available.map(c => <option key={c} value={c}>{names[c]}</option>)}
        </select>}
        <select id="overview-model" aria-label="筛选模型" value={filter.model ?? ""}
          onChange={e => setFilter({ ...filter, model: e.target.value || undefined })}>
          <option value="">所有模型</option>
          {Array.from(summary.modelOptions, key => <option key={key} value={key}>{labelFor(key)}</option>)}
        </select>
        <select id="stats-period" aria-label="统计区间" value={filter.period}
        onChange={e => {
          const period = e.target.value as DateFilter["period"];
          setFilter({ ...filter, period, start: filter.start || offsetDay(today, -6), end: filter.end || today });
        }}>{Object.entries(periods).map(([key, name]) => <option key={key} value={key}>{name}</option>)}</select>
      </div>}
    </header>
    {errors.length > 0 && <p className="stats-status" role="alert">{errors.map(c => names[c]).join("、")} 本次读取失败。
      {errors.some(c => readings[c]) && "旧结果可在来源页查看，不计入本次概览。"}</p>}
    {started && filter.period === "custom" && <div className="overview-dates">
      <label>从<input type="date" id="overview-start" value={filter.start} onChange={e => setFilter({ ...filter, start: e.target.value })} /></label>
      <label>至<input type="date" id="overview-end" value={filter.end} onChange={e => setFilter({ ...filter, end: e.target.value })} /></label>
    </div>}
    {!started ? !props.busy && <>
      <section className="stats-box overview-intro">
        <AppIcon />
        <div><h3>查看本机用量</h3>
          <p>可重新读取全部来源，或选择下方的单个来源。</p></div>
      </section>
      <SourceList {...props} summary={summary} />
    </> : !interval ? <p role="alert" className="stats-status">请选择有效日期，开始日期不能晚于结束日期。</p>
      : <div id="overview-results" data-sources={ready.length}>
        <div className="stats-footnote">
          <p>{!props.client && !props.showingPrevious && <>已检查 {ready.length} / {available.length} 个来源，{valid} 个有计量 · </>}读取日 {today} · UTC+8</p>
          {omitted.length > 0 && <p id="overview-omitted" role="status">{omitted.join("、")}日志读取失败或发生变化，本次未计入。可稍后重新读取。</p>}
          {combined.total.n < combined.records && <p role="status">{fmt.format(combined.records - combined.total.n)} 条记录计量不全，仅展示已知分项。</p>}
        </div>
        <div className="dashboard-center">
          <TokenSummary combined={combined} periodLabel={props.showingPrevious && filter.period === "today" ? today : periods[filter.period]} />
          <Performance summary={summary} />
        </div>
        <UsageCharts summary={summary} selectedModel={filter.model} selectedSource={filter.client}
          selectSource={props.client ? undefined : chooseSource} selectModel={model => setFilter({ ...filter, model })} />
        {!combined.records && <p className="stats-footnote" role="status">
          所选范围没有可核对的记录。{filter.period !== "all" && <button id="overview-show-all"
            type="button" onClick={() => setFilter({ ...filter, period: "all" })}>查看全部历史</button>}
        </p>}
        <Ranking rankings={summary.rankings} />
        {!props.client && summary.visible.length > 0 && <SourceList {...props} summary={summary} />}
        {undated > 0 && <p className="stats-footnote">{fmt.format(undated)} 条记录日期不明确，仅计入全部历史，不绘入趋势。</p>}
        <Fragment key={[interval.start, interval.end, filter.client, filter.model].join(":")}>
          <ErrorSummary summary={summary} />
          <RequestEvents prices={props.prices} readings={readings} ready={ready} filter={filter} interval={interval} />
        </Fragment>
      </div>}
    <TokenHint />
  </article>;
}
