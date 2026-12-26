import { useActivity, useBots } from "@komo/api";
import type { ActivityAttention, ActivityItemRow, ActivityWorker, BotRow } from "@komo/protocol";
import { Link, useSearch } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { Icon } from "@/components/icon";
import { BlockError, EmptyFrame, Page, SkeletonRows } from "@/components/page";
import { BotAvatar } from "@/features/bots/bot-avatar";
import { statusLabel } from "@/features/items/model";
import { Count } from "@/features/layout/sidebar";
import { workerPreview, workerTitle, workerTone, workerToneLabel, workerToneText } from "@/features/sessions/worker";
import { errorText } from "@/lib/errors";
import { formatElapsed } from "@/lib/format";
import { useNow } from "@/lib/hooks";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { attentionSession, byTimeDesc, checkNote, workerTime } from "./board";
import { When } from "./when";

/** 「做完的」先列这么多条，其余点「再显示 N 条」原地展开。 */
const DONE_PAGE = 12;

type Target = { session: string } | { goal: string } | { bot: string };

/** 一行：谁、什么事、一句话、多久前。点进去就是那件事本身（任务的对话、事项、bot 的主对话）。 */
function Row({ bot, title, line, tone = "text-muted", time, to }: { bot?: BotRow; title: string; line?: string; tone?: string; time?: string; to: Target }) {
  const body = (
    <>
      {bot ? <BotAvatar bot={bot} /> : <span className="grid size-9 shrink-0 place-items-center rounded-full bg-active text-muted"><Icon name="worker" /></span>}
      <span className="min-w-0 flex-1">
        <span className="block truncate text-read leading-5.5 text-text">{title}</span>
        {line && <span className={cn("block truncate text-label", tone)}>{line}</span>}
      </span>
      <When iso={time} className="self-start pt-0.5" />
    </>
  );
  const cls = "flex min-h-16 min-w-0 items-center gap-3 border-b border-rule px-4 py-2.5 no-underline transition-colors last:border-b-0 hover:bg-hover-on-white";
  if ("session" in to) return <Link to="/sessions/$sessionId" params={{ sessionId: to.session }} className={cls}>{body}</Link>;
  if ("goal" in to) return <Link to="/goals/$id" params={{ id: to.goal }} className={cls}>{body}</Link>;
  return <Link to="/bots/$id" params={{ id: to.bot }} className={cls}>{body}</Link>;
}

function Section({ title, count, children }: { title: string; count?: ReactNode; children: ReactNode }) {
  return (
    <section aria-label={title} className="mt-7 first:mt-0">
      <h2 className="m-0 mb-2 flex items-center gap-2 px-1 text-label font-medium text-muted">
        {title}
        {count}
      </h2>
      <div className="overflow-hidden rounded-card bg-card shadow-ring">{children}</div>
    </section>
  );
}

/**
 * 收件箱（docs/web.md「/activity」）：单个 `GET /v1/activity` 聚合。「等你」是提问和停住的运行，和侧栏的数一致；
 * 下面是 bot 提的建议、正在做的任务。做完的收在右上角的按钮里（`?tab=done`），没做成的标红。事项本身在看板上（/goals）。
 */
export function ActivityPage() {
  const showDone = useSearch({ from: "/_app/activity/" }).tab === "done";
  const activity = useActivity(undefined, showDone ? DONE_PAGE : 1);
  const bots = useBots().data?.bots ?? [];
  const now = useNow(true);
  const data = activity.data;
  const total = data ? (data.done.total ?? data.done.items.length + data.done.workers.length) : 0;
  const botOf = (id?: string) => bots.find((bot) => bot.id === id);

  const attentionRow = (item: ActivityAttention) => {
    const session = attentionSession(item);
    const main = bots.find((bot) => bot.session === session);
    if (item.kind === "ask") {
      const to: Target = main ? { bot: main.id } : session ? { session } : { goal: item.ask.matter };
      return <Row key={`${item.ask.matter}:${item.ask.question.id}`} bot={botOf(item.bot_id)} title={item.ask.title} line={item.ask.question.body} tone={workerToneText("waiting")} time={item.ask.question.created_at} to={to} />;
    }
    if (item.kind === "intervention") {
      const { intervention, matter_title } = item;
      return <Row key={intervention.handle} bot={main} title={matter_title || m.inbox_stuck()} line={intervention.question} tone={workerToneText("waiting")} time={intervention.created_at} to={main ? { bot: main.id } : { session: intervention.session }} />;
    }
    const { suggestion } = item;
    return <Row key={suggestion.id} bot={botOf(suggestion.agent)} title={suggestion.title} line={suggestion.why} time={suggestion.created_at} to={{ bot: suggestion.agent }} />;
  };

  const workerRow = (row: ActivityWorker) => {
    const { task, bot_id } = row;
    const tone = workerTone(task.state, task.outcome);
    const label = tone === "done" ? undefined : workerToneLabel(tone);
    const elapsed = tone === "running" ? formatElapsed(task.started_at, now) : undefined;
    const line = [label, elapsed, workerPreview(task.last_message)].filter(Boolean).join(" · ");
    return <Row key={task.session} bot={botOf(bot_id)} title={workerTitle(task.title, task.handle)} line={line || m.worker_tone_done()} tone={tone === "failed" ? workerToneText(tone) : undefined} time={workerTime(row)} to={{ session: task.session }} />;
  };

  const itemRow = ({ matter, attached_count: count, time }: ActivityItemRow, live: boolean) => (
    <Row
      key={matter.id}
      bot={botOf(matter.assignee) ?? bots.find((bot) => bot.default)}
      title={matter.title}
      line={live ? m.board_live({ count }) : [statusLabel(matter.status), checkNote(matter)].filter(Boolean).join(" · ")}
      time={time}
      to={{ goal: matter.id }}
    />
  );

  const waiting = data?.attention.filter((item) => item.kind !== "suggestion") ?? [];
  const suggestions = data?.attention.filter((item) => item.kind === "suggestion") ?? [];
  const live = data?.tracked.items.filter((row) => row.attached_live) ?? [];
  const working = live.length + (data?.tracked.workers.length ?? 0);
  const done = data && showDone
    ? [
        ...data.done.items.map((row) => ({ time: row.time, node: itemRow(row, false) })),
        ...data.done.workers.map((row) => ({ time: workerTime(row), node: workerRow(row) })),
      ].sort(byTimeDesc((entry) => entry.time))
    : [];
  const empty = !!data && (showDone ? !done.length : !waiting.length && !suggestions.length && !working);

  return (
    <Page
      title={m.nav_activity()}
      actions={
        <Link
          to="/activity"
          search={showDone ? {} : { tab: "done" }}
          replace
          aria-current={showDone ? "page" : undefined}
          className={cn("inline-flex h-9 items-center gap-1.5 rounded-full px-4 text-label font-medium no-underline shadow-ring transition-colors narrow:h-11", showDone ? "bg-active text-text" : "bg-card text-muted hover:bg-hover-on-white hover:text-text")}
        >
          {m.activity_tab_done()}
          {total > 0 && <span className="tabular-nums">{total}</span>}
        </Link>
      }
    >
      <div className="mx-auto max-w-190">
        {activity.isError && <BlockError message={m.activity_error({ message: errorText(activity.error) })} onRetry={() => void activity.refetch()} />}
        {activity.isPending && <SkeletonRows count={3} />}
        {empty && !activity.isError && <EmptyFrame>{showDone ? m.activity_done_empty() : m.inbox_empty()}</EmptyFrame>}
        {showDone ? (
          <>
            {done.length > 0 && <Section title={m.activity_tab_done()}>{done.map((entry) => entry.node)}</Section>}
            {activity.hasNextPage && (
              <button type="button" disabled={activity.isFetching} onClick={() => void activity.fetchNextPage()} className="mt-3 inline-flex min-h-10 cursor-pointer items-center gap-1 rounded-full px-3 text-label text-muted hover:bg-hover-on-white hover:text-text">
                {m.activity_show_more({ count: Math.min(DONE_PAGE, Math.max(1, total - done.length)) })}
                <Icon name="down" className="size-3.5" />
              </button>
            )}
          </>
        ) : (
          <>
            {waiting.length > 0 && <Section title={m.inbox_section_waiting()} count={<Count n={waiting.length} />}>{waiting.map(attentionRow)}</Section>}
            {suggestions.length > 0 && <Section title={m.inbox_section_suggestions()} count={<span className="tabular-nums">{suggestions.length}</span>}>{suggestions.map(attentionRow)}</Section>}
            {working > 0 && (
              <Section title={m.inbox_section_working()} count={<span className="tabular-nums">{working}</span>}>
                {live.map((row) => itemRow(row, true))}
                {data?.tracked.workers.map(workerRow)}
              </Section>
            )}
          </>
        )}
      </div>
    </Page>
  );
}
