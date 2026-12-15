import { useBots } from "@komo/api";
import type { BotRow, MatterDetail, MatterEvent } from "@komo/protocol";
import { Link } from "@tanstack/react-router";
import { Icon } from "@/components/icon";
import { Markdown } from "@/components/markdown";
import { WorkerMark, workerTone } from "@/features/sessions/worker";
import { m } from "@/paraglide/messages.js";
import { isSilentReply } from "@/lib/silent-reply";
import { noteAuthor, noteKindLabel, statusLabel, taskLabel } from "./model";
import { buildTimeline, noteBot, splitReport } from "./timeline";
import { Card, Chip, Line, Rail } from "./timeline-ui";

/** bot id → bot（名字、头像）。 */
export function useBotIndex(): (id?: string) => BotRow | undefined {
  const bots = useBots().data?.bots ?? [];
  return (id) => (id ? bots.find((bot) => bot.id === id) : undefined);
}

const workerLink = "text-text no-underline hover:underline";

/** 历史里的一条：谁建的、谁改了状态；推出来的（存量）不说是谁，悬停说明。 */
function EventLine({ event, bot }: { event: MatterEvent; bot?: BotRow }) {
  const who = event.derived ? undefined : (bot?.name ?? (event.session ? m.goal_note_author_agent() : m.goal_note_author_operator()));
  const text =
    event.kind === "created"
      ? who ? m.timeline_created({ who }) : m.timeline_created_plain()
      : event.to === "done"
        ? who ? m.timeline_done({ who }) : m.timeline_done_plain()
        : who ? m.timeline_moved({ who, state: statusLabel(event.to) }) : m.timeline_moved_plain({ state: statusLabel(event.to) });
  return (
    <Line bot={event.derived ? undefined : bot} icon={<Icon name={event.to === "done" && event.kind === "state" ? "check" : "target"} className="size-3.5 text-muted" />} at={event.at}>
      <span title={event.derived ? m.timeline_derived() : undefined}>{text}</span>
    </Line>
  );
}

/**
 * 事项详情的时间线（docs/web.md「/goals/$id」）：建出、换状态是细行；评论、worker 交回、结案核对是卡片；派出 worker
 * 是细行，点进 worker 详情。旧的在上。
 */
export function GoalTimeline({ detail }: { detail: MatterDetail }) {
  const { matter, overview } = detail;
  const botOf = useBotIndex();
  const owner = botOf(overview?.bot);
  const sessions = overview?.bots ?? {};
  const entries = buildTimeline({ matter, events: overview?.events, notes: overview?.notes, activity: overview?.activity });
  if (!entries.length) return null;
  return (
    <Rail>
      {entries.map((entry) => {
        switch (entry.kind) {
          case "event":
            return <EventLine key={entry.key} event={entry.event} bot={botOf(entry.event.bot)} />;
          case "note": {
            const { note } = entry;
            const bot = botOf(noteBot(note, sessions));
            if (note.kind === "report") {
              const { head, rest } = splitReport(note.body);
              return (
                <Card key={entry.key} bot={bot ?? owner} name={bot?.name ?? noteAuthor(note)} at={note.created_at}>
                  <p className="m-0 text-muted">
                    {m.worker_detail_finished()}{" "}
                    {note.session ? <Link to="/activity/worker/$session" params={{ session: note.session }} className={workerLink}>{head}</Link> : <span className="text-text">{head}</span>}
                  </p>
                  {rest && <Markdown text={rest} className="mt-2" />}
                </Card>
              );
            }
            return (
              <Card key={entry.key} bot={bot} name={bot?.name ?? noteAuthor(note)} at={note.created_at}>
                {note.kind !== "note" && <p className="m-0 mb-1 text-small text-muted">{noteKindLabel(note)}</p>}
                <Markdown text={note.body} />
                {note.kind === "question" && (note.options?.length ?? 0) > 0 && (
                  <p className="m-0 mt-1 text-small text-muted">{note.options?.map((option) => (note.recommend === option ? option + " · " + m.goal_ask_recommended() : option)).join(" / ")}</p>
                )}
              </Card>
            );
          }
          case "check": {
            const bot = botOf(entry.session ? sessions[entry.session] : undefined) ?? owner;
            return (
              <Card key={entry.key} bot={bot} name={bot?.name ?? m.goal_note_author_agent()} at={entry.at} tone="check">
                <p className="m-0 mb-1 text-small text-muted">{m.timeline_check()}</p>
                <Markdown text={entry.note} />
              </Card>
            );
          }
          case "worker": {
            const { task } = entry;
            const tone = workerTone(task.state, task.outcome);
            const title = task.title || m.session_untitled();
            if (entry.phase === "started")
              return (
                <Line key={entry.key} bot={owner} at={entry.at}>
                  {m.timeline_worker_started()} <Link to="/activity/worker/$session" params={{ session: task.session }} className={workerLink}>{title}</Link>
                </Line>
              );
            return (
              <Card key={entry.key} bot={owner} name={owner?.name ?? m.goal_note_author_agent()} at={entry.at}>
                <p className="m-0 flex flex-wrap items-center gap-1.5 text-muted">
                  {m.worker_detail_finished()} <Link to="/activity/worker/$session" params={{ session: task.session }} className={workerLink}>{title}</Link>
                  <span className="inline-flex items-center gap-1 text-small"><WorkerMark tone={tone} ring="" />{taskLabel(task, false)}</span>
                </p>
                {task.last_message && (isSilentReply(task.last_message) ? <p className="mt-2 text-small text-faint">{m.reply_silent()}</p> : <Markdown text={task.last_message} className="mt-2" />)}
              </Card>
            );
          }
        }
      })}
    </Rail>
  );
}

/** 详情页芯片：关联的 worker（进 worker 详情）、监听。 */
export function GoalChips({ detail }: { detail: MatterDetail }) {
  const workers = (detail.overview?.activity ?? []).filter(({ task }) => task.source === "dispatched");
  const monitors = detail.overview?.monitors ?? [];
  return (
    <>
      {workers.map(({ task, waiting }) => (
        <Chip key={task.session} mark={<WorkerMark tone={waiting ? "waiting" : workerTone(task.state, task.outcome)} ring="" />} to={{ worker: task.session }} title={taskLabel(task, waiting !== undefined)}>
          #{task.handle} {task.title || m.session_untitled()}
        </Chip>
      ))}
      {monitors.map((monitor) => (
        <Chip key={monitor.handle} icon="eye" to={{ none: true }} title={monitor.command}>
          {monitor.title || monitor.handle}{monitor.state === "ended" ? " · " + m.timeline_monitor_ended() : ""}
        </Chip>
      ))}
    </>
  );
}
