const localTime = new Intl.DateTimeFormat("zh-CN", {
  year: "numeric",
  month: "2-digit",
  day: "2-digit",
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
  hourCycle: "h23",
});

export const localTimeZone = localTime.resolvedOptions().timeZone;

export function LocalTime({ milliseconds }: { milliseconds: string }) {
  const value = Number(milliseconds);
  const date = new Date(value);
  return /^-?\d+$/u.test(milliseconds) && Number.isSafeInteger(value) && Number.isFinite(date.getTime())
    ? <time dateTime={date.toISOString()}>{localTime.format(date)}</time>
    : "时间不可显示";
}
