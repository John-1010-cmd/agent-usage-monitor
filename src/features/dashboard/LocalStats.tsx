import { useCallback, useEffect, useRef, useState } from "react";
import { cancelLocalSnapshot, clients, readLocalSnapshot, type Client } from "../../lib/local-stats";
import { names } from "./monitor-format";
import { compare, ScopeNote, StatsReport } from "./StatsReport";
import { StatsOverview, type DateFilter, type Readings } from "./StatsOverview";
import { availableModel } from "./stats-summary";
import { PriceManager, usePriceStorage } from "./PriceManager";
import { LocalSettings } from "./LocalSettings";
import { SourceIcon } from "./SourceIcon";
import { AppBrand, Icon, useSidebar } from "./Workspace";

const initialFilter: DateFilter = { period: "today", start: "", end: "" };
type Phase = "idle" | "reading" | "failed" | "cancelled" | "done" | "cleared";

function Welcome({ source }: { source: Client }) {
  return <section className="stats-welcome" aria-labelledby="stats-greeting">
    <SourceIcon client={source} />
    <h2 id="stats-greeting">{names[source]} 历史用量</h2>
    <p>读取全部历史，默认显示今日用量。可按日期和模型筛选。</p>
    <div className="stats-box stats-rules">
      <div><Icon name="archive" /><section><h3>读取范围</h3><p><ScopeNote source={source} /></p></section></div>
      <div><Icon name="records" /><section><h3>统计方式</h3><p>
        {source === "kimi" ? "相同步骤只统计一次。冲突记录单独列出，缓存字段分开显示。"
          : source === "codex" ? "按响应标识去重。继承记录和累计计数不会重复相加。"
          : "分别核对原生步骤与独立响应。归属不明的记录单独列出，不估算 AI Credits。"}
      </p></section></div>
      <div><Icon name="lock" /><section><h3>本机只读</h3>
        <p>点击读取后才访问所选来源。仅在内存中汇总，不保存对话或写入账本。</p></section></div>
    </div>
    <p className="stats-bound">可随时取消。超过 16 MiB 的单行将跳过并单独计数。</p>
  </section>;
}

export function LocalStats() {
  const [source, setSource] = useState<Client | "overview">("overview");
  const priceStore = usePriceStorage();
  const { prices } = priceStore;
  const priceWarning = !priceStore.pending && priceStore.status !== "ready";
  const [auto, setAuto] = useState(false);
  const [menuVisible, setMenuVisible] = useState(true);
  const [histories, setHistories] = useState<Readings>({});
  const [failed, setFailed] = useState<Client[]>([]);
  const [filter, setFilter] = useState<DateFilter>(initialFilter);
  const [sourceModel, setSourceModel] = useState<string>();
  const [phase, setPhase] = useState<Phase>("idle");
  const [progress, setProgress] = useState("");
  const sidebar = useSidebar();
  const active = useRef<number>();
  const sequence = useRef(0);
  const busy = phase === "reading";
  const home = source === "overview";
  const current = home ? undefined : histories[source];
  const hasResults = Object.keys(histories).length > 0;
  const cancel = useCallback(() => {
    const id = active.current;
    if (id == null) return;
    active.current = undefined;
    void cancelLocalSnapshot(id);
    setAuto(false);
    setPhase("cancelled");
  }, []);
  useEffect(() => {
    function onVisibility() { if (document.hidden) cancel(); }
    function onEscape(event: KeyboardEvent) {
      if (event.key === "Escape" && !event.defaultPrevented && !event.isComposing && active.current != null) {
        event.preventDefault();
        cancel();
      }
    }
    document.addEventListener("visibilitychange", onVisibility);
    document.addEventListener("keydown", onEscape);
    window.addEventListener("pagehide", cancel);
    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
      document.removeEventListener("keydown", onEscape);
      window.removeEventListener("pagehide", cancel);
      cancel();
    };
  }, [cancel]);

  // A user opt-in lasts only for the foreground overview. No hidden or
  // background ingestion, no concurrent batches, no persistence.
  useEffect(() => {
    if (!auto || busy || !home || !hasResults) return;
    const timer = setInterval(() => {
      if (!document.hidden && document.hasFocus() && !document.querySelector("dialog[open]")) void read();
    }, 60_000);
    return () => clearInterval(timer);
  }, [auto, busy, home, hasResults, histories]);

  async function read() {
    if (active.current != null || document.hidden) return;
    setPhase("reading");
    // Keep the old overview intact until the whole pass finishes. Cancelling
    // any client also invalidates the remaining queue and every staged result.
    const batch: Readings = {};
    const errors: Client[] = [];
    const queue: readonly Client[] = home ? clients : [source];
    for (const [index, client] of queue.entries()) {
      const id = ++sequence.current;
      active.current = id;
      setProgress((home ? (index + 1) + " / " + queue.length + " · " : "") + names[client]);
      const snapshot = await readLocalSnapshot(id, client);
      if (active.current !== id) return;
      if (document.hidden) { cancel(); return; }
      if (!snapshot) { errors.push(client); continue; }
      batch[client] = { snapshot, limit: "all", change: compare(histories[client], snapshot) };
    }
    active.current = undefined;
    const next = { ...histories, ...batch };
    const nextFailed = [...failed.filter(client => !queue.includes(client)), ...errors];
    setHistories(next);
    setFailed(nextFailed);
    // A previously selected model can disappear after a refresh, including
    // when the only matching source failed. Never leave an invisible filter.
    setFilter(old => old.model && !availableModel(old.model, next, nextFailed, old.client)
      ? { ...old, model: undefined } : old);
    if (!home) setSourceModel(old => availableModel(old, next, [], source));
    if (errors.length) setAuto(false);
    setPhase(errors.length ? "failed" : "done");
  }
  function select(client: Client | "overview") {
    if (busy) return;
    if (source !== client) setSourceModel(client === "overview" ? undefined
      : availableModel(home ? filter.model : sourceModel, histories, [], client));
    setSource(client);
    setPhase("idle");
    window.scrollTo?.({ top: 0 });
  }
  const report = current && <StatsReport reading={current} />;
  const notice = busy ? "正在读取 " + progress + " 全部历史…"
    : phase === "cancelled" ? "已取消读取。" : phase === "cleared" ? "已清空所有来源的窗口统计。"
      : phase === "failed" && !home ? "未能读取统计，请在窗口可见时重试。"
      : !home && current && failed.includes(source) ? "上次读取失败。" : "";
  return <main id="local-stats" className="mac-window">
    <a className="skip-link" href="#stats-content">跳到主要内容</a>
    <header className="mac-toolbar">
      {sidebar.toggle}
      <div className="mac-title"><h1>本机统计</h1></div>
      <select id="stats-client" value={source} aria-label="选择来源" disabled={busy}
        onChange={event => select(event.target.value as Client | "overview")}>
        <option value="overview">用量概览</option>
        {clients.map(client => <option key={client} value={client}>{names[client]}</option>)}
      </select>
      <div className="stats-tools" role="group" aria-label="管理">
        <PriceManager {...priceStore} readings={histories} busy={busy} />
        <LocalSettings prices={prices} hideCost={priceStore.status === "loading" || priceWarning}
          auto={auto} setAuto={setAuto} busy={busy} histories={histories} failed={failed}
          menuVisible={menuVisible} setMenuVisible={setMenuVisible} />
      </div>
      {(hasResults || failed.length > 0) && <button id="stats-clear" type="button" disabled={busy} title="清空所有来源在窗口中的统计"
        onClick={() => {
          setAuto(false);
          setHistories({}); setFailed([]);
          setFilter(initialFilter);
          setSourceModel(undefined);
          setPhase("cleared");
        }}>清空结果</button>}
      {busy ? <button id="stats-cancel" type="button" onClick={cancel} aria-keyshortcuts="Escape">取消读取</button>
        : <button id="stats-read" type="button" onClick={() => void read()}>
          <Icon name={current || home ? "refresh" : "preview"} />{home ? "读取全部来源" : current ? "重新读取" : "读取全部历史"}
        </button>}
    </header>
    <aside id="mac-sidebar" className="mac-sidebar" aria-label="侧边栏" hidden={sidebar.hidden}>
      <AppBrand />
      <nav aria-label="用量统计">
        <button type="button" disabled={busy} id="stats-home" aria-current={home ? "page" : undefined}
          onClick={() => select("overview")}><Icon name="overview" />用量概览</button>
        <div className="mac-caption">统计来源</div>
        {clients.map(client => <button key={client} type="button" disabled={busy} id={"stats-" + client} data-source={client}
          aria-current={source === client ? "page" : undefined} onClick={() => select(client)}>
          <SourceIcon client={client} /><span lang="en">{names[client]}</span>
          {histories[client] && !failed.includes(client) && <span className="stats-saved" aria-label="已读取"><Icon name="check" /></span>}
        </button>)}
      </nav>
      <footer><Icon name={auto && home && hasResults ? "refresh" : "lock"} />{auto && home && hasResults ? "概览前台每分钟刷新" : "仅在前台读取"}</footer>
    </aside>
    <div id="stats-content" tabIndex={-1}>
      {priceWarning && <p className="stats-status" id="price-warning" role="alert">
        {priceStore.status === "conflict" ? "本机价格已在其他窗口更改。" : "未能核对本机价格。"}
        费用按本窗口的参考价计算，可在「管理价格」中重新载入。
      </p>}
      {priceStore.status === "loading" && hasResults && <p className="stats-status" role="status">正在载入本机价格，参考费用稍后更新。</p>}
      {notice && <p className="stats-status" role={phase === "failed" ? "alert" : "status"}>
        {busy && <progress aria-label="读取进度" />}{notice}{current && "下方保留上次结果。"}</p>}
      <span className="stats-reader" role="status">{phase === "done" && (home ? "全部来源已检查。"
        : current && names[source] + " 读取完成，共 " + current.snapshot.coverage.read + " 份文件。")}</span>
      {home ? <StatsOverview prices={prices} readings={histories} busy={busy} errors={failed} filter={filter} setFilter={setFilter}
        open={select} />
        : !current ? <Welcome source={source} />
        : !current.snapshot.coverage.unique ? report
        : <>
          <StatsOverview prices={prices} key={source} client={source} readings={{ [source]: current }} busy={busy} errors={[]}
            filter={{ ...filter, client: source, model: sourceModel }} open={() => select("overview")}
            setFilter={({ period, start, end, model }) => {
              setSourceModel(model);
              setFilter(old => ({ ...old, period, start, end }));
            }} />
          <details key={"history-" + source} id="stats-history-details" className="stats-details">
            <summary>全部历史读取与核对详情 <span>{current.snapshot.coverage.read} 份文件</span></summary>
            {report}
          </details>
        </>}
    </div>
  </main>;
}
