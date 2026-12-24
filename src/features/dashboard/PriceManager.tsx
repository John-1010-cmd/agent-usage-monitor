import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { clients } from "../../lib/local-stats";
import { names } from "./monitor-format";
import { modelName } from "./token-metrics";
import type { Readings } from "./stats-summary";
import { changePrice, defaultPrices, exactModel, overrideFor, parseRate, priceFor, priceModels, rateText,
  type PriceBook, type PriceScope, type Rates } from "./reference-prices";
import { localPrices, samePrices, type PriceFailure, type SavedPrices } from "./price-storage";
import { Icon } from "./Workspace";
import "./reference-prices.css";

type Action = "load" | "save" | "remove";
type Status = "ready" | "loading" | "saving" | "removing" | PriceFailure;

// The enclosing LocalStats owns the book across dialog and source switches.
// A write never silently replaces the active editor or retries on failure.
export function usePriceStorage() {
  const [prices, setPrices] = useState(defaultPrices);
  const [saved, setSaved] = useState<SavedPrices>({ prices: defaultPrices, revision: null });
  const [status, setStatus] = useState<Status>("loading");
  const flight = useRef(false);
  const pending = status === "loading" || status === "saving" || status === "removing";
  async function perform(action: Action) {
    if (flight.current || (action !== "load" && status !== "ready")) return;
    flight.current = true;
    setStatus(action === "load" ? "loading" : action === "save" ? "saving" : "removing");
    const result = await localPrices(action === "load" ? { action }
      : action === "save" ? { action, prices, revision: saved.revision } : { action, revision: saved.revision });
    if (result.status === "ok") {
      setSaved({ prices: result.prices, revision: result.revision });
      if (action === "load") setPrices(result.prices);
      setStatus("ready");
    } else {
      setStatus(result.status);
    }
    flight.current = false;
  }
  useEffect(() => { void perform("load"); }, []);
  return { prices, setPrices, saved, status, pending, perform };
}

type Store = ReturnType<typeof usePriceStorage>;
type Props = Store & {
  readings?: Readings; busy?: boolean;
};
const columns = [
  ["input", "非缓存输入"], ["cache", "缓存读取"], ["write", "缓存写入"], ["output", "输出"],
] as const;

function modelGroups(readings: Readings, prices: PriceBook) {
  const groups = new Map<string, string[]>();
  const seen = new Set<string>();
  function add(model: string | null, label: string) {
    if (!exactModel(model) || seen.has(model)) return;
    seen.add(model);
    const list = groups.get(label) ?? [];
    list.push(model);
    groups.set(label, list);
  }
  for (const client of clients) {
    for (const b of readings[client]?.snapshot.history?.breakdown ?? []) add(b.model, "本次读取");
  }
  for (const key of prices.keys()) {
    if (!key.startsWith("antigravity_ide/")) add(key.slice(key.indexOf("/") + 1), "已调整");
  }
  for (const model of priceModels) {
    add(model, model.startsWith("gemini-") ? "Gemini" : model.startsWith("claude-") ? "Claude"
      : model.startsWith("kimi-") ? "Kimi" : "GPT 与 Codex");
  }
  return groups;
}

const messages = {
  loading: "正在载入本机价格…", saving: "正在保存…", removing: "正在移除…",
  invalid: "价格格式无效，未采用。本次可临时调价。", unavailable: "无法访问本机价格。本次可临时调价。",
  conflict: "本机价格已变化，未覆盖。请重新载入。",
};
const verbs = { load: "重新载入", save: "保存", remove: "移除" };

function StorageBar({ store, edited }: { store: Store; edited: boolean }) {
  const { saved, status, pending, prices, perform } = store;
  const [choice, setChoice] = useState<{ action: Action; book: PriceBook }>();
  const confirm = choice?.book === prices ? choice.action : undefined;
  const setConfirm = (action?: Action) => setChoice(action ? { action, book: prices } : undefined);
  const changed = !samePrices(saved.prices, prices);
  const count = saved.prices.size;
  const text = status !== "ready" ? messages[status] : edited ? "先应用单价，再保存到本机。"
    : prices.size > 256 ? "最多可保存 256 条规则。"
    : changed ? "本机已存 " + count + " 条 · 窗口有未保存更改"
    : count ? "本机已保存 " + count + " 条规则" : "未保存自定义价格";
  const summary = confirm === "remove" ? "移除本机全部 " + count + " 条价格规则？本窗口保留当前价格，下次启动恢复内置价格。"
    : confirm === "save" ? "将窗口的 " + prices.size + " 条规则" + (count ? "替换本机全部 " + count + " 条规则" : "保存到本机")
      + "？只保存来源、型号、单价和停用设置，下次启动自动载入。"
    : "重新载入本机价格？将替换本窗口全部未保存的价格更改。";
  return <div className="rate-line" id="price-storage" data-status={status} data-count={count}>
    <span role="status" id="price-storage-note">{confirm ? summary : text}</span>
    {confirm ? <>
      <button type="button" id="price-cancel" onClick={() => setConfirm(undefined)}>取消</button>
      <button type="button" id="price-confirm" aria-describedby="price-storage-note" onClick={() => {
        setConfirm(undefined);
        void perform(confirm);
      }}>确认{verbs[confirm]}</button>
    </> : status === "ready" ? <>
      {count > 0 && <button type="button" id="price-remove" disabled={edited}
        onClick={() => setConfirm("remove")}>移除本机价格</button>}
      <button type="button" id="price-persist" disabled={edited || !changed || !prices.size || prices.size > 256}
        onClick={() => setConfirm("save")}>保存到本机</button>
    </> : !pending && <button type="button" id="price-reload" disabled={edited}
      onClick={() => setConfirm("load")}>重新载入</button>}
  </div>;
}

function Editor({ store, scope, model }: { store: Store; scope: PriceScope; model: string }) {
  const { prices, setPrices } = store;
  const rule = overrideFor(prices, scope, model);
  const price = priceFor(prices, scope, model);
  const disabled = rule === null || (rule === undefined && overrideFor(prices, "all", model) === null);
  const status = disabled ? "已停用估价" : !price ? "未定价"
    : price.origin === "powertools" ? "Powertools 参考价 · 仅 Antigravity App"
    : price.origin === "openai" ? "OpenAI API 标准参考价"
    : scope === "all" || rule === undefined ? "通用自定义价" : "来源自定义价";
  const [draft, setDraft] = useState<Partial<Record<keyof Rates, string>>>({});
  const [notice, setNotice] = useState("");
  const text = (key: keyof Rates) => draft[key] ?? rateText(price?.base[key] ?? null);
  const invalid = (key: keyof Rates) => parseRate(text(key)) === null
    && (key !== "write" || text(key).trim() !== "");
  const error = columns.find(([key]) => invalid(key));
  const edited = Object.keys(draft).length > 0;

  function apply(value: Rates | null | undefined) {
    setPrices(changePrice(prices, scope, model, value));
    setDraft({});
    setNotice(value === undefined ? "已移除此范围的覆盖规则。" : value === null ? "已停用此范围的估价。" : "已应用单价，当前统计已更新。");
  }
  return <>
    <div className="rate-preview stats-box">
      <div className="rate-line"><strong>{modelName(model)}</strong><span>{status}</span></div>
      {price && <table aria-label="生效单价，每百万 Token 美元">
        <thead><tr><th scope="col">档位</th>{columns.map(([key, label]) => <th key={key} scope="col">{label}</th>)}</tr></thead>
        <tbody>{[price.base, price.long].map((tier, i) => tier && <tr key={i}>
          <th scope="row">{i ? "长上下文" : "标准"}</th>
          {columns.map(([key]) => <td key={key}>{rateText(tier[key]) || "—"}</td>)}
        </tr>)}</tbody>
      </table>}
      {(price?.long || (price?.origin === "openai" && price.base.write !== null)) && <p>
        {price.long && "单次输入超过 272,000 Token 时按长上下文计价。"}
        {price.origin === "openai" && price.base.write !== null && "缓存写入按 30 分钟档计价。"}
      </p>}
      {model === "codex-auto-review" && <p>自动审核是任务标记。仅在确认其费率时填写。</p>}
    </div>
    <form onSubmit={event => {
      event.preventDefault();
      if (!error && edited) apply({ input: parseRate(text("input"))!, cache: parseRate(text("cache"))!,
        write: parseRate(text("write")), output: parseRate(text("output"))! });
    }}>
      <fieldset>
        <legend>自定义单价</legend>
        <div className="rate-grid">{columns.map(([key, label]) =>
          <label key={key}>{label}
            <input id={"price-" + key} type="text" inputMode="decimal" autoComplete="off" spellCheck={false}
              maxLength={64} value={text(key)} placeholder={key === "write" ? "选填" : "待填写"}
              aria-invalid={edited && invalid(key)} aria-describedby={edited && invalid(key) ? "price-error" : "price-rule"}
              onChange={e => { setDraft({ ...draft, [key]: e.target.value }); setNotice(""); }} />
          </label>)}</div>
      </fieldset>
      <p id="price-rule">自定义价适用所有长度。写入价留空时跳过有写入的请求，填 0 表示免费。</p>
      {edited && error && <p role="alert" id="price-error">{error[1]}请填写非负数字，最多 12 位整数、6 位小数。</p>}
      {notice && <p role="status">{notice}</p>}
      <div className="rate-actions">
        <button type="button" id="price-reset" disabled={rule === undefined && !edited} onClick={() => {
          if (edited) { setDraft({}); setNotice(""); } else apply(undefined);
        }}>{edited || rule === undefined ? "放弃编辑" : "恢复默认"}</button>
        <button type="button" id="price-disable" disabled={rule === null} onClick={() => apply(null)}>停用估价</button>
        <button type="submit" id="price-save" disabled={!!error || !edited}>应用单价</button>
      </div>
    </form>
    <StorageBar key={String(edited)} store={store} edited={edited} />
  </>;
}

export function PriceManager({ readings = {}, busy = false, ...store }: Props) {
  const { prices, pending } = store;
  const dialog = useRef<HTMLDialogElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const [scope, setScope] = useState<PriceScope>("all");
  const [selected, setSelected] = useState<string>();
  const [opened, setOpened] = useState(false);
  const groups = opened ? modelGroups(readings, prices) : new Map<string, string[]>();
  const model = selected ?? "gpt-6.3-astra";
  if (selected && !Array.from(groups.values()).some(values => values.includes(selected))) groups.set("上次选择", [selected]);
  // Show the complete modal only after React has committed its form and
  // the model picker. Unmount on close to discard any unapplied draft.
  useLayoutEffect(() => {
    if (opened && !dialog.current?.open) dialog.current?.showModal?.();
  }, [opened]);
  return <>
    <button type="button" id="price-manager-open" className="mac-toggle" ref={trigger}
      title="管理价格" aria-label="管理价格" aria-haspopup="dialog" aria-controls="price-manager"
      disabled={busy || pending} onClick={() => setOpened(true)}>
      <Icon name="priceTag" />
    </button>
    {opened && <dialog id="price-manager" ref={dialog} aria-labelledby="price-title"
      onClose={() => { setOpened(false); trigger.current?.focus({ preventScroll: true }); }}>
      <div className="rate-line">
        <h2 id="price-title">模型价格</h2>
        <button type="button" id="price-done" onClick={() => dialog.current?.close()}>完成</button>
      </div>
      <p>美元 / 百万 Token。应用单价后立即重算，确认保存到本机后下次启动自动载入。</p>
      <fieldset disabled={pending} aria-busy={pending} aria-label="模型价格设置">
        <div className="rate-selectors">
          <label>适用范围
            <select id="price-scope" value={scope} onChange={e => setScope(e.target.value as PriceScope)}>
              <option value="all">所有来源</option>
              {clients.map(client => <option key={client} value={client}>{names[client]}</option>)}
            </select>
          </label>
          <label>模型与档位
            <select id="price-model" value={model} onChange={e => setSelected(e.target.value)}>
              {Array.from(groups, ([group, models]) => <optgroup key={group} label={group}>
                {models.map(m => <option key={m} value={m}>{modelName(m)}</option>)}
              </optgroup>)}
            </select>
          </label>
        </div>
        <p>单一来源的设置优先。仅按准确型号匹配，未识别的模型不估价。</p>
        <Editor key={scope + "/" + model + "/" + store.saved.revision} store={store} scope={scope} model={model} />
      </fieldset>
    </dialog>}
  </>;
}
