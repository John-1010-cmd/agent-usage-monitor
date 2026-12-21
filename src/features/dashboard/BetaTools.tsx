import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import type { Tool } from "../../lib/monitor";
import type { BetaStatus } from "../../lib/beta-ipc";
import { Icon, Sidebar, type Navigation } from "./Workspace";
import { createHistoryImport, createRehearsal, prepareAction, type HistoryImportController, type MaintenanceController,
  type MaintenanceRequest, type RehearsalSession } from "./beta-tools";
import { HistoryImport } from "./HistoryImport";
export { HistoryImport };
import { names } from "./monitor-format";
import { PreviewCard } from "./PreviewScreen";
import { PricingDraft } from "./PricingDraft";
import { draftDocument, sources, type PricingDraft as Draft } from "./pricing-draft";

const limits: Record<Tool, string> = {
  kimi: "仅合成步骤计量。模型归属不明确时保留未知。",
  codex: "仅合成响应计量。累计回退和重放需单独核对。",
  claude: "仅离线回放，本页没有可选样例。",
  antigravity_app: "独立响应样例。无实时测速，不计算 AI Credits。",
  antigravity_ide: "独立响应样例。缺失的输入与缓存保留未知。",
};

const failures = {
  expired: "演练已过期。请重新预览后再确认。",
  cancelled: "已取消演练，所有中间结果已清空。",
  error: "无法获取全部所选样例。请重新选择来源或检查应用版本。",
};

export function Rehearsal({ session }: { session: RehearsalSession }) {
  const { phase, selected, items, completed, expiresAt } = useSyncExternalStore(session.subscribe, session.getState, session.getState);
  useEffect(() => {
    if (expiresAt === null) return;
    const timeout = setTimeout(session.expire, Math.max(0, expiresAt - Date.now()));
    return () => clearTimeout(timeout);
  }, [expiresAt, session]);
  const reviewed = items.slice(0, completed);
  const known = reviewed.reduce((sum, item) => sum + BigInt(item.summary.knownTokens ?? "0"), 0n);
  const records = reviewed.reduce((sum, item) => sum + BigInt(item.summary.ready), 0n);
  const incomplete = reviewed.reduce((sum, item) => sum + BigInt(item.summary.incomplete), 0n);
  const current = items[completed];
  return <section id="beta-import" data-phase={phase} aria-labelledby="beta-import-title">
    <h2 id="beta-import-title">首次使用 · 合成导入演练</h2>
    <p>仅在内存中核对内置样例，不读取个人日志，不写入账本。关闭此页会清空演练结果。</p>
    {phase === "select" && <>
      <fieldset>
        <legend>选择一个或多个来源</legend>
        <div className="beta-options">
          {sources.map(source => <label key={source}>
            <input type="checkbox" id={"beta-pick-" + source} disabled={source === "claude"}
              checked={source !== "claude" && selected.includes(source)} onChange={() => session.toggle(source)} />
            <span><b>{names[source]}</b><small>{limits[source]}</small></span>
          </label>)}
        </div>
      </fieldset>
      <aside>
        <b>个人来源未授权 · 真实版本待验证</b>
        <p>勾选只决定展示哪些样例。个人文件、归档、历史导入和持续跟读均未开放。不会修改客户端、代理或登录配置。</p>
        <p>真实采集需要另行核对客户端版本、可读取的文件、访问期限和可用计量字段。当前没有授予任何访问权限。</p>
      </aside>
      <div className="beta-actions">
        <button id="beta-preview" disabled={!selected.length} onClick={() => void session.preview()}>预览所选样例</button>
        <small role="status">已选 {selected.length} 个来源</small>
      </div>
    </>}
    {phase === "loading" && <p role="status">正在读取内置样例…</p>}
    {(phase === "preview" || phase === "confirm") && <>
      <p role="status">{phase === "preview" ? "核对每个来源的计量和缺口" : "确认在内存中逐项演练"}</p>
      <div className="beta-options">
        {items.map(({ source, summary }) => <PreviewCard key={source} source={source} data={summary} />)}
      </div>
      <p>预览生成后 5 分钟内有效。重复项已合并，待核对和未覆盖项不计入演练结果。演练不会增加本机用量。</p>
      <div className="beta-actions">
        {phase === "preview"
          ? <button id="beta-review" onClick={session.review}>下一步，核对范围</button>
          : <button id="beta-confirm" onClick={session.confirm}>确认内存演练</button>}
        <button onClick={session.edit}>重新选择来源</button>
      </div>
    </>}
    {phase === "running" && current && <>
      <progress aria-label="演练进度" max={items.length} value={completed} />
      <p role="status">已核对 {completed} / {items.length} 个来源 · 下一项 {names[current.source]}</p>
      <PreviewCard source={current.source} data={current.summary} />
      <button id="beta-next" onClick={session.next}>核对这一项并继续</button>
    </>}
    {phase === "done" && <section id="beta-result" role="status">
      <h3>演练完成</h3>
      <p>{reviewed.map(item => names[item.source]).join("、")}</p>
      <p>{records.toString()} 笔 · {records ? "已知 " + known.toLocaleString("en-US") + " Token" : "暂无可计量"}
        {" · "}{incomplete.toString()} 笔有缺项</p>
      <p>仅汇总所选样例，未写入账本。费用和速度未参与演练。</p>
    </section>}
    {(phase === "expired" || phase === "cancelled" || phase === "error") &&
      <p role={phase === "error" ? "alert" : "status"}>{failures[phase]}</p>}
    {phase !== "select" && <div className="beta-actions">
      {phase === "done" || phase === "expired" || phase === "cancelled" || phase === "error"
        ? <button id="beta-restart" onClick={session.edit}>返回来源选择</button>
        : <button id="beta-cancel" onClick={session.cancel}>取消演练</button>}
    </div>}
  </section>;
}

const actions = {
  savePrices: ["保存价目", "保存将替换完整价目。请先核对草稿中的全部规则。", "未开放价目文件写入"],
  backfill: ["历史补价", "仅处理所选来源可估价且尚未冻结的历史。缺价保留未知。", "未接入补价预览与写入"],
  backup: ["备份账本", "备份可能包含用量和模型信息，需另行选择受保护的保存位置。", "未开放备份位置选择"],
  restore: ["恢复备份", "校验备份并生成独立副本。切换前须保留当前账本。", "未接入备份选择与完整性校验"],
  rebuild: ["重建 Codex", "需要已授权的完整历史和有效备份。先生成候选副本。", "来源未授权，无法核对重建范围"],
  rollback: ["回退账本", "切换到先前的已核验副本。后续用量可能不在目标副本中。", "没有接入可回退副本"],
  login: ["登录时启动", "系统登录后启动应用。此项不会授权采集。", "未接入系统登录项，实际状态未知"],
} as const;
const isolated = {
  savePrices: "替换隔离价目配置。已估价历史保持原金额。仅接受四来源和不含路径的模型标识。",
  backfill: "仅为所选合成来源补齐可估价记录。核对本页笔数和新增金额，已冻结的金额不变。",
  backup: "创建本次隔离账本和价格的备份，旧备份保留在隔离目录。",
  restore: "恢复最近手动备份并切换账本和价格。当前账本另行保留。",
  rebuild: "重建合成 Codex 历史并切换副本，保留其他来源和旧账本。",
  rollback: "切换至上次操作前的备份和价格。目标中可能缺少之后的用量。",
  login: "仅保存隔离演示偏好，不创建或更改系统登录项。",
};

type Prepared = NonNullable<Awaited<ReturnType<typeof prepareAction>>>;
type MaintenanceProps = {
  draft: Draft;
  controller?: MaintenanceController;
  onBusy?: (busy: boolean) => void;
  connected?: BetaStatus;
};
export function Maintenance({ draft, controller = {}, onBusy, connected }: MaintenanceProps) {
  const [source, setSource] = useState<Tool>("kimi");
  const preference = connected?.loginPreference;
  const [login, setLogin] = useState(preference === "enable");
  useEffect(() => { setLogin(preference === "enable"); }, [preference, connected?.generation]);
  const [busy, setBusy] = useState(false);
  const [plan, setPlan] = useState<{ task: MaintenanceRequest; handle: Prepared }>();
  const [message, setMessage] = useState("");
  const [uncertain, setUncertain] = useState(false);
  useEffect(() => {
    if (!plan) return;
    const timeout = plan.handle.expiresAt === undefined ? undefined : setTimeout(() => {
      setMessage("操作预览已过期，请重新核对。");
      setPlan(undefined);
    }, Math.max(0, plan.handle.expiresAt - Date.now()));
    return () => { clearTimeout(timeout); void plan.handle.cancel?.(); };
  }, [plan, connected?.generation]);
  const price = draftDocument(draft);
  const requests: MaintenanceRequest[] = [
    { kind: "savePrices", document: price.ok ? price.json : "" },
    { kind: "backfill", source }, { kind: "backup" }, { kind: "restore" },
    { kind: "rebuild", source: "codex" }, { kind: "rollback" }, { kind: "login", enabled: login },
  ];
  function pending(value: boolean) { setBusy(value); onBusy?.(value); }
  async function prepare(task: MaintenanceRequest) {
    if (busy || plan) return;
    setMessage("正在核对操作范围…");
    pending(true);
    const handle = await prepareAction(controller, task);
    pending(false);
    setMessage(handle ? "" : "无法准备操作。请检查权限与可用性。");
    if (handle) setPlan({ task, handle });
  }
  async function confirm() {
    if (!plan || busy) return;
    setPlan(undefined);
    pending(true);
    setMessage("正在执行已确认的操作…");
    const result = await plan.handle.confirm();
    pending(false);
    setUncertain(result === "uncertain");
    setMessage(actions[plan.task.kind][0] + " · " + {
      completed: "操作完成", cancelled: "已取消", expired: "已过期，请重新核对", failed: "无法确认结果，请重新核对",
      uncertain: "回执未确认，已阻止重复提交。请核对隔离账本。",
    }[result] + (plan.handle.result ? " · " + plan.handle.result : ""));
  }
  return <section id="beta-maintenance" aria-labelledby="beta-care-title">
    <h2 id="beta-care-title">账本维护与启动设置</h2>
    <p>{connected ? "仅维护隔离演示数据。切换账本后，预览和跟读均需重新授权。登录偏好仅作模拟。"
      : "灰色操作当前不可用。修改选择只调整待核对的范围，不更改系统设置。"}</p>
    {message && <p id="beta-action-status" role="status">{message}</p>}
    {plan && <aside id="beta-plan" role="group" aria-label="确认维护范围">
      <b>{actions[plan.task.kind][0]}</b>
      <p>{connected ? isolated[plan.task.kind] : actions[plan.task.kind][1]}</p>
      {plan.handle.summary && <p>{plan.handle.summary}</p>}
      {plan.handle.expiresAt !== undefined && <p>确认有效至 {new Date(plan.handle.expiresAt).toLocaleString("zh-CN")}</p>}
      {"source" in plan.task && <p>{names[plan.task.source]}</p>}
      {plan.task.kind === "login" && <p>{plan.task.enabled ? "启用" : "停用"}</p>}
      {plan.task.kind === "savePrices" && <pre>{plan.task.document}</pre>}
      <div className="beta-actions">
        <button id="beta-confirm-action" disabled={plan.task.kind === "savePrices" && (!price.ok || price.json !== plan.task.document)}
          onClick={() => void confirm()}>确认执行</button>
        <button id="beta-cancel-action" onClick={() => setPlan(undefined)}>取消</button>
      </div>
    </aside>}
    <div className="beta-options">{requests.map(task => {
      const { kind } = task;
      const [label, description, unavailable] = actions[kind];
      const reason = !controller[kind] ? unavailable
        : kind === "login" && preference === null ? "无法读取隔离偏好，请先检查设置"
        : kind === "savePrices" && !price.ok ? "请先修正价目草稿" : "";
      return <section key={kind}>
        <h3>{label}</h3>
        <p>{connected ? isolated[kind] : description}</p>
        {kind === "backfill" && <label>补价来源 <select id="beta-backfill-source" disabled={busy || !!plan} value={source}
          onChange={event => setSource(event.target.value as Tool)}>
          {sources.filter(key => !connected || key !== "claude").map(key => <option key={key} value={key}>{names[key]}</option>)}
        </select></label>}
        {kind === "login" && preference && <p id="beta-login-preference">
          {{ unchanged: "尚未保存登录偏好", enable: "已保存启用意向", disable: "已保存停用意向" }[preference]}
        </p>}
        {kind === "login" && <label>目标状态 <select id="beta-login" value={login ? "on" : "off"} disabled={busy || !!plan || !!reason}
          onChange={event => setLogin(event.target.value === "on")}>
          <option value="off">停用</option><option value="on">启用</option>
        </select></label>}
        <button id={"beta-action-" + kind} disabled={!!reason || busy || !!plan || uncertain} aria-describedby={"beta-reason-" + kind}
          onClick={() => void prepare(task)}>核对{label}</button>
        <small id={"beta-reason-" + kind}>{reason || "核对后仍需单独确认"}</small>
      </section>;
    })}</div>
  </section>;
}

function ImportTools() {
  const [session] = useState(() => createRehearsal());
  useEffect(() => session.cancel, [session]);
  return <Rehearsal session={session} />;
}

export function BetaTools({ draft, setDraft, controller, history, connected, onBusy, navigation }: MaintenanceProps & {
  navigation?: Navigation;
  setDraft?: (value: Draft) => void;
  history?: HistoryImportController;
}) {
  const [panel, setPanel] = useState<"import" | "history" | "maintenance">();
  const closeButton = useRef<HTMLButtonElement>(null);
  useEffect(() => { if (panel) closeButton.current?.focus?.({ preventScroll: true }); }, [panel]);
  const session = useMemo(() => createHistoryImport(history), [history]);
  const { phase } = useSyncExternalStore(session.subscribe, session.getState, session.getState);
  useEffect(() => session.cancel, [session]);
  const [busy, setBusy] = useState(false);
  const locked = busy || ["authorizing", "reading", "submitting", "cancelling", "verifying", "uncertain"].includes(phase);
  useEffect(() => { onBusy?.(locked); }, [locked, onBusy]);
  function open(next?: typeof panel) {
    if (locked) return;
    if (navigation) window.scrollTo?.({ top: 0 });
    if (panel === next) return;
    if (panel === "history") session.cancel();
    setPanel(next);
  }
  function close() {
    if (locked) return;
    const trigger = document.getElementById?.("beta-open-" + panel);
    open();
    if (navigation?.hidden) document.querySelector<HTMLButtonElement>(".mac-toggle")?.focus();
    else trigger?.focus?.();
  }
  useEffect(() => {
    if (!panel || locked) return;
    function onKey(event: KeyboardEvent) {
      if (event.key === "Escape" && !event.defaultPrevented && !event.isComposing
        && (event.target as HTMLElement)?.tagName !== "SELECT") {
        event.preventDefault();
        close();
      }
    }
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [panel, locked, session, navigation?.hidden]);
  const actions = <>
      <button id="beta-open-import" aria-expanded={panel === "import"} disabled={locked}
        onClick={() => open("import")}>首次使用与导入<Icon name="guide" /></button>
      <button id="beta-open-history" aria-expanded={panel === "history"} disabled={locked}
        onClick={() => open("history")}>{connected ? "隔离历史导入" : "正式历史导入"}<Icon name="history" /></button>
      <button id="beta-open-maintenance" aria-expanded={panel === "maintenance"} disabled={locked}
        onClick={() => open("maintenance")}>维护与设置<Icon name="settings" /></button>
  </>;
  return <section className={navigation ? "beta-tools mac-tools" : "beta-tools"} aria-label="本机 Beta 操作" data-panel={panel}>
    {navigation
      ? <Sidebar navigation={{...navigation, locked: locked || navigation.locked}} home={() => open()} selected={!panel}>{actions}</Sidebar>
      : <div className="beta-actions">{actions}</div>}
    {panel && <button id="beta-close" ref={closeButton} disabled={locked} title="关闭面板 (Esc)" onClick={close}><Icon name="close" />关闭面板</button>}
    {panel === "import" && <ImportTools />}
    {panel === "history" && <HistoryImport session={session} connected={connected} />}
    {panel === "maintenance" && <>
      {!setDraft ? <p>保存前请在看板顶部的「价目」中核对草稿。</p>
        : <details><summary>编辑合成价目草稿</summary>
          <PricingDraft expanded draft={draft} setDraft={setDraft} />
        </details>}
      <Maintenance draft={draft} controller={controller} onBusy={setBusy} connected={connected} />
    </>}
  </section>;
}
