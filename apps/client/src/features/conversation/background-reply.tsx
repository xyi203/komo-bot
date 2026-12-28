import { cancelRun, deleteAutomation, fetchDocument, fetchSessionSummary, keys, putDocument, restoreDocument, useSessionChanges, useSuggestions } from "@komo/api";
import type { ReceiptDocument, ReplyCard, ReplyFrom, ReplyReceipt, RunReceipt, SessionSummary, TaskOutcome } from "@komo/protocol";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useState } from "react";
import { Markdown } from "@/components/markdown";
import { CopyButton } from "@/components/copy-button";
import { Icon } from "@/components/icon";
import type { ChatReceipt } from "./receipts";
import { Totals, sumFiles } from "@/features/changes/parts";
import { SuggestionCard } from "@/features/bots/suggestion-card";
import { serverText } from "@/features/items/model";
import { TextButton } from "@/features/items/parts";
import { WorkerMark, workerTitle, workerTone, workerToneText } from "@/features/sessions/worker";
import { formatStamp } from "@/lib/format";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { useConversation } from "./context";
import { useWorkerCollapsed } from "./worker-fold";

// 后台工作进对话（docs/redesign-product.md §4.2、§5）：定时结果正文上面的来源小字、主动看看的建议卡、
// 整理记忆的回执行（同一次又提了建议就挂在回执下面，一条消息），以及回复下面「派出 worker / 建了定时」的回执行（worker 交回后原地变成交回卡）。

/** 定时结果、建议卡、回执正文上面的一行来源：「主动看看 · 09:00」「定时：开热水器 · 18:00」；那次运行的过程在 bot 设置的「排查问题」里。 */
export function ReplySource({ from }: { from: ReplyFrom }) {
  const name = from.builtin ? from.name : m.bg_source_routine({ name: from.name });
  return (
    <p className="m-0 mt-4 flex flex-wrap items-baseline gap-x-2 text-label text-muted">
      <span>
        {name}
        {from.at && ` · ${formatStamp(from.at)}`}
        {from.manual && ` · ${m.bg_source_manual()}`}
      </span>
    </p>
  );
}

/**
 * 一次运行（主动看看、整理记忆）提的建议：还没处理的合在一张卡里，各自「采纳 / 不用了」（沿用 `komo suggest` 的接口）；
 * 处理过的不消失，留成一行小字「已采纳：标题」「没采用：标题」。上面已有来源行（谁提的）时不再写标题。
 */
export function SuggestionsCardView({ card, titled = false }: { card: Extract<ReplyCard, { type: "suggestions" }>; titled?: boolean }) {
  const suggestions = useSuggestions(card.bot, true);
  if (suggestions.isLoading) return null;
  const byId = new Map((suggestions.data?.suggestions ?? []).map((s) => [s.id, s]));
  const listed = card.ids.map((id) => byId.get(id)).filter((s) => s !== undefined);
  const pending = listed.filter((s) => s.status === "pending");
  const handled = listed.filter((s) => s.status !== "pending");
  if (listed.length === 0) return <p className="m-0 mt-1 text-label text-muted">{m.bg_card_done()}</p>;
  return (
    <div className="mt-2">
      {pending.length > 0 && (
        <div className="flex flex-col gap-2.5">
          {titled && <p className="m-0 text-label font-medium text-muted">{m.bg_card_title()}</p>}
          {pending.map((suggestion) => (
            <SuggestionCard key={suggestion.id} suggestion={suggestion} />
          ))}
        </div>
      )}
      {handled.length > 0 && (
        <ul className={cn("m-0 flex list-none flex-col gap-0.5 p-0 text-label text-muted", pending.length > 0 && "mt-2.5")}>
          {handled.map((s) => (
            <li key={s.id} className="[overflow-wrap:anywhere]">
              {s.status === "accepted" ? m.bg_suggestion_accepted({ title: s.title }) : m.bg_suggestion_dismissed({ title: s.title })}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

/** 整理记忆的回执：一行「新记 2 条 · 归档 1 条」（只写不是 0 的），「详情」逐份看对比，「撤销」恢复整理前那一版；之后又改过就报冲突。 */
/** 整理记忆的回执与「改了身份说明」（用户在网页 / 终端改 SOUL.md）的回执：同一套看对比、撤销（恢复改前那版，之后又改过就报冲突、不动）。 */
export function TidyReceiptView({ receipt }: { receipt: ReplyReceipt }) {
  const queryClient = useQueryClient();
  const [open, setOpen] = useState(false);
  const [state, setState] = useState<"idle" | "busy" | "done">("idle");
  const [fail, setFail] = useState("");
  const owner = { bot: receipt.bot };
  const undo = async () => {
    setState("busy");
    setFail("");
    try {
      const current = await Promise.all(receipt.documents.map((doc) => fetchDocument(owner, doc.path).catch(() => null)));
      if (current.some((doc, i) => (doc?.revision ?? 0) !== receipt.documents[i].to_revision)) {
        setFail(m.bg_undo_conflict());
        setState("idle");
        return;
      }
      for (const doc of receipt.documents) {
        if (doc.from_revision > 0) await restoreDocument(owner, doc.path, { revision: doc.from_revision, expected: doc.to_revision });
        else await putDocument(owner, doc.path, { text: "", expected: doc.to_revision });
      }
      setState("done");
    } catch (error) {
      setFail(m.bg_undo_failed({ message: serverText(error) }));
      setState("idle");
    }
    void queryClient.invalidateQueries({ queryKey: keys.docs(receipt.bot) });
  };
  const parts: string[] = [];
  if (receipt.type === "soul") parts.push(m.rcpt_soul());
  else {
    // 只写不是 0 的项；一项都没有（只去掉了几行之类）就说整理过了
    if (receipt.learned) parts.push(m.bg_tidy_learned({ count: receipt.learned }));
    if (receipt.merged) parts.push(m.bg_tidy_merged({ count: receipt.merged }));
    if (receipt.filed) parts.push(m.bg_tidy_filed({ count: receipt.filed }));
    if (receipt.archived) parts.push(m.bg_tidy_archived({ count: receipt.archived }));
    if (parts.length === 0) parts.push(m.bg_tidy_done());
  }
  return (
    <div className="mt-1 text-label text-muted">
      <span>{parts.join(" · ")}</span>
      {receipt.documents.length > 0 && (
        <>
          <TextButton tone="quiet" className="ml-3" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
            {open ? m.bg_hide() : m.bg_details()}
          </TextButton>
          <span className="ml-3">
            {state === "done" ? (
              <span className="text-small text-faint">{m.bg_undone()}</span>
            ) : (
              <TextButton tone="quiet" disabled={state === "busy"} onClick={() => void undo()}>
                {m.bg_undo()}
              </TextButton>
            )}
          </span>
        </>
      )}
      {fail && <p className="m-0 mt-1 text-negative">{fail}</p>}
      {open && (
        <ul className="m-0 mt-1.5 list-none space-y-2 p-0">
          {receipt.documents.map((doc) => (
            <DocCompare key={doc.path} bot={receipt.bot} doc={doc} />
          ))}
        </ul>
      )}
    </div>
  );
}

function useRevisionText(bot: string, path: string, revision: number) {
  return useQuery({
    queryKey: keys.docRevision(bot, path, revision),
    queryFn: async () => (revision > 0 ? (await fetchDocument({ bot }, path, revision)).content : ""),
    staleTime: Infinity,
  });
}

function DocCompare({ bot, doc }: { bot: string; doc: ReceiptDocument }) {
  const before = useRevisionText(bot, doc.path, doc.from_revision);
  const after = useRevisionText(bot, doc.path, doc.to_revision);
  return (
    <li>
      <p className="m-0 font-mono text-small text-muted">{doc.path}</p>
      <div className="mt-1 grid gap-2 sm:grid-cols-2">
        <figure className="m-0">
          <figcaption className="text-small text-faint">{m.bg_before()}</figcaption>
          <pre className="m-0 mt-0.5 max-h-56 overflow-auto rounded-control bg-raised p-2 font-mono text-small leading-5 whitespace-pre-wrap text-muted shadow-ring">{before.data || " "}</pre>
        </figure>
        <figure className="m-0">
          <figcaption className="text-small text-faint">{m.bg_after()}</figcaption>
          <pre className="m-0 mt-0.5 max-h-56 overflow-auto rounded-control bg-raised p-2 font-mono text-small leading-5 whitespace-pre-wrap text-text shadow-ring">{after.data || " "}</pre>
        </figure>
      </div>
    </li>
  );
}

const OUTCOME: Record<TaskOutcome, () => string> = {
  done: () => m.bg_outcome_done(),
  blocked: () => m.bg_outcome_blocked(),
  unstated: () => m.bg_outcome_unstated(),
  not_completed: () => m.bg_outcome_not_completed(),
};

/** 一轮回复下面的派出 / 定时回执（`GET /v1/sessions/{id}/receipts`）。 */
export function RunReceipts({ receipts, kids }: { receipts: ChatReceipt[]; kids: readonly SessionSummary[] }) {
  const { session } = useConversation();
  const workers = receipts.filter((receipt) => receipt.kind === "worker");
  const others = receipts.filter((receipt) => receipt.kind !== "worker");
  return (
    <div className="bot-width mt-3 flex flex-col gap-2">
      {/* 同一轮派出的 worker 合成一组，一个一行：回执只是索引，不该把下面等你回答的问题挤出屏幕 */}
      {workers.length > 0 && (
        <div className="divide-y divide-rule overflow-hidden rounded-[22px] bot-bubble">
          {workers.map((receipt) => (
            <WorkerReceipt key={receipt.target} receipt={receipt} run={kids.find((kid) => kid.session === receipt.task?.session)?.current_run} />
          ))}
        </div>
      )}
      {others.map((receipt) => (
        <AutomationReceipt key={receipt.target} receipt={receipt} session={session} />
      ))}
    </div>
  );
}

const action = "inline-flex min-h-8 shrink-0 cursor-pointer items-center text-label text-muted no-underline hover:text-text hover:underline hover:underline-offset-3 narrow:min-h-11";

function WorkerReceipt({ receipt, run }: { receipt: ChatReceipt; run?: string }) {
  const { session } = useConversation();
  const queryClient = useQueryClient();
  // 「展开结果 / 收起」点过的按会话 + worker 短号记在这个浏览器里，刷新后照旧；没点过的默认展开（worker-fold.ts）
  const [collapsed, setCollapsed] = useWorkerCollapsed(session, receipt.target);
  const [stopping, setStopping] = useState(false);
  const [error, setError] = useState("");
  const { task, result } = receipt;
  const title = workerTitle(task?.title || receipt.title);
  const unavailable = !task || task.state === "deleted";
  const running = task?.state === "running";
  const archived = task?.state === "archived";
  const tone = task && workerTone(task.state, task.outcome);
  // 在等你排在结局前面：上一次交回的结局还留着，但此刻要紧的是它在等你（和状态点同一个次序）
  const state = unavailable ? m.worker_unavailable() : running ? m.goal_task_running() : archived ? m.session_archived_tag()
    : task.state === "waiting" ? m.goal_task_waiting() : task.outcome ? OUTCOME[task.outcome]() : m.goal_task_ended();
  // 轮数：在跑时是这一次到目前为止的，交回后是交回那次的（TaskSummary.rounds）；只有跑完才说「完成」。放在状态的悬停说明里
  const rounds = task?.rounds;
  const detail = unavailable ? undefined
    : running ? [formatStamp(task.started_at), rounds !== undefined && m.worker_rounds({ count: rounds })].filter(Boolean).join(" · ")
    : rounds !== undefined ? m.worker_rounds_done({ count: rounds }) : undefined;
  // 改了哪些文件只在展开的交回卡上取：旧对话里收起的不多发请求
  const { data: changes } = useSessionChanges(result && !collapsed && !unavailable ? task.session : undefined);
  const changed = changes && changes.runs.length > 0 ? sumFiles(changes.runs) : undefined;
  const stop = async () => {
    if (!task || stopping) return;
    setStopping(true);
    setError("");
    try {
      const current = run ?? (await fetchSessionSummary(task.session)).current_run;
      if (current) await cancelRun(current);
      if (session) await queryClient.invalidateQueries({ queryKey: keys.runReceipts(session) });
      await queryClient.invalidateQueries({ queryKey: keys.sessions.all });
    } catch (reason) {
      setError(serverText(reason));
    } finally {
      setStopping(false);
    }
  };
  const head = (
    <>
      <WorkerMark tone={tone} ring="shadow-[0_0_0_1.5px_var(--color-surface)]" />
      <span className="min-w-0 flex-1">
        <span className="line-clamp-2 font-medium [overflow-wrap:anywhere]">{title}</span>
        {running && task.doing && <span className="block truncate text-label text-muted">{task.doing}</span>}
        {changed && (
          <span className="flex gap-1.5 text-label text-muted">
            {m.worker_changed({ count: changed.files })}
            <Totals added={changed.added} deleted={changed.deleted} className="ml-0" />
          </span>
        )}
      </span>
      <span role="status" title={detail} className={`shrink-0 text-label ${unavailable || archived ? "text-muted" : workerToneText(tone)}`}>{state}</span>
    </>
  );
  const row = "flex min-h-11 min-w-0 flex-1 items-center gap-2 py-2 pl-3.5 text-body leading-5 text-text";
  return (
    <section aria-label={title} className="min-w-0">
      <div className={cn("flex items-center gap-x-3 pr-3.5", !unavailable && "transition-colors hover:bg-hover-on-white")}>
        {/* 停止、展开结果是单独的按钮，不能套在链接里，所以链接只铺满它们左边 */}
        {unavailable ? (
          <div className={row}>{head}</div>
        ) : (
          <Link to="/sessions/$sessionId" params={{ sessionId: task.session }} title={m.worker_details()} className={`${row} no-underline focus-visible:-outline-offset-2`}>
            {head}
            {!running && !result && <Icon name="right" className="size-3.5 text-faint" />}
          </Link>
        )}
        {running && <button type="button" className={action} disabled={stopping} onClick={() => void stop()}>{stopping ? m.worker_stopping() : m.worker_stop()}</button>}
        {result && (
          <button type="button" className={action} aria-expanded={!collapsed} onClick={() => setCollapsed(!collapsed)}>
            {collapsed ? m.worker_expand() : m.bg_hide()}
          </button>
        )}
      </div>
      {result && !collapsed && (
        <div className="pr-3.5 pb-1.5 pl-9.5 max-[600px]:pl-3.5">
          <Markdown text={result} className="compact [overflow-wrap:anywhere]" />
          <CopyButton text={result} label={m.copy_answer()} className="-ml-1.5" />
        </div>
      )}
      {error && <p role="alert" className="m-0 px-3.5 pb-2 text-label text-negative">{error}</p>}
    </section>
  );
}

function AutomationReceipt({ receipt, session }: { receipt: RunReceipt; session?: string }) {
  const queryClient = useQueryClient();
  const [state, setState] = useState<"idle" | "sure" | "busy" | "done">("idle");
  const [fail, setFail] = useState("");
  const undo = async () => {
    if (state === "idle") {
      setState("sure");
      return;
    }
    setState("busy");
    setFail("");
    try {
      await deleteAutomation(receipt.target);
      setState("done");
    } catch (error) {
      setFail(m.bg_undo_failed({ message: serverText(error) }));
      setState("idle");
    }
    void queryClient.invalidateQueries({ queryKey: keys.automations });
    if (session) void queryClient.invalidateQueries({ queryKey: keys.runReceipts(session) });
  };
  return (
    <p className="m-0 text-label text-muted">
      <span>
        {m.bg_automation_created({ title: receipt.title })}
        {receipt.detail && ` · ${receipt.detail}`}
      </span>
      <Link to="/automations" className="ml-3 text-muted no-underline hover:text-text hover:underline hover:underline-offset-3">
        {m.bg_details()}
      </Link>
      <span className="ml-3">
        {state === "done" ? (
          <span className="text-small text-faint">{m.bg_undone()}</span>
        ) : (
          <TextButton tone={state === "sure" ? "danger" : "quiet"} disabled={state === "busy"} onClick={() => void undo()}>
            {state === "sure" ? m.bg_automation_undo_sure() : m.bg_undo()}
          </TextButton>
        )}
      </span>
      {fail && <span className="ml-2 text-negative">{fail}</span>}
    </p>
  );
}
