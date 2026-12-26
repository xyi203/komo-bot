import { actMatter, addMatterNote, assignMatter, isApiError, keys, useBots, useInterventions, useMatter, uuid } from "@komo/api";
import type { ActivityWaiting, Item, ItemActionRequest, ItemActivity, ItemDetail, ItemLink, ItemStatus } from "@komo/protocol";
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
import { formatRelative } from "@/lib/format";
import { showToast } from "@/lib/toast";
import { m } from "@/paraglide/messages.js";
import { AskCard } from "./ask-card";
import { displayTone, formatInstantDay, isClosed, serverText, statusLabel } from "./model";
import { FormError, Hint, Input, ItemBody, itemClass, Kv, Label, linkClass, listClass, Notice, Pill, Section, Textarea, TextButton } from "./parts";
import { GoalChips, GoalTimeline, useBotIndex } from "./goal-timeline";
import { Chip } from "./timeline-ui";

// 状态菜单（docs/slim.md §6）：没结案的可以改成计划中 / 进行中 / 等待中（要说明）、完成、取消；结案的只能重开。
type Verb = "set" | "done" | "cancel";
type Form = "waiting" | "edit";

interface Choice {
  /** 选项的值：`status:xxx` 是 `set --status`，`done` / `cancel` 是结案，`edit` 打开标题与完成标准的表单。 */
  value: string;
  label: string;
}

function choicesOf(matter: Item): Choice[] {
  if (isClosed(matter)) return [{ value: "status:in_progress", label: m.goal_act_retrack() }];
  const open: ItemStatus[] = ["planned", "in_progress", "waiting"];
  return [
    ...open.filter((status) => status !== matter.status).map((status) => ({ value: `status:${status}`, label: statusLabel(status) })),
    { value: "done", label: m.matter_act_done() },
    { value: "edit", label: m.matter_act_edit() },
    { value: "cancel", label: m.matter_act_drop() },
  ];
}

/** 事项详情（docs/web.md §12）：`/goals/$id`，宽屏在看板右侧，窄屏占整屏。 */
export function GoalDetailPage({ id }: { id: string }) {
  const query = useMatter(id);
  const gone = query.isError && isApiError(query.error) && query.error.code === "not_found";
  return (
    <Page title={query.data?.matter.title || m.nav_goals()} bare>
      <article className="max-w-190">
        <Link to="/goals" aria-label={m.goal_close()} title={m.goal_close()} className="-ml-1 grid size-9 place-items-center rounded-full text-muted no-underline hover:bg-hover-on-white hover:text-text narrow:size-11 narrow:bg-card narrow:text-text narrow:shadow-ring">
          <Icon name="x" className="narrow:hidden" />
          <Icon name="left" className="hidden size-5 narrow:block" />
        </Link>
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

function GoalDetail({ detail }: { detail: ItemDetail }) {
  const { matter, overview, attention, automations } = detail;
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const bot = useDefaultBot();
  const [form, setForm] = useState<Form | null>(null);
  const [editingDescription, setEditingDescription] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [fail, setFail] = useState("");

  const closed = isClosed(matter);
  const chat = overview?.chat;
  const links = matter.links ?? [];
  const activity = overview?.activity ?? [];
  const latest = activity.filter(({ task }) => task.source === "dispatched")
    .sort((a, b) => Date.parse(b.task.ended_at ?? b.task.started_at) - Date.parse(a.task.ended_at ?? a.task.started_at))[0]?.task;
  const waitingForOwner = !!attention?.intervention || activity.some((row) => row.waiting);
  const needsOwner = matter.status === "needs_you" || !!attention?.question || waitingForOwner;
  const review = !closed && !needsOwner && matter.status !== "waiting" && latest?.outcome === "done" && latest.ended_at
    && Date.parse(latest.ended_at) >= Date.parse(matter.updated_at)
    && !activity.some(({ task }) => task.state === "running" || task.state === "waiting");

  const refresh = () => Promise.all([
    queryClient.invalidateQueries({ queryKey: keys.matters }),
    queryClient.invalidateQueries({ queryKey: keys.bots }),
    queryClient.invalidateQueries({ queryKey: keys.activity }),
  ]);

  /** 发一个动作；成功回 true。 */
  const run = async (verb: Verb, fields: ItemActionRequest = {}): Promise<boolean> => {
    setBusy(verb);
    setFail("");
    try {
      await actMatter(matter.id, verb, {
        expected_revision: matter.revision,
        request_key: `web:matter:${matter.id}:${verb}:${uuid()}`,
        ...fields,
      });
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
      case "waiting":
        return void run("set", { status: "waiting", note: v("note") });
      case "edit": {
        const fields: ItemActionRequest = { title: v("title") };
        if (v("done_means") && v("done_means") !== matter.done_means) fields.done_means = v("done_means");
        return void run("set", fields);
      }
    }
  };

  const choose = (value: string) => {
    if (value === "done") return void run("done");
    if (value === "cancel") return void run("cancel");
    if (value === "edit") return void (setForm("edit"), setFail(""));
    const status = value.slice("status:".length) as ItemStatus;
    if (status === "waiting") return void (setForm("waiting"), setFail(""));
    void run("set", { status });
  };

  const openChat = () => {
    if (chat) return void navigate({ to: "/sessions/$sessionId", params: { sessionId: chat.session } });
    // 没有绑定的对话：去默认 bot 的主会话，输入框里预填一句话
    if (!bot) return void navigate({ to: "/" });
    presetDraft(bot.session, m.goal_chat_draft({ title: matter.title }));
    void navigate({ to: "/bots/$id", params: { id: bot.id } });
  };

  const choices = choicesOf(matter);
  const kv: ([string, ReactNode] | false)[] = [
    [m.matter_field_done_means(), matter.done_means ?? <span className="text-muted">{m.matter_not_set()}</span>],
  ];

  const botOf = useBotIndex();
  const owner = botOf(overview?.bot);
  const meta = [
    matter.number ? m.detail_item_number({ n: matter.number }) : undefined,
    owner?.name,
    chat?.title,
    m.detail_created_at({ when: formatInstantDay(matter.created_at) }),
  ].filter(Boolean).join(" · ");

  return (
    <>
      <h1 className="mt-3 text-page-title font-semibold tracking-tight [overflow-wrap:anywhere]">
        {matter.number ? <span className="mr-2 font-normal text-faint tabular-nums">#{matter.number}</span> : null}
        {matter.title}
      </h1>
      <div className="mt-2 flex flex-wrap items-center gap-x-2.5 gap-y-1.5 text-label text-muted">
        <Pill tone={displayTone(matter.status)}>{statusLabel(matter.status)}</Pill>
        <NativeSelect
          aria-label={m.detail_status_change()}
          value=""
          disabled={busy !== null}
          onChange={(event) => {
            if (event.target.value) choose(event.target.value);
          }}
          className="w-auto min-w-0"
        >
          <option value="">{m.detail_status_change()}</option>
          {choices.map((choice) => (
            <option key={choice.value} value={choice.value}>{choice.label}</option>
          ))}
        </NativeSelect>
        <span>{meta}</span>
      </div>

      <div className="mt-4 flex flex-wrap gap-2">
        {chat ? (
          <Chip icon="chat" to={{ session: chat.session }} title={m.goal_chat_bound_hint()}>{m.detail_open_session()}</Chip>
        ) : (
          !closed && <button type="button" onClick={openChat} className="inline-flex min-h-8 items-center gap-1.5 rounded-control border border-border bg-card px-2.5 text-label text-text hover:bg-hover-on-white"><Icon name="chat" className="size-3.5 text-muted" />{m.goal_chat_talk()}</button>
        )}
        <GoalChips detail={detail} />
      </div>

      {needsOwner && (
        <section aria-label={m.activity_attention()} className="mt-4 grid gap-3">
          {attention?.question && <AskCard matter={matter.id} question={attention.question} />}
          {waitingForOwner && <PendingIssues activity={activity} intervention={attention?.intervention} />}
        </section>
      )}

      {fail && <FormError>{fail}</FormError>}
      {form && <ActionForm key={form} form={form} matter={matter} busy={busy !== null} onSubmit={submit} onCancel={() => (setForm(null), setFail(""))} />}

      {editingDescription ? (
        <DescriptionForm
          initial={matter.description ?? ""}
          busy={busy === "set"}
          onCancel={() => setEditingDescription(false)}
          onSave={async (text) => {
            if (await run("set", { description: text })) setEditingDescription(false);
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
      {review && latest && (
        <Notice>
          <p>{m.activity_review()}</p>
          <Link to="/sessions/$sessionId" params={{ sessionId: latest.session }} className={linkClass}>{m.activity_review_link()}</Link>
        </Notice>
      )}

      <GoalTimeline detail={detail} />
      <div className="mt-4">
        <NoteForm matter={matter.id} />
      </div>

      <Section title={m.detail_more()}>
        {!closed && <AssigneeMenu matter={matter} />}
        {links.length > 0 && (
          <div className={listClass + " mt-3"}>
            {links.map((link) => (
              <LinkRow key={JSON.stringify(link)} link={link} />
            ))}
          </div>
        )}
        <div className="mt-3">
          <h3 className="m-0 mb-1.5 text-small font-medium text-faint">{m.goal_automations()}</h3>
          {automations && automations.length > 0 ? (
            <div className={listClass}>
              {automations.map((automation) => (
                <div key={automation.id} className={itemClass}>
                  <ItemBody
                    icon={<Icon name="clock" />}
                    title={<Link to="/automations" className={linkClass}>{automation.title}</Link>}
                    desc={`${automation.schedule} · ${automation.state}`}
                  />
                </div>
              ))}
            </div>
          ) : (
            <p className="m-0 text-label text-muted">{m.goal_automations_empty()}</p>
          )}
        </div>
        <Kv
          rows={[
            [m.matter_kv_created(), <span className="tabular-nums">{formatInstantDay(matter.created_at)}</span>],
            [m.matter_kv_updated(), <span className="tabular-nums">{formatRelative(matter.updated_at)}</span>],
            matter.closed_at ? [m.matter_kv_closed(), <span className="tabular-nums">{formatInstantDay(matter.closed_at)}</span>] : null,
          ]}
        />
      </Section>
    </>
  );
}

/**
 * 负责人（docs/redesign-bots.md §4）：用户或某个 bot。转给 bot 时 Gateway 给它发一条带这件事的交接并唤醒它；
 * 转回自己只改负责人，不唤醒谁。
 */
function AssigneeMenu({ matter }: { matter: Item }) {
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
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: keys.matters }),
        queryClient.invalidateQueries({ queryKey: keys.bots }),
        queryClient.invalidateQueries({ queryKey: keys.activity }),
      ]);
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

function ActionForm({
  form,
  matter,
  busy,
  onSubmit,
  onCancel,
}: {
  form: Form;
  matter: Item;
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
  return (
    <form onSubmit={onSubmit} className="mt-4 border-t border-rule pt-1">
      {form === "waiting" ? (
        <>
          <Label htmlFor="mf-wait">{m.matter_form_waiting()}</Label>
          <Input id="mf-wait" name="note" maxLength={300} required />
          {buttons(m.matter_submit_wait())}
        </>
      ) : (
        <>
          <Label htmlFor="mf-title">{m.matter_form_title_goal()}</Label>
          <Input id="mf-title" name="title" defaultValue={matter.title} maxLength={80} required />
          <Label htmlFor="mf-done">{m.matter_form_done_means()}</Label>
          <Input id="mf-done" name="done_means" defaultValue={matter.done_means ?? ""} maxLength={300} placeholder={m.matter_form_done_means_placeholder()} />
          {buttons(m.matter_save())}
        </>
      )}
    </form>
  );
}

function LinkRow({ link }: { link: ItemLink }) {
  const title =
    link.kind === "worker" ? (
      <Link to="/activity/worker/$session" params={{ session: link.handle }} className={linkClass}>{m.goal_wake_worker({ id: link.handle })}</Link>
    ) : link.kind === "url" ? (
      <a href={link.url} target="_blank" rel="noreferrer" className={linkClass}>{link.url}</a>
    ) : (
      link.path
    );
  return (
    <div className={itemClass}>
      <ItemBody icon={<Icon name={link.kind === "worker" ? "worker" : link.kind === "url" ? "globe" : "file"} />} title={title} />
    </div>
  );
}

function PendingIssues({ activity, intervention }: { activity: ItemActivity[]; intervention?: ActivityWaiting }) {
  const pending = useInterventions();
  const list = pending.data?.interventions ?? [];
  const matched = itemIssues(activity, list);
  const issues = matched.length || !intervention ? matched : list.filter((issue) => issue.handle === intervention.handle);
  if (!issues.length) {
    const target = activity.find((row) => row.waiting)?.waiting?.chat ?? intervention?.chat;
    return target && <Link to="/sessions/$sessionId" params={{ sessionId: target }} className={linkClass}>{m.issue_details()}</Link>;
  }
  return issues.map((issue) => <IssueCard key={issue.handle} item={issue} />);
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
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: keys.matters }),
        queryClient.invalidateQueries({ queryKey: keys.activity }),
      ]);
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
