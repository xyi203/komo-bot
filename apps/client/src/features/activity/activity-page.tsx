import { useActivity } from "@komo/api";
import type { ActivityAttention, ActivityCronRun, ActivityItemRow, ActivityMonitor, ActivityWorker, AutomationSummary } from "@komo/protocol";
import { Link, useNavigate, useSearch } from "@tanstack/react-router";
import { Fragment, useState, type ReactNode } from "react";
import { Icon, type IconName } from "@/components/icon";
import { BlockError, EmptyFrame, Page, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { SuggestionCard } from "@/features/bots/suggestion-card";
import { AskCard } from "@/features/goals/ask-card";
import { GoalNewDialog } from "@/features/goals/goal-new";
import { displayLabel, displayTone, formatInstantDay, formatWhen, statusLabel, taskLabel } from "@/features/goals/model";
import { Pill, SectionTitle } from "@/features/goals/parts";
import { WorkerMark, workerTitle, workerTone } from "@/features/sessions/worker";
import { errorText } from "@/lib/errors";
import { formatDateTime, formatElapsed } from "@/lib/format";
import { useNow } from "@/lib/hooks";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { byTimeDesc, checkNote, workerTime } from "./board";
import { IssueCard } from "./issue-actions";
import { extraDetail } from "./monitor";
import { monitorStatusText } from "./monitor-detail";
import { shortAgo } from "./time";

type Tab = "tracked" | "done";
type Entry = { id: string; time: string; node: ReactNode };

/** 「已完成」先列这么多条，其余点「再显示 N 条」原地展开。 */
const DONE_PAGE = 8;

/** 时间写人话；悬停看完整时刻。 */
function When({ iso, className }: { iso?: string; className?: string }) {
  if (!iso) return null;
  const t = shortAgo(iso);
  if (!t) return null;
  const text = t.unit === "now" ? m.activity_just_now() : t.unit === "min" ? m.activity_ago_min({ n: t.n }) : t.unit === "hour" ? m.activity_ago_hour({ n: t.n }) : t.unit === "day" ? m.activity_ago_day({ n: t.n }) : formatInstantDay(iso);
  return <time dateTime={iso} title={formatDateTime(iso)} className={cn("shrink-0 text-small text-faint tabular-nums", className)}>{text}</time>;
}

/** 一行：状态图标、#编号、标题（单行截断）、行尾小计数 / 状态、相对时间。 */
const childRow = "-mx-2 flex min-h-10 min-w-0 items-center gap-x-2.5 rounded-inner px-2 py-1.5 text-body leading-5 text-text no-underline transition-colors hover:bg-hover-on-white";
const Num = ({ n }: { n?: string | number }) => (n ? <span className="shrink-0 text-label text-faint tabular-nums">#{n}</span> : null);
type RowLink = { worker: string } | { monitor: string } | { automations: true };

/** 子行（单列）：图标、标题（截断，悬停看全）、状态、时间。 */
function Child({ icon, num, title, place, status, statusTitle, time, to }: { icon: ReactNode; num?: string; title: string; place?: string; status?: string; statusTitle?: string; time?: string; to?: RowLink }) {
  const body = (
    <>
      {icon}
      <Num n={num} />
      <span className="flex min-w-0 flex-1 items-baseline gap-x-2" title={[title, place].filter(Boolean).join("\n")}>
        <span className="min-w-0 truncate">{title}</span>
        {place && <span className="max-w-[45%] shrink-0 truncate text-small text-faint">{place}</span>}
      </span>
      {status && <span className="max-w-[40%] shrink-0 truncate text-small text-muted narrow:hidden" title={statusTitle ?? status}>{status}</span>}
      <When iso={time} />
    </>
  );
  if (to && "worker" in to) return <Link to="/activity/worker/$session" params={{ session: to.worker }} className={childRow}>{body}</Link>;
  if (to && "monitor" in to) return <Link to="/activity/monitor/$handle" params={{ handle: to.monitor }} className={childRow}>{body}</Link>;
  if (to) return <Link to="/automations" className={childRow}>{body}</Link>;
  return <div className={childRow}>{body}</div>;
}

const Glyph = ({ name }: { name: IconName }) => <span className="grid size-4 shrink-0 place-items-center text-muted"><Icon name={name} className="size-3.5" /></span>;

function WorkerChild({ worker: { task, bot_name }, now }: { worker: ActivityWorker; now: number }) {
  const tone = workerTone(task.state, task.outcome);
  const running = tone === "running";
  const status = [taskLabel(task, tone === "waiting"), (task.ended_at || running) && formatElapsed(task.started_at, task.ended_at ? Date.parse(task.ended_at) : now), bot_name].filter(Boolean).join(" · ");
  return <Child icon={<WorkerMark tone={tone} ring="shadow-[0_0_0_1.5px_var(--color-surface)]" />} num={task.handle} title={task.title || workerTitle(task.title, task.handle)} status={status} time={workerTime({ task })} to={{ worker: task.session }} />;
}

/** 监听一行：标题、所在会话（淡色，单独一段，不和标题拼成一句）、按界面语言的状态；点进去是监听详情。 */
function MonitorChild({ item: { monitor, place }, now }: { item: ActivityMonitor; now: number }) {
  const ended = monitor.state === "ended";
  const status = monitorStatusText(monitor, now);
  return (
    <Child icon={<Glyph name="loop" />} title={monitor.title || monitor.command} place={place ? m.activity_in_chat({ title: place }) : undefined} status={status}
      statusTitle={[status, extraDetail(status, monitor.detail)].filter(Boolean).join("\n")} time={ended ? (monitor.ended_at ?? monitor.started_at) : monitor.started_at} num={monitor.handle} to={{ monitor: monitor.handle.replace(/^#/, "") }} />
  );
}

function WakeChild({ wake }: { wake: AutomationSummary }) {
  return <Child icon={<Glyph name="clock" />} title={wake.title} status={m.activity_wake_at({ when: formatWhen(wake.next ?? wake.schedule) })} to={{ automations: true }} />;
}

function CronRunChild({ run }: { run: ActivityCronRun }) {
  const status = run.status === "waiting" ? m.goal_task_waiting() : run.status === "skipped" ? m.activity_skipped() : run.status === "ok" ? m.bg_outcome_done() : m.activity_failed();
  return <Child icon={<Glyph name="clock" />} title={run.title} status={[status, run.error].filter(Boolean).join(" · ")} time={run.at} to={{ automations: true }} />;
}

/** 事项的状态图标：进行中靶心、等待中黄、做完勾、搁置 / 放弃 / 不再追踪叉。 */
export function MatterMark({ state }: { state: string }) {
  const [name, tone]: [IconName, string] = state === "done" ? ["check", "text-muted"] : state === "waiting" ? ["target", "text-wait-dot"] : state === "active" ? ["target", "text-accent"] : ["x", "text-faint"];
  return <span role="img" aria-label={statusLabel(state as never)} className={cn("grid size-4 shrink-0 place-items-center", tone)}><Icon name={name} className="size-3.5" /></span>;
}

/** 事项一行：状态图标、#编号、标题、药丸、挂着的计数（在跑的带点）、时间。不展开子行。 */
function MatterRow({ row }: { row: ActivityItemRow }) {
  const { matter, status, attached_count: count, attached_live: live, time } = row;
  const closed = matter.state !== "active" && matter.state !== "waiting";
  const sub = closed ? checkNote(matter) : matter.done_means || matter.standard;
  return (
    <li className="py-0.5">
      <Link to="/goals/$id" params={{ id: matter.id }} className={childRow}>
        <MatterMark state={matter.state} />
        <Num n={matter.number} />
        <span className="min-w-0 flex-1 truncate" title={[matter.title, sub].filter(Boolean).join("\n")}>{matter.title}</span>
        {!closed && status.display !== "in_progress" && <Pill tone={displayTone(status)}>{displayLabel(status.display)}</Pill>}
        {count > 0 && (
          <span title={m.activity_row_attached({ count })} className="inline-flex shrink-0 items-center gap-1 text-small text-muted tabular-nums">
            {live ? <span aria-hidden="true" className="size-1.5 rounded-full bg-accent" /> : <Icon name="worker" className="size-3.5 text-faint" />}
            {count}
          </span>
        )}
        <When iso={time} />
      </Link>
    </li>
  );
}

function AttentionCard({ item }: { item: ActivityAttention }) {
  switch (item.kind) {
    case "ask":
      return (
        <>
          <Link to="/goals/$id" params={{ id: item.ask.matter }} className="mb-1.5 block truncate text-label text-muted no-underline hover:text-text" title={item.ask.title}>
            {item.bot_name} · {item.ask.title}
          </Link>
          <AskCard matter={item.ask.matter} question={item.ask.question} />
        </>
      );
    case "intervention":
      return (
        <>
          {item.matter && (
            <Link to="/goals/$id" params={{ id: item.matter }} className="mb-1.5 block truncate text-label text-muted no-underline hover:text-text" title={item.matter_title || item.matter}>
              {item.matter_title || item.matter}
            </Link>
          )}
          <IssueCard item={item.intervention} />
        </>
      );
    case "suggestion":
      return (
        <ul className="m-0 list-none p-0">
          <SuggestionCard suggestion={item.suggestion} />
        </ul>
      );
  }
}

function attentionKey(item: ActivityAttention): string {
  switch (item.kind) {
    case "ask":
      return `ask-${item.ask.matter}-${item.ask.question.id}`;
    case "intervention":
      return `help-${item.intervention.handle}`;
    case "suggestion":
      return item.suggestion.id;
  }
}

function Section({ title, count, children, className }: { title: string; count?: number; children: ReactNode; className?: string }) {
  return (
    <section aria-label={title} className={cn("mt-8 first:mt-6", className)}>
      <SectionTitle count={count}>{title}</SectionTitle>
      {children}
    </section>
  );
}

/**
 * 动态页（docs/web.md「/activity」）：单个 `GET /v1/activity` 聚合，两个标签。
 * 「追踪中」最上面是等你处理（提问、介入、建议），下面是其余追踪中的事项（NeedsYou 事项已进等你处理，
 * 不在此重复），再是没挂事项的后台任务、监听、一次性定时；「已完成」按时间倒序列结了的事项、
 * 做完的后台任务、结束的监听与非内置重复定时的最近一次执行。
 */
export function ActivityPage() {
  const search = useSearch({ from: "/_app/activity/" });
  const navigate = useNavigate();
  const tab: Tab = search.tab === "done" ? "done" : "tracked";
  const setTab = (next: Tab) => void navigate({ to: "/activity", search: next === "done" ? { tab: "done" } : {}, replace: true });
  const [creating, setCreating] = useState(false);
  const activity = useActivity(undefined, tab === "done" ? DONE_PAGE : 1);
  const now = useNow(true);
  const data = activity.data;
  const loading = activity.isPending;

  const attention = data?.attention ?? [];
  const tracked = data?.tracked;
  const trackedItems = tracked?.items ?? [];
  const trackedWorkers = tracked?.workers ?? [];
  const trackedMonitors = tracked?.monitors ?? [];
  const trackedWakes = tracked?.wakes ?? [];
  const loose = trackedWorkers.length + trackedMonitors.length + trackedWakes.length;
  const trackedCount = attention.length + trackedItems.length + loose;

  const done: Entry[] = data && tab === "done"
    ? [
        ...data.done.items.map((row) => ({ id: "item-" + row.matter.id, time: row.time, node: <MatterRow row={row} /> })),
        ...data.done.workers.map((w) => ({ id: w.task.session, time: workerTime(w), node: <WorkerChild worker={w} now={now} /> })),
        ...data.done.monitors.map((x) => ({ id: "mon-" + x.monitor.handle, time: x.monitor.ended_at ?? x.monitor.started_at, node: <MonitorChild item={x} now={now} /> })),
        ...data.done.cron_runs.map((r) => ({ id: "job-" + r.id, time: r.at, node: <CronRunChild run={r} /> })),
      ].sort(byTimeDesc((e) => e.time))
    : [];

  const labels: Record<Tab, string> = { tracked: m.activity_tab_tracked(), done: m.activity_tab_done() };
  const history = data?.done;
  const total = history ? history.total ?? (history.items.length + history.workers.length + history.monitors.length + history.cron_runs.length) : 0;
  const counts: Record<Tab, number> = { tracked: trackedCount, done: total };
  const empty = tab === "tracked" ? !trackedCount : !done.length;

  return (
    <Page
      title={m.nav_activity()}
      actions={
        <Button onClick={() => setCreating(true)}>
          <Icon name="plus" className="size-4" />
          {m.activity_new_item()}
        </Button>
      }
    >
      <div className="max-w-190">
        <div role="tablist" aria-label={m.nav_activity()} className="flex gap-x-6 border-b border-rule">
          {(["tracked", "done"] as const).map((key) => (
            <button key={key} type="button" role="tab" aria-selected={tab === key} onClick={() => setTab(key)}
              className={cn("-mb-px flex min-h-11 cursor-pointer items-center gap-1.5 border-b-2 text-body", tab === key ? "border-accent font-medium text-text" : "border-transparent text-muted hover:text-text")}>
              {labels[key]}
              {counts[key] > 0 && <span className="text-small font-normal text-muted tabular-nums">{counts[key]}</span>}
            </button>
          ))}
        </div>
        {activity.isError && <BlockError message={m.activity_error({ message: errorText(activity.error) })} onRetry={() => void activity.refetch()} />}
        {empty && (loading ? <SkeletonRows count={3} /> : !activity.isError && <EmptyFrame className="mt-6">{tab === "tracked" ? m.activity_tracked_empty() : m.activity_done_empty()}</EmptyFrame>)}
        {tab === "tracked" ? (
          <>
            {!loading && attention.length === 0 && trackedCount > 0 && <p className="m-0 mt-6 text-body text-muted">{m.activity_nothing_needs_you()}</p>}
            {attention.length > 0 && (
              <section aria-label={m.activity_attention()} className="mt-6 rounded-card bg-pill-wait-bg/45 p-4 shadow-[0_0_0_1px_var(--color-wait-dot)] narrow:-mx-1 narrow:p-3">
                <h2 className="m-0 flex items-center gap-2 text-section-title font-semibold">
                  <span aria-hidden="true" className="size-2.5 rounded-full bg-wait-dot" />
                  {m.activity_attention()}
                  <span className="text-body font-normal text-muted tabular-nums">{attention.length}</span>
                </h2>
                <ul className="m-0 mt-3 flex list-none flex-col gap-3 p-0">
                  {attention.map((item) => <li key={attentionKey(item)}><AttentionCard item={item} /></li>)}
                </ul>
              </section>
            )}
            {trackedItems.length > 0 && (
              <Section title={m.activity_section_items()} count={trackedItems.length}>
                <ul className="m-0 mt-1 list-none p-0">
                  {trackedItems.map((row) => <MatterRow key={row.matter.id} row={row} />)}
                </ul>
              </Section>
            )}
            {loose > 0 && (
              <Section title={m.activity_section_loose()} count={loose}>
                <div className="mt-1 flex flex-col">
                  {trackedWorkers.map((w) => <WorkerChild key={w.task.session} worker={w} now={now} />)}
                  {trackedMonitors.map((x) => <MonitorChild key={x.monitor.handle} item={x} now={now} />)}
                  {trackedWakes.map((x) => <WakeChild key={x.id} wake={x} />)}
                </div>
              </Section>
            )}
          </>
        ) : (
          done.length > 0 && (
            <ul className="m-0 mt-3 list-none p-0">
              {done.map(({ id, node }) => (id.startsWith("item-") ? <Fragment key={id}>{node}</Fragment> : <li key={id} className="py-0.5">{node}</li>))}
            </ul>
          )
        )}
        {tab === "done" && activity.hasNextPage && (
          <button type="button" disabled={activity.isFetching} onClick={() => void activity.fetchNextPage()} className="-ml-2 mt-4 inline-flex min-h-10 cursor-pointer items-center gap-1 rounded-control px-2 text-label text-muted hover:bg-hover-on-white hover:text-text">
            {m.activity_show_more({ count: Math.min(DONE_PAGE, Math.max(1, counts.done - done.length)) })}
            <Icon name="down" className="size-3.5" />
          </button>
        )}
      </div>
      <GoalNewDialog open={creating} onOpenChange={setCreating} />
    </Page>
  );
}
