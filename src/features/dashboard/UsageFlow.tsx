import { useState } from "react";
import { clients, type Client } from "../../lib/local-stats";
import { names } from "./monitor-format";
import { modelKey, type Summary } from "./stats-summary";
import { modelName } from "./token-metrics";
import { tokenAmount } from "./TokenAmount";
import { formatUsd } from "./reference-prices";
import { SourceIcon } from "./SourceIcon";
import { Icon } from "./Workspace";

export type Metric = "tokens" | "cost";
export type FlowProps = {
  summary: Summary;
  selectModel: (key?: string) => void;
  selectSource?: (source?: Client) => void;
  selectedModel?: string;
  selectedSource?: Client;
};

const count = new Intl.NumberFormat("zh-CN");
const fraction = (value: bigint, total: bigint) => Number(value) / Number(total);
const share = (value: bigint, total: bigint) => {
  const pct = 100 * fraction(value, total);
  return pct < .05 ? "< 0.1%" : pct > 99.95 && value < total ? "> 99.9%" : pct.toFixed(1) + "%";
};

function node(key: string, title: string) {
  return { key, title, sum: 0n, parts: new Map<Client, bigint>() };
}

// Aggregate by *identifier*, including a distinct requested-only and unknown group.
// Bound the diagram independently of the complete model table below it.
function graph(rows: Summary["rankings"], metric: Metric) {
  const models = new Map<string, ReturnType<typeof node>>();
  const totals = new Map<Client, bigint>();
  let total = 0n;
  for (const row of rows) {
    const size = metric === "tokens" ? row.total.tokens : row.costSum;
    if (!size) continue;
    const key = modelKey(row.model);
    const model = models.get(key) ?? node(key, modelName(row.model));
    model.parts.set(row.client, size);
    model.sum += size;
    models.set(key, model);
    totals.set(row.client, (totals.get(row.client) ?? 0n) + size);
    total += size;
  }
  const sources = clients.filter(c => totals.has(c));
  const right = [...models.values()].sort((a, b) => Number(b.sum - a.sum));
  if (right.length > 5) {
    const other = node("", "其余 " + (right.length - 4) + " 个模型");
    for (const item of right.splice(4)) {
      other.sum += item.sum;
      for (const [c, size] of item.parts) other.parts.set(c, (other.parts.get(c) ?? 0n) + size);
    }
    right.push(other);
  }
  // Keep each model near its main contributor so independent paths don't cross.
  const position = (model: ReturnType<typeof node>) => sources.reduce((y, c, i) =>
    y + i * fraction(model.parts.get(c) ?? 0n, model.sum), 0);
  right.sort((a, b) => position(a) - position(b));
  return { total, sources, right, totals, modelCount: models.size };
}

type Link = { client: Client; from: number; to: number; size: bigint; lit: boolean };
function Wires({ links, total, rows }: { links: Link[]; total: bigint; rows: number }) {
  // One SVG unit in Y corresponds to one equally sized slot in either centered column.
  return <div className="flow-wires" aria-hidden="true">
    <svg viewBox={`0 0 100 ${rows}`} preserveAspectRatio="none">
      {links.map(({ client, from, to, size, lit }) => <path key={client + "/" + to} data-client={client}
        d={`M0,${from} C46,${from} 54,${to} 100,${to}`} vectorEffect="non-scaling-stroke"
        strokeWidth={1.25 + 2 * Math.sqrt(fraction(size, total))} data-lit={lit} />)}
    </svg>
  </div>;
}

type Hover = { model: string } | { source: Client };
export function UsageFlow({ summary, metric, selectModel, selectedModel, selectSource, selectedSource }:
  FlowProps & { metric: Metric }) {
  const [hover, setHover] = useState<Hover>();
  const { sources, right, totals, total, modelCount } = graph(summary.rankings, metric);
  const display = (n: bigint) => metric === "cost" ? formatUsd(n) : tokenAmount(n, true);
  const exact = (n: bigint) => metric === "cost" ? formatUsd(n) : count.format(n) + " Token";
  if (!total) return <p className="chart-empty">{metric === "cost"
    ? summary.combined.priced ? "已估价记录的参考费用为 $0.00" : "暂无可核对的价格"
    : "没有可分配的 Token"}</p>;

  const active = hover && "model" in hover && right.find(r => r.key === hover.model);
  const origin = hover && "source" in hover && sources.find(c => c === hover.source);
  const filterTargets = [selectSource && "来源", right.some(row => summary.modelOptions.has(row.key)) && "模型"]
    .filter(Boolean).join("或");
  const lit = (c: Client) => (!origin || origin === c) && (!active || active.parts.has(c));
  const highlight = (item: Hover) => ({
    onMouseEnter: () => setHover(item), onMouseLeave: () => setHover(undefined),
    onFocus: () => setHover(item), onBlur: () => setHover(undefined),
  });
  const rows = Math.max(sources.length, right.length);
  const middle = (i: number) => (rows - sources.length) / 2 + i + .5;
  const links = sources.map((client, i) => ({
    client, from: rows / 2, to: middle(i), size: totals.get(client)!, lit: lit(client),
  }));
  const branches: Link[] = [];
  right.forEach((model, i) => {
    for (const [client, size] of model.parts) branches.push({
      client, size, from: middle(sources.indexOf(client)), to: (rows - right.length) / 2 + i + .5,
      lit: lit(client) && (!active || active === model),
    });
  });
  const meter = (parts: Map<Client, bigint>) => <span className="flow-meter" aria-hidden="true">
    {sources.map(client => parts.has(client) &&
      <i key={client} data-client={client} style={{ width: 100 * fraction(parts.get(client)!, total) + "%" }} />)}
  </span>;
  const describe = (parts: Map<Client, bigint>) => sources.filter(c => parts.has(c))
    .map(c => names[c] + " " + exact(parts.get(c)!)).join(" · ");
  return <div id="usage-flow">
    <div className="flow-lanes">
      <div className="flow-stack flow-device">
        <div className="flow-heading">设备 <span>1</span></div>
        <div className="flow-slot">
          <div className="flow-node" title={exact(total)}>
            <strong><Icon name="desktop" />本机汇总</strong>
            <span className="flow-figures"><b>{metric === "tokens" ? tokenAmount(total) : formatUsd(total)}</b>
              <small>{count.format(metric === "cost" ? summary.combined.priced : summary.combined.total.n)} 条</small></span>
            {meter(totals)}
          </div>
        </div>
      </div>
      <Wires links={links} rows={rows} total={total} />
      <div className="flow-stack flow-sources">
        <div className="flow-heading">统计来源 <span>{sources.length}</span></div>
        {sources.map(c => {
          const size = totals.get(c)!;
          const label = names[c] + " · " + exact(size) + " · " + share(size, total);
          const content = <><strong><SourceIcon client={c} /><span>{names[c]}</span></strong>
            <span className="flow-figures"><b>{display(size)}</b><small>{share(size, total)}</small></span>
            {meter(new Map([[c, size]]))}</>;
          return <div className="flow-slot" key={c} data-client={c} data-lit={lit(c)}>
            {selectSource ? <button type="button" id={"flow-source-" + c} className="flow-node" {...highlight({ source: c })}
              title={label} aria-label={label} aria-pressed={selectedSource === c}
              onClick={() => selectSource(selectedSource === c ? undefined : c)}>{content}</button>
              : <div className="flow-node" tabIndex={0} aria-label={label} title={label} {...highlight({ source: c })}>{content}</div>}
          </div>;
        })}
      </div>
      <Wires links={branches} rows={rows} total={total} />
      <div className="flow-stack flow-models">
        <div className="flow-heading">模型 <span>{modelCount}</span></div>
        {right.map((row, index) => {
          const title = row.title + " · " + share(row.sum, total) + " · " + describe(row.parts);
          const first = row.parts.keys().next().value;
          const content = <><strong>{row.parts.size === 1 && first && <SourceIcon client={first} />}
            <span>{row.title}</span></strong>
            <span className="flow-figures"><b>{display(row.sum)}</b><small>{share(row.sum, total)}</small></span>
            {meter(row.parts)}</>;
          return <div key={row.key} className="flow-slot" data-client={first}
            data-lit={(!origin || row.parts.has(origin)) && (!active || active === row)}>
            {summary.modelOptions.has(row.key) ? <button type="button" className="flow-node" id={"flow-model-" + index} {...highlight({ model: row.key })}
              aria-label={title} title={title} aria-pressed={selectedModel === row.key}
              onClick={() => selectModel(selectedModel === row.key ? undefined : row.key)}>{content}</button>
              : <div className="flow-node" tabIndex={0} aria-label={title} title={title} {...highlight({ model: row.key })}>{content}</div>}
          </div>;
        })}
      </div>
    </div>
    <p className="flow-hint">{active ? active.title + " · " + describe(active.parts)
      : origin ? names[origin] + " · " + exact(totals.get(origin)!) + " · " + right.filter(r => r.parts.has(origin)).length + " 组流向"
      : <>{filterTargets ? <>点按{filterTargets}筛选，重复点按可取消。</> : "将指针移到模型上可查看用量。"}
        {modelCount > right.length && "其余模型可在下方查看。"}</>}</p>
  </div>;
}
