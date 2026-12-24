import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { Monitor } from "./features/dashboard/Monitor";
import { LocalStats } from "./features/dashboard/LocalStats";
import { SourceIcons } from "./features/dashboard/SourceIcon";
import { readCollection } from "./lib/monitor";
import "./styles.css";
import "./features/dashboard/pricing-draft.css";
import "./features/dashboard/beta-tools.css";
import "./features/dashboard/workspace.css";
import "./features/dashboard/local-stats.css";
import "./features/dashboard/glass.css";

const container = document.getElementById("root");

if (!container) {
  throw new Error("缺少应用挂载点");
}

const root = createRoot(container);
async function start() {
  const result = await readCollection();
  // Never offer synthetic data as a fallback for a failed native handshake.
  if (!result.ok && window.location?.protocol === "tauri:") {
    root.render(<main className="mac-window stats-welcome" role="alert">
      <h1>暂时无法打开用量统计</h1>
      <p>未能连接本机统计服务。尚未读取日志。</p>
      <button type="button" onClick={() => void start()}>重试</button>
    </main>);
    return;
  }
  root.render(
    <StrictMode>
      {result.ok && result.data.localStats ? <SourceIcons><LocalStats /></SourceIcons>
        : result.ok && result.data.enabled ? <Monitor initial={result.data} /> : <App />}
    </StrictMode>,
  );
}
void start();
