import { cancelRun, fetchSessionSummary, keys, stopJob, useJobs } from "@komo/api";
import type { Card, SessionSummary } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useState } from "react";
import { Spinner } from "@/components/spinner";
import { waitingFor } from "@/features/activity/waiting";
import { serverText } from "@/features/items/model";
import { workerTitle } from "@/features/sessions/worker";
import { m } from "@/paraglide/messages.js";
import { useSessionId } from "./context";

interface Work {
  key: string;
  title: string;
  /** 任务自己的会话；后台作业没有。 */
  session?: string;
  stop: () => Promise<unknown>;
}

/** 停着等你定的（含出了卡片等你点的）；等重试、等别的运行的自己会接着走，算在做。 */
const needsYou = (kid: SessionSummary, cards: readonly Card[]) =>
  cards.some((card) => card.session === kid.session) ||
  (kid.current_state === "waiting" && (kid.current_wait?.kind === "intervention" || kid.current_wait?.kind === "approval"));

const control = "inline-flex min-h-7 cursor-pointer items-center narrow:min-h-11";

/**
 * 对话末尾后台在做的事：一件一行带停止，多件合成一行可展开；做完就消失，结果由 bot 自己的回复说。
 * 在等人的任务不算在做，单独一行。
 */
export function BackgroundWork({ kids, cards = [] }: { kids: readonly SessionSummary[]; cards?: readonly Card[] }) {
  const session = useSessionId();
  const [open, setOpen] = useState(false);
  const jobs = useJobs(false, true, false);
  const waiting = kids.filter((kid) => needsYou(kid, cards));
  const running: Work[] = [
    ...kids
      .filter((kid) => !needsYou(kid, cards))
      .map((kid) => ({
        key: kid.session,
        title: workerTitle(kid.title, kid.task),
        session: kid.session,
        stop: async () => {
          const run = kid.current_run ?? (await fetchSessionSummary(kid.session)).current_run;
          if (run) await cancelRun(run);
        },
      })),
    // 不传会话时 `waitingFor` 会取全部会话的作业
    ...(session ? waitingFor({ jobs: jobs.data }, () => false, session).jobs : []).map((job) => ({
      key: job.handle,
      title: job.title || job.command,
      stop: () => stopJob(job.handle),
    })),
  ];
  if (!running.length && !waiting.length) return null;
  return (
    <div className="mt-2 mb-2 flex flex-col text-label text-muted">
      {running.length === 1 && <WorkLine key={running[0]!.key} work={running[0]!} label={m.work_one({ title: running[0]!.title })} spin />}
      {running.length > 1 && (
        <>
          <button type="button" aria-expanded={open} onClick={() => setOpen((v) => !v)} className={`${control} gap-2.5 self-start hover:text-text`}>
            <Spinner small />
            <span role="status">{m.work_many({ count: running.length })}</span>
          </button>
          {open && (
            <div className="flex flex-col pl-6">
              {running.map((work) => (
                <WorkLine key={work.key} work={work} label={work.title} />
              ))}
            </div>
          )}
        </>
      )}
      {waiting.map((kid) => (
        <Link key={kid.session} to="/sessions/$sessionId" params={{ sessionId: kid.session }} className={`${control} min-w-0 self-start text-muted no-underline hover:text-text`}>
          <span className="truncate">{m.work_waiting({ title: workerTitle(kid.title, kid.task) })}</span>
        </Link>
      ))}
    </div>
  );
}

function WorkLine({ work, label, spin }: { work: Work; label: string; spin?: boolean }) {
  const queryClient = useQueryClient();
  const [stopping, setStopping] = useState(false);
  const [error, setError] = useState("");
  const stop = async () => {
    setStopping(true);
    setError("");
    try {
      await work.stop();
      await Promise.all([queryClient.invalidateQueries({ queryKey: keys.sessions.all }), queryClient.invalidateQueries({ queryKey: keys.jobs })]);
    } catch (reason) {
      setError(serverText(reason));
    } finally {
      setStopping(false);
    }
  };
  return (
    <div>
      <div className="flex items-center gap-2.5">
        {spin && <Spinner small />}
        <span role="status" className="flex min-w-0">
          {work.session ? (
            <Link to="/sessions/$sessionId" params={{ sessionId: work.session }} className={`${control} min-w-0 text-muted no-underline hover:text-text`}>
              <span className="truncate">{label}</span>
            </Link>
          ) : (
            <span className="truncate">{label}</span>
          )}
        </span>
        <button type="button" disabled={stopping} onClick={() => void stop()} className={`${control} shrink-0 justify-center px-1 underline underline-offset-3 hover:text-text narrow:min-w-11`}>
          {stopping ? m.worker_stopping() : m.work_stop()}
        </button>
      </div>
      {error && (
        <p role="alert" className="m-0 text-negative">
          {error}
        </p>
      )}
    </div>
  );
}
