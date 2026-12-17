import type { SyncTimes } from "../../lib/dashboard-types";
import type { SyncView } from "./dashboard-state";
import { LocalTime, localTimeZone } from "./LocalTime";

const sources = [
  { id: "kimi", name: "Kimi Code", mark: "Ki" },
  { id: "codex", name: "Codex", mark: "Cx" },
  { id: "claude", name: "Claude Code", mark: "Cl" },
] as const;

export function SourceList({ times }: { times?: SyncTimes }) {
  return (
    <ul className="source-list" role="list">
      {sources.map(({ id, name, mark }) => {
        const timestamp = times?.[id];
        return (
          <li className="source" key={id}>
            <span className="source-label">
              <span className="source-mark" aria-hidden="true">{mark}</span>
              <span lang="en">{name}</span>
            </span>
            {!times ? <span className="source-status">未观测</span> : (
              <span className={timestamp == null ? "sync-time" : "sync-time recorded"} id={`sync-${id}`}>
                {timestamp == null ? "尚无成功记录" : <LocalTime milliseconds={timestamp} />}
              </span>
            )}
          </li>
        );
      })}
    </ul>
  );
}

export function SourceStatus({ sync, refresh }: { sync: SyncView; refresh: () => Promise<void> }) {
  return (
    <details className="panel sync-panel" open>
      <summary>来源状态<span>最近成功同步 · 本机时区（{localTimeZone}）</span></summary>
      {sync.status === "ready" && <SourceList times={sync.lastSuccessMs} />}
      {sync.status === "loading" && <p className="panel-note" role="status">正在读取来源状态…</p>}
      {sync.status === "notInitialized" && <p className="panel-note" role="alert">未找到本机账本，请重新加载第 1 页。</p>}
      {sync.status === "unavailable" && <p className="panel-note" role="alert">暂时无法读取来源状态。</p>}
      <div className="sync-controls">
        <p className="panel-note">这是上次成功检查所选文件的时间，不是最近使用时间，也不表示历史已采齐。</p>
        <button type="button" className="control" id="refresh-status" disabled={sync.status === "loading"}
          onClick={() => void refresh()}>刷新状态</button>
      </div>
    </details>
  );
}
