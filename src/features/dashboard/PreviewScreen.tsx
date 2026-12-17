import type { GapReason, PendingReason, PreviewSummary } from "../../lib/dashboard-types";
import type { Dashboard, PreviewView } from "./dashboard-state";

const pendingLabels: Record<PendingReason, string> = {
  unpairedModel: "模型提示未配对",
  unpairedCount: "本次计数未与响应配对",
  missingEvidence: "缺少独立归属或覆盖依据",
  counterRollback: "累计计数回退",
  coverageGap: "累计区间跨过缺口",
  conflict: "同一标识的计量冲突",
};

const gapLabels: Record<GapReason, string> = {
  invalidRecord: "格式或计量异常",
  tooLarge: "单行超出大小限制",
  partialTail: "末行尚未写完",
  windowLimit: "整份输入超出预览上限",
};

function Reasons<T extends string>({ title, counts, labels }: {
  title: string; counts: Partial<Record<T, number>>; labels: Record<T, string>;
}) {
  const reasons = (Object.keys(labels) as T[]).filter(key => counts[key]);
  const total = reasons.reduce((sum, key) => sum + (counts[key] ?? 0), 0);
  return (
    <div className="preview-reasons">
      <h3>{title}<span>{total} 项</span></h3>
      {reasons.length > 0 && <ul>{reasons.map(key => (
        <li key={key}>{labels[key]}<span>{counts[key]}</span></li>
      ))}</ul>}
    </div>
  );
}

function PreviewCard({ source, data }: { source: "kimi" | "codex"; data: PreviewSummary }) {
  const known = data.knownTokens === null ? "暂无可计量" : `已知 ${BigInt(data.knownTokens).toLocaleString("en-US")} Token`;
  return (
    <section className="panel preview-card" id={`preview-${source}`} aria-labelledby={`preview-${source}-title`}>
      <h2 id={`preview-${source}-title`} lang="en">{source === "kimi" ? "Kimi Code" : "Codex"}</h2>
      <div className="preview-ready">
        <h3>可计入<span>{data.ready} 笔</span></h3>
        <p className="preview-tokens">{known}</p>
        <p className="panel-note">{data.incomplete > 0 ? `${data.incomplete} 笔有缺项 · ` : ""}已合并 {data.folded} 条重复计量</p>
      </div>
      <Reasons title="待核对" counts={data.pending} labels={pendingLabels} />
      <Reasons title="未覆盖" counts={data.uncovered} labels={gapLabels} />
    </section>
  );
}

export function PreviewScreen({ preview, dashboard }: { preview: PreviewView; dashboard: Dashboard }) {
  return (
    <main className="frame page" id="main-content" tabIndex={-1} data-mode="preview">
      <section className="intro intro-sample" aria-labelledby="page-title">
        <div className="intro-text">
          <p className="eyebrow">合成数据 · 只读演练</p>
          <h1 id="page-title">导入预览</h1>
          <p className="intro-copy">仅分析内置样本，不读取个人日志，不写入账本或更新同步进度。</p>
        </div>
        <button type="button" className="control mode-control" id="close-preview" onClick={dashboard.closePreview}>返回本机账本</button>
      </section>
      {preview.status === "loading" && <p className="panel feedback" role="status">正在核对合成数据…</p>}
      {preview.status === "unavailable" && <p className="panel feedback-error" role="alert">无法读取合成预览。返回后可重试。</p>}
      {preview.status === "ready" && (
        <>
          <div className="preview-sources">
            <PreviewCard source="kimi" data={preview.data.kimi} />
            <PreviewCard source="codex" data={preview.data.codex} />
          </div>
          <p className="local-note">只合计可计入的已知 Token。缺项不补零；待核对与未覆盖列出的是问题项数，不代表新增调用。</p>
        </>
      )}
    </main>
  );
}
