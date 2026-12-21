import { useEffect, useSyncExternalStore } from "react";
import { currentGroup, type HistoryImportSession } from "./history-import";
import { names } from "./monitor-format";
import { sources } from "./pricing-draft";
import type { BetaStatus } from "../../lib/beta-ipc";

const scopes = { selected: "指定文件", current: "当前会话目录", currentAndArchive: "当前会话目录及归档" };
const at = (ms: number) => new Date(ms).toLocaleString("zh-CN");
const status = {
  select: "按来源核对客户端版本和读取范围。",
  authorizing: "等待独立授权…",
  reading: "正在只读预览本组，进度为暂定值。",
  preview: "请核对本组预览。下列变更尚未提交。",
  confirm: "仅授权将本组变更写入本机账本。此操作不授权跟读。",
  submitting: "正在提交本组，等待账本回执…",
  cancelling: "已请求取消，等待账本确认是否已提交…",
  uncertain: "本组提交状态未知。核对回执前禁止再次写入。",
  verifying: "正在只读核对账本回执…",
  next: "本组已提交。下一组需基于最新账本重新预览。",
  expired: "预览或读取授权已过期。请重新预览，授权过期时重新选择来源。",
  cancelled: "当前操作已取消。可从本组重新预览。",
  error: "暂时无法继续。请核对版本、范围与权限，再重新预览。",
  done: "全部组已收到提交回执。",
};

export function HistoryImport({ session, connected }: { session: HistoryImportSession; connected?: BetaStatus }) {
  const state = useSyncExternalStore(session.subscribe, session.getState, session.getState);
  const { phase, clients, reads, follows, plan, cursor, receipts, progress, denied } = state;
  const group = currentGroup(state);
  const total = reads.reduce((sum, grant) => sum + grant.groups, 0);
  useEffect(() => {
    if (!plan || (phase !== "preview" && phase !== "confirm")) return;
    const timeout = setTimeout(session.expire, Math.max(0, plan.expiresAt - Date.now()));
    return () => clearTimeout(timeout);
  }, [phase, plan, session]);

  return <section id="beta-history" data-phase={phase} aria-labelledby="beta-history-title">
    <h2 id="beta-history-title">{connected ? "隔离合成历史导入" : "个人来源 · 正式历史导入"}</h2>
    {connected ? <aside>仅操作四份隔离样例，版本标识仅用于合成演示。授权 5 分钟内有效。先提交该来源当前历史，再单独申请跟读。暂停不会延长时限。</aside>
      : <p>个人文件由本机服务选择。只读预览、分组写入和持续跟读分别授权。</p>}
    <p>每组单独确认，已提交的组不会回滚。</p>
    {!clients.length && <aside>正式导入服务未接入，个人来源未授权。可在「首次使用与导入」体验内置样例。</aside>}
    <p role={phase === "uncertain" || phase === "error" ? "alert" : "status"}>{status[phase]}</p>
    {phase === "select" && <>
      <div className="beta-options">
        {sources.filter(source => !connected || source !== "claude").map(source => {
          const client = clients.find(c => c.source === source);
          const read = reads.find(r => r.source === source);
          const following = connected?.following.some(item => item === source);
          const follow = follows.find(r => r.source === source && (!connected || following));
          return <section key={source}>
            <h3>{names[source]} · {client ? client.version : "版本待验证"}</h3>
            <p>{client ? scopes[client.scope] : "没有通过核验的读取范围"}</p>
            {read ? <>
              <p>只读授权共 {read.groups} 组，有效至 {at(read.expiresAt)}</p>
              <button id={"beta-remove-" + source} onClick={() => session.remove(source)}>移出本次导入</button>
            </> : <button id={"beta-read-" + source} disabled={client?.history !== true} onClick={() => void session.authorize(source)}>
              {client?.history === true ? "请求只读预览授权" : "历史能力未开放"}
            </button>}
            <button id={"beta-follow-" + source} disabled={client?.follow !== true || following} onClick={() => void session.follow(source)}>
              {following ? "已授权跟读" : client?.follow === true ? "单独请求跟读授权" : "跟读能力未开放"}
            </button>
            {follow && <p>跟读授权回执有效至 {at(follow.expiresAt)}</p>}
            {denied === source && <p id="beta-history-denied" role="alert">未取得本次授权，请核对版本和范围。跟读前须先导入当前历史。</p>}
          </section>;
        })}
      </div>
      <button id="beta-history-preview" disabled={!reads.length} onClick={() => void session.preview()}>只读预览首组</button>
    </>}
    {total > 0 && <p>本轮已提交 {cursor} / {total} 组</p>}
    {group && phase !== "select" && <p>
      {names[group.read.source]} · {group.read.version} · {scopes[group.read.scope]} · 第 {group.index} / {group.read.groups} 组
    </p>}
    {progress && <>
      <progress aria-label="本组处理进度" value={progress.completed} max={progress.total} />
      <p role="status">本组暂定进度 {progress.completed} / {progress.total}</p>
    </>}
    {plan && (phase === "preview" || phase === "confirm") && <aside>
      <p>预览新增 {plan.added} 笔 · 补正 {plan.corrected} 笔 · 撤销 {plan.removed} 笔</p>
      <p>待核对 {plan.pending} 项 · 缺口 {plan.gaps} 项 · 有效至 {at(plan.expiresAt)}</p>
    </aside>}
    <div className="beta-actions">
      {phase === "preview" && <button id="beta-history-review" onClick={session.review}>核对本组导入范围</button>}
      {phase === "confirm" && <button id="beta-history-commit" onClick={() => void session.commit()}>授权并写入本组</button>}
      {phase === "uncertain" && <button id="beta-history-verify" onClick={() => void session.verify()}>只读核对本组回执</button>}
      {["authorizing", "reading", "preview", "confirm", "submitting", "next"].includes(phase) &&
        <button id="beta-history-cancel" onClick={session.cancel}>{phase === "submitting" ? "请求取消本组" : "取消"}</button>}
      {["next", "expired", "cancelled", "error"].includes(phase) && group &&
        <button id="beta-history-again" onClick={() => void session.preview()}>{phase === "next" ? "只读预览下一组" : "重新预览本组"}</button>}
      {["expired", "error", "next", "cancelled", "done"].includes(phase) &&
        <button id="beta-history-restart" onClick={session.restart}>重新选择来源</button>}
    </div>
    {!!receipts.length && <section id="beta-history-receipts" aria-label="正式提交回执">
      <h3>已提交的组不会回滚</h3>
      <ol>{receipts.map((receipt, index) => <li key={index}>
        {names[receipt.source]} · 第 {receipt.index} 组 · 新增 {receipt.added} 笔 · 补正 {receipt.corrected} 笔 · 撤销 {receipt.removed} 笔
      </li>)}</ol>
    </section>}
  </section>;
}
