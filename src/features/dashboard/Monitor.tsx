import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import type { Collection, Tool } from "../../lib/monitor";
import { clock, isAntigravity } from "./monitor-format";
import { createMonitor } from "./monitor-state";
import { HistoryTable } from "./HistoryTable";
import { Overview } from "./Overview";
import { Trend } from "./Trend";
import { PriceStatus, Progress, ScopeNotice } from "./Progress";
import { LivePanel, Recent, useLive } from "./LivePanel";
import { Filters } from "./Filters";
import { DashboardScreen } from "./DashboardScreen";
import { createDashboard, type Dashboard } from "./dashboard-state";
import { SourceGuide } from "./SourceGuide";
import { BetaTools } from "./BetaTools";
import { ConnectedTools } from "./ConnectedTools";
import { initialDraft } from "./pricing-draft";
import { Icon, useSidebar } from "./Workspace";
import "./source-guide.css";

const intervals = [0, 5, 10, 30, 60];
const pollKey = "alpha.history.seconds";
function savedInterval() {
  try {
    const value = window.localStorage.getItem(pollKey);
    if (value && intervals.includes(Number(value))) return Number(value);
  } catch { /* Storage may be unavailable in a restricted WebView. */ }
  return 30;
}

export function Monitor({ initial }: { initial: Collection }) {
  const [demo, setDemo] = useState<Dashboard>();
  const sidebar = useSidebar(!demo);
  const toolbar = useRef<HTMLElement>(null);
  const filters = useRef<HTMLDivElement>(null);
  const [monitor] = useState(() => createMonitor(initial));
  const { scope, history, models, loading, frozen, newer, error, collection } = useSyncExternalStore(monitor.subscribe, monitor.getState);
  const expired = error === "snapshot_expired";
  const [visible, setVisible] = useState(!document.hidden);
  useEffect(() => {
    const update = () => setVisible(!document.hidden);
    document.addEventListener("visibilitychange", update);
    return () => document.removeEventListener("visibilitychange", update);
  }, []);
  const [guideSource, setGuideSource] = useState<Tool | null>(null);
  // Both sample screens replace the dashboard subtree. Keep edits here, in
  // memory only, so a round trip or failed collection poll cannot discard them.
  const [draft, setDraft] = useState(initialDraft);
  const [locked, setLocked] = useState(false);
  // Losing the status channel must never resume a previously paused live view.
  const [lastPaused, setLastPaused] = useState(initial.paused ?? false);
  const paused = collection ? collection.paused === true : lastPaused;
  useEffect(() => setLastPaused(paused), [paused]);
  const selectedTool = scope.model?.source ?? scope.source;
  const showLive = visible && !demo && !paused && !isAntigravity(selectedTool) && collection?.enabled !== false
    && (scope.range.kind !== "custom" || scope.range.end === null);
  const live = useLive(scope, showLive);
  useEffect(() => {
    if (visible && !demo) return monitor.start();
  }, [monitor, visible, demo]);
  useEffect(() => {
    if (!visible || demo || frozen) return;
    let previous = window.scrollY || 0;
    function reading() {
      const down = window.scrollY > previous;
      previous = window.scrollY;
      if (!down || !toolbar.current || !filters.current) return;
      // Small offsets while the filters are still visible aren't history
      // reading. The toolbar sticks on wide windows but scrolls on compact ones.
      const top = Math.max(0, toolbar.current.getBoundingClientRect().bottom);
      if (filters.current.getBoundingClientRect().bottom <= top) monitor.freeze();
    }
    document.addEventListener("scroll", reading);
    return () => document.removeEventListener("scroll", reading);
  }, [monitor, visible, demo, frozen]);
  const [poll, setPoll] = useState(savedInterval);
  useEffect(() => {
    if (!visible || demo || !poll || frozen) return;
    const timer = setInterval(monitor.poll, poll * 1000);
    return () => clearInterval(timer);
  }, [visible, demo, poll, frozen, monitor]);
  function openDemo(preview: boolean) {
    if (locked) return;
    const dashboard = createDashboard();
    if (preview) void dashboard.openPreview();
    else void dashboard.selectMode("sample");
    setDemo(dashboard);
  }
  if (demo) return <DashboardScreen dashboard={demo} onReturn={() => { demo.cancel(); setDemo(undefined); }} />;

  const navigation = {
    hidden: sidebar.hidden, monitor: true, locked,
    sample: () => openDemo(false), preview: () => openDemo(true),
    progress: <Progress collection={collection} zone={scope.zone} />,
  };
  return <main id="alpha-dashboard" className="mac-window">
    <a className="skip-link" href="#alpha-content">跳到主要内容</a>
    <header ref={toolbar} className="alpha-line mac-toolbar">
      {sidebar.toggle}
      <div className="mac-title"><h1>用量看板</h1>
        {history && <small title="数据时间">{clock(scope.zone)(history.snapshot.asOfMs)}</small>}
      </div>
      <PriceStatus prices={collection?.prices} paused={paused} draft={draft} setDraft={setDraft} connected={initial.beta} />
      <label className="mac-poll">历史轮询 <select id="alpha-poll" value={poll} onChange={e => {
        setPoll(Number(e.target.value));
        try { window.localStorage.setItem(pollKey, e.target.value); } catch { /* Keep the session preference. */ }
      }}>{intervals.map(s => <option key={s} value={s}>{s ? `${s} 秒` : "关闭"}</option>)}</select></label>
      <button id="alpha-freeze" aria-pressed={frozen} disabled={!history || frozen} onClick={monitor.freeze}><Icon name="freeze" />{frozen ? "已冻结" : "冻结历史"}</button>
      <button id="alpha-refresh" title="刷新历史至最新" onClick={monitor.refresh}><Icon name="refresh" />刷新</button>
    </header>
    {sidebar.hidden && <small className="mac-context">Beta · 合成采集{paused && " · 已暂停"}</small>}
    {initial.beta === true && initial.enabled
      ? <ConnectedTools monitor={monitor} draft={draft} available={collection?.beta === true && collection.enabled}
          navigation={navigation} onLock={setLocked} />
      : <BetaTools draft={draft} navigation={navigation} />}
    <div ref={filters} id="alpha-content" tabIndex={-1}>
      <Filters scope={scope} models={models ?? []} onChange={monitor.filter} />
    </div>
    <div className="alpha-line alpha-controls">
      <ScopeNotice collection={collection} source={selectedTool} />
      {newer && !expired && <strong role="status" id="alpha-new">有新提交，刷新查看</strong>}
      {expired && <strong role="alert" id="alpha-expired">快照已过期，请刷新至最新</strong>}
    </div>
    {loading && !history && <p role="status">正在读取历史快照…</p>}
    {error && error !== "snapshot_expired" && <p className="alpha-warning" role="alert">
      {error === "invalid_request" ? "查询条件无效，请检查时区和起止时间。" : error === "incompatible_schema"
        ? "账本格式与当前版本不兼容。" : "暂时无法读取账本，请刷新重试。"}
      {history && "仍显示上一次读取的快照。"}
    </p>}
    {history && <Overview history={history} />}
    {showLive && <LivePanel scope={scope} result={live} />}
    {history && <Trend history={history} />}
    {history && <HistoryTable data={history} disabled={loading || expired} navigate={monitor.navigate}>
      {showLive && <Recent scope={scope} result={live} />}
    </HistoryTable>}
    <SourceGuide collection={collection} zone={scope.zone} selected={guideSource} onSelect={setGuideSource}
      initialSource={selectedTool ?? "kimi"} onPreview={() => openDemo(true)} />
  </main>;
}
