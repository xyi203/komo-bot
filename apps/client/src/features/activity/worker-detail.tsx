import { fetchBotActivity, keys, useBots } from "@komo/api";
import type { BotRow, TaskSummary } from "@komo/protocol";
import { useQueries } from "@tanstack/react-query";
import { Markdown } from "@/components/markdown";
import { EmptyFrame, Page, SkeletonRows } from "@/components/page";
import { formatInstantDay, taskLabel } from "@/features/goals/model";
import { BackLink, Card, Chip, Line, Rail } from "@/features/goals/timeline-ui";
import { WorkerMark, workerTone } from "@/features/sessions/worker";
import { formatElapsed } from "@/lib/format";
import { useNow } from "@/lib/hooks";
import { m } from "@/paraglide/messages.js";

/**
 * 没挂事项的 worker 的详情（docs/web.md「/activity/worker/$session」）：同事项详情一个样子——标题、状态、元信息、
 * 芯片，下面是时间线（派出、在跑 / 交回）。进会话是芯片，不是默认行为。
 */
export function WorkerDetailPage({ session }: { session: string }) {
  const bots = useBots();
  const list = bots.data?.bots ?? [];
  const activity = useQueries({ queries: list.map((bot) => ({ queryKey: keys.botActivity(bot.id), queryFn: () => fetchBotActivity(bot.id), staleTime: 5000, refetchInterval: 10000, retry: false })) });
  const now = useNow(true);
  let found: { bot: BotRow; task: TaskSummary } | undefined;
  activity.forEach(({ data }, i) => {
    const task = data?.workers.find((w) => w.session === session);
    if (task && !found) found = { bot: list[i], task };
  });
  const loading = bots.isPending || activity.some((q) => q.isPending);
  if (!found) return <Page title={m.worker_label()} bare><div className="max-w-190"><BackLink />{loading ? <SkeletonRows count={3} /> : <EmptyFrame className="mt-6">{m.worker_detail_missing()}</EmptyFrame>}</div></Page>;
  const { bot, task } = found;
  const tone = workerTone(task.state, task.outcome);
  const live = tone === "running" || tone === "waiting";
  return (
    <Page title={task.title} bare>
      <div className="max-w-190">
        <BackLink tab={live ? undefined : "done"} />
        <h1 className="m-0 mt-2 text-page-title font-semibold"><span className="font-normal text-faint tabular-nums">#{task.handle}</span> {task.title}</h1>
        <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-label text-muted">
          <span className="inline-flex items-center gap-1.5 font-medium text-text"><WorkerMark tone={tone} ring="" />{taskLabel(task, tone === "waiting")}</span>
          <span>{[m.worker_label(), bot.name, m.detail_created_at({ when: formatInstantDay(task.started_at) })].join(" · ")}</span>
        </div>
        <div className="mt-4 flex flex-wrap gap-2">
          {task.goals?.map((goal) => <Chip key={goal.id} icon="target" to={{ goal: goal.id }}>{goal.title}</Chip>)}
          <Chip icon="chat" to={{ session: task.session }}>{m.detail_open_session()}</Chip>
        </div>
        <Rail>
          <Line bot={bot} at={task.started_at}>{m.worker_detail_started({ name: bot.name })}</Line>
          {task.monitors > 0 && <Line icon={<WorkerMark tone="running" ring="" />} at={task.started_at}>{m.worker_detail_monitors({ count: task.monitors })}</Line>}
          {live && <Line icon={<WorkerMark tone={tone} ring="" />} at={task.started_at}>{m.worker_detail_running({ elapsed: formatElapsed(task.started_at, now) })}</Line>}
          {task.ended_at && (
            <Card bot={bot} name={bot.name} at={task.ended_at}>
              <p className="m-0 text-muted">{m.worker_detail_finished()}<span className="text-text"> {task.title}</span>{task.rounds ? " · " + m.worker_detail_rounds({ count: task.rounds }) : ""}</p>
              {task.last_message && <Markdown text={task.last_message} className="mt-2" />}
            </Card>
          )}
        </Rail>
      </div>
    </Page>
  );
}
