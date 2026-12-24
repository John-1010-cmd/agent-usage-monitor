import { useEffect, useRef, useState, type ReactNode } from "react";

const appIcon = new URL("../../../src-tauri/icons/icon.png", import.meta.url).href;

export function AppIcon() {
  return <img className="mac-app-icon" src={appIcon} alt="" draggable={false} />;
}

export function AppBrand({ mode }: { mode?: string }) {
  return <header className="mac-brand" title="Agent Usage Monitor">
    <AppIcon />
    <div><span lang="en">AUM</span>{!mode && <span className="mac-beta" lang="en">Beta</span>}
      <small lang={mode ? undefined : "en"}>{mode ?? "Agent Usage Monitor"}</small>
    </div>
  </header>;
}

// Original line icons share a baseline and inherit the current control color.
const paths = {
  desktop: "M4 4h16a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2ZM12 17v4M8 21h8",
  usage: "M3 13h4l3-8 4 14 3-9 2 3h2",
  overview: "M4 20V12h3v8zm6.5 0V4h3v16zm6.5 0V8h3v12z",
  sample: "M4 8h13a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-9a2 2 0 0 1 2-2zM6 4h13a3 3 0 0 1 3 3v9M7 13l-2 2 2 2m3 0h4",
  preview: "M12 21H6a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h7l5 5v2M12 3v6h6m1.5 7a4 4 0 1 1-8 0 4 4 0 1 1 8 0zM18.5 19l3 3",
  guide: "M3 5c3-1 6-1 9 1 3-2 6-2 9-1v14c-3-1-6-1-9 1-3-2-6-2-9-1zM12 6v14",
  history: "M12 3v12m-5-5 5 5 5-5M4 14v5a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-5",
  settings: "M3 6h3m4 0h11M3 12h11m4 0h3M3 18h5m4 0h9M6 4v4h4V4zm8 6v4h4v-4zm-6 6v4h4v-4z",
  gear: "M10.04 4.12 10.35 1.78 13.65 1.78 13.96 4.12 16.18 5.04 18.05 3.61 20.39 5.95 18.96 7.82 19.88 10.04 22.22 10.35 22.22 13.65 19.88 13.96 18.96 16.18 20.39 18.05 18.05 20.39 16.18 18.96 13.96 19.88 13.65 22.22 10.35 22.22 10.04 19.88 7.82 18.96 5.95 20.39 3.61 18.05 5.04 16.18 4.12 13.96 1.78 13.65 1.78 10.35 4.12 10.04 5.04 7.82 3.61 5.95 5.95 3.61 7.82 5.04ZM15.6 12a3.6 3.6 0 1 0-7.2 0 3.6 3.6 0 1 0 7.2 0",
  priceTag: "M3 5a2 2 0 0 1 2-2h6.3a2 2 0 0 1 1.42.59l8.1 8.1a2 2 0 0 1 0 2.82l-6.3 6.3a2 2 0 0 1-2.83 0l-8.1-8.1A2 2 0 0 1 3 11.3ZM9.4 7.7a1.7 1.7 0 1 0-3.4 0 1.7 1.7 0 1 0 3.4 0",
  lock: "M7 10V7a5 5 0 0 1 10 0v3M6 10h12a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2v-7a2 2 0 0 1 2-2zM12 14v3",
  sidebar: "M4 4h16a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2zM9 4v16m-4-12h1m-1 4h1",
  refresh: "M20.5 11a8.5 8.5 0 1 1-3-5.5L20 8m0-6v6h-6",
  freeze: "M12 2v20M3.4 7l17.2 10M3.4 17 20.6 7M9 4l3 3 3-3m0 16-3-3-3 3M4 10l4-.3L6.5 6M20 14l-4 .3 1.5 3.7M4 14l4 .3L6.5 18M20 10l-4-.3L17.5 6",
  records: "M5 3h14v18H5zM9 8h6m-6 4h6m-6 4h3",
  tokens: "M12 3 2 8l10 5 10-5zM2 12l10 5 10-5M2 16l10 5 10-5",
  cost: "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0zM12 5v14m3-10c0-3-6-3-6 0 0 4 6 2 6 6 0 3-6 3-6 0",
  speed: "M4 18a10 10 0 1 1 16 0M12 14l5-6M10.5 15a1.5 1.5 0 1 1 3 0 1.5 1.5 0 1 1-3 0zM5 11h1m5-5h1m6 6h1",
  hit: "M12 2v10h10a10 10 0 1 1-10-10zm4 0v6h6a8 8 0 0 0-6-6z",
  close: "M6 6l12 12M18 6 6 18",
  back: "M14.5 5 7.5 12l7 7",
  check: "M5 12.5 10 17 19 7",
  archive: "M3 4h18v5H3zM5 9v11h14V9m-9 4h4",
  power: "M12 3v9m-5-6a8 8 0 1 0 10 0",
};

export function Icon({ name }: { name: keyof typeof paths }) {
  return <svg className="mac-icon" viewBox="0 0 24 24" width="17" height="17" fill="none"
    stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" focusable="false">
    <path d={paths[name]} />
  </svg>;
}

export function useSidebar(active = true) {
  const [hidden, setHidden] = useState(() => typeof window !== "undefined"
    && window.matchMedia?.("(max-width: 53.999rem)").matches === true);
  const toggle = () => setHidden(v => !v);
  useEffect(() => {
    const compact = window.matchMedia?.("(max-width: 53.999rem)");
    function resized(event: MediaQueryListEvent) { setHidden(event.matches); }
    function key(event: KeyboardEvent) {
      if (active && !event.defaultPrevented && !event.isComposing && !event.repeat
        && event.metaKey && event.ctrlKey && !event.altKey && !event.shiftKey && event.key.toLowerCase() === "s") {
        event.preventDefault();
        toggle();
      }
    }
    document.addEventListener("keydown", key);
    compact?.addEventListener("change", resized);
    return () => {
      document.removeEventListener("keydown", key);
      compact?.removeEventListener("change", resized);
    };
  }, [active]);
  const action = hidden ? "显示侧边栏" : "隐藏侧边栏";
  return { hidden, toggle: <button type="button" id="mac-toggle" className="mac-toggle" aria-label={action}
    title={action + " (⌃⌘S)"} aria-keyshortcuts="Control+Meta+S" aria-expanded={!hidden} aria-controls="mac-sidebar" onClick={toggle}>
    <Icon name="sidebar" />
  </button> };
}

export function DetailBackButton({ preview, monitor, onBack, returnLabel }: {
  preview?: boolean; monitor: boolean; onBack: () => void; returnLabel?: string;
}) {
  const button = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    window.scrollTo?.({ top: 0 });
    button.current?.focus?.({ preventScroll: true });
    function key(event: KeyboardEvent) {
      if (event.key === "Escape" && !event.defaultPrevented && !event.isComposing && !event.repeat) {
        event.preventDefault();
        button.current?.click?.();
      }
    }
    document.addEventListener("keydown", key);
    return () => document.removeEventListener("keydown", key);
  }, []);
  function back() {
    onBack();
    window.requestAnimationFrame?.(() => {
      const trigger = document.getElementById(preview ? "open-preview" : "open-sample");
      const target = trigger?.closest?.("[hidden]") ? document.getElementById("mac-toggle") : trigger;
      target?.focus?.();
    });
  }
  return <button type="button" className="control mode-control" ref={button} aria-keyshortcuts="Escape"
    id={preview ? "close-preview" : "back-local"} onClick={back} title="返回 (Esc)">
    {returnLabel ?? (monitor ? "返回采集看板" : "返回本机账本")}<Icon name="back" />
  </button>;
}

export type Navigation = {
  hidden: boolean;
  monitor?: boolean;
  locked?: boolean;
  sample: () => void;
  preview: () => void;
  progress?: ReactNode;
};

export function Sidebar({ navigation, home, selected, children }: {
  navigation: Navigation; home: () => void; selected: boolean; children: ReactNode;
}) {
  const { hidden, monitor, locked, sample, preview, progress } = navigation;
  return <aside className="mac-sidebar" id="mac-sidebar" aria-label="侧边栏" hidden={hidden}>
    <AppBrand mode={monitor ? "Beta · 合成采集" : "本机账本 · 离线只读"} />
    <nav aria-label="浏览">
      <button type="button" id="mac-home" aria-current={selected ? "page" : undefined} disabled={locked} onClick={home}>
        {monitor ? "用量看板" : "本机账本"}<Icon name="overview" />
      </button>
      <button type="button" id="open-sample" disabled={locked} onClick={sample}>查看合成样例<Icon name="sample" /></button>
      <button type="button" id="open-preview" disabled={locked} onClick={preview}>合成导入预览<Icon name="preview" /></button>
    </nav>
    <nav aria-label="管理">
      <div className="mac-caption">管理</div>
      {children}
    </nav>
    {progress && <div className="mac-sources"><div className="mac-caption">采集来源</div>{progress}</div>}
    <footer><Icon name="lock" />仅在本机处理</footer>
  </aside>;
}
