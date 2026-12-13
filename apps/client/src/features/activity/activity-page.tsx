import { fetchAutomationRuns, fetchBotActivity, keys, useBots, useMatterList, useSuggestions } from "@komo/api";
import type { BotRow, TaskSummary } from "@komo/protocol";
import { useQueries } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { BlockError, EmptyFrame, Page, SkeletonRows } from "@/components/page";
import { BotAvatar } from "@/features/bots/bot-avatar";
import { SuggestionCard } from "@/features/bots/suggestion-card";
import { AskCard } from "@/features/goals/ask-card";
import { taskLabel } from "@/features/goals/model";
import { visibleWorkers } from "@/features/layout/sidebar";
import { workerPreview, workerTitle, workerTone } from "@/features/sessions/worker";
import { errorText } from "@/lib/errors";
import { formatChatTime, formatElapsed } from "@/lib/format";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { pendingSessions } from "./attention";
import { IssueCard } from "./issue-actions";
import { groupWorkers } from "./progress";

const filters = ["attention", "running", "recent"] as const;
type Filter = typeof filters[number];
type Entry = { id: string; bot: BotRow; time: string; body: ReactNode; priority?: number };

function Destination({ matter, session, title, detail, status }: { matter?: string; session?: string; title: string; detail?: string; status: string }) {
  const content = (
    <>
      <span className="flex min-w-0 flex-1 flex-col gap-1">
        <span className="text-body font-medium [overflow-wrap:anywhere]">{title}</span>
        {detail && <span className="line-clamp-2 text-label text-muted [overflow-wrap:anywhere]">{detail}</span>}
        <span className="text-small text-muted">{status}</span>
      </span>
      <Icon name="right" className="size-4 shrink-0 text-faint" />
    </>
  );
  const row = "flex items-center gap-3 rounded-inner px-3 py-2 text-text no-underline hover:bg-hover focus-visible:bg-hover";
  if (matter) return <Link to="/goals/$id" params={{ id: matter }} className={row}>{content}</Link>;
  return session ? (
    <Link to="/sessions/$sessionId" params={{ sessionId: session }} className={row}>{content}</Link>
  ) : <Link to="/automations" className={row}>{content}</Link>;
}

export function ActivityPage() {
  const [selected, setFilter] = useState<Filter | null>(null);
  const bots = useBots();
  const list = bots.data?.bots ?? [];
  const matters = useMatterList();
  const suggestions = useSuggestions();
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
  const queries = [bots, matters, suggestions, ...activity, ...runs];
  const loading = queries.some((q) => q.isPending);
  const errors = queries.filter((q) => q.isError);
  const groups: Record<Filter, Entry[]> = { attention: [], running: [], recent: [] };
  const needsReply = new Set<string>();
  const workers: { bot: BotRow; task: TaskSummary }[] = [];
  activity.forEach(({ data }, index) => {
    if (!data) return;
    const bot = list[index];
    for (const session of pendingSessions(data)) needsReply.add(session);
    for (const ask of data.asks) {
      groups.attention.push({
        bot, id: "ask-" + ask.matter + "-" + ask.question.id, time: ask.question.created_at,
        body: <>
          <Link to="/goals/$id" params={{ id: ask.matter }} className="mb-2 inline-block text-label text-muted underline-offset-2 hover:underline">{ask.title}</Link>
          <AskCard matter={ask.matter} question={ask.question} />
        </>,
      });
    }
    for (const help of data.interventions) {
      groups.attention.push({
        bot, id: "help-" + help.handle, time: help.created_at,
        body: <IssueCard item={help} />,
      });
    }
    for (const task of visibleWorkers(data.workers)) workers.push({ bot, task });
  });
  const titles = new Map(matters.data?.matters.map(({ id, title }) => [id, title]));
  const { singles, progress } = groupWorkers(workers, needsReply, titles);
  for (const { id, title, time, running, ended, latest: { bot, task } } of progress) {
    groups[running ? "running" : "recent"].push({
      bot, id: "item-" + id, time, priority: 1,
      body: <Destination matter={id} title={title} detail={workerTitle(task.title)} status={m.activity_group_progress({ running, ended })} />,
    });
  }
  for (const { bot, task } of singles) {
    const tone = workerTone(task.state, task.outcome);
    const section = tone === "running" ? "running" : tone === "done" ? "recent" : "attention";
    const duration = formatElapsed(task.started_at, task.ended_at ? Date.parse(task.ended_at) : undefined);
    const status = [taskLabel(task, tone === "waiting"), (task.ended_at || tone === "running") && duration,
      !!task.rounds && m.worker_rounds({ count: task.rounds })].filter(Boolean).join(" · ");
    groups[section].push({
      bot, id: task.session, time: task.ended_at ?? task.started_at, priority: 1,
      body: <Destination session={task.session} title={workerTitle(task.title)} detail={workerPreview(task.last_message)} status={status} />,
    });
  }
  for (const suggestion of suggestions.data?.suggestions ?? []) {
    const bot = list.find((b) => b.id === suggestion.agent);
    if (bot && suggestion.status === "pending") groups.attention.push({
      bot, id: suggestion.id, time: suggestion.created_at, priority: 2,
      body: <ul className="m-0 list-none p-0"><SuggestionCard suggestion={suggestion} /></ul>,
    });
  }
  runs.forEach(({ data }, index) => {
    const { job, bot } = jobs[index];
    const last = data?.runs[0];
    if (!last || (last.session && needsReply.has(last.session))) return;
    const section = last.status === "queued" ? "running" : last.status === "ok" ? "recent" : "attention";
    const status = last.status === "waiting" ? m.goal_task_waiting() : last.status === "skipped" ? m.activity_skipped()
      : section === "recent" ? m.bg_outcome_done() : section === "running" ? m.activity_queued() : m.activity_failed();
    groups[section].push({
      bot, id: "job-" + job.id, time: last.at, priority: 1,
      body: <Destination session={last.session} title={job.title} detail={last.error} status={m.nav_automations() + " · " + status} />,
    });
  });
  const filter = selected ?? (groups.attention.length || loading ? "attention" : groups.running.length ? "running" : groups.recent.length ? "recent" : "attention");
  const labels = { attention: m.activity_attention(), running: m.activity_running(), recent: m.activity_recent() };
  const empty = { attention: m.activity_clear(), running: m.activity_idle(), recent: m.activity_empty() };
  const entries = groups[filter].sort((a, b) => (a.priority ?? 0) - (b.priority ?? 0) || Date.parse(b.time) - Date.parse(a.time));
  return (
    <Page title={m.nav_activity()}>
      <div className="max-w-3xl">
        <div role="group" aria-label={m.nav_activity()} className="flex flex-wrap gap-x-5 border-b border-rule narrow:gap-x-3">
          {filters.map((key) => (
            <button key={key} type="button" aria-pressed={filter === key} onClick={() => setFilter(key)}
              className={cn("flex min-h-11 cursor-pointer items-center gap-1.5 border-b-2 text-body narrow:text-label", filter === key ? "border-accent font-medium text-text" : "border-transparent text-muted hover:text-text")}>
              {labels[key]}
              {groups[key].length > 0 && <span className="text-small tabular-nums">{groups[key].length}</span>}
            </button>
          ))}
        </div>
        {errors.length > 0 && <BlockError message={m.activity_error({ message: errorText(errors[0].error) })} onRetry={() => errors.forEach((q) => void q.refetch())} />}
        {!entries.length && (loading ? <SkeletonRows count={3} /> : !errors.length && <EmptyFrame>{empty[filter]}</EmptyFrame>)}
        <ul className="m-0 list-none divide-y divide-rule p-0">
          {entries.map(({ id, bot, time, body }) => (
            <li key={id} className="py-4">
              <div className="mb-1.5 flex items-center gap-2 text-label text-muted">
                <Link to="/bots/$id" params={{ id: bot.id }} className="flex min-w-0 items-center gap-2 text-muted no-underline hover:text-text">
                  <BotAvatar bot={bot} /><span className="truncate">{bot.name}</span>
                </Link>
                <time className="ml-auto shrink-0 text-small tabular-nums" dateTime={time}>{formatChatTime(time)}</time>
              </div>
              {body}
            </li>
          ))}
        </ul>
      </div>
    </Page>
  );
}
