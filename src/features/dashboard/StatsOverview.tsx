import { Fragment, useMemo, useState } from "react";
import { clients, unresolvedRows, type Client } from "../../lib/local-stats";
import { names } from "./monitor-format";
import { availableModel, rate, offsetDay, periods, speed, summarize, type DateFilter, type Quantity, type Readings, type Summary } from "./stats-summary";
import { modelName as labelFor } from "./token-metrics";
import { HourlyTrend, ErrorSummary } from "./ActivityDetails";
import { formatUsd, type PriceBook } from "./reference-prices";
import { RequestEvents } from "./RequestEvents";
import { amount, exactAmount, tokenAmount, TokenHint } from "./TokenAmount";
import { AppIcon, Icon } from "./Workspace";
import { SourceIcon } from "./SourceIcon";
import { timingBasis } from "./timing-format";

export type { Readings, DateFilter } from "./stats-summary";
const fmt = new Intl.NumberFormat("zh-CN");
const stamp = new Intl.DateTimeFormat("zh-CN", { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit",
  hourCycle: "h23", timeZone: "Asia/Shanghai" });

type Props = {
  client?: Client; prices: PriceBook; readings: Readings; busy: boolean; errors: Client[];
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

function Trend({ summary }: { summary: Summary }) {
  const [page, setPage] = useState(0);
  const { bars, daily, span } = summary;
  const max = Math.max(1, ...bars.map(bar => Number(bar.values.total.tokens)));
  const index = Math.min(page, Math.ceil(daily.length / 14) - 1);
  const end = daily.length - index * 14;
  const legends = clients.filter(c => daily.some(d => d.values[c].n));
  if (bars.length < 2) return null;
  return <section className="stats-box overview-block" id="overview-trend" aria-labelledby="overview-chart-title">
    <header>
      <h3 id="overview-chart-title">用量趋势</h3>
      <span>{bars[0]!.start} 至 {bars.at(-1)!.end} · {span === 1 ? "按日" : "每组 " + span + " 天"}</span>
    </header>
    <div className="overview-key">{legends.map(client => <span data-client={client} key={client}>
      <i aria-hidden="true" />{names[client]}</span>)}</div>
    <ol className="overview-bars" aria-label="按来源堆叠的用量 tokens">
      {bars.map(({ start, end, values }) => {
        const label = [start === end ? start : start + " 至 " + end, "用量 " + exactAmount(values.total),
          ...legends.map(c => names[c] + " " + exactAmount(values[c]))].join(" · ");
        return <li key={start} title={label} aria-label={label}>
          <div className="overview-stack" aria-hidden="true">
            {legends.map(c => values[c].tokens > 0n && <i key={c} data-client={c}
              style={{ height: (Number(values[c].tokens) / max * 98) + "%" }} />)}
            {values.total.tokens === 0n && <span>{values.total.n > 0 ? "0" : "–"}</span>}
          </div>
          {bars.length <= 7 && <time aria-hidden="true">{start.slice(5).replace("-", "/")}</time>}
        </li>;
      })}
    </ol>
    {bars.length > 7 && <div className="overview-axis" aria-hidden="true">
      {[0, Math.floor(bars.length / 2), bars.length - 1].map(i => <span key={i}>{bars[i]!.start.slice(5).replace("-", "/")}</span>)}
    </div>}
    <details className="stats-daily"><summary>逐日明细 · 有用量记录的 {daily.length} 天</summary>
      <div className="overview-scroll" tabIndex={0} role="region" aria-label="逐日用量明细">
        <table><thead><tr><th scope="col">日期</th>
          {legends.map(c => <th key={c} scope="col">{names[c]}</th>)}<th scope="col">合计</th></tr></thead>
          <tbody>{daily.slice(Math.max(0, end - 14), end).reverse().map(({ date, values }) => <tr key={date}>
            <th scope="row">{date}</th>{legends.map(c => <td key={c}>{amount(values[c])}</td>)}<td>{amount(values.total)}</td>
          </tr>)}</tbody>
        </table>
      </div>
      {daily.length > 14 && <div className="overview-pager">
        <button type="button" disabled={end <= 14} onClick={() => setPage(index + 1)}>更早</button>
        <span>{index + 1} / {Math.ceil(daily.length / 14)}</span>
        <button type="button" disabled={!index} onClick={() => setPage(index - 1)}>更新</button>
      </div>}
    </details>
  </section>;
}

function Ranking({ rankings }: Pick<Summary, "rankings">) {
  const [showAll, setShowAll] = useState(false);
  const [expanded, setExpanded] = useState<string>();
  const shown = showAll ? rankings : rankings.slice(0, 8);
  const someKimi = rankings.some(row => row.client === "kimi");
  if (!rankings.length) return null;
  return <section id="overview-models" className="stats-box overview-block" aria-label="按来源与模型汇总">
    <header><h3>模型用量</h3><span>按 Token 总量排序 · 点按模型看分项</span></header>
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
          const textOnly = row.timed === 0 && row.content.timed > 0;
          const timing = textOnly ? row.content : row;
          const basis = timingBasis(row.client, textOnly);
          return <Fragment key={id}>
            <tr data-client={row.client}><th scope="row">
              <button type="button" className="model-disclosure" id={"model-" + index}
                aria-expanded={open} onClick={() => setExpanded(open ? undefined : id)}>
                {labelFor(row.model)}<span aria-hidden="true">{open ? "⌃" : "⌄"}</span>
              </button>
              <small className="table-source"><SourceIcon client={row.client} />{names[row.client]}</small>
            </th>
            <td>{fmt.format(row.records)}</td>
            <td><strong>{amount(row.total)}</strong>{row.total.n > 0 && row.total.n < row.records && <small>覆盖 {row.total.n} 条</small>}</td>
            <td className={row.cacheHit ? "hit-rate" : undefined}>{row.cacheHit ?? "—"}</td>
            <td>{row.cost ?? "—"}{row.priced < row.records && <small>{row.priced ? row.priced + "/" + row.records
              : row.model?.startsWith("requested-") ? "仅请求型号" : !row.model ? "缺型号" : "缺价或计量"}</small>}</td>
            <td>{row.firstCount ? <>{(Number(row.firstMs) / row.firstCount / 1000).toFixed(2)} s
              <small>计时 {fmt.format(row.firstCount)}/{fmt.format(row.records)}</small></> : <span title="没有可核对的逐次首字时间">—</span>}</td>
            <td title={timing.timed ? basis.note : undefined}>{speed(timing)}{timing.timed > 0 && " tok/s"}
              <small>{timing.timed ? "计时 " + fmt.format(timing.timed) + "/" + fmt.format(row.records)
                : row.skippedTiming ? "时长不足" : "缺生成计时"}</small></td>
            <td title={timing.timed ? basis.note : undefined}>{rate(timing.peak)}{timing.peak !== null && " tok/s"}
              {timing.timed > 0 && <small>{basis.label}</small>}</td>
            </tr>
            {open && <tr className="model-detail"><td colSpan={8}>
              <dl>{([["非缓存输入", row.input], ["缓存读取", row.cache], ["输出", row.output],
                ...(row.client === "kimi" ? [["缓存创建", row.fields[3]], ["缓存写入", row.fields[4]]]
                  : [["其中推理输出", row.fields[3]]])] as [string, Quantity][]).map(([label, value]) =>
                  <div key={label}><dt>{label}</dt><dd>{amount(value)}</dd></div>)}</dl>
              <p>{row.model && !row.model.endsWith("-family") && row.model !== labelFor(row.model) && <>型号 {row.model} · </>}
                首字计时 {fmt.format(row.firstCount)} 条 · {timingBasis(row.client, false).label} {fmt.format(row.timed)} 条 · 估价 {fmt.format(row.priced)} 条
                {row.priced > 0 && <> · 缓存节省 {formatUsd(row.savings)}</>}</p>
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
    <p>计时显示有效条数与总记录数。平均速度和峰值速度使用同一组计时。</p>
    <details className="model-notes">
      <summary>查看计时与费用说明</summary>
      {rankings.some(row => row.client === "codex") && <p><strong>Codex</strong> 优先使用响应计时。只有正文计时时，按消息自身的 Token 数和起止时间计算，排除推理和工具调用。仅统计持续至少 1 秒、线程和轮次匹配且型号唯一的正文。多次响应共用的正文计时只计入汇总。</p>}
      {rankings.some(row => row.client === "antigravity_app") && <p><strong>Antigravity App</strong> 逐条核对会话计时与步骤用量。生成不足 3 秒的短流保留首字与用量，不参与持续速度统计。</p>}
      {someKimi && <p><strong>Kimi Code</strong> 按流式输出时长估算，跳过不足 1 秒或短于首字等待的样本。</p>}
      <p>缓存命中率为缓存读取占全部输入的比例。参考费用按准确型号与单次输入长度估算。只有请求型号时不推断实际型号，缺少计量或单价时显示「—」。</p>
    </details>
  </section>;
}

export function StatsOverview(props: Props) {
  const { readings, filter, setFilter, errors } = props;
  const summary = useMemo(() => summarize(readings, errors, filter, props.prices), [readings, errors, filter, props.prices]);
  const { today, interval, ready, undated, combined, available } = summary;
  const textOnly = !combined.timed && combined.content.timed > 0;
  const timing = textOnly ? combined.content : combined;
  const denominator = textOnly ? summary.sources.codex.records : combined.records;
  const started = ready.length > 0;
  const valid = ready.filter(c => readings[c]!.snapshot.coverage.unique > 0).length;
  const included = summary.visible.filter(c => summary.sources[c].total.n).length;
  return <article id="stats-overview" aria-labelledby="overview-title">
    <header className="stats-meta"><h2 id="overview-title">{props.client ? names[props.client] : "用量概览"}</h2>
      {started && <div className="overview-filters">
        {!props.client && <select id="overview-client" aria-label="筛选来源" value={filter.client ?? ""}
          onChange={e => {
            const client = clients.find(c => e.target.value === c);
            setFilter({ ...filter, client, model: availableModel(filter.model, readings, errors, client) });
          }}>
          <option value="">所有来源</option>
          {available.map(c => <option key={c} value={c}>{names[c]}</option>)}
        </select>}
        <select id="overview-model" aria-label="筛选模型" value={filter.model ?? ""}
          onChange={e => setFilter({ ...filter, model: e.target.value || undefined })}>
          <option value="">所有模型</option>
          {Array.from(summary.models, ([key, model]) => <option key={key} value={key}>{labelFor(model)}</option>)}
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
    {!started ? <>
      <section className="stats-box overview-intro">
        <AppIcon />
        <div><h3>查看本机用量</h3>
          <p>概览读取全部历史，默认显示今日用量。可按日期、来源和模型筛选。</p>
          <p>点「读取全部来源」开始，或选择下方的单个来源。日志只在本机读取。</p></div>
      </section>
      <SourceList {...props} summary={summary} />
    </> : !interval ? <p role="alert" className="stats-status">请选择有效日期，开始日期不能晚于结束日期。</p>
      : <div id="overview-results" data-sources={ready.length}>
        <p className="stats-footnote">{!props.client && <>已检查 {ready.length} / {available.length} 个来源，{valid} 个有计量 · </>}读取日 {today} · UTC+8</p>
        <dl className="stats-box overview-metrics">
          <div><dt><Icon name="tokens" />{periods[filter.period]} Token 总量</dt><dd id="overview-output">{amount(combined.total)}</dd></div>
          <div><dt>非缓存输入</dt><dd id="overview-uncached">{amount(combined.input)}</dd></div>
          <div><dt>缓存读取</dt><dd id="overview-cache">{amount(combined.cache)}</dd></div>
          <div><dt>输出</dt><dd id="overview-generated">{amount(combined.output)}</dd></div>
        </dl>
        <dl className="stats-box overview-performance">
          <div><dt>{textOnly ? "Codex 正文速度" : "Token 生成速度"}</dt><dd id="overview-speed">{speed(timing)}{timing.timed > 0 && " tok/s"}</dd>
            <small>{timing.timed ? (summary.sources.kimi.timed ? "含估算 " : "计时 ") + fmt.format(timing.timed) + " / " + fmt.format(denominator) : "缺少有效计时"}</small></div>
          <div><dt>{textOnly ? "正文峰值" : "峰值速度"}</dt><dd>{rate(timing.peak)}{timing.peak !== null && " tok/s"}</dd>
            <small>{textOnly ? "不含推理与工具" : combined.skippedTiming ? "跳过短流 " + fmt.format(combined.skippedTiming) + " 条" : "按单次记录"}</small></div>
          <div><dt>参考费用</dt><dd id="overview-cost">{combined.priced ? formatUsd(combined.costSum) : "—"}</dd>
            <small>已估 {fmt.format(combined.priced)} / {fmt.format(combined.records)}</small></div>
          <div><dt>缓存节省</dt><dd>{combined.priced ? formatUsd(combined.savings) : "—"}</dd>
            <small>对比非缓存输入</small></div>
        </dl>
        {combined.content.timed > 0 && (!textOnly || combined.content.aggregateOnly > 0) && <div id="overview-content" className="stats-footnote">
          <strong>Codex 正文</strong>
          {!textOnly && <><span>均速 {speed(combined.content)} tok/s</span>
            <span>峰值 {rate(combined.content.peak)} tok/s</span></>}
          <span>计时 {fmt.format(combined.content.timed)} 条
            {combined.content.aggregateOnly > 0 && <>，其中 {fmt.format(combined.content.aggregateOnly)} 条仅计入汇总</>}</span>
        </div>}
        <div className="stats-footnote token-scope" role="status">{combined.records
          ? <>总量覆盖 {included} / {summary.visible.length} 个来源、{fmt.format(combined.total.n)} / {fmt.format(combined.records)} 条记录。
            {combined.writes > 0n && <span>总量另含缓存创建或写入 {tokenAmount(combined.writes)} Token。</span>}
            {combined.estimated && "含按分项计算的估算值。"}
            {combined.total.n !== combined.records && "计量不全的记录仅展示已知分项。"}
            <details><summary>统计口径</summary>
              <p>Codex 和通用响应的输入已含缓存读取，非缓存输入已扣除命中量。推理已计入输出。</p>
              <p>Antigravity 原生步骤按非缓存输入、缓存读取和输出相加。Kimi Code 另计一次已报告的缓存创建或写入。两项关系不明时不合计。</p>
            </details></>
          : <>所选范围没有可核对的记录。{filter.period !== "all" && <button id="overview-show-all"
            type="button" onClick={() => setFilter({ ...filter, period: "all" })}>查看全部历史</button>}</>}</div>
        <Ranking rankings={summary.rankings} />
        {!props.client && summary.visible.length > 0 && <SourceList {...props} summary={summary} />}
        {undated > 0 && <p className="stats-footnote">{fmt.format(undated)} 条记录日期不明确，仅计入全部历史，不绘入趋势。</p>}
        <HourlyTrend summary={summary} />
        <Trend summary={summary} key={interval.start + "/" + interval.end} />
        <Fragment key={[interval.start, interval.end, filter.client, filter.model].join(":")}>
          <ErrorSummary summary={summary} />
          <RequestEvents prices={props.prices} readings={readings} ready={ready} filter={filter} interval={interval} />
        </Fragment>
      </div>}
    <p className="stats-footnote"><Icon name="lock" />只在本次窗口中保留统计，退出后清除。{started
      ? "概览按各来源最近一次成功的全量读取汇总，横线表示无可用计量。"
      : "启动与切换来源不会读取日志，未开启后台采集。"}</p>
    <TokenHint />
  </article>;
}
