import { useSyncExternalStore } from "react";
import type { Source } from "../../lib/dashboard-types";
import type { DashboardError } from "../../lib/usage-ipc";
import { DashboardHistory } from "./DashboardHistory";
import { PreviewScreen } from "./PreviewScreen";
import type { Dashboard } from "./dashboard-state";
import { SourceList, SourceStatus } from "./SourceStatus";

const filters: { source: Source; label: string }[] = [
  { source: "all", label: "全部" },
  { source: "kimi", label: "Kimi Code" },
  { source: "codex", label: "Codex" },
];

const errors: Record<DashboardError, string> = {
  invalid_request: "无法按当前条件读取账本。",
  snapshot_expired: "冻结快照已过期。重新加载第 1 页可取得新快照。",
  ledger_unavailable: "无法读取当前账本。可以手动重新加载。",
  incompatible_schema: "账本格式与此版本不兼容。格式恢复兼容后，可手动重新加载。",
};

export function DashboardScreen({ dashboard }: { dashboard: Dashboard }) {
  const state = useSyncExternalStore(dashboard.subscribe, dashboard.getState, dashboard.getState);
  if (state.preview) return <PreviewScreen preview={state.preview} dashboard={dashboard} />;
  const { mode, source, page } = state.request;
  const sample = mode === "sample";
  const reply = state.phase === "success" ? state.reply : null;
  const retained = state.phase === "success" ? undefined : state.retained;
  const history = reply?.status === "ready" ? reply.data : retained;
  const pagination = reply?.status === "ready" ? reply.data : null;
  const showPagination = pagination !== null || (state.phase !== "success" && state.request.snapshot !== null);
  const notInitialized = reply?.status === "notInitialized";
  const title = notInitialized ? "未运行采集" : "已记账历史";

  return (
    <main className="frame page" id="main-content" tabIndex={-1}
      data-mode={reply?.mode} data-source={reply ? source : undefined} data-status={reply?.status}>
      <section className={sample ? "intro intro-sample" : "intro"} aria-labelledby="page-title">
        <div className="intro-text">
          <p className="eyebrow">{sample ? "合成样例 · 非个人数据" : "本机账本 · 离线只读"}</p>
          <h1 id="page-title">{title}</h1>
          <p className="intro-copy">
            {sample ? "这里是独立的 Kimi Code 和 Codex 合成样例，不是你的用量。"
              : notInitialized ? "本应用尚无本机账本，当前未运行采集。这不代表用量为零。"
                : "只显示有可信事件时间的 Kimi Code 和 Codex 已记账记录，不代表实际全部用量。"}
          </p>
        </div>
        <div className="intro-actions">
          <button type="button" className="control mode-control" id={sample ? "back-local" : "open-sample"}
            onClick={() => void dashboard.selectMode(sample ? "local" : "sample")}>
            {sample ? "返回本机账本" : "查看合成样例"}
          </button>
          {!sample && <button type="button" className="control" id="open-preview"
            onClick={() => void dashboard.openPreview()}>合成导入预览</button>}
        </div>
      </section>

      <div className="dashboard-tools">
        <div className="control-group" role="group" aria-label="按来源筛选">
          {filters.map(({ source: filter, label }) => (
            <button type="button" className="control" key={filter} id={`source-${filter}`} aria-pressed={source === filter}
              lang={filter === "all" ? undefined : "en"} onClick={() => void dashboard.selectSource(filter)}>{label}</button>
          ))}
        </div>
        <button type="button" className="control" onClick={() => void dashboard.refresh()}>
          重新加载第 1 页
        </button>
      </div>

      {state.phase === "loading" && (
        <p className="panel feedback" role="status">{`正在读取${sample ? "合成样例" : "本机账本"}第 ${page} 页…`}</p>
      )}
      {state.phase === "error" && (
        <p className="panel feedback feedback-error" role="alert">{`第 ${page} 页未读取。${errors[state.code]}`}</p>
      )}
      {notInitialized && (
        <section className="panel feedback" aria-labelledby="sources-title">
          <h2 id="sources-title">来源状态</h2>
          <p className="panel-note">当前没有访问任何来源。</p>
          <SourceList />
        </section>
      )}
      {history && <DashboardHistory data={history} />}
      {showPagination && (
        <nav className="pagination" aria-label="账本分页">
          <button type="button" className="control" aria-disabled={!pagination || pagination.page <= 1}
            onClick={() => void dashboard.movePage(-1)}>上一页</button>
          <p aria-live="polite">{pagination ? `第 ${pagination.page} / ${pagination.pageCount} 页`
            : retained ? `仍显示第 ${retained.page} / ${retained.pageCount} 页（冻结快照）` : `第 ${page} 页`}</p>
          <button type="button" className="control" aria-disabled={!pagination || pagination.page >= pagination.pageCount}
            onClick={() => void dashboard.movePage(1)}>下一页</button>
        </nav>
      )}
      {!sample && history && state.sync && <SourceStatus sync={state.sync} refresh={dashboard.refreshStatus} />}
      <p className="local-note">此页不会访问客户端日志、连接服务或修改客户端配置。</p>
    </main>
  );
}
