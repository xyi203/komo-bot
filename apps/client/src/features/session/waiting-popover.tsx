import { deleteAutomation, fetchAutomation, keys, useAutomations, useMatters, useMonitors } from "@komo/api";
import type { SessionSummary } from "@komo/protocol";
import * as Sheet from "@radix-ui/react-dialog";
import { useQueries, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useEffect, useMemo, useRef, useState } from "react";
import { Icon } from "@/components/icon";
import { waitingFor } from "@/features/activity/waiting";
import { formatWhen } from "@/features/goals/model";
import { matchesMonitor } from "@/features/goals/waits";
import { WorkerMark, workerTitle } from "@/features/sessions/worker";
import { errorText } from "@/lib/errors";
import { formatElapsed } from "@/lib/format";
import { useNarrow, useNow } from "@/lib/hooks";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

/** 会话头「等待中」弹层：本会话待触发的一次性 automation、活着的 monitor、还没交回的 worker。 */
export function WaitingPopover({ sessionId, kids }: { sessionId: string; kids: readonly SessionSummary[] }) {
  const [open, setOpen] = useState(false);
  const [removing, setRemoving] = useState<string | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const queryClient = useQueryClient();
  const narrow = useNarrow();

  // 角标只算这段对话自己的：一轮中途挂的监听、建的定时随工具调用（含脚本里的子调用）做完失效重取，
  // 一轮结束随 `run.*` 再取一次（useSessionEvents，见 @komo/api 的 side-scope.ts）；空闲时不再每 15 秒取
  const automations = useAutomations(false, true, false);
  const monitorsQuery = useMonitors(false, true, false);
  // 与动态页「追踪中」同一个筛选（features/activity/waiting.ts）
  const { wakes, monitors } = useMemo(
    () => waitingFor({ automations: automations.data, monitors: monitorsQuery.data }, () => false, sessionId),
    [automations.data, monitorsQuery.data, sessionId],
  );
  const matters = useMatters(true, open && (monitors.length > 0 || wakes.some((w) => !!w.item)));
  const itemTitles = useMemo(
    () => new Map((matters.data ?? []).map((item) => [item.id, item.title])),
    [matters.data],
  );
  const wakeDetails = useQueries({
    queries: wakes.map((wake) => ({
      queryKey: keys.automation(wake.id),
      queryFn: () => fetchAutomation(wake.id),
      enabled: open,
      staleTime: 30_000,
      retry: false,
    })),
  });
  const detailById = useMemo(() => {
    const map = new Map<string, string>();
    wakes.forEach((wake, index) => {
      const prompt = wakeDetails[index]?.data?.prompt?.trim();
      if (prompt) map.set(wake.id, prompt);
    });
    return map;
  }, [wakes, wakeDetails]);

  const total = wakes.length + monitors.length + kids.length;
  const now = useNow(open && kids.length > 0);

  useEffect(() => {
    // 窄屏的底部弹层由 Radix 管遮罩点击和 Esc；弹层在 portal 里，这里的「点外面就关」会把点弹层也当成点外面
    if (!open || narrow) return;
    const onPointerDown = (event: MouseEvent) => {
      if (box.current && !box.current.contains(event.target as Node)) setOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open, narrow]);

  if (total === 0) return null;

  const removeWake = async (id: string) => {
    if (removing) return;
    setRemoving(id);
    try {
      await deleteAutomation(id);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: keys.automations }),
        queryClient.invalidateQueries({ queryKey: keys.matters }),
        queryClient.invalidateQueries({ queryKey: keys.activity }),
      ]);
    } catch (error) {
      showToast(m.automation_delete_error({ message: errorText(error) }));
    } finally {
      setRemoving(null);
    }
  };

  const sections = (
    <>
      {wakes.length > 0 && (
        <section>
          <h3 className="m-0 mb-1.5 text-small font-medium text-faint">
            {m.waiting_automations()} · {wakes.length}
          </h3>
          <ul className="m-0 divide-y divide-rule list-none p-0">
            {wakes.map((wake) => {
              const note = detailById.get(wake.id);
              const showNote = note && note !== wake.title;
              return (
                <li key={wake.id} className="flex items-start gap-2 py-2 first:pt-0 last:pb-0">
                  <div className="min-w-0 flex-1">
                    <div className="flex items-baseline gap-1.5 text-label leading-5 text-text">
                      <span className="min-w-0 truncate font-medium narrow:line-clamp-2 narrow:whitespace-normal">{wake.title}</span>
                      <span className="shrink-0 font-mono text-small text-faint">#{wake.id}</span>
                    </div>
                    {showNote && <p className="mt-0.5 mb-0 line-clamp-2 text-small leading-4.5 text-muted [overflow-wrap:anywhere]">{note}</p>}
                    <div className="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-small text-faint tabular-nums">
                      <span>{formatWhen(wake.next ?? wake.schedule)}</span>
                      {wake.item && (
                        <Link
                          to="/goals/$id"
                          params={{ id: wake.item }}
                          onClick={() => setOpen(false)}
                          className="inline-flex items-center gap-0.5 text-muted no-underline hover:text-text hover:underline"
                        >
                          <Icon name="target" className="size-3" />
                          <span className="max-w-44 truncate">{itemTitles.get(wake.item) ?? wake.item}</span>
                        </Link>
                      )}
                    </div>
                  </div>
                  <button
                    type="button"
                    disabled={removing === wake.id}
                    aria-label={m.automation_delete()}
                    title={m.automation_delete()}
                    onClick={() => void removeWake(wake.id)}
                    className="grid size-7 shrink-0 cursor-pointer place-items-center rounded-sm text-faint transition-colors hover:bg-negative-pale hover:text-negative disabled:cursor-progress disabled:opacity-50"
                  >
                    <Icon name="trash" className="size-3.5" />
                  </button>
                </li>
              );
            })}
          </ul>
        </section>
      )}
      {monitors.length > 0 && (
        <section className={cn(wakes.length > 0 && "mt-3 border-t border-rule pt-2.5")}>
          <h3 className="m-0 mb-1.5 text-small font-medium text-faint">
            {m.waiting_monitors()} · {monitors.length}
          </h3>
          <ul className="m-0 divide-y divide-rule list-none p-0">
            {monitors.map((mon) => (
              <li key={mon.handle} className="py-2 first:pt-0 last:pb-0">
                <div className="flex items-baseline gap-1.5 text-label leading-5 text-text">
                  <span className="min-w-0 truncate font-medium">{mon.title || mon.command}</span>
                </div>
                {matters.data?.filter((item) => item.triggers?.some((trigger) => matchesMonitor(trigger, mon))).map((item) => (
                  <Link key={item.id} to="/goals/$id" params={{ id: item.id }} onClick={() => setOpen(false)} className="block truncate text-small text-muted hover:underline">
                    {item.title}
                  </Link>
                ))}
                <p className="mt-0.5 mb-0 text-small text-faint tabular-nums">{formatWhen(mon.deadline)}</p>
              </li>
            ))}
          </ul>
        </section>
      )}
      {kids.length > 0 && (
        <section className={cn((wakes.length > 0 || monitors.length > 0) && "mt-3 border-t border-rule pt-2.5")}>
          <h3 className="m-0 mb-1.5 text-small font-medium text-faint">
            {m.waiting_tasks()} · {kids.length}
          </h3>
          <ul className="m-0 divide-y divide-rule list-none p-0">
            {kids.map((kid) => (
              <li key={kid.session} className="py-1.5 first:pt-0 last:pb-0">
                <Link
                  to="/sessions/$sessionId"
                  params={{ sessionId: kid.session }}
                  onClick={() => setOpen(false)}
                  className="group/kid flex items-center gap-2 text-label leading-5 narrow:min-h-11 text-muted no-underline hover:text-text"
                >
                  <WorkerMark tone="running" ring="shadow-[0_0_0_1.5px_var(--color-surface)]" />
                  <span className="min-w-0 flex-1 truncate text-text group-hover/kid:underline narrow:line-clamp-2 narrow:whitespace-normal">{workerTitle(kid.title, kid.task)}</span>
                  {kid.task && <span className="shrink-0 font-mono text-small text-faint">#{kid.task}</span>}
                  <span className="shrink-0 text-small tabular-nums">{formatElapsed(kid.created_at, now)}</span>
                  <Icon name="right" className="size-3.5 shrink-0" />
                </Link>
              </li>
            ))}
          </ul>
        </section>
      )}
    </>
  );

  return (
    <div ref={box} className="relative">
      <button
        type="button"
        aria-expanded={open}
        aria-haspopup="dialog"
        onClick={() => setOpen((v) => !v)}
        className={cn(
          "inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-full bg-surface px-2.5 text-label text-muted shadow-[0_0_0_1px_rgb(0_0_0/0.1)] transition-colors hover:bg-hover-on-white hover:text-text",
          open && "bg-hover-on-white text-text",
        )}
      >
        <Icon name="clock" className="size-3.5 text-wait-dot" />
        <span className="tabular-nums">{m.session_waiting_button({ count: total })}</span>
      </button>
      {open && !narrow && (
        <div
          role="dialog"
          aria-label={m.session_waiting_title()}
          className="absolute top-full right-0 z-30 mt-1.5 max-h-[min(420px,70vh)] w-[min(360px,calc(100vw-32px))] overflow-y-auto rounded-card bg-surface p-3 shadow-[0_0_0_1px_rgb(0_0_0/0.12),0_8px_24px_rgb(0_0_0/0.12)]"
        >
          {sections}
        </div>
      )}
      {narrow && (
        // 窄屏：按钮在顶栏中间，往左展开的弹层会出屏；改成和模型胶囊一样的底部弹层，带遮罩和正文分开
        <Sheet.Root open={open} onOpenChange={setOpen}>
          <Sheet.Portal>
            <Sheet.Overlay className="fixed inset-0 z-40 bg-[rgb(0_0_0/0.32)] data-[state=open]:animate-[fade-in_180ms_ease]" />
            <Sheet.Content
              aria-describedby={undefined}
              className="fixed inset-x-0 bottom-0 z-45 max-h-[80dvh] overflow-y-auto rounded-t-dialog bg-surface px-5 pb-[max(1rem,var(--safe-bottom))] text-text shadow-[var(--shadow-ring),0_-12px_40px_rgb(0_0_0/0.14)] outline-none data-[state=open]:animate-[sheet-up_220ms_var(--ease-out-expo)]"
            >
              <div aria-hidden="true" className="mx-auto mt-2 h-1 w-9 rounded-full bg-active" />
              <Sheet.Title className="m-0 pt-3 pb-2 text-label font-medium text-muted">{m.session_waiting_title()}</Sheet.Title>
              {sections}
            </Sheet.Content>
          </Sheet.Portal>
        </Sheet.Root>
      )}
    </div>
  );
}
