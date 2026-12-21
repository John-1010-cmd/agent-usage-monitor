import { useEffect, useState } from "react";
import { Icon } from "./Workspace";
import { readLive, type Scope, type LiveView, type Result } from "../../lib/monitor";
import { clock, mark, modelName, names } from "./monitor-format";
import { rate } from "./Overview";

const reasons = { waiting: "等待有效样本", unsupported: "来源未提供实时计数", stale: "样本已过期" };

export function useLive(scope: Scope, enabled: boolean) {
  const [reading, setReading] = useState<{ scope: Scope; result: Result<LiveView> }>();
  useEffect(() => {
    if (!enabled) {
      setReading(undefined);
      return;
    }
    let current = true;
    let busy = false;
    async function update() {
      if (busy) return;
      busy = true;
      const reply = await readLive(scope);
      if (current) setReading({ scope, result: reply });
      busy = false;
    }
    void update();
    const timer = setInterval(update, 450);
    return () => { current = false; clearInterval(timer); };
  }, [scope, enabled]);
  return enabled && reading?.scope === scope ? reading.result : undefined;
}

type Props = { scope: Scope; result?: Result<LiveView> };

export function LivePanel({ scope, result }: Props) {
  const time = clock(scope.zone);
  const live = result?.ok ? result.data : null;
  const active = [...(live?.active ?? [])].sort((a, b) =>
    Object.keys(names).indexOf(a.source) - Object.keys(names).indexOf(b.source) || a.sessionMark.localeCompare(b.sessionMark));
  return <section className="alpha-card alpha-live" aria-label="实时观测">
    <div id="alpha-live">
      <div className="alpha-line"><h2><Icon name="usage" />正在生成</h2><small>近 5 秒 · 每响应</small>
        {live && <small>观测于 {time(live.asOfMs)}</small>}
      </div>
      {!live ? <p role="status">{result ? "暂时无法读取实时观测" : "正在读取…"}</p>
        : active.length === 0 ? <p>— 暂无可观测响应</p> : <ul>{active.map(a => {
          const detail = `源时间 ${time(a.sourceMs)} · 读到 ${time(a.observedMs)}`;
          return <li key={JSON.stringify([a.source, a.sessionMark, a.agentMark, a.responseMark])}
            tabIndex={0} title={detail} aria-description={detail} data-rate={a.tokS ?? ""}>
            <div className="live-identity">
              <b>{names[a.source]}</b> <span>{modelName(a.rawModel)}</span>
              <small>会话 {mark(a.sessionMark)} · 智能体 {mark(a.agentMark)} · 响应 {mark(a.responseMark)}</small>
            </div>
            <strong>{rate(a.tokS)}</strong>
            {a.reason && <small>{reasons[a.reason]}</small>}
          </li>;
        })}</ul>}
    </div>
  </section>;
}

export function Recent({ scope, result }: Props) {
  const time = clock(scope.zone);
  const recent = result?.ok ? result.data.recent : null;
  return <div id="alpha-recent" className="alpha-line">
    <h2>最近完成</h2><strong>{rate(recent?.medianTokS ?? null)}</strong>
    <small>近 5 分钟 · 中位数{recent && ` · ${recent.samples} 条 · ${recent.estimated ? "含会话估算" : "生成时长"}`}</small>
    {recent && <small>最后完成 {time(recent.completedMs)} · 读到 {time(recent.observedMs)}</small>}
  </div>;
}
