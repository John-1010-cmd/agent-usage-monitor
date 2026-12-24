import type { Client } from "../../lib/local-stats";

const estimate = { label: "响应估算", note: "按本地日志估算，输出含推理 Token，耗时包含等待首次输出的时间" };
const response = { label: "响应计时", note: "本次响应的输出 Token 数除以生成时长" };
const body = { label: "正文计时", note: "仅计算有独立计时的正文，不含推理和工具调用" };
const stream = { label: "流式估算", note: "按日志中的流式输出时长估算" };

export function timingBasis(client: Client, textOnly: boolean, hasEstimate = false) {
  return hasEstimate ? estimate : textOnly ? body : client === "kimi" ? stream : response;
}
