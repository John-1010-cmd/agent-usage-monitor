import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createBetaBridge, type BetaStatus, type Control } from "../../lib/beta-ipc";
import type { createMonitor } from "./monitor-state";
import type { PricingDraft } from "./pricing-draft";
import { names } from "./monitor-format";
import { BetaTools } from "./BetaTools";
import type { Navigation } from "./Workspace";

type Props = {
  navigation: Navigation;
  monitor: ReturnType<typeof createMonitor>;
  draft: PricingDraft;
  available: boolean;
  onLock: (value: boolean) => void;
};

export function ConnectedTools({ monitor, draft, available, onLock, navigation }: Props) {
  const [status, setStatus] = useState<BetaStatus>();
  const [offline, setOffline] = useState(false);
  const [busy, setBusy] = useState(false);
  const controlling = useRef(false);
  const [message, setMessage] = useState("");
  const [locked, setLocked] = useState(false);
  const generation = useRef(0);
  const refresh = useRef<() => void>(() => {});
  const [bridge] = useState(() => createBetaBridge(() => {
    const collection = monitor.getState().collection;
    return collection?.enabled === true && collection.beta === true;
  }, switched => {
    if (switched) setOffline(true);
    refresh.current();
    monitor.refresh();
  }));
  const query = useCallback(async (action?: Control) => {
    const request = ++generation.current;
    if (action) { controlling.current = true; setBusy(true); }
    try {
      const reply = await (action ? bridge.control(action) : bridge.status());
      if (generation.current !== request) return;
      setStatus(reply);
      setOffline(false);
      if (action) {
        setMessage({ pause: "已暂停采集", resume: "已恢复采集", refresh: "已请求补扫", stop: "已停止所选来源跟读" }[action.action]);
        monitor.refresh();
      }
    } catch {
      if (request === generation.current) {
        setOffline(true);
        setMessage("无法核对隔离服务状态，请重读状态。");
      }
    } finally {
      if (action) { controlling.current = false; setBusy(false); }
    }
  }, [bridge, monitor]);
  useEffect(() => {
    refresh.current = () => { void query(); };
    if (!available) return;
    void query();
    // A follow grant can expire without any new ledger row.
    const timer = setInterval(() => {
      if (!document.hidden && !controlling.current) void query();
    }, 15_000);
    return () => { generation.current++; clearInterval(timer); };
  }, [query, available]);
  useEffect(() => { onLock(locked || busy); }, [busy, locked, onLock]);
  // Retain the in-flight plan across ordinary status polls and pause changes.
  const capabilities = status && JSON.stringify(status.clients);
  const controller = useMemo(() => status ? bridge.history(status) : undefined, [bridge, status?.generation, capabilities]);
  const blocked = !available || offline;
  return <section id="beta-connected" className="beta-tools" aria-label="隔离合成操作">
    <div className="collection-strip">
      <div>
        <p id="beta-control-status" role="status">{blocked ? "状态未知" : status
          ? (status.paused ? "暂停中" : "运行中") + " · 已授权跟读 " + status.following.length + " 个来源"
          : "正在核对隔离服务…"}{message && " · " + message}</p>
        <small>仅合成数据，个人来源未授权。跟读 5 分钟，暂停不延期。</small>
      </div>
      {blocked && <div className="beta-actions" role="alert">
        <span>当前无法确认服务状态。请先重新读取。</span>
        <button disabled={!available || busy} onClick={() => void query()}>重读状态</button>
      </div>}
      {status && <div className="beta-actions" aria-label="合成采集控制">
        <button id="beta-pause" disabled={blocked || busy || locked || status.paused}
          onClick={() => void query({ action: "pause" })}>暂停采集</button>
        <button id="beta-resume" disabled={blocked || busy || locked || !status.paused}
          onClick={() => void query({ action: "resume" })}>恢复采集</button>
        <button id="beta-refresh" disabled={blocked || busy || locked || status.paused}
          onClick={() => void query({ action: "refresh" })}>立即补扫</button>
        {status.following.map(source => <button key={source} id={"beta-stop-" + source}
          disabled={blocked || busy || locked} onClick={() => void query({ action: "stop", source })}>
          停止跟读 {names[source]}
        </button>)}
      </div>}
    </div>
    <fieldset disabled={blocked || busy || !status}>
      <BetaTools draft={draft} history={controller} controller={bridge.maintenance} connected={status}
        onBusy={setLocked} navigation={navigation} />
    </fieldset>
  </section>;
}
