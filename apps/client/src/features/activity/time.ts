/**
 * 动态页的时间写人话：一分钟内「刚刚」，今天写钟点，昨天写「昨天」，更早写月日（本机时区）。
 * 文案由调用方给（paraglide），这里只做判断，便于测试。
 */
export type HumanTime = { kind: "now" } | { kind: "today"; date: Date } | { kind: "yesterday"; date: Date } | { kind: "earlier"; date: Date };

export function humanTime(iso: string, now = new Date()): HumanTime | null {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return null;
  const diff = now.getTime() - date.getTime();
  if (diff >= -60_000 && diff < 60_000) return { kind: "now" };
  const start = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  const days = Math.round((start(now) - start(date)) / 86_400_000);
  if (days === 0) return { kind: "today", date };
  if (days === 1) return { kind: "yesterday", date };
  return { kind: "earlier", date };
}
