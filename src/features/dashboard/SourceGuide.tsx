import type { Collection, Phase, Problem, Tool } from "../../lib/monitor";
import { clock, isAntigravity, names } from "./monitor-format";

const phase: Record<Phase, string> = {
  idle: "未运行", scanning: "正在扫描", following: "跟进新增记录",
  partial: "仅覆盖部分数据", failed: "本轮采集失败", cancelled: "本轮已取消",
};

const advice: Record<Problem, string> = {
  notFound: "未找到来源。请检查合成目录和文件是否仍在原位。",
  permissionDenied: "请检查合成目录和文件的读取权限，部分记录可能未纳入统计。",
  unsupported: "请核对合成文件的格式和计量字段，暂时无法确认这批记录。",
  partialLine: "末行尚未写完。等待来源写入换行符，采集器会在后续轮次继续读取。",
  changed: "输入或账本状态有变化。请等待下一轮采集后再核对进度。",
  storage: "账本暂时不可用。请检查可用空间、写入权限和文件占用情况。",
  readFailed: "读取失败。请检查合成文件能否正常打开，并核对系统时间。",
  gap: "存在覆盖缺口。请核对格式异常和超长记录，已读到文件末尾也可能有遗漏。",
};

function Diagnostic({ selected, collection, zone }: { selected: Tool; collection?: Collection; zone: string }) {
  if (selected === "claude") return <p>Claude Code 仅支持离线合成回放，不参与当前采集和导入预览。</p>;
  if (!collection) return <p>暂时无法读取采集状态，稍后自动重试。</p>;
  if (!collection.enabled) return <p>当前未运行采集，无法判断历史覆盖范围。</p>;
  const data = collection.sources.find(item => item.source === selected);
  if (!data && isAntigravity(selected)) return <p>本轮未接入合成采集，可在预览中核对独立样例。</p>;
  if (!data) return <p>本轮没有返回该来源的进度，实际用量未知。</p>;
  const { paused } = collection;
  const problem = data.problem ?? (data.gaps !== "0" ? "gap" : null);
  return <>
    <p><b>{names[selected]}</b> · {paused ? "采集已暂停，以下为暂停前进度" : phase[data.phase]}</p>
    <dl>
      <div><dt>完成文件</dt><dd>{data.finished} / {data.files}</dd></div>
      <div><dt>{paused ? "暂停前处理行数" : "本轮处理行数"}</dt><dd>{data.lines}</dd></div>
      <div><dt>文件缺口</dt><dd>{data.gaps}</dd></div>
      <div><dt>最近成功</dt><dd>{data.lastSuccessMs === null ? "暂无记录" : clock(zone)(data.lastSuccessMs)}</dd></div>
    </dl>
    {problem
      ? <p className="guide-advice">{paused && "暂停前提示 · "}{advice[problem]}</p>
      : <p>处理行数包含状态等非计量记录，不能用来推算调用次数。</p>}
  </>;
}

export function SourceGuide({ collection, zone, selected, initialSource, onSelect, onPreview }: {
  collection?: Collection;
  zone: string;
  selected: Tool | null;
  initialSource: Tool;
  onSelect: (source: Tool | null) => void;
  onPreview: () => void;
}) {
  return <details id="source-guide" className="alpha-card" open={selected !== null}
    onToggle={event => onSelect(event.currentTarget.open ? selected ?? initialSource : null)}>
    <summary>来源与导入<small>查看采集诊断与首次导入步骤</small></summary>
    {selected && <div className="guide-columns">
      <section aria-labelledby="guide-status-title">
        <h2 id="guide-status-title">合成采集诊断</h2>
        <div className="alpha-line" role="group" aria-label="查看单个来源的采集状态">
          {(Object.keys(names) as Tool[]).map(tool => (
            <button key={tool} type="button" id={`source-guide-${tool}`} aria-pressed={selected === tool}
              onClick={() => onSelect(tool)}>{names[tool]}</button>
          ))}
        </div>
        <div id="source-guide-report">
          {isAntigravity(selected) && <p className="guide-advice">{names[selected]} · 真实版本待验证，暂不提供实时测速。</p>}
          <Diagnostic selected={selected} collection={collection} zone={zone} />
        </div>
        <small>在 macOS 菜单栏打开「采集」，选择「暂停采集」或「恢复采集」。运行时可选「立即补扫」检查新增记录。刷新历史只会重新查询账本。</small>
      </section>
      <section aria-labelledby="guide-steps-title">
        <h2 id="guide-steps-title">首次导入核对</h2>
        {collection?.beta && selected !== "claude" ? <ol>
          <li>在「隔离历史导入」选择 {names[selected]} 并申请只读授权。</li>
          <li>逐组核对新增、补正、撤销与缺口，再单独确认写入隔离账本。</li>
          <li>提交后重新选择来源，按需申请 5 分钟跟读。暂停不会延长授权。</li>
        </ol> : isAntigravity(selected) ? <ol>
          <li>在 Google Antigravity 预览中找到 {names[selected]}，App 和 IDE 分开统计。</li>
          <li>核对可计入的 Token、重复计量和缺失依据。上下文占用与模型剩余额度不计入用量。</li>
          <li>美元估价不代表订阅扣费或 AI Credits 消耗。当前未开放正式导入。</li>
        </ol> : <ol>
          <li>检查来源进度与缺口，切换诊断来源不会改变看板筛选。</li>
          <li>打开预览，在「格式核对」中比较独立响应、重复计量和估价覆盖。</li>
          <li>核对新增、补正和撤销，待核对项单独查看。当前未开放正式导入。</li>
        </ol>}
        <button type="button" id="source-guide-preview" onClick={onPreview}>查看合成导入预览</button>
        <small>仅演示内置样例，不读取个人日志，不写入账本。</small>
      </section>
    </div>}
  </details>;
}
