import { useState } from "react";
import { unresolvedRows, type Client, type Day, type LocalSnapshot, type Measure } from "../../lib/local-stats";
import { names } from "./monitor-format";
import { tokenAmount, TokenHint } from "./TokenAmount";
import { Icon } from "./Workspace";
import { speed } from "./stats-summary";

const format = new Intl.NumberFormat("zh-CN");
const amount = (value?: Measure) => value?.sum == null ? "—" : format.format(BigInt(value.sum));
const clock = new Intl.DateTimeFormat("zh-CN", { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23", timeZone: "Asia/Shanghai" });
export type Reading = { snapshot: LocalSnapshot; limit: "all"; change?: string };

export function compare(previous: Reading | undefined, next: LocalSnapshot) {
  if (!previous?.snapshot.history || !next.history || previous.snapshot.source !== next.source) return;
  const before = previous.snapshot;
  if (Boolean(before.history?.nativeKeys) !== Boolean(next.history?.nativeKeys)) return;
  const last = before.fields[2]?.sum;
  const output = next.fields[2]?.sum;
  const sign = (v: bigint) => (v > 0n ? "+" : "") + format.format(v);
  const files = sign(BigInt(next.coverage.read - before.coverage.read));
  const diff = last != null && output != null ? "，输出 " + sign(BigInt(output) - BigInt(last)) + " tokens" : "";
  return "与上次全量读取相比，文件 " + files + " 份" + diff + "。读取范围可能变化，差值仅供对照。";
}

export function ScopeNote({ source }: { source: Client }) {
  return <>{source === "codex" ? "检查当前和归档的主会话、子代理与分叉会话。"
    : source === "kimi" ? "检查主代理和子代理的全部日志，跨文件去重。"
    : "读取 App 对话日志，按会话核对本地数据库中的用量和生成计时。"}</>;
}

const oneDay = 86_400_000;
function OutputChart({ days, output }: { days: Day[]; output: Measure }) {
  const [page, setPage] = useState(0);
  const last = Date.parse(days[days.length - 1]!.date);
  // Anchor every week to the same endpoint so going back and forward is reversible,
  // including weeks with only one sample and gaps of many months.
  const weeks = [...new Set(days.map(d => Math.floor((last - Date.parse(d.date)) / (oneDay * 7))))].reverse();
  const index = Math.min(page, weeks.length - 1);
  const start = last - ((weeks[index] ?? 0) * 7 + 6) * oneDay;
  const week = Array.from({ length: 7 }, (_, index) => new Date(start + index * oneDay).toISOString().slice(0, 10));
  const totals = new Map(days.map(day => [day.date, day.output]));
  const peak = Math.max(1, ...week.map(date => Number(totals.get(date)?.sum ?? 0)));
  const undated = output.n - days.reduce((sum, item) => sum + item.output.n, 0);
  const short = (date: string) => date.slice(5).replace("-", "/");
  return <section className="stats-box stats-chart" aria-labelledby="stats-trend">
    <header><div><h3 id="stats-trend">每日输出</h3>
      <p aria-live="polite">{week[0]} 至 {week[6]} · UTC+8</p></div>
      <div className="stats-pages" role="group" aria-label="切换有记录的日期">
        {weeks.length > 1 && <select id="stats-week" aria-label="选择七天区间" value={index}
          onChange={event => setPage(Number(event.target.value))}>
          {weeks.map((week, i) => <option key={week} value={i}>截至 {new Date(last - week * 7 * oneDay).toISOString().slice(0, 10)}</option>)}
        </select>}
        <button type="button" aria-label="上一组日期" id="stats-earlier" disabled={index + 1 >= weeks.length} onClick={() => setPage(index + 1)}><Icon name="back" /></button>
        <button type="button" aria-label="下一组日期" id="stats-later" disabled={index === 0} onClick={() => setPage(index - 1)}><Icon name="back" /></button>
      </div>
    </header>
    <ol aria-label="七天逐日输出 tokens">{week.map(date => {
      const m = totals.get(date);
      const value = m?.sum;
      const exact = date + " · " + (m ? amount(m) + " tokens · " + m.n + " 条" : "无可用记录");
      return <li key={date} aria-label={exact} title={exact}>
        <div className="stats-plot" aria-hidden="true">
          <span>{value && value.length > 6 ? new Intl.NumberFormat("zh-CN", { notation: "compact" }).format(BigInt(value)) : amount(m)}</span>
          {value && <i style={{ height: (Number(value) / peak * 76) + "%" }} data-zero={value === "0"} />}
        </div>
        <time dateTime={date}>{short(date)}</time>
      </li>;
    })}</ol>
    <p>图中仅显示可核对日期的输出，横线表示缺少记录。{undated > 0 && <>{format.format(undated)} 条输出日期不明确，未绘入图表。</>}</p>
    <details className="stats-daily"><summary>所选 7 天明细</summary>
      <dl className="stats-pairs">{week.map(date => {
        const m = totals.get(date);
        return <div key={date}><dt>{date}</dt><dd>{m ? format.format(m.n) + " 条 · " + amount(m) + " tokens" : "—"}</dd></div>;
      })}</dl>
    </details>
  </section>;
}

function Usage({ snapshot }: { snapshot: LocalSnapshot }) {
  const { coverage: c, fields, days, source, history } = snapshot;
  const kimi = source === "kimi";
  const nativeSteps = source === "antigravity_app" && !!history?.nativeKeys;
  const content = history?.breakdown.reduce((a, b) => ({
    timedOutput: a.timedOutput + BigInt(b.content?.tokens ?? 0), ms: a.ms + BigInt(b.content?.ms ?? 0),
    timed: a.timed + (b.content?.timed ?? 0),
  }), { timedOutput: 0n, ms: 0n, timed: 0 });
  const time = history?.breakdown.reduce((a, b) => ({
    timedOutput: a.timedOutput + BigInt(b.timedOutput ?? 0), ms: a.ms + BigInt(b.generationMs ?? 0),
    timed: a.timed + b.timed,
  }), { timedOutput: 0n, ms: 0n, timed: 0 });
  const labels = kimi ? ["其他输入", "缓存读取", "输出", "缓存创建", "缓存写入"]
    : nativeSteps ? ["记录的输入", "缓存读取", "输出", "推理输出", "总量"]
    : ["输入", "其中缓存输入", "输出", "其中推理输出", "总量"];
  return <>
    <dl className="stats-box stats-metrics">
      <div><dt><Icon name="tokens" />输出 Token</dt><dd>{tokenAmount(fields[2]?.sum == null ? null : BigInt(fields[2].sum))}</dd></div>
      <div><dt><Icon name="records" />{kimi || nativeSteps ? "去重步骤" : "去重响应"}</dt><dd>{c.unique ? format.format(c.unique) : "—"}</dd></div>
      <div><dt><Icon name="archive" />读入文件</dt><dd>{format.format(c.read)}<small> / {format.format(c.candidates)} 份</small></dd></div>
    </dl>
    {time && time.timed > 0 && <p className="stats-footnote"><Icon name="speed" />历史速度 {speed(time)} tok/s · 覆盖 {format.format(time.timed)} 条。
      {kimi ? "按日志流式时长估算。" : "按对应输出与生成时长汇总。"}</p>}
    {content && content.timed > 0 && <p className="stats-footnote"><Icon name="speed" />正文生成速度 {speed(content)} tok/s ·
      覆盖 {format.format(content.timed)} 条。不含推理与工具调用。</p>}
    {days.length > 0 && <OutputChart key={snapshot.asOfMs} days={days} output={fields[2]!} />}
    {c.unique === 0 ? <div className="stats-box stats-notice"><h3>暂时没有可汇总的用量</h3>
      <p>{c.primary ? "计量记录缺少标识或字段冲突。请展开读取详情查看。"
        : "当前文件未识别到独立计量记录，无法推断实际用量。"}</p></div>
      : <section className="stats-box stats-fields" aria-label="计量字段">
        <table><thead><tr><th scope="col">计量字段</th><th scope="col">记录数</th><th scope="col">Token</th></tr></thead>
          <tbody>{labels.map((label, i) => <tr key={label}><th scope="row">{label}</th>
            <td>{format.format(fields[i]!.n)}</td><td>{amount(fields[i])}</td></tr>)}</tbody>
        </table>
        <p>{kimi ? "按步骤去重。各项单独统计，缓存创建与写入的关系待核对。"
          : nativeSteps ? "原生字段按会话与步骤去重。原记录未提供总量，概览按输入、缓存读取和输出三项之和估算。"
          : "按响应去重。输入包含缓存输入，输出包含推理输出，累计计数不参与求和。"}
          {source === "antigravity_app" && "无法据此折算 AI Credits。"}
          {days.length === 0 && "缺少可核对的输出日期，暂时无法绘制趋势。"}横线表示未知。</p>
      </section>}
  </>;
}

function Structure({ snapshot }: { snapshot: LocalSnapshot }) {
  const c = snapshot.coverage;
  const usage = snapshot.history?.withUsage ?? c.primary;
  return <section className="stats-box stats-notice">
    <h3>{usage ? "发现候选计量字段" : "未发现可用的计量字段"}</h3>
    <p>{usage ? "字段含义或响应归属仍需核对。" : "当前记录中未找到可识别的用量信息。"}无法推算用量或 AI Credits。</p>
    <dl className="stats-pairs">
      <div><dt>完整记录</dt><dd>{format.format(c.lines)}</dd></div>
      <div><dt>含用量</dt><dd>{format.format(usage)}</dd></div>
      <div><dt>带响应标识</dt><dd>{format.format(c.responseRows)}</dd></div>
      <div><dt>带模型</dt><dd>{format.format(c.modelRows)}</dd></div>
      <div><dt>角色标记</dt><dd>{format.format(c.roleRows)}</dd></div>
      <div><dt>来源待核对</dt><dd>{format.format(c.unknownSource)}</dd></div>
    </dl>
  </section>;
}

export function StatsReport({ reading }: { reading: Reading }) {
  const { snapshot, change } = reading;
  const { coverage: c, source, history, days } = snapshot;
  if (!history) return <p role="alert">未能核对完整历史，请重新读取。</p>;
  const app = source === "antigravity_app";
  const structure = app && !c.unique;
  const { oversizeLines: oversize, agentFiles: agents, forkFiles: forks } = history;
  const reasons: [string, number][] = [
    ["为空或归属不明的文件", c.held], ["超过大小或行数限制", c.tooLarge],
    ["读取失败或文件有变化", c.changed], ["客户端标记不符", c.mismatch], ["未检查的文件", c.skipped],
    ["目录不存在", c.missing], ["访问或格式异常", c.problems], ["超过 16 MiB 的行", oversize],
    ["无法解析的行", c.invalid - oversize], ["未完成的尾行", c.partial], ["计量归属待核对的行", unresolvedRows(snapshot)],
    ["未知来源的行", c.unknownSource],
  ];
  const gaps = c.read < c.candidates || c.conflicts > 0 || c.unkeyed > 0 || reasons.some(([, n]) => n > 0);
  const info: [string, number][] = [
    ["已检查文件", history.scanned], ["含计量字段的行", history.withUsage],
  ];
  if (!app) info.push(["子代理文件", agents], ["子代理独立记录", history.agentKeys],
    ["继承重放行", history.inherited]);
  if (source === "codex") info.push(["读入归档文件", history.archiveFiles],
    ["分叉会话文件", forks], ["分叉独立记录", history.forkKeys]);
  if (app) info.push(["原生步骤", history.nativeKeys], ["带模型的行", c.modelRows], ["带响应标识的行", c.responseRows]);
  if (c.read) info.push(["主计量记录", c.primary], ["重复记录", c.repeated],
    ["冲突或字段不完整", c.conflicts], ["缺少标识", c.unkeyed], ["辅助计量", c.secondary], ["累计计数", c.counters]);
  const noData = c.mismatch ? "日志中的客户端标记与所选来源不符。已排除这些文件。"
    : c.problems ? "无法完整访问日志，请检查来源或文件权限。"
    : !c.candidates ? "没有找到符合条件的历史文件。请确认客户端已在默认位置生成日志。"
    : "日志为空、发生变化或无法确认归属。请查看读取详情。";
  return <article id="stats-result" data-client={source} data-files={c.read} data-scope="all" aria-label={names[source] + " 统计结果"}>
    <header className="stats-meta">
      <h2>{names[source]}</h2>
      <p>{clock.format(snapshot.asOfMs)} · UTC+8 · 全量读取
        {source === "codex" && " · 当前与归档"}
        {source === "kimi" && " · 主代理与子代理"}</p>
    </header>
    <div id="stats-coverage" className="stats-coverage">
      <span>{days.length > 0 ? <>输出覆盖 {days[0]!.date}{days.length > 1 && <> 至 {days.at(-1)!.date}</>} · 共 {format.format(days.length)} 天</>
        : <>已检查 {format.format(history.scanned)} 份文件</>}</span>
      {gaps && <strong><Icon name="preview" />部分记录未计入</strong>}
      {!app && <span>子代理 {format.format(agents)} 份 · 独立计入 {format.format(history.agentKeys)} 条
        {source === "codex" && "　分叉会话 " + format.format(forks) + " 份 · 独立计入 " + format.format(history.forkKeys) + " 条"}
        {history.inherited > 0 && "　继承重放 " + format.format(history.inherited) + " 行未重复计入"}</span>}
    </div>
    {change && <p>{change}</p>}
    {c.read === 0 ? <section className="stats-box stats-notice"><h3>没有读入文件</h3><p>{noData}</p></section>
      : structure ? <Structure snapshot={snapshot} /> : <Usage key={source} snapshot={snapshot} />}
    <details className="stats-box stats-details" key={snapshot.asOfMs} open={!c.read || undefined}>
      <summary>读取详情 <span>{c.read} / {c.candidates} 份文件 · {format.format(c.lines)} 行</span></summary>
      <dl className="stats-pairs">{[...reasons.filter(([, n]) => n > 0), ...info].map(([k, n]) =>
        <div key={k}><dt>{k}</dt><dd>{format.format(n)}</dd></div>)}
        <div><dt>已扫描字节</dt><dd>{format.format(BigInt(history.bytes))}</dd></div>
      </dl>
      <p><ScopeNote source={source} />仅处理完整行，超过 16 MiB 的单行单独计数。</p>
    </details>
    <p className="stats-footnote"><Icon name="lock" />仅在窗口内保留匿名统计。实际费用以服务商账单为准。</p>
    <TokenHint />
  </article>;
}
