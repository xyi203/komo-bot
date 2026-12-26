import type { BotRow, TaskSummary } from "@komo/protocol";
import { Link, useNavigate } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { chatRow, menuRoom } from "@/features/layout/bot-chat-list";
import { useExpanded } from "@/features/layout/expand-memory";
import { useSessionActions } from "@/features/sessions/session-actions";
import { WorkerMark, workerTitle, workerTone, workerToneLabel, workerToneText } from "@/features/sessions/worker";
import { formatChatTime } from "@/lib/format";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

/** 折起来的一组（做完的任务）：默认收起，展开 / 收起按 `id` 记住；`inside` 是正开着其中一个，那时展开。没有内容就不画。 */
export function Fold({ id, title, inside, children }: { id: string; title: string; inside: boolean; children: readonly ReactNode[] }) {
  const [open, setOpen] = useExpanded(id, inside ? id : null);
  if (!children.length) return null;
  return (
    <>
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className={cn(chatRow, "w-full text-left text-faint")}>
        <span className="grid size-4 shrink-0 place-items-center">
          <Icon name="right" className={cn("size-3 transition-transform", open && "rotate-90")} />
        </span>
        <span className="min-w-0 flex-1 truncate">{title}</span>
      </button>
      {open && children}
    </>
  );
}

/**
 * 资料页里的一个任务：图标带状态点、标题；要你管的（等你、没做成）行尾再写状态词，在跑的只看状态点。
 * 点进去就是这个任务的对话；右键或「⋯」归档、删除。
 */
export function TaskRow({ bot, worker, current, archived = false, onOpen }: { bot: BotRow; worker: TaskSummary; current: boolean; archived?: boolean; onOpen?: () => void }) {
  const navigate = useNavigate();
  const [menu, setMenu] = useState(false);
  const tone = archived ? undefined : workerTone(worker.state, worker.outcome);
  const title = workerTitle(worker.title, worker.handle);
  const status = tone === "waiting" || tone === "failed" ? workerToneLabel(tone) : undefined;
  // 正开着它时归档 / 删除了：回派它的那段对话，没有就回 bot
  const actions = useSessionActions({ id: worker.session, title, worker: true, archived, running: worker.state === "running" }, () => {
    if (!current) return;
    if (worker.dispatched_by) void navigate({ to: "/sessions/$sessionId", params: { sessionId: worker.dispatched_by } });
    else void navigate({ to: "/bots/$id", params: { id: bot.id } });
  });
  return (
    <div
      className="group/worker relative"
      onContextMenu={(event) => {
        event.preventDefault();
        setMenu(true);
      }}
    >
      <Link
        to="/sessions/$sessionId"
        params={{ sessionId: worker.session }}
        aria-current={current ? "page" : undefined}
        title={`${title}\n${formatChatTime(worker.ended_at ?? worker.started_at)}`}
        onClick={onOpen}
        className={cn(chatRow, menuRoom("worker", menu), archived ? "text-faint" : "text-text", current && "bg-active text-text")}
      >
        <WorkerMark tone={tone} ring="shadow-[0_0_0_1.5px_var(--color-surface)]" className={cn(archived && "text-faint")} />
        <span className="min-w-0 flex-1 truncate">{title}</span>
        {status && <span className={`shrink-0 text-small ${workerToneText(tone)}`}>{status}</span>}
      </Link>
      <DropdownMenu open={menu} onOpenChange={setMenu}>
        <DropdownMenuTrigger asChild>
          <IconButton
            name="more"
            size="sm"
            label={m.worker_menu({ title })}
            className="absolute top-1/2 right-1 size-6 -translate-y-1/2 rounded-full text-faint opacity-0 transition-opacity group-hover/worker:opacity-100 group-has-focus-visible/worker:opacity-100 hover:bg-active data-[state=open]:opacity-100 narrow:absolute [@media(hover:none)]:opacity-100"
          />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" size="compact" onCloseAutoFocus={(event) => event.preventDefault()}>
          {actions.items}
        </DropdownMenuContent>
      </DropdownMenu>
      {actions.dialog}
    </div>
  );
}
