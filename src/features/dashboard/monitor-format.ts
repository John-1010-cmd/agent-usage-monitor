import type { Tool } from "../../lib/monitor";

export const names: Record<Tool, string> = {
  kimi: "Kimi Code", codex: "Codex", claude: "Claude Code",
  antigravity_app: "Antigravity App", antigravity_ide: "Antigravity IDE",
};

export function isAntigravity(source: Tool | "all" | null) {
  return source === "antigravity_app" || source === "antigravity_ide";
}

export function mark(value: string | null) {
  return value ?? "未标记";
}

export function modelName(value: string | null) {
  if (value === null) return "未识别";
  return /^[a-z0-9][a-z0-9._@+-]{0,95}$/iu.test(value) ? value : "模型标识未展示";
}

export function clock(zone: string) {
  const formatter = new Intl.DateTimeFormat("zh-CN", {
    timeZone: zone, year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit",
    minute: "2-digit", second: "2-digit", hourCycle: "h23", timeZoneName: "shortOffset",
  });
  return (ms: number) => {
    const parts = Object.fromEntries(formatter.formatToParts(ms).map(p => [p.type, p.value]));
    return `${parts.year}-${parts.month}-${parts.day} ${parts.hour}:${parts.minute}:${parts.second} ${zone === "UTC" ? "GMT" : parts.timeZoneName}`;
  };
}
