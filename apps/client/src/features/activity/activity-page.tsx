import { fetchAutomationRuns, fetchBotActivity, keys, useAutomations, useBots, useMatterList, useMonitors, useSessions, useSuggestions } from "@komo/api";
import type { AutomationSummary, BotRow, MonitorSummary, SessionSummary, TaskSummary } from "@komo/protocol";
import { useQueries } from "@tanstack/react-query";
import { Link, useNavigate, useSearch } from "@tanstack/react-router";
import { Fragment, useState, type ReactNode } from "react";
import { Icon, type IconName } from "@/components/icon";
import { BlockError, EmptyFrame, Page, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { SuggestionCard } from "@/features/bots/suggestion-card";
import { GoalNewDialog } from "@/features/goals/goal-new";
import { AskCard } from "@/features/goals/ask-card";
import { displayLabel, displayTone, formatInstantDay, formatWhen, statusLabel, taskLabel } from "@/features/goals/model";
import { Pill, SectionTitle } from "@/features/goals/parts";
import { visibleWorkers } from "@/features/layout/sidebar";
import { isLive } from "@/features/sessions/model";
import { WorkerMark, workerTitle, workerTone } from "@/features/sessions/worker";
import { errorText } from "@/lib/errors";
import { formatDateTime, formatElapsed } from "@/lib/format";
import { useNow } from "@/lib/hooks";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { pendingSessions } from "./attention";
import { buildBoard, byTimeDesc, checkNote, workerTime, type MatterGroup } from "./board";
import { IssueCard } from "./issue-actions";
import { shortAgo } from "./time";
import { waitingFor } from "./waiting";

type Tab = "tracked" | "done";
type Worker = { bot: BotRow; task: TaskSummary };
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

/** 一行：状态图标、#编号、标题（单行截断）、行尾小计数 / 状态、相对时间。点进去是详情，不进会话。 */
const childRow = "-mx-2 flex min-h-10 min-w-0 items-center gap-x-2.5 rounded-inner px-2 py-1.5 text-body leading-5 text-text no-underline transition-colors hover:bg-hover-on-white";
const Num = ({ n }: { n?: string | number }) => (n ? <span className="shrink-0 text-label text-faint tabular-nums">#{n}</span> : null);
type RowLink = { worker: string } | { automations: true };

/** 子行（挂在事项下，或单列）：图标、标题（截断，悬停看全）、状态、时间。 */
function Child({ icon, num, title, status, time, to }: { icon: ReactNode; num?: string; title: string; status?: string; time?: string; to?: RowLink }) {
  const body = (
    <>
      {icon}
      <Num n={num} />
      <span className="min-w-0 flex-1 truncate" title={title}>{title}</span>
      {status && <span className="max-w-[40%] shrink-0 truncate text-small text-muted narrow:hidden" title={status}>{status}</span>}
      <When iso={time} />
    </>
  );
  if (to && "worker" in to) return <Link to="/activity/worker/$session" params={{ session: to.worker }} className={childRow}>{body}</Link>;
  if (to) return <Link to="/automations" className={childRow}>{body}</Link>;
  return <div className={childRow}>{body}</div>;
}

const Glyph = ({ name }: { name: IconName }) => <span className="grid size-4 shrink-0 place-items-center text-muted"><Icon name={name} className="size-3.5" /></span>;

function WorkerChild({ worker: { task, bot }, now }: { worker: Worker; now: number }) {
  const tone = workerTone(task.state, task.outcome);
  const running = tone === "running";
  const status = [taskLabel(task, tone === "waiting"), (task.ended_at || running) && formatElapsed(task.started_at, task.ended_at ? Date.parse(task.ended_at) : now), bot.name].filter(Boolean).join(" · ");
  return <Child icon={<WorkerMark tone={tone} ring="shadow-[0_0_0_1.5px_var(--color-surface)]" />} num={task.handle} title={task.title || workerTitle(task.title, task.handle)} status={status} time={workerTime({ task })} to={{ worker: task.session }} />;
}

function KidChild({ kid, now }: { kid: SessionSummary; now: number }) {
  return <Child icon={<WorkerMark tone="running" ring="shadow-[0_0_0_1.5px_var(--color-surface)]" />} num={kid.task} title={kid.title || workerTitle(kid.title, kid.task)} status={m.goal_task_running() + " · " + formatElapsed(kid.created_at, now)} time={kid.created_at} to={{ worker: kid.session }} />;
}

function MonitorChild({ monitor, place, now }: { monitor: MonitorSummary; place?: string; now: number }) {
  const ended = monitor.state === "ended";
  const status = ended
    ? monitor.detail || m.activity_monitor_ended({ reason: monitor.reason || "—" })
    : m.activity_monitor_running({ elapsed: formatElapsed(monitor.started_at, now), deadline: formatWhen(monitor.deadline) });
  return <Child icon={<Glyph name="loop" />} title={[monitor.title || monitor.command, place && m.activity_in_chat({ title: place })].filter(Boolean).join(" · ")} status={status} time={ended ? (monitor.ended_at ?? monitor.started_at) : monitor.started_at} num={monitor.handle} to={monitor.session ? { worker: monitor.session } : undefined} />;
}

function WakeChild({ wake }: { wake: AutomationSummary }) {
  return <Child icon={<Glyph name="clock" />} title={wake.title} status={m.activity_wake_at({ when: formatWhen(wake.next ?? wake.schedule) })} to={{ automations: true }} />;
}

/** 事项的状态图标：进行中靶心、等待中黄、做完勾、搁置 / 放弃 / 不再追踪叉。 */
export function MatterMark({ state }: { state: string }) {
  const [name, tone]: [IconName, string] = state === "done" ? ["check", "text-muted"] : state === "waiting" ? ["target", "text-wait-dot"] : state === "active" ? ["target", "text-accent"] : ["x", "text-faint"];
  return <span role="img" aria-label={statusLabel(state as never)} className={cn("grid size-4 shrink-0 place-items-center", tone)}><Icon name={name} className="size-3.5" /></span>;
}

/** 事项一行：状态图标、#编号、标题、挂着的 worker / 监听的计数（在跑的带点）、时间。不展开子行。 */
function MatterRow({ group, status, now, place }: { group: MatterGroup<Worker>; status?: Parameters<typeof displayTone>[0]; now: number; place: (s?: string) => string | undefined }) {
  const { matter } = group;
  void now;
  void place;
  // 不在追踪：结了、搁置、不再追踪
  const closed = matter.state !== "active" && matter.state !== "waiting";
  const { count, live } = attached(group);
  const sub = closed ? checkNote(matter) : matter.done_means || matter.standard;
  return (
    <li className="py-0.5">
      <Link to="/goals/$id" params={{ id: matter.id }} className={childRow}>
        <MatterMark state={matter.state} />
        <Num n={matter.number} />
        <span className="min-w-0 flex-1 truncate" title={[matter.title, sub].filter(Boolean).join("\n")}>{matter.title}</span>
        {!closed && status && status.display !== "in_progress" && <Pill tone={displayTone(status)}>{displayLabel(status.display)}</Pill>}
        {count > 0 && (
          <span title={m.activity_row_attached({ count })} className="inline-flex shrink-0 items-center gap-1 text-small text-muted tabular-nums">
            {live ? <span aria-hidden="true" className="size-1.5 rounded-full bg-accent" /> : <Icon name="worker" className="size-3.5 text-faint" />}
            {count}
          </span>
        )}
        <When iso={closed ? (matter.closed_at ?? matter.updated_at) : group.time} />
      </Link>
    </li>
  );
}

/** 事项下挂着几样（worker、子会话、监听、定时），有没有还在跑的。 */
function attached(group: MatterGroup<Worker>) {
  const count = group.workers.length + group.kids.length + group.monitors.length + group.wakes.length;
  const live = group.kids.length > 0 || group.workers.some((w) => w.task.state === "running" || w.task.state === "waiting") || group.monitors.some((x) => x.state !== "ended");
  return { count, live };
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
 * 动态页（docs/web.md「/activity」）：两个标签。「追踪中」最上面是等你处理（提问、介入、建议），下面是进行中的事项
 * （挂着的后台任务、监听、一次性定时缩进在下），再是没挂事项的后台任务、监听、定时；「已完成」按时间倒序列结了的事项、
 * 做完的后台任务、结束的监听与重复定时的最近一次执行。「等待中」的条目与对话顶栏同一个筛选（`waitingFor`）。
 */
export function ActivityPage() {
  const search = useSearch({ from: "/_app/activity/" });
  const navigate = useNavigate();
  const tab: Tab = search.tab === "done" ? "done" : "tracked";
  const setTab = (next: Tab) => void navigate({ to: "/activity", search: next === "done" ? { tab: "done" } : {}, replace: true });
  const [creating, setCreating] = useState(false);
  const [showAll, setShowAll] = useState(false);
  const bots = useBots();
  const list = bots.data?.bots ?? [];
  const matters = useMatterList();
  const suggestions = useSuggestions();
  const automations = useAutomations(false);
  const monitors = useMonitors(true);
  const sessions = useSessions(false);
  const activity = useQueries({
    queries: list.map((bot) => ({
      queryKey: keys.botActivity(bot.id),
      queryFn: () => fetchBotActivity(bot.id),
      staleTime: 5000,
      refetchInterval: bot.running ? 5000 : 15000,
      retry: false,
    })),
  });
  const jobs = activity.flatMap(({ data }, index) => (data?.automations ?? [])
    .filter((job) => job.kind === "every" && !job.builtin)
    .map((job) => ({ job, bot: list[index] })));
  const runs = useQueries({
    queries: jobs.map(({ job }) => ({
      queryKey: keys.automationRuns(job.id),
      queryFn: () => fetchAutomationRuns(job.id),
      staleTime: 30000,
      refetchInterval: 60000,
      retry: false,
    })),
  });
  const queries = [bots, matters, suggestions, automations, monitors, sessions, ...activity, ...runs];
  const loading = queries.some((q) => q.isPending);
  const errors = queries.filter((q) => q.isError);
  const now = useNow(true);

  const attention: Entry[] = [];
  const needsReply = new Set<string>();
  const workers: Worker[] = [];
  activity.forEach(({ data }, index) => {
    if (!data) return;
    const bot = list[index];
    for (const session of pendingSessions(data)) needsReply.add(session);
    for (const ask of data.asks) {
      attention.push({
        id: "ask-" + ask.matter + "-" + ask.question.id, time: ask.question.created_at,
        node: <>
          <Link to="/goals/$id" params={{ id: ask.matter }} className="mb-1.5 block truncate text-label text-muted no-underline hover:text-text" title={ask.title}>{bot.name} · {ask.title}</Link>
          <AskCard matter={ask.matter} question={ask.question} />
        </>,
      });
    }
    for (const help of data.interventions) attention.push({ id: "help-" + help.handle, time: help.created_at, node: <IssueCard item={help} /> });
    for (const task of visibleWorkers(data.workers)) workers.push({ bot, task });
  });
  for (const suggestion of suggestions.data?.suggestions ?? []) {
    if (suggestion.status === "pending" && list.some((b) => b.id === suggestion.agent)) attention.push({
      id: suggestion.id, time: suggestion.created_at,
      node: <ul className="m-0 list-none p-0"><SuggestionCard suggestion={suggestion} /></ul>,
    });
  }
  attention.sort(byTimeDesc((e) => e.time));

  const allSessions = sessions.data ?? [];
  const waiting = waitingFor({ automations: automations.data, monitors: monitors.data, sessions: allSessions }, isLive);
  const board = buildBoard({ matters: matters.data?.matters ?? [], workers, waiting, monitors: monitors.data ?? [] });
  const statuses = matters.data?.status;
  const titles = new Map<string, string>([...allSessions.map((s): [string, string] => [s.session, s.title]), ...list.map((b): [string, string] => [b.session, b.name])]);
  const place = (session?: string) => (session ? titles.get(session) : undefined);

  const done: Entry[] = [
    ...board.done.groups.map((g) => ({ id: "item-" + g.matter.id, time: g.time, node: <MatterRow group={g} now={now} place={place} /> })),
    ...board.done.workers.filter((w) => !needsReply.has(w.task.session)).map((w) => ({ id: w.task.session, time: workerTime(w), node: <WorkerChild worker={w} now={now} /> })),
    ...board.done.monitors.map((x) => ({ id: "mon-" + x.handle, time: x.ended_at ?? x.started_at, node: <MonitorChild monitor={x} place={place(x.session)} now={now} /> })),
  ];
  runs.forEach(({ data }, index) => {
    const { job } = jobs[index];
    const last = data?.runs[0];
    if (!last || last.status === "queued") return;
    const status = last.status === "waiting" ? m.goal_task_waiting() : last.status === "skipped" ? m.activity_skipped() : last.status === "ok" ? m.bg_outcome_done() : m.activity_failed();
    done.push({ id: "job-" + job.id, time: last.at, node: <Child icon={<Glyph name="clock" />} title={job.title} status={[status, last.error].filter(Boolean).join(" · ")} time={last.at} to={{ automations: true }} /> });
  });
  done.sort(byTimeDesc((e) => e.time));

  const { tracked } = board;
  const loose = tracked.workers.length + tracked.kids.length + tracked.monitors.length + tracked.wakes.length;
  const trackedCount = attention.length + tracked.groups.length + loose;
  const labels: Record<Tab, string> = { tracked: m.activity_tab_tracked(), done: m.activity_tab_done() };
  const counts: Record<Tab, number> = { tracked: trackedCount, done: done.length };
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
        {errors.length > 0 && <BlockError message={m.activity_error({ message: errorText(errors[0].error) })} onRetry={() => errors.forEach((q) => void q.refetch())} />}
        {empty && (loading ? <SkeletonRows count={3} /> : !errors.length && <EmptyFrame className="mt-6">{tab === "tracked" ? m.activity_tracked_empty() : m.activity_done_empty()}</EmptyFrame>)}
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
                  {attention.map(({ id, node }) => <li key={id}>{node}</li>)}
                </ul>
              </section>
            )}
            {tracked.groups.length > 0 && (
              <Section title={m.activity_section_items()} count={tracked.groups.length}>
                <ul className="m-0 mt-1 list-none p-0">
                  {tracked.groups.map((g) => <MatterRow key={g.matter.id} group={g} status={statuses?.[g.matter.id]} now={now} place={place} />)}
                </ul>
              </Section>
            )}
            {loose > 0 && (
              <Section title={m.activity_section_loose()} count={loose}>
                <div className="mt-1 flex flex-col">
                  {tracked.workers.map((w) => <WorkerChild key={w.task.session} worker={w} now={now} />)}
                  {tracked.kids.map((kid) => <KidChild key={kid.session} kid={kid} now={now} />)}
                  {tracked.monitors.map((x) => <MonitorChild key={x.handle} monitor={x} place={place(x.session)} now={now} />)}
                  {tracked.wakes.map((x) => <WakeChild key={x.id} wake={x} />)}
                </div>
              </Section>
            )}
          </>
        ) : (
          done.length > 0 && (
            <ul className="m-0 mt-3 list-none p-0">
              {(showAll ? done : done.slice(0, DONE_PAGE)).map(({ id, node }) => (id.startsWith("item-") ? <Fragment key={id}>{node}</Fragment> : <li key={id} className="py-0.5">{node}</li>))}
            </ul>
          )
        )}
        {tab === "done" && !showAll && done.length > DONE_PAGE && (
          <button type="button" onClick={() => setShowAll(true)} className="-ml-2 mt-4 inline-flex min-h-10 cursor-pointer items-center gap-1 rounded-control px-2 text-label text-muted hover:bg-hover-on-white hover:text-text">
            {m.activity_show_more({ count: done.length - DONE_PAGE })}
            <Icon name="down" className="size-3.5" />
          </button>
        )}
      </div>
      <GoalNewDialog open={creating} onOpenChange={setCreating} />
    </Page>
  );
}
