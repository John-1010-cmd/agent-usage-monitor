import type { ChangeTotals, DetailRow, FormatReview, GapReason, PendingReason, PreviewSummary } from "../../lib/dashboard-types";
import type { Dashboard, PreviewView } from "./dashboard-state";
import { names } from "./monitor-format";
import { DetailBackButton } from "./Workspace";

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
    <div className="preview-reasons" data-empty={total === 0}>
      <h3>{title}<span>{total} 项</span></h3>
      {reasons.length > 0 && <ul>{reasons.map(key => (
        <li key={key}>{labels[key]}<span>{counts[key]}</span></li>
      ))}</ul>}
    </div>
  );
}

function knownTokens(value: string | null) {
  return value === null ? "暂无可计量" : `已知 ${BigInt(value).toLocaleString("en-US")} Token`;
}

function PreviewUsage({ data, title, counts }: { data: PreviewSummary; title: string; counts?: FormatReview["coverage"] }) {
  return (
    <div className="preview-ready">
      <h3>{title}<span>{data.ready} 笔</span></h3>
      <p className="preview-tokens">{knownTokens(data.knownTokens)}</p>
      <p className="panel-note">
        {data.incomplete > 0 ? `${data.incomplete} 笔有缺项 · ` : ""}
        {counts
          ? `${counts.snapshots} 份输入 · ${counts.acceptedMeters} 条有效计量 · ${counts.distinctKeys} 个独立响应键`
          : `已合并 ${data.folded} 条重复计量`}
      </p>
      {counts && (
        <p className="panel-note">
          文件内同键合并 {counts.foldedWithin} 条 · 跨文件复现 {counts.repeatedAcross} 次 · 账本未变 {counts.unchanged} 笔
        </p>
      )}
    </div>
  );
}

export function PreviewCard({ source, data }: { source: DetailRow["source"]; data: PreviewSummary }) {
  return (
    <section className="panel preview-card" id={`preview-${source}`} aria-labelledby={`preview-${source}-title`}>
      <h2 id={`preview-${source}-title`} lang="en">{names[source]}</h2>
      <PreviewUsage title="可计入" data={data} />
      <Reasons title="待核对" counts={data.pending} labels={pendingLabels} />
      <Reasons title="未覆盖" counts={data.uncovered} labels={gapLabels} />
    </section>
  );
}

function ChangeRow({ title, change }: { title: string; change: ChangeTotals }) {
  const { records, withModel, incomplete } = change;
  return (
    <div>
      <dt>{title}</dt>
      <dd>
        {records} 笔
        {records > 0 && ` · ${knownTokens(change.knownTokens)} · 模型 ${withModel}/${records}`}
        {incomplete > 0 && ` · ${incomplete} 笔有缺项`}
      </dd>
    </div>
  );
}

function ReviewCard({ source, review }: { source: "kimi" | "codex"; review: FormatReview }) {
  const { ready } = review.summary;
  const coverage = (count: number) => ready > 0 ? `${count}/${ready}` : "—";
  const changes = [
    ["新增", review.added], ["补正前", review.correctedBefore],
    ["补正后", review.correctedAfter], ["撤销", review.removed],
  ] as const;
  const estimates = changes.filter(([, c]) => c.records > 0)
    .map(([title, c]) => `${title} ${c.estimated}/${c.records}`);
  return (
    <section className="panel preview-card" id={`review-${source}`} aria-labelledby={`review-${source}-title`}>
      <header>
        <h2 id={`review-${source}-title`} lang="en">{source === "kimi" ? "Kimi Code Desktop" : "Codex Desktop"} {review.version}</h2>
        <p className="panel-note">macOS 参照版本 · 待验证</p>
      </header>
      <PreviewUsage title="可核对用量" data={review.summary} counts={review.coverage} />
      <div>
        <dl className="review-coverage">
          <div><dt>模型覆盖</dt><dd>{coverage(review.withModel)}</dd></div>
          <div><dt>计时覆盖</dt><dd>{coverage(review.timed)}</dd></div>
        </dl>
        <p className="panel-note">{source === "kimi"
          ? "流式时长仅为候选，未采信。"
          : "任务耗时和首字等待均不作为生成时长。"}</p>
        {estimates.length > 0 && <p className="panel-note">估价覆盖 {estimates.join(" · ")}</p>}
      </div>
      <div>
        <h3>与合成基线相比</h3>
        <dl className="review-changes">
          {changes.map(([title, change]) => <ChangeRow key={title} title={title} change={change} />)}
        </dl>
      </div>
      <Reasons title="待核对" counts={review.summary.pending} labels={pendingLabels} />
      <Reasons title="未覆盖缺口" counts={review.summary.uncovered} labels={gapLabels} />
    </section>
  );
}

export function PreviewScreen({ preview, dashboard, onReturn, returnLabel }: { preview: PreviewView; dashboard: Dashboard; onReturn?: () => void; returnLabel?: string }) {
  return (
    <main className="frame page mac-window" id="main-content" tabIndex={-1} data-mode="preview">
      <section className="intro intro-sample" aria-labelledby="page-title">
        <DetailBackButton preview returnLabel={returnLabel} monitor={!!onReturn} onBack={onReturn ?? dashboard.closePreview} />
        <div className="intro-text">
          <p className="eyebrow">合成数据 · 只读演练</p>
          <h1 id="page-title">导入预览</h1>
          <p className="intro-copy">仅分析内置样本，不读取个人日志，不写入账本或更新同步进度。</p>
        </div>
      </section>
      {preview.status === "loading" && <p className="panel feedback" role="status">正在核对合成数据…</p>}
      {preview.status === "unavailable" && <p className="panel feedback-error" role="alert">无法读取合成预览。返回后可重试。</p>}
      {preview.status === "ready" && (
        <>
          {preview.data.review && (
            <>
              <details id="format-review">
                <summary>格式核对 <span>仅合成演练</span></summary>
                <p className="panel-note">本组用量单独核对，与原有样例分开统计。历史补读不形成在线速度。</p>
                <div className="preview-sources">
                  <ReviewCard source="kimi" review={preview.data.review.kimi} />
                  <ReviewCard source="codex" review={preview.data.review.codex} />
                </div>
              </details>
              <h2>原有样例</h2>
            </>
          )}
          <div className="preview-sources">
            <PreviewCard source="kimi" data={preview.data.kimi} />
            <PreviewCard source="codex" data={preview.data.codex} />
          </div>
          {preview.data.antigravity_app && preview.data.antigravity_ide && (
            <section id="antigravity-preview" aria-labelledby="antigravity-title">
              <h2 id="antigravity-title">Google Antigravity · 合成预览</h2>
              <p className="panel-note">真实版本待验证。App 与 IDE 分开核对，样例仅演示计量与去重。上下文占用、剩余额度和 AI Credits 消耗不计入 Token。</p>
              <div className="preview-sources">
                <PreviewCard source="antigravity_app" data={preview.data.antigravity_app} />
                <PreviewCard source="antigravity_ide" data={preview.data.antigravity_ide} />
              </div>
            </section>
          )}
          <p className="local-note">只合计可计入的已知 Token。缺项不补零；待核对与未覆盖列出的是问题项数，不代表新增调用。</p>
        </>
      )}
    </main>
  );
}
