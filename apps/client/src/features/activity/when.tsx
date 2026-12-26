import { formatInstantDay } from "@/features/items/model";
import { formatDateTime } from "@/lib/format";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { shortAgo } from "./time";

/** 列表里的时间写人话（「3 分钟前」）；悬停看完整时刻。 */
export function When({ iso, className }: { iso?: string; className?: string }) {
  if (!iso) return null;
  const t = shortAgo(iso);
  if (!t) return null;
  const text = t.unit === "now" ? m.activity_just_now() : t.unit === "min" ? m.activity_ago_min({ n: t.n }) : t.unit === "hour" ? m.activity_ago_hour({ n: t.n }) : t.unit === "day" ? m.activity_ago_day({ n: t.n }) : formatInstantDay(iso);
  return <time dateTime={iso} title={formatDateTime(iso)} className={cn("shrink-0 text-small text-faint tabular-nums", className)}>{text}</time>;
}
