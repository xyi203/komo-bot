import { useBots, useMonitors, useSessionSummary } from "@komo/api";
import type { MonitorSummary } from "@komo/protocol";
import { Link } from "@tanstack/react-router";
import { Icon } from "@/components/icon";
import { BlockError, EmptyFrame, Page, SkeletonRows } from "@/components/page";
import { formatInstantDay, formatWhen } from "@/features/goals/model";
import { BackLink, Card, Chip, Line, Rail } from "@/features/goals/timeline-ui";
import type { WorkerTone } from "@/features/sessions/worker";
import { errorText } from "@/lib/errors";
import { cn } from "@/lib/utils";
import { formatElapsed } from "@/lib/format";
import { useNow } from "@/lib/hooks";
import { m } from "@/paraglide/messages.js";
import { extraDetail, findMonitor, monitorEnd, monitorEndTone, placeName, placeTarget, type MonitorEnd } from "./monitor";

/** 监听结束的状态，按界面语言（Gateway 的 `detail` 是中文句子，只在详情里原样附上）。 */
export function monitorEndText(end: MonitorEnd): string {
  switch (end.kind) {
    case "exit":
      return end.code === undefined ? m.monitor_end_exit_plain() : m.monitor_end_exit({ code: end.code });
    case "signal":
      return m.monitor_end_signal();
    case "timeout":
      return m.monitor_end_timeout();
    case "stopped":
      return m.monitor_end_stopped();
    case "interrupted":
      return m.monitor_end_interrupted();
    case "failed":
      return m.monitor_end_failed();
    case "limit":
      return m.monitor_end_limit();
    case "other":
      return m.activity_monitor_ended({ reason: end.reason || "—" });
  }
}

/** 列表行与详情抬头共用的一句状态：在跑的是已跑多久、几点截止，结束的是怎么结束的。 */
export function monitorStatusText(monitor: MonitorSummary, now: number): string {
  const end = monitorEnd(monitor);
  return end ? monitorEndText(end) : m.activity_monitor_running({ elapsed: formatElapsed(monitor.started_at, now), deadline: formatWhen(monitor.deadline) });
}

export function monitorTone(monitor: MonitorSummary): WorkerTone {
  const end = monitorEnd(monitor);
  if (!end) return "running";
  return monitorEndTone(end) === "failed" ? "failed" : "done";
}

function deliveryText(delivery?: string): string | undefined {
  switch (delivery) {
    case "events":
      return m.monitor_delivery_events();
    case "exit":
      return m.monitor_delivery_exit();
    case "failure":
      return m.monitor_delivery_failure();
    case "silent":
      return m.monitor_delivery_silent();
    default:
      return undefined;
  }
}

const pre = "m-0 mt-2 max-h-80 overflow-auto rounded-control bg-raised p-2.5 font-mono text-small leading-5 whitespace-pre-wrap break-words text-text shadow-ring";

/**
 * 监听详情（docs/web.md「/activity/monitor/$handle」）：动态、事项详情、worker 详情里点一条监听到这里。
 * 同事项 / worker 详情一个样子——标题、状态、元信息、芯片（挂它的会话），下面是时间线：开始（命令、
 * 唤醒方式）、在跑（已跑多久，随事件流刷新）或结束（原因、Gateway 原话、交回的最后输出）。
 * 数据是 `GET /v1/monitors?all=true` 里按短号找的那条；已结束的只留最近几十条。
 */
export function MonitorDetailPage({ handle }: { handle: string }) {
  const query = useMonitors(true);
  const now = useNow(true);
  const monitor = findMonitor(query.data, handle);
  const session = useSessionSummary(monitor?.session);
  const bots = useBots();
  if (!monitor) {
    return (
      <Page title={m.monitor_label()} bare>
        <div className="max-w-190">
          <BackLink />
          {query.isPending ? (
            <SkeletonRows count={3} />
          ) : query.isError ? (
            <BlockError message={m.activity_error({ message: errorText(query.error) })} onRetry={() => void query.refetch()} />
          ) : (
            <EmptyFrame className="mt-6">{m.monitor_detail_missing({ handle: handle.replace(/^#/, "") })}</EmptyFrame>
          )}
        </div>
      </Page>
    );
  }
  const end = monitorEnd(monitor);
  const tone = monitorTone(monitor);
  const title = monitor.title || monitor.command;
  const summary = session.data;
  // 同动态列表：主对话叫 bot 名（不是它的标题），别的会话用标题；还在取就先不显示
  const loading = Boolean(monitor.session) && (session.isPending || bots.isPending);
  const place = placeName(monitor.session, bots.data?.bots, summary) ?? (summary?.kind === "main" ? m.monitor_place_main() : loading ? undefined : m.monitor_place_unknown());
  const target = monitor.session ? placeTarget(monitor.session, monitor.session_kind ?? summary?.kind) : undefined;
  const placeLink = place && target ? (
    "worker" in target
      ? <Link to="/activity/worker/$session" params={{ session: target.worker }} className="text-text underline decoration-rule underline-offset-2 hover:decoration-text">{place}</Link>
      : "automations" in target
        ? <Link to="/automations" className="text-text underline decoration-rule underline-offset-2 hover:decoration-text">{place}</Link>
        : <Link to="/sessions/$sessionId" params={{ sessionId: target.session }} className="text-text underline decoration-rule underline-offset-2 hover:decoration-text">{place}</Link>
  ) : place;
  const mark = <Icon name="loop" className={cn("size-3.5 shrink-0", tone === "running" ? "text-accent" : tone === "failed" ? "text-negative" : "text-muted")} />;
  const delivery = deliveryText(monitor.delivery);
  const ran = monitor.ended_at ? formatElapsed(monitor.started_at, Date.parse(monitor.ended_at)) : undefined;
  const endText = end ? monitorEndText(end) : undefined;
  // 中文界面下 Gateway 原话常和状态一字不差，只显示一句；抬头那行只有状态，不附原话
  const detail = endText ? extraDetail(endText, monitor.detail) : undefined;
  return (
    <Page title={title} bare>
      <div className="max-w-190">
        <BackLink tab={end ? "done" : undefined} />
        <h1 className="m-0 mt-2 text-page-title font-semibold break-words"><span className="font-normal text-faint tabular-nums">#{monitor.handle.replace(/^#/, "")}</span> {title}</h1>
        <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-label text-muted">
          <span className="inline-flex items-center gap-1.5 font-medium text-text">{mark}{monitorStatusText(monitor, now)}</span>
          <span>{[monitor.detached ? m.monitor_detached_label() : m.monitor_label(), m.detail_created_at({ when: formatInstantDay(monitor.started_at) }), m.monitor_detail_deadline({ when: formatWhen(monitor.deadline) }), delivery].filter(Boolean).join(" · ")}</span>
        </div>
        {target && place && (
          <div className="mt-4 flex flex-wrap gap-2">
            <Chip icon={"worker" in target ? "worker" : "automations" in target ? "clock" : "chat"} to={target}>{place}</Chip>
          </div>
        )}
        <Rail>
          <Line icon={<Icon name="loop" className="size-3.5 text-muted" />} at={monitor.started_at}>
            {m.monitor_detail_started()}
            {placeLink && <> · {placeLink}</>}
          </Line>
          <Card icon="term" name={m.monitor_detail_command()} at={monitor.started_at}>
            <pre className={pre}>{monitor.command}</pre>
          </Card>
          {!end && <Line icon={mark} at={monitor.started_at}>{m.monitor_detail_running({ elapsed: formatElapsed(monitor.started_at, now) })} · {m.monitor_detail_deadline({ when: formatWhen(monitor.deadline) })}</Line>}
          {end && (
            <Card icon={tone === "failed" ? "x" : "check"} name={m.monitor_detail_ended()} at={monitor.ended_at ?? monitor.started_at}>
              <p className={cn("m-0 text-body font-medium", tone === "failed" ? "text-negative" : "text-text")}>{endText}</p>
              <p className="m-0 mt-1 text-label text-muted">
                {[ran && m.monitor_detail_ran({ elapsed: ran }), monitor.delivered === true ? m.monitor_detail_delivered() : monitor.delivered === false ? m.monitor_detail_not_delivered() : undefined].filter(Boolean).join(" · ")}
              </p>
              {detail && <p className="m-0 mt-1 text-small text-faint" lang="zh-CN">{detail}</p>}
              {monitor.output ? (
                <>
                  <p className="m-0 mt-3 text-label font-medium text-text">{m.monitor_detail_output()}</p>
                  <pre className={pre}>{monitor.output}</pre>
                </>
              ) : (
                <p className="m-0 mt-2 text-small text-faint">{m.monitor_detail_no_output()}</p>
              )}
            </Card>
          )}
        </Rail>
      </div>
    </Page>
  );
}
