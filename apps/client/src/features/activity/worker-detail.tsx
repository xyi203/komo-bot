import { isApiError, useSessionSummary, useWorkerDetail } from "@komo/api";
import { Link, Navigate } from "@tanstack/react-router";
import { Icon } from "@/components/icon";
import { Markdown } from "@/components/markdown";
import { BlockError, EmptyFrame, Page, SkeletonRows } from "@/components/page";
import { formatInstantDay, taskLabel } from "@/features/goals/model";
import { BackLink, Card, Chip, Line, Rail } from "@/features/goals/timeline-ui";
import { WorkerMark, workerTone } from "@/features/sessions/worker";
import { errorText } from "@/lib/errors";
import { formatElapsed } from "@/lib/format";
import { useNow } from "@/lib/hooks";
import { m } from "@/paraglide/messages.js";
import { isSilentReply } from "@/lib/silent-reply";
import { workerFallback } from "./monitor";
import { monitorStatusText, monitorTone } from "./monitor-detail";

const fallbackLink = "inline-flex min-h-9 items-center gap-1.5 rounded-control border border-border bg-surface px-3 text-label text-text no-underline hover:bg-hover-on-white";

/**
 * worker 详情查不到时：这个 id 其实是一段对话（老链接、别处传错了）就直接转去对话；否则说明可能已删除，
 * 给「回到动态」和「去对话列表」。
 */
function WorkerGone({ session }: { session: string }) {
  const summary = useSessionSummary(session);
  if (summary.isPending) return <SkeletonRows count={2} />;
  if (workerFallback(summary.data) === "chat") return <><EmptyFrame className="mt-6">{m.worker_detail_opening_chat()}</EmptyFrame><Navigate to="/sessions/$sessionId" params={{ sessionId: session }} replace /></>;
  return (
    <>
      <EmptyFrame className="mt-6">{m.worker_detail_gone()}</EmptyFrame>
      <div className="flex flex-wrap gap-2">
        <Link to="/activity" className={fallbackLink}><Icon name="arrow-left" className="size-3.5 text-muted" />{m.worker_detail_to_activity()}</Link>
        <Link to="/" className={fallbackLink}><Icon name="chat" className="size-3.5 text-muted" />{m.worker_detail_to_chats()}</Link>
      </div>
    </>
  );
}

/**
 * worker 详情（docs/web.md「/activity/worker/$session」）：直接走 `GET /v1/workers/{id}`，
 * 支持 session ID 与短号，含早期与已自动归档的 worker。同事项详情一个样子——标题、状态、元信息、
 * 芯片，下面是时间线（派出、在跑 / 交回）。进会话是芯片，不是默认行为。
 */
export function WorkerDetailPage({ session }: { session: string }) {
  const query = useWorkerDetail(session);
  const now = useNow(true);
  const gone = query.isError && isApiError(query.error) && query.error.code === "not_found";
  if (!query.data) {
    return (
      <Page title={m.worker_label()} bare>
        <div className="max-w-190">
          <BackLink />
          {query.isPending ? (
            <SkeletonRows count={3} />
          ) : gone ? (
            <WorkerGone session={session} />
          ) : (
            <BlockError message={m.activity_error({ message: errorText(query.error) })} onRetry={() => void query.refetch()} />
          )}
        </div>
      </Page>
    );
  }
  const { bot, task, monitors } = query.data;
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
          {task.goals?.map((goal) => <Chip key={goal.id} icon="target" to={{ goal: goal.id }}>{goal.title || goal.id}</Chip>)}
          <Chip icon="chat" to={{ session: task.session }}>{m.detail_open_session()}</Chip>
        </div>
        <Rail>
          <Line bot={bot} at={task.started_at}>{m.worker_detail_started({ name: bot.name })}</Line>
          {monitors.length > 0 ? monitors.map((mon) => (
            <Line key={mon.handle} icon={<WorkerMark tone={monitorTone(mon)} ring="" />} at={mon.started_at}>
              <Link to="/activity/monitor/$handle" params={{ handle: mon.handle.replace(/^#/, "") }} className="text-text no-underline hover:underline" title={mon.detail}>{mon.title || mon.command}</Link> · {monitorStatusText(mon, now)}
            </Line>
          )) : task.monitors > 0 && <Line icon={<WorkerMark tone="running" ring="" />} at={task.started_at}>{m.worker_detail_monitors({ count: task.monitors })}</Line>}
          {live && <Line icon={<WorkerMark tone={tone} ring="" />} at={task.started_at}>{m.worker_detail_running({ elapsed: formatElapsed(task.started_at, now) })}</Line>}
          {task.ended_at && (
            <Card bot={bot} name={bot.name} at={task.ended_at}>
              <p className="m-0 text-muted">{m.worker_detail_finished()}<span className="text-text"> {task.title}</span>{task.rounds ? " · " + m.worker_detail_rounds({ count: task.rounds }) : ""}</p>
              {task.last_message && (isSilentReply(task.last_message) ? <p className="mt-2 text-small text-faint">{m.reply_silent()}</p> : <Markdown text={task.last_message} className="mt-2" />)}
            </Card>
          )}
        </Rail>
      </div>
    </Page>
  );
}
