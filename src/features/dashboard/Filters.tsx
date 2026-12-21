import { useState } from "react";
import type { Model, Range, Scope, Tool } from "../../lib/monitor";
import { modelName, names } from "./monitor-format";

const presets: Record<string, [string, Range]> = {
  today: ["今日", { kind: "today" }], last24h: ["过去 24 小时", { kind: "last24h" }],
  days7: ["近 7 天", { kind: "days", days: 7 }], days14: ["近 14 天", { kind: "days", days: 14 }],
  days30: ["近 30 天", { kind: "days", days: 30 }],
};

export function Filters({ scope, models, onChange }: {
  scope: Scope; models: Model[]; onChange: (scope: Scope) => void;
}) {
  const { model, range } = scope;
  const [custom, setCustom] = useState(range.kind === "custom");
  const [start, setStart] = useState(range.kind === "custom" ? range.start : "");
  const [end, setEnd] = useState(range.kind === "custom" ? range.end ?? "" : "");
  const [now, setNow] = useState(!end);
  const choices = model && !models.some(m => m.source === model.source && m.name === model.name)
    ? [...models, model] : models;
  const selected = choices.findIndex(m => m.source === model?.source && m.name === model.name);
  const period = range.kind === "days" ? `days${range.days}` : range.kind;
  return <div className="alpha-filters" role="group" aria-label="筛选用量">
    <label>时间范围<select id="alpha-range" value={custom ? "custom" : period} onChange={e => {
      setCustom(e.target.value === "custom");
      const preset = presets[e.target.value];
      if (preset) onChange({ ...scope, range: preset[1], model: null });
    }}>
      {Object.entries(presets).map(([key, [label]]) => <option key={key} value={key}>{label}</option>)}
      <option value="custom">自定义</option>
    </select></label>
    <label>时区<select id="alpha-zone" title={scope.zone} value={scope.zone} onChange={e => onChange({ ...scope, zone: e.target.value, model: null })}>
      <option value="Asia/Shanghai">上海时间</option>
      <option value="America/New_York">纽约时间</option>
      <option value="UTC">UTC</option>
    </select></label>
    <label>应用 / 来源<select id="alpha-source" value={scope.source ?? ""} onChange={e =>
      onChange({ ...scope, source: (e.target.value || null) as Tool | null, model: null })}>
      <option value="">全部来源</option>
      {Object.entries(names).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
    </select></label>
    <label>模型<select id="alpha-model" value={selected < 0 ? "" : selected} onChange={e =>
      onChange({ ...scope, model: e.target.value ? choices[Number(e.target.value)] ?? null : null })}>
      <option value="">全部模型</option>
      {choices.map((m, i) => <option key={i} value={i}>{names[m.source]} · {modelName(m.name)}</option>)}
    </select></label>
    {custom && <div className="alpha-line alpha-custom">
      <label>起点（含）<input type="datetime-local" id="alpha-start" value={start} onChange={e => setStart(e.target.value)} /></label>
      <label>终点（不含）<input type="datetime-local" id="alpha-end" value={end} disabled={now} onChange={e => setEnd(e.target.value)} /></label>
      <label><input type="checkbox" id="alpha-now" checked={now} onChange={e => setNow(e.target.checked)} />结束于现在</label>
      <button id="alpha-apply" disabled={!start || (!now && (!end || start >= end))} onClick={() =>
        onChange({ ...scope, range: { kind: "custom", start, end: now ? null : end }, model: null })}>应用范围</button>
      {!now && start && end && start >= end && <span role="alert">终点须晚于起点</span>}
    </div>}
  </div>;
}
