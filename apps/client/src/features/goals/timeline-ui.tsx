import type { BotRow } from "@komo/protocol";
import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { Icon, type IconName } from "@/components/icon";
import { BotAvatar } from "@/features/bots/bot-avatar";
import { formatDateTime } from "@/lib/format";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

/** 详情页左上「← 返回动态」。 */
export function BackLink({ tab }: { tab?: "done" }) {
  return (
    <Link to="/activity" search={tab ? { tab } : {}} className="-ml-1.5 inline-flex min-h-9 items-center gap-1 rounded-control px-1.5 text-label text-muted no-underline hover:bg-hover-on-white hover:text-text">
      <Icon name="arrow-left" className="size-3.5" />
      {m.detail_back()}
    </Link>
  );
}

export type ChipTarget = { session: string } | { worker: string } | { goal: string } | { automations: true } | { none: true };

/** 关联的 worker / 监听 / 会话的小芯片。 */
export function Chip({ icon, mark, children, title, to }: { icon?: IconName; mark?: ReactNode; children: ReactNode; title?: string; to: ChipTarget }) {
  const cls = "inline-flex min-h-8 max-w-full items-center gap-1.5 rounded-control border border-border bg-surface px-2.5 text-label text-text no-underline transition-colors hover:bg-hover-on-white";
  const body = (<>{mark ?? (icon && <Icon name={icon} className="size-3.5 shrink-0 text-muted" />)}<span className="min-w-0 truncate">{children}</span></>);
  if ("session" in to) return <Link to="/sessions/$sessionId" params={{ sessionId: to.session }} className={cls} title={title}>{body}</Link>;
  if ("worker" in to) return <Link to="/activity/worker/$session" params={{ session: to.worker }} className={cls} title={title}>{body}</Link>;
  if ("automations" in to) return <Link to="/automations" className={cls} title={title}>{body}</Link>;
  if ("goal" in to) return <Link to="/goals/$id" params={{ id: to.goal }} className={cls} title={title}>{body}</Link>;
  return <span className={cls} title={title}>{body}</span>;
}

/** 竖线串起来的时间线：旧的在上。 */
export function Rail({ children }: { children: ReactNode }) {
  return <ol className="relative m-0 mt-6 flex list-none flex-col gap-3 p-0 before:absolute before:top-3 before:bottom-3 before:left-[27px] before:w-px before:bg-control narrow:before:left-[23px]">{children}</ol>;
}

function At({ iso }: { iso: string }) {
  return <time dateTime={iso} title={formatDateTime(iso)} className="ml-auto shrink-0 text-small text-faint tabular-nums">{formatDateTime(iso)}</time>;
}

/** 一张卡：头像、名字、时间，下面是正文（进度说明、完成汇报、交回）。 */
export function Card({ bot, icon = "edit", name, at, tone, children }: { bot?: Pick<BotRow, "name" | "avatar">; icon?: IconName; name: string; at: string; tone?: "check"; children: ReactNode }) {
  return (
    <li className={cn("relative rounded-card border border-border bg-surface px-4 py-3.5 narrow:px-3", tone === "check" && "bg-raised")}>
      <div className="flex min-w-0 items-center gap-2.5">
        {bot ? <BotAvatar bot={bot} className="size-6 text-small" /> : <span className="grid size-6 shrink-0 place-items-center rounded-full bg-active text-muted"><Icon name={icon} className="size-3.5" /></span>}
        <span className="min-w-0 truncate text-body font-medium">{name}</span>
        <At iso={at} />
      </div>
      <div className="mt-2 min-w-0 text-body text-text">{children}</div>
    </li>
  );
}

/** 一条细行：状态变化、派出 worker 之类，没有正文。 */
export function Line({ bot, icon, at, children }: { bot?: Pick<BotRow, "name" | "avatar">; icon?: ReactNode; at: string; children: ReactNode }) {
  return (
    <li className="relative flex min-h-11 min-w-0 items-center gap-2.5 rounded-card border border-rule bg-surface px-4 py-2 text-label text-muted narrow:px-3">
      {bot ? <BotAvatar bot={bot} className="size-6 text-small" /> : <span className="grid size-6 shrink-0 place-items-center rounded-full bg-active">{icon}</span>}
      <span className="min-w-0 flex-1 truncate">{children}</span>
      <At iso={at} />
    </li>
  );
}
