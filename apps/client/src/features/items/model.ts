import { isApiError } from "@komo/api";
import { errorText } from "@/lib/errors";
import { formatClock } from "@/lib/format";
import { m } from "@/paraglide/messages.js";
import { getLocale } from "@/paraglide/runtime.js";

/** 一个时刻落在哪一天（本机时区）的短日期。 */
export function formatInstantDay(iso: string): string {
  return new Intl.DateTimeFormat(getLocale(), { month: "short", day: "numeric" }).format(new Date(iso));
}

/** 一个时刻：今天 / 昨天 / 明天只写钟点前缀，其余写月日加钟点（本机时区）。 */
export function formatWhen(iso: string, now = new Date()): string {
  const at = new Date(iso);
  if (Number.isNaN(at.getTime())) return "";
  const day = Math.round((new Date(at.getFullYear(), at.getMonth(), at.getDate()).getTime() - new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime()) / 86_400_000);
  const prefix = day === 0 ? m.cron_day_today() : day === 1 ? m.cron_day_tomorrow() : day === -1 ? m.cron_day_yesterday() : formatInstantDay(iso);
  return `${prefix} ${formatClock(at)}`;
}

/** 一次触发的结果（Automation 运行记录的 `status`，Gateway 给字符串）。 */
export type FiringStatus = "queued" | "ok" | "error" | "waiting" | "skipped";
const FIRING_LABEL: Record<FiringStatus, () => string> = {
  queued: m.cron_firing_queued,
  ok: m.cron_firing_ok,
  error: m.cron_firing_error,
  waiting: m.cron_firing_waiting,
  skipped: m.cron_firing_skipped,
};
export const firingLabel = (status: FiringStatus) => FIRING_LABEL[status]();

/** 错误文字：校验失败（时区不对、表达式写错……）时 Gateway 的原话指出了支持值，比通用译文有用。 */
export function serverText(error: unknown): string {
  return isApiError(error) && error.code === "invalid_request" && error.message ? error.message : errorText(error);
}
