import { useEffect, useLayoutEffect, useMemo, useRef } from "react";
import type { Client } from "../../lib/local-stats";
import type { Readings } from "./stats-summary";
import type { PriceBook } from "./reference-prices";
import { menuTotals } from "./token-metrics";
import { updateMenu } from "./local-menu";
import { Icon } from "./Workspace";
import "./local-settings.css";

type Options = {
  prices: PriceBook;
  hideCost: boolean;
  auto: boolean;
  setAuto: (on: boolean) => void;
  busy: boolean;
  histories: Readings;
  failed: Client[];
  menuVisible: boolean;
  setMenuVisible: (show: boolean) => void;
  clearing: boolean;
  clearResults: () => void;
};

export function LocalSettings({ prices, hideCost, auto, setAuto, busy, histories, failed, menuVisible, setMenuVisible,
  clearing, clearResults }: Options) {
  const dialog = useRef<HTMLDialogElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const initialized = useRef(false);
  const { sources, output, detail } = useMemo(() => menuTotals(histories, failed, menuVisible, prices), [histories, failed, menuVisible, prices]);
  useLayoutEffect(() => {
    if (!initialized.current && !busy && !sources) return;
    initialized.current = true;
    updateMenu(busy, sources, output, detail && hideCost ? { ...detail, cost: null, priced: 0 } : detail);
  }, [busy, sources, output, detail, hideCost]);

  useEffect(() => {
    function key(event: KeyboardEvent) {
      if (event.defaultPrevented || event.isComposing || event.repeat) return;
      if (event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey && event.key === ",") {
        event.preventDefault();
        if (!busy && !document.querySelector("dialog[open]")) trigger.current?.click();
      }
    }
    document.addEventListener("keydown", key);
    return () => document.removeEventListener("keydown", key);
  }, [busy]);

  return <>
    <button type="button" id="stats-settings" className="mac-toggle" ref={trigger}
      title="统计设置 (⌘,)" aria-label="统计设置" aria-keyshortcuts="Meta+," disabled={busy}
      aria-haspopup="dialog" aria-controls="stats-preferences"
      onClick={() => dialog.current?.showModal()}>
      <Icon name="gear" />
    </button>
    <dialog id="stats-preferences" ref={dialog} aria-labelledby="stats-preferences-title"
      onClose={() => trigger.current?.focus({ preventScroll: true })}>
      <h2 id="stats-preferences-title">统计设置</h2>
      <p className="preferences-scope">启动时自动读取全部来源的历史，默认显示今日用量。</p>
      <section className="stats-box" aria-label="刷新与显示">
        <div>
          <label htmlFor="settings-refresh">自动刷新概览</label>
          <input id="settings-refresh" type="checkbox" role="switch" checked={auto}
            aria-describedby="refresh-note" onChange={event => setAuto(event.target.checked)} />
          <p id="refresh-note">概览在前台时每分钟刷新一次。取消读取、读取失败或清空结果后关闭。</p>
        </div>
        <div>
          <label htmlFor="settings-counts">在菜单栏显示今日用量</label>
          <input id="settings-counts" type="checkbox" role="switch" checked={menuVisible}
            aria-describedby="menu-note" onChange={event => setMenuVisible(event.target.checked)} />
          <p id="menu-note">悬停查看精确 Token 数，点按查看生成速度和参考费用。以最近一次读取为准（UTC+8）。</p>
        </div>
      </section>
      <p className="preferences-note"><Icon name="lock" />统计缓存在本机，不保存对话。清空结果会移除缓存，保留原始日志和自定义价格。</p>
      <div className="preferences-actions">
        <button type="button" id="settings-clear" disabled={busy || clearing} style={{ marginRight: "auto" }}
          onClick={() => { dialog.current?.close(); clearResults(); }}>清空结果</button>
        <button type="button" id="settings-done" onClick={() => dialog.current?.close()}>完成</button>
      </div>
    </dialog>
  </>;
}
