import { memo, useRef } from "react";
import type { Tool } from "../../lib/monitor";
import { names } from "./monitor-format";
import { draftDocument, priceBuckets, sources, type DraftRow, type PricingDraft as Draft } from "./pricing-draft";

export type DraftEditor = { draft: Draft; setDraft: (value: Draft) => void; connected?: boolean };

export const PricingDraft = memo(function PricingDraft({ expanded, draft, setDraft, connected }: DraftEditor & { expanded: boolean }) {
  const next = useRef((draft.rows.at(-1)?.id ?? -1) + 1);
  const output = useRef<HTMLTextAreaElement>(null);
  if (!expanded) return null;
  const result = draftDocument(draft);
  const available = connected ? sources.filter(key => key !== "claude") : sources;
  function field(key: string) {
    const invalid = !result.ok && result.field === key;
    return {
      id: "price-draft-" + key,
      "aria-invalid": invalid,
      "aria-describedby": invalid ? "price-draft-error" : undefined,
    };
  }
  function update(id: number, edit: Partial<DraftRow>) {
    setDraft({ ...draft, rows: draft.rows.map(row => row.id === id ? { ...row, ...edit } : row) });
  }
  function add() {
    const row: DraftRow = {
      id: next.current++, source: "kimi", model: "", mode: "rates", rates: ["", "", "", ""],
    };
    setDraft({ ...draft, rows: [...draft.rows, row] });
  }

  return <section id="price-draft" aria-labelledby="price-draft-title">
    <div className="alpha-line">
      <h2 id="price-draft-title">合成价目草稿</h2>
      <span className="draft-status">{connected ? "编辑时不自动保存" : "仅预览 · 未写入"}</span>
    </div>
    <p>从内置示例开始，不读取本地文件。查看样例或预览后草稿仍在，重新加载页面或退出应用后草稿清空。</p>
    {connected && <p>草稿独立于当前生效的价格。合成模型标识限 96 个字符，只接受英文字母、数字和 . @ + _ -，以字母或数字开头。</p>}
    <div className="draft-sources">
      <strong>来源倍率</strong>
      {available.map(source => <label key={source}>{names[source]}
        <input {...field("multiplier-" + source)} inputMode="decimal" autoComplete="off" placeholder="默认 1"
          value={draft.multipliers[source]} onChange={e =>
            setDraft({ ...draft, multipliers: { ...draft.multipliers, [source]: e.target.value } })} />
      </label>)}
    </div>
    <div className="alpha-line">
      <strong>模型单价</strong><small>美元 / 百万 Token</small>
    </div>
    {draft.rows.some(row => row.source === "antigravity_app" || row.source === "antigravity_ide") &&
      <p>Antigravity App 和 IDE 独立估价。这里的美元估价不代表订阅扣费或 AI Credits 消耗。</p>}
    <p>四项单价都要填写。单价全为 0 或倍率为 0 表示免费。停用估价会屏蔽内置价，移除行则只从草稿删去规则。</p>
    {draft.rows.map(({ id, source, model, mode, rates }, index) => {
      const prefix = id + "-";
      return <div key={id} className="draft-row" role="group" aria-label={"模型规则 " + (index + 1)}>
        <label>来源
          <select {...field(prefix + "source")} value={source} onChange={e => update(id, { source: e.target.value as Tool })}>
            {available.map(key => <option key={key} value={key}>{names[key]}</option>)}
          </select>
        </label>
        <label>模型名
          <input {...field(prefix + "model")} value={model} autoComplete="off" spellCheck={false}
            onChange={e => update(id, { model: e.target.value })} />
        </label>
        <label>规则
          <select {...field(prefix + "mode")} value={mode} onChange={e => update(id, { mode: e.target.value as DraftRow["mode"] })}>
            <option value="rates">自定义单价</option>
            <option value="delete">停用估价</option>
          </select>
        </label>
        {mode === "rates" ? priceBuckets.map(([key, label], i) => <label key={key}>{label}
          <input {...field(prefix + key)} value={rates[i]} inputMode="decimal" autoComplete="off"
            onChange={e => update(id, { rates: rates.map((v, j) => i === j ? e.target.value : v) })} />
        </label>) : <small className="draft-disabled">此模型不估价，费用保留未知。</small>}
        <button id={"price-draft-" + prefix + "remove"} aria-label={"移除第 " + (index + 1) + " 行"}
          onClick={() => setDraft({ ...draft, rows: draft.rows.filter(row => row.id !== id) })}>移除</button>
      </div>;
    })}
    <div className="alpha-line">
      <button id="price-draft-add" onClick={add}>添加模型</button>
      {result.ok && <small role="status">共 {draft.rows.length} 条规则 · 免费 {result.free} · 停用 {result.deleted}</small>}
    </div>
    {result.ok ? <>
      <div className="alpha-line draft-output">
        <label htmlFor="price-draft-json">配置预览</label>
        <small>包含草稿中的全部规则，替换配置前请核对原有条目。</small>
        <button onClick={() => output.current?.select()}>全选 JSON</button>
      </div>
      <textarea ref={output} id="price-draft-json" readOnly spellCheck={false} rows={7} value={result.json} />
    </> : <p id="price-draft-error" role="alert">{result.message}</p>}
  </section>;
});
