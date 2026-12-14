import { actMatter, addMatterNote, assignMatter, isApiError, keys, stopMonitor, useBots, useInterventions, useMatter, uuid } from "@komo/api";
import type { Matter, MatterActionRequest, MatterActivity, MatterDetail, MatterNote, MatterTrigger, MonitorSummary } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useState, type FormEvent, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { BlockError, EmptyFrame, Page, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { itemIssues } from "@/features/activity/attention";
import { IssueCard } from "@/features/activity/issue-actions";
import { useDefaultBot } from "@/features/bots/use-default-bot";
import { presetDraft } from "@/features/composer/draft";
import { NativeSelect } from "@/features/settings/controls";
import { errorText } from "@/lib/errors";
import { formatElapsed, formatRelative } from "@/lib/format";
import { showToast } from "@/lib/toast";
import { m } from "@/paraglide/messages.js";
import { AskCard } from "./ask-card";
import { displayLabel, displayTone, dueOf, formatInstantDay, formatWhen, isClosed, isOngoing, isTracked, noteAuthor, noteKindLabel, serverText, statusLabel, taskLabel } from "./model";
import { ArrowLink, FormError, Hint, Input, ItemBody, itemClass, Kv, Label, linkClass, listClass, Notice, Pill, Section, Textarea, TextButton } from "./parts";
import { ScheduleRow } from "./schedule";
import { matchesMonitor } from "./waits";

// 每个状态能做什么（docs/goals.md §4 的表；「不再追踪」对有终点的目标是搁置 `park`，对没有终点的是 `retire`，docs/redesign.md §1.4）。
type Verb = "done" | "next" | "wait" | "park" | "edit" | "drop" | "resume" | "reopen" | "retire" | "unlink";
interface Action {
  verb: Verb;
  label: string;
  /** 要先填字的动作：展开一张小表单，不直接发。 */
  form?: boolean;
  primary?: boolean;
  /** 次要的文字动作。 */
  text?: boolean;
}

function actionsOf(matter: Matter): Action[] {
  const retrack: Action = { verb: matter.state === "parked" ? "resume" : "reopen", label: m.goal_act_retrack(), primary: true };
  if (isClosed(matter)) return [retrack];
  const edit: Action = { verb: "edit", label: isOngoing(matter) ? m.matter_act_edit_area() : m.matter_act_edit(), form: true, text: true };
  if (isOngoing(matter)) return [edit, { verb: "retire", label: m.goal_act_untrack(), text: true }];
  const drop: Action = { verb: "drop", label: m.matter_act_drop(), text: true };
  const untrack: Action = { verb: "park", label: m.goal_act_untrack(), text: true };
  if (matter.state === "active")
    return [
      { verb: "done", label: m.matter_act_done(), primary: true },
      { verb: "next", label: matter.next ? m.matter_act_next_edit() : m.matter_act_next_write(), form: true },
      edit,
      untrack,
      drop,
    ];
  if (matter.state === "waiting")
    return [
      { verb: "resume", label: m.matter_act_resume_wait(), form: true, primary: true },
      { verb: "done", label: m.matter_act_done() },
      edit,
      untrack,
      drop,
    ];
  // 搁置着的目标
  return [retrack, { verb: "done", label: m.matter_act_done() }, edit, drop];
}

interface Receipt {
  stillLinked: number;
}

const Back = () => (
  <Link to="/activity" className="-ml-1.5 inline-flex h-7 items-center gap-1 rounded-control px-1.5 narrow:h-11 text-label text-muted no-underline hover:bg-hover-on-white hover:text-text">
    <Icon name="left" className="size-3.5" />
    {m.nav_activity()}
  </Link>
);

/** 目标详情页（docs/web.md §12）：`/goals/$id`。 */
export function GoalDetailPage({ id }: { id: string }) {
  const query = useMatter(id);
  const gone = query.isError && isApiError(query.error) && query.error.code === "not_found";
  return (
    <Page title={query.data?.matter.title || m.nav_goals()} bare>
      <article className="max-w-160">
        <Back />
        {query.data ? (
          <GoalDetail key={query.data.matter.id} detail={query.data} />
        ) : gone ? (
          <EmptyFrame className="mt-4">{m.goal_gone()}</EmptyFrame>
        ) : query.isError ? (
          <BlockError message={m.goal_load_error({ message: errorText(query.error) })} onRetry={() => void query.refetch()} />
        ) : (
          <div className="pt-4">
            <SkeletonRows count={4} className="h-9" />
          </div>
        )}
      </article>
    </Page>
  );
}

function GoalDetail({ detail }: { detail: MatterDetail }) {
  const { matter, schedule, overview, today, status } = detail;
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const bot = useDefaultBot();
  const [form, setForm] = useState<Verb | null>(null);
  const [editingDescription, setEditingDescription] = useState(false);
  const [busy, setBusy] = useState<Verb | "stop" | null>(null);
  const [fail, setFail] = useState("");
  const [receipt, setReceipt] = useState<Receipt | null>(null);

  const closed = isClosed(matter);
  const tracked = isTracked(matter);
  const ongoing = isOngoing(matter);
  const due = dueOf(matter, today);
  const chat = overview?.chat;
  const triggers = matter.triggers ?? [];
  const monitors = overview?.monitors ?? [];
  const activity = overview?.activity ?? [];
  const notes = overview?.notes ?? [];
  const latest = activity.filter(({ task }) => task.source === "dispatched")
    .sort((a, b) => Date.parse(b.task.ended_at ?? b.task.started_at) - Date.parse(a.task.ended_at ?? a.task.started_at))[0]?.task;
  const waitingForOwner = activity.some((row) => row.waiting);
  const needsOwner = !!status?.question || waitingForOwner;
  const display = needsOwner && !closed ? "needs_you" : status?.display;
  const review = tracked && !ongoing && !needsOwner && matter.state !== "waiting" && !monitors.some((monitor) => monitor.state !== "ended") && latest?.outcome === "done" && latest.ended_at
    && Date.parse(latest.ended_at) >= Date.parse(matter.updated_at)
    && !activity.some(({ task }) => task.state === "running" || task.state === "waiting");

  const refresh = () => Promise.all([queryClient.invalidateQueries({ queryKey: keys.matters }), queryClient.invalidateQueries({ queryKey: keys.bots })]);

  const stop = async (handle: string) => {
    setBusy("stop");
    setFail("");
    try {
      await stopMonitor(handle);
      await Promise.all([refresh(), queryClient.invalidateQueries({ queryKey: keys.monitors })]);
    } catch (error) {
      setFail(errorText(error));
    } finally {
      setBusy(null);
    }
  };

  /** 发一个动作；成功回 true。 */
  const run = async (verb: Verb, fields: MatterActionRequest = {}): Promise<boolean> => {
    setBusy(verb);
    setFail("");
    try {
      const response = await actMatter(matter.id, verb, {
        kind: matter.kind,
        expected_revision: matter.revision,
        request_key: `web:matter:${matter.id}:${verb}:${uuid()}`,
        ...fields,
      });
      const stillLinked = response.still_linked?.length ?? 0;
      setReceipt(stillLinked ? { stillLinked } : null);
      setForm(null);
      await refresh();
      setBusy(null);
      return true;
    } catch (error) {
      setFail(m.matter_error_edit({ message: serverText(error) }));
      setBusy(null);
      return false;
    }
  };

  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const data = new FormData(event.currentTarget);
    const v = (key: string) => String(data.get(key) ?? "").trim();
    switch (form) {
      case "next":
        return void run("next", { next: v("next") });
      case "wait":
        return void run("wait", { waiting_for: v("waiting_for") });
      case "resume":
        return void run("resume", v("next") ? { next: v("next") } : {});
      case "edit": {
        const fields: MatterActionRequest = { title: v("title") };
        if (!ongoing) {
          if (v("due")) fields.due = v("due");
          else if (matter.due) fields.clear_due = true;
        } else fields.standard = v("standard");
        return void run("edit", fields);
      }
    }
  };

  const openChat = () => {
    if (chat) return void navigate({ to: "/sessions/$sessionId", params: { sessionId: chat.session } });
    // 没有绑定的对话：去默认 bot 的主会话，输入框里预填一句话
    if (!bot) return void navigate({ to: "/" });
    presetDraft(bot.session, m.goal_chat_draft({ title: matter.title }));
    void navigate({ to: "/bots/$id", params: { id: bot.id } });
  };

  const actions = actionsOf(matter);
  const kv: ([string, ReactNode] | false)[] = ongoing
    ? [matter.standard ? [m.matter_field_standard(), matter.standard] : false]
    : [
        [m.matter_field_done_means(), matter.done_means ?? <span className="text-muted">{m.matter_not_set()}</span>],
        matter.state === "waiting" && !!matter.waiting_for && [m.matter_field_waiting(), matter.waiting_for],
        [m.matter_field_next(), matter.next ?? <span className="text-muted">—</span>],
        [
          m.matter_field_due(),
          due ? (
            <>
              {due.text}
              {due.sub && (
                <>
                  {" · "}
                  <span className={due.bad ? "text-negative" : undefined}>{due.sub}</span>
                </>
              )}
            </>
          ) : (
            <span className="text-muted">{m.matter_not_set()}</span>
          ),
        ],
      ];

  return (
    <>
      <h1 className="mt-3 text-page-title font-semibold tracking-tight [overflow-wrap:anywhere]">{matter.title}</h1>
      <p className="mt-1.5 flex flex-wrap items-center gap-x-2.5 gap-y-1 text-label text-muted">
        <Pill tone={display === "needs_you" ? "wait" : status ? displayTone(status) : matter.state === "waiting" ? "wait" : tracked ? undefined : "off"}>
          {m.activity_item_status({ status: display ? displayLabel(display) : tracked ? m.goal_tracking() : statusLabel(matter.state) })}
        </Pill>
        {status?.no_wake && <Pill tone="bad">{m.goal_no_wake()}</Pill>}
        {ongoing && m.goal_ongoing()}
      </p>

      {needsOwner && (
        <section aria-label={m.activity_attention()} className="mt-4 grid gap-3">
          {status?.question && <AskCard matter={matter.id} question={status.question} />}
          {waitingForOwner && <PendingIssues activity={activity} />}
        </section>
      )}

      {editingDescription ? (
        <DescriptionForm
          initial={matter.description ?? ""}
          busy={busy === "edit"}
          onCancel={() => setEditingDescription(false)}
          onSave={async (text) => {
            if (await run("edit", { description: text })) setEditingDescription(false);
          }}
        />
      ) : (
        <div className="mt-4">
          {matter.description ? <p className="m-0 text-read leading-6 whitespace-pre-wrap [overflow-wrap:anywhere]">{matter.description}</p> : <p className="m-0 text-label text-muted">{m.goal_description_empty()}</p>}
          <TextButton tone="quiet" onClick={() => setEditingDescription(true)} className="mt-1.5">
            {m.goal_description_edit()}
          </TextButton>
        </div>
      )}

      <Kv rows={kv} />
      {review && latest ? (
        <Notice>
          <p>{m.activity_review()}</p>
          <Link to="/sessions/$sessionId" params={{ sessionId: latest.session }} className={linkClass}>{m.activity_review_link()}</Link>
        </Notice>
      ) : status?.no_wake && (
        <Notice>
          <p>{m.goal_no_wake_hint()}</p>
        </Notice>
      )}
      {fail && <FormError>{fail}</FormError>}
      {receipt && <ReceiptView receipt={receipt} />}

      <div className="mt-5 flex flex-wrap gap-2">
        {actions
          .filter((a) => !a.text)
          .map((a) => (
            <Button
              key={a.verb}
              variant={a.primary ? "primary" : "default"}
              disabled={busy !== null}
              onClick={() => (a.form ? (setForm(form === a.verb ? null : a.verb), setFail("")) : void run(a.verb))}
            >
              {a.label}
            </Button>
          ))}
        {!closed && (
          <Button disabled={busy !== null} onClick={openChat}>
            {m.goal_chat_talk()}
          </Button>
        )}
      </div>
      {actions.some((a) => a.text) && (
        <div className="mt-3 flex flex-wrap gap-x-4 gap-y-1">
          {actions
            .filter((a) => a.text)
            .map((a) => (
              <TextButton
                key={a.verb}
                tone={a.verb === "drop" ? "danger" : "quiet"}
                disabled={busy !== null}
                onClick={() => (a.form ? (setForm(form === a.verb ? null : a.verb), setFail("")) : void run(a.verb))}
              >
                {a.label}
              </TextButton>
            ))}
        </div>
      )}
      {form && <ActionForm key={form} verb={form} matter={matter} busy={busy !== null} onSubmit={submit} onCancel={() => (setForm(null), setFail(""))} />}

      {!closed && <AssigneeMenu matter={matter} />}

      {chat && (
        <Section title={m.goal_chat()}>
          <div className={listClass}>
            <Link to="/sessions/$sessionId" params={{ sessionId: chat.session }} className={itemClass}>
              <ItemBody icon={<Icon name="chat" />} title={chat.title || m.session_untitled()} end={<Icon name="right" className="size-3.5" />} desc={m.goal_chat_bound_hint()} />
            </Link>
          </div>
        </Section>
      )}

      <Section title={m.goal_schedule()}>
        <ScheduleRow matter={matter} schedule={schedule} />
      </Section>

      {triggers.length > 0 && (
        <Section title={m.goal_wakes()} count={triggers.length}>
          <div className={listClass}>
            {triggers.map((trigger) => (
              <WaitRow
                key={JSON.stringify(trigger)}
                trigger={trigger}
                monitor={monitors.find((monitor) => matchesMonitor(trigger, monitor))}
                busy={busy !== null}
                onStop={(handle) => void stop(handle)}
                onUnlink={!closed && trigger.kind === "monitor" ? () => void run("unlink", { trigger }) : undefined}
              />
            ))}
          </div>
        </Section>
      )}

      <Section title={m.goal_notes()} count={notes.length || undefined}>
        {notes.length ? (
          <ol className="m-0 list-none p-0">
            {notes.map((note) => (
              <NoteRow key={note.id} note={note} />
            ))}
          </ol>
        ) : (
          <Hint>{m.goal_notes_empty()}</Hint>
        )}
        <NoteForm matter={matter.id} />
      </Section>

      <Section title={m.goal_activity()} count={activity.length || undefined}>
        {activity.length ? (
          <div className={listClass}>
            {activity.map((item) => (
              <ActivityRow key={item.task.session} item={item} />
            ))}
          </div>
        ) : (
          <Hint>{m.goal_activity_empty()}</Hint>
        )}
      </Section>

      <Kv
        className="mt-9"
        rows={[
          [m.matter_kv_created(), <span className="tabular-nums">{formatInstantDay(matter.created_at)}</span>],
          [m.matter_kv_updated(), <span className="tabular-nums">{formatRelative(matter.updated_at)}</span>],
          matter.closed_at ? [m.matter_kv_closed(), <span className="tabular-nums">{formatInstantDay(matter.closed_at)}</span>] : null,
        ]}
      />
    </>
  );
}

/**
 * 负责人（docs/redesign-bots.md §4）：用户或某个 bot。转给 bot 时 Gateway 给它发一条带这件事的交接并唤醒它；
 * 转回自己只改负责人，不唤醒谁。
 */
function AssigneeMenu({ matter }: { matter: Matter }) {
  const queryClient = useQueryClient();
  const bots = useBots().data?.bots ?? [];
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const current = matter.assignee ?? "owner";
  const change = async (next: string) => {
    if (next === current) return;
    setBusy(true);
    setFail("");
    try {
      await assignMatter(matter.id, { assignee: next });
      const name = next === "owner" ? m.goal_assignee_owner() : (bots.find((bot) => bot.id === next)?.name ?? next);
      showToast(m.goal_assignee_done({ name }));
      await Promise.all([queryClient.invalidateQueries({ queryKey: keys.matters }), queryClient.invalidateQueries({ queryKey: keys.bots })]);
    } catch (error) {
      setFail(serverText(error));
    }
    setBusy(false);
  };
  return (
    <Section title={m.goal_assignee()}>
      <NativeSelect aria-label={m.goal_assignee()} value={current} disabled={busy} onChange={(event) => void change(event.target.value)}>
        <option value="owner">{m.goal_assignee_owner()}</option>
        {bots.map((bot) => (
          <option key={bot.id} value={bot.id}>
            {bot.name}
          </option>
        ))}
        {current !== "owner" && !bots.some((bot) => bot.id === current) && <option value={current}>{current}</option>}
      </NativeSelect>
      <Hint>{m.goal_assignee_hint()}</Hint>
      {fail && <FormError>{fail}</FormError>}
    </Section>
  );
}

function DescriptionForm({ initial, busy, onSave, onCancel }: { initial: string; busy: boolean; onSave: (text: string) => void; onCancel: () => void }) {
  const [text, setText] = useState(initial);
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        onSave(text.trim());
      }}
      className="mt-4"
    >
      <Label htmlFor="gd-desc">{m.goal_description()}</Label>
      <Textarea id="gd-desc" autoFocus maxLength={8000} value={text} onChange={(event) => setText(event.target.value)} placeholder={m.goal_new_description_hint()} className="min-h-28" />
      <Hint className="mt-1.5">{m.goal_description_hint()}</Hint>
      <div className="mt-3 flex flex-wrap gap-2">
        <Button type="submit" variant="primary" disabled={busy || text.trim() === initial.trim()}>
          {busy ? m.matter_busy_edit() : m.matter_save()}
        </Button>
        <Button onClick={onCancel}>{m.cancel()}</Button>
      </div>
    </form>
  );
}

/** 结案的回执：还挂着几个触发器（不自动删，去留由你定）。 */
function ReceiptView({ receipt }: { receipt: Receipt }) {
  if (!receipt.stillLinked) return null;
  return (
    <Notice>
      <p>{m.matter_closure_linked({ count: receipt.stillLinked })}</p>
    </Notice>
  );
}

function ActionForm({
  verb,
  matter,
  busy,
  onSubmit,
  onCancel,
}: {
  verb: Verb;
  matter: Matter;
  busy: boolean;
  onSubmit: (event: FormEvent<HTMLFormElement>) => void;
  onCancel: () => void;
}) {
  const buttons = (label: string) => (
    <div className="mt-4 flex flex-wrap gap-2">
      <Button type="submit" variant="primary" disabled={busy}>
        {busy ? m.matter_busy_edit() : label}
      </Button>
      <Button onClick={onCancel}>{m.cancel()}</Button>
    </div>
  );
  const wrap = (children: ReactNode) => (
    <form onSubmit={onSubmit} className="mt-4 border-t border-rule pt-1">
      {children}
    </form>
  );
  if (verb === "next")
    return wrap(
      <>
        <Label htmlFor="mf-next">{m.matter_form_next()}</Label>
        <Input id="mf-next" name="next" defaultValue={matter.next ?? ""} maxLength={300} placeholder={m.matter_form_next_hint()} />
        {buttons(m.matter_save())}
      </>,
    );
  if (verb === "wait")
    return wrap(
      <>
        <Label htmlFor="mf-wait">{m.matter_form_waiting()}</Label>
        <Input id="mf-wait" name="waiting_for" defaultValue={matter.waiting_for ?? ""} maxLength={300} required />
        {buttons(m.matter_submit_wait())}
      </>,
    );
  if (verb === "resume")
    return wrap(
      <>
        <Label htmlFor="mf-resume">{m.matter_form_resume_next()}</Label>
        <Input id="mf-resume" name="next" defaultValue={matter.next ?? ""} maxLength={300} />
        {buttons(m.matter_submit_resume())}
      </>,
    );
  if (verb === "edit")
    return wrap(
      <>
        <Label htmlFor="mf-title">{isOngoing(matter) ? m.matter_form_title_area() : m.matter_form_title_goal()}</Label>
        <Input id="mf-title" name="title" defaultValue={matter.title} maxLength={80} required />
        {isOngoing(matter) ? (
          <>
            <Label htmlFor="mf-standard">{m.matter_form_standard()}</Label>
            <Input id="mf-standard" name="standard" defaultValue={matter.standard ?? ""} maxLength={300} placeholder={m.matter_form_standard_hint()} />
          </>
        ) : (
          <>
            <Label htmlFor="mf-due">{m.matter_form_due()}</Label>
            <Input id="mf-due" name="due" type="date" defaultValue={matter.due ?? ""} />
            <Hint>{m.matter_form_due_hint()}</Hint>
          </>
        )}
        {buttons(m.matter_save())}
      </>,
    );
  return null;
}

function PendingIssues({ activity }: { activity: MatterActivity[] }) {
  const pending = useInterventions();
  const issues = itemIssues(activity, pending.data?.interventions ?? []);
  if (!issues.length) {
    const target = activity.find((row) => row.waiting)?.waiting?.chat;
    return target && <Link to="/sessions/$sessionId" params={{ sessionId: target }} className={linkClass}>{m.issue_details()}</Link>;
  }
  return issues.map((issue) => <IssueCard key={issue.handle} item={issue} />);
}

function endReason(reason?: string) {
  switch (reason) {
    case "exit": return undefined;
    case "timeout": return m.wait_timeout();
    case "interrupted": case "shutdown": return m.wait_interrupted();
    case "stopped": case "cancelled": return m.automation_status_cancelled();
    case "failed": case "start_failed": return m.call_failed();
    case "limit": case "flood": return m.wait_limit();
    default: return reason;
  }
}

function WaitRow({ trigger, monitor, busy, onStop, onUnlink }: {
  trigger: MatterTrigger;
  monitor?: MonitorSummary;
  busy: boolean;
  onStop: (handle: string) => void;
  onUnlink?: () => void;
}) {
  const [confirm, setConfirm] = useState(false);
  const title = monitor?.title || monitor?.command || wakeText(trigger);
  const ended = monitor?.state === "ended";
  const duration = monitor?.ended_at && formatElapsed(monitor.started_at, Date.parse(monitor.ended_at));
  return (
    <div className={itemClass}>
      <ItemBody
        icon={<Icon name="clock" />}
        title={monitor?.session ? (
          <Link to="/sessions/$sessionId" params={{ sessionId: monitor.session }} className={linkClass}>
            <ArrowLink>{title}</ArrowLink>
          </Link>
        ) : title}
        end={
          <>
            {monitor && (ended ? m.goal_monitor_ended() : m.goal_monitor_running())}
            {monitor && !ended && (confirm ? (
              <>
                <TextButton tone="danger" disabled={busy} onClick={() => { setConfirm(false); onStop(monitor.handle); }}>
                  {m.goal_monitor_confirm_stop()}
                </TextButton>
                <TextButton tone="quiet" disabled={busy} onClick={() => setConfirm(false)}>{m.cancel()}</TextButton>
              </>
            ) : (
              <TextButton tone="quiet" disabled={busy} onClick={() => setConfirm(true)}>{m.goal_monitor_stop()}</TextButton>
            ))}
            {onUnlink && (!confirm || ended) && (
              <TextButton tone="quiet" disabled={busy} onClick={onUnlink} className="ml-2">
                {m.matter_unlink()}
              </TextButton>
            )}
          </>
        }
        desc={ended ? [endReason(monitor.reason), monitor.detail, duration].filter(Boolean).join(" · ") : confirm && monitor ? m.goal_monitor_stop_hint({ command: monitor.command }) : undefined}
      />
    </div>
  );
}

/** 活动里一件事的标记：在跑橙点、在等你琥珀圈、卡住 / 没做完红点、做完一个勾、其余灰点。 */
function ActivityMark({ item }: { item: MatterActivity }) {
  const { task, waiting } = item;
  if (waiting) return <span aria-hidden="true" className="size-2.5 rounded-full border-[1.5px] border-wait-dot" />;
  if (task.state === "running") return <span aria-hidden="true" className="size-2.5 animate-breathe rounded-full bg-accent" />;
  if (task.outcome === "blocked" || task.outcome === "not_completed") return <span aria-hidden="true" className="size-2.5 rounded-full bg-negative" />;
  if (task.outcome === "done") return <Icon name="check" className="size-4" />;
  return <span aria-hidden="true" className="size-2 rounded-full bg-control" />;
}

/** 活动的一行：点进对应会话看过程；在等你的去问话所在的那段对话。 */
function ActivityRow({ item }: { item: MatterActivity }) {
  const { task, waiting } = item;
  const target = waiting?.chat ?? task.session;
  return (
    <Link to="/sessions/$sessionId" params={{ sessionId: target }} className={itemClass}>
      <ItemBody
        icon={<ActivityMark item={item} />}
        title={
          <>
            {task.title || m.session_untitled()}
            {waiting && <Pill tone="wait">{m.goal_task_waiting()}</Pill>}
          </>
        }
        end={<span className="tabular-nums">{formatWhen(task.started_at)}</span>}
        desc={task.source === "dispatched" ? m.activity_task_status({ status: taskLabel(task, waiting !== undefined) }) : taskLabel(task, waiting !== undefined)}
      />
    </Link>
  );
}

function wakeText(trigger: MatterTrigger): string {
  switch (trigger.kind) {
    case "wake":
      return m.goal_wake_automation({ id: trigger.wake });
    case "cron":
      return m.goal_wake_cron({ id: trigger.job });
    case "task":
      return m.goal_wake_worker({ id: trigger.handle });
    case "monitor":
      return m.goal_wake_monitor({ id: trigger.monitor });
  }
}

/** 评论日志的一条：备注、提问、答复、worker 交回四种样式；提问已答的变淡，交回的链到 worker 会话。 */
function NoteRow({ note }: { note: MatterNote }) {
  const tone =
    note.kind === "question" ? "border-wait-dot bg-raised" : note.kind === "report" ? "border-control bg-raised" : note.kind === "answer" ? "border-accent" : "border-rule";
  return (
    <li className={`mt-2 border-l-2 py-1 pl-3 ${tone}`}>
      <p className="m-0 flex flex-wrap items-baseline gap-x-2 text-small text-muted">
        <span className="font-medium text-text">{noteKindLabel(note)}</span>
        <span>{noteAuthor(note)}</span>
        <span className="tabular-nums">{formatWhen(note.created_at)}</span>
        {note.answer_of && <span>{m.goal_note_answer_of({ id: note.answer_of })}</span>}
        {note.kind === "report" && note.session && (
          <Link to="/sessions/$sessionId" params={{ sessionId: note.session }} className={linkClass}>
            <ArrowLink>{m.goal_note_open_session()}</ArrowLink>
          </Link>
        )}
      </p>
      <p className="m-0 mt-0.5 text-read leading-6 whitespace-pre-wrap [overflow-wrap:anywhere]">{note.body}</p>
      {note.kind === "question" && (note.options?.length ?? 0) > 0 && (
        <p className="m-0 mt-0.5 text-small text-muted">
          {note.options?.map((option) => (note.recommend === option ? `${option} · ${m.goal_ask_recommended()}` : option)).join(" / ")}
        </p>
      )}
    </li>
  );
}

/** 操作者加评论的输入框。 */
function NoteForm({ matter }: { matter: string }) {
  const queryClient = useQueryClient();
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!text.trim()) return;
    setBusy(true);
    setFail("");
    try {
      await addMatterNote(matter, { body: text.trim(), request_key: `web:matter-note:${matter}:${uuid()}` });
      setText("");
      await queryClient.invalidateQueries({ queryKey: keys.matters });
    } catch (error) {
      setFail(m.goal_note_error({ message: serverText(error) }));
    }
    setBusy(false);
  };
  return (
    <form onSubmit={(event) => void submit(event)} className="mt-3">
      <Textarea value={text} maxLength={2000} placeholder={m.goal_note_placeholder()} onChange={(event) => setText(event.target.value)} className="min-h-16" />
      {fail && <FormError>{fail}</FormError>}
      <div className="mt-2">
        <Button type="submit" disabled={busy || !text.trim()}>
          {busy ? m.goal_note_busy() : m.goal_note_submit()}
        </Button>
      </div>
    </form>
  );
}
