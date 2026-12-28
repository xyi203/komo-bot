import {
  createAutomation,
  deleteAutomation,
  keys,
  runAutomation,
  useAutomation,
  useAutomationRuns,
  useAutomations,
  useBots,
  uuid,
} from "@komo/api";
import type { AutomationSummary, BotRow } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useMemo, useState, type FormEvent, type ReactNode } from "react";
import { Icon, type IconName } from "@/components/icon";
import { BlockError, EmptyFrame, Page, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { Dialog, DialogClose, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { BotAvatar } from "@/features/bots/bot-avatar";
import { formatWhen, serverText } from "@/features/items/model";
import {
  FormError,
  Hint,
  Input,
  Label,
  listClass,
  Notice,
  Pill,
  rowClass,
  SectionTitle,
  SubHeading,
  Textarea,
  TextButton,
} from "@/features/items/parts";
import { browserZone, CronRunRow, ScheduleFields } from "./schedule-fields";
import { scheduleText } from "@/lib/cron-text";
import { useNow } from "@/lib/hooks";
import { exprOf, nextSlot, parseSchedule, slotLabel, type ScheduleFreq } from "./schedule";
import { errorText } from "@/lib/errors";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

const ROW = "grid grid-cols-[20px_minmax(0,1fr)_auto] items-start gap-x-3";
function splitCronSchedule(raw: string): { expr: string; tz: string } | null {
  const trimmed = raw.trim();
  const match = /^(.+?)\s+([A-Za-z_][A-Za-z0-9_/+.-]*)$/.exec(trimmed);
  if (!match) return null;
  const expr = match[1].trim();
  if (expr.split(/\s+/).length !== 5) return null;
  return { expr, tz: match[2] };
}

function formatAutomationSchedule(item: AutomationSummary): string {
  if (item.kind === "once") return formatWhen(item.next ?? item.schedule) || item.schedule;
  if (item.schedule.startsWith("@at ")) {
    const at = item.schedule.slice(4).trim();
    if (!Number.isNaN(Date.parse(at))) return scheduleText({ kind: "at", at });
  }
  const parsed = splitCronSchedule(item.schedule);
  if (parsed) return scheduleText({ kind: "cron", expr: parsed.expr, tz: parsed.tz });
  return item.schedule;
}

function nextLabel(item: AutomationSummary) {
  if (!item.next || item.kind === "once" || item.state !== "active") return null;
  const zone = splitCronSchedule(item.schedule)?.tz;
  if (zone && zone !== browserZone()) {
    try {
      return m.goal_schedule_next({ when: slotLabel(Date.parse(item.next), zone) });
    } catch {
      return m.goal_schedule_next({ when: item.next });
    }
  }
  return m.goal_schedule_next({ when: formatWhen(item.next) });
}

function kindLabel(item: AutomationSummary): string {
  return item.kind === "once" ? m.automation_kind_once() : m.automation_kind_every();
}

function stateLabel(state: string): string | null {
  switch (state) {
    case "paused":
      return m.cron_paused();
    case "done":
      return m.cron_finished();
    case "fired":
      return m.automation_status_fired();
    case "cancelled":
      return m.automation_status_cancelled();
    default:
      return null;
  }
}

function rowIcon(item: AutomationSummary): IconName {
  return item.kind === "once" ? "clock" : "loop";
}

/**
 * automation 列表页（docs/lean.md §9.4、§9.5）：一次性定时唤醒与重复定时放在一起，按 bot 分组。
 * 内置的主动看看与记忆整理由后台按默认跑，不在这里列，也没有开关。
 */
export function AutomationsPage() {
  const [showAll, setShowAll] = useState(false);
  const [creating, setCreating] = useState(false);
  // `#<id>`：从资料页点某一条进来的，直接打开它的详情
  const [selectedId, setSelectedId] = useState<string | null>(() => decodeURIComponent(window.location.hash.slice(1)) || null);

  const query = useAutomations(showAll);
  const items = (query.data ?? []).filter((item) => !item.builtin);
  // 按 bot 分组：归属由 Gateway 在清单行里给出（`bot`），不再按 bot 逐个拉活动反推。
  const bots = useBots().data?.bots ?? [];
  const botOf = (item: AutomationSummary) => item.bot ?? (bots.length === 1 ? bots[0]!.id : null);
  const groups = bots.map((bot) => ({ bot, rows: items.filter((item) => botOf(item) === bot.id) })).filter((group) => group.rows.length > 0);
  const others = items.filter((item) => !groups.some((group) => group.bot.id === botOf(item)));

  const pendingCount = items.filter((item) => item.state === "active" || item.state === "pending").length;
  const finding = query.isSuccess
    ? pendingCount > 0
      ? m.automation_finding_counts({ count: pendingCount })
      : m.automation_finding_none()
    : query.isError
      ? m.automation_finding_error()
      : undefined;

  const actions = (
    <div className="flex items-center gap-1.5">
      <Button onClick={() => setCreating(true)}>
        <Icon name="plus" className="size-4" />
        {m.automation_new_button()}
      </Button>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <IconButton name="more" label={m.goal_more()} className="rounded-control data-[state=open]:bg-hover-on-white data-[state=open]:text-text" />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" size="compact">
          <DropdownMenuItem size="compact" onSelect={() => setShowAll((v) => !v)}>
            {showAll ? m.automation_hide_ended() : m.automation_show_ended()}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );

  return (
    <Page title={m.nav_automations()} finding={finding} actions={actions}>
      <div className="mx-auto max-w-190">
        {query.isError ? (
          <BlockError message={m.automation_list_error({ message: errorText(query.error) })} onRetry={() => void query.refetch()} />
        ) : !query.isSuccess ? (
          <SkeletonRows />
        ) : (
          <>
            <section aria-label={m.nav_automations()}>
              {items.length === 0 && (
                <>
                  <SectionTitle count={0}>{m.automation_list_title()}</SectionTitle>
                  <EmptyFrame className="mt-2">{m.automation_empty()}</EmptyFrame>
                </>
              )}
              {groups.map(({ bot, rows }) => (
                <BotGroup key={bot.id} bot={bot} count={rows.length}>
                  {rows.map((item) => (
                    <AutomationRow key={item.id} item={item} onOpen={() => setSelectedId(item.id)} />
                  ))}
                </BotGroup>
              ))}
              {others.length > 0 && (
                <BotGroup count={others.length}>
                  {others.map((item) => (
                    <AutomationRow key={item.id} item={item} onOpen={() => setSelectedId(item.id)} />
                  ))}
                </BotGroup>
              )}
            </section>
          </>
        )}
      </div>

      <AutomationCreateDialog open={creating} onOpenChange={setCreating} />
      <AutomationDetailDialog id={selectedId} onClose={() => setSelectedId(null)} />
    </Page>
  );
}

/** 一个 bot 的定时：小标题是头像与名字；没归到 bot 的（多个 bot 时认领不到）单独一组。 */
function BotGroup({ bot, count, children }: { bot?: BotRow; count: number; children: ReactNode }) {
  return (
    <div className="mt-7 first:mt-0">
      <h2 className="m-0 flex items-center gap-2 text-label font-medium text-text">
        {bot ? <BotAvatar bot={bot} className="size-6 text-small" /> : null}
        <span className="truncate">{bot ? bot.name : m.automation_group_other()}</span>
        <span className="font-normal text-faint tabular-nums">{count}</span>
      </h2>
      <ul className={cn(listClass, "mt-2")}>{children}</ul>
    </div>
  );
}

function AutomationRow({ item, onOpen }: { item: AutomationSummary; onOpen: () => void }) {
  const ended = item.state === "fired" || item.state === "cancelled" || item.state === "done";
  const pillText = stateLabel(item.state);
  const next = nextLabel(item);

  return (
    <li className={cn(rowClass, ROW, ended && "opacity-70")}>
      <span className="mt-0.5 grid size-5 place-items-center text-faint">
        <Icon name={rowIcon(item)} className="size-4" />
      </span>
      <button type="button" onClick={onOpen} className="flex min-w-0 cursor-pointer flex-col gap-1 text-left text-text">
        <span className="flex flex-wrap items-center gap-x-2 gap-y-1 leading-5.5">
          <span className="[overflow-wrap:anywhere]">{item.title}</span>
          <Pill tone={item.kind === "once" ? "wait" : undefined}>{kindLabel(item)}</Pill>
          {pillText && <Pill tone="off">{pillText}</Pill>}
        </span>
        <span className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-small text-muted">
          <span>{formatAutomationSchedule(item)}</span>
          {next && <span className="tabular-nums">· {next}</span>}
        </span>
      </button>
      <span className="flex items-center justify-end gap-2 narrow:min-h-11">
        <IconButton name="right" size="sm" label={item.title} onClick={onOpen} className="size-7 rounded-full text-faint" />
      </span>
    </li>
  );
}

function AutomationCreateDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent aria-describedby={undefined} className="flex max-h-[min(760px,calc(100svh-48px))] w-[min(500px,calc(100vw-32px))] flex-col">
        {open && <CreateBody onClose={() => onOpenChange(false)} />}
      </DialogContent>
    </Dialog>
  );
}

function CreateBody({ onClose }: { onClose: () => void }) {
  const queryClient = useQueryClient();
  const [freq, setFreq] = useState<ScheduleFreq>({ mode: "daily", n: "30", time: "09:00", expr: "" });
  const [zone, setZone] = useState(browserZone());
  const [title, setTitle] = useState("");
  const [prompt, setPrompt] = useState("");
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");

  const [description, setDescription] = useState("");
  const [parsed, setParsed] = useState<boolean | null>(null);
  const fill = () => {
    const result = parseSchedule(description);
    setParsed(!!result);
    if (!result) return;
    setFreq(result.freq);
    setPrompt(result.prompt);
    setFail("");
  };
  const expr = exprOf(freq);
  const zoneText = zone.trim();
  const minute = Math.floor(useNow(true, 10_000) / 60000);
  const preview = useMemo(() => {
    if (!zoneText || !expr) return null;
    try {
      const at = nextSlot(expr, zoneText, minute * 60000);
      return { label: at ? m.goal_schedule_next({ when: `${slotLabel(at, zoneText)} · ${zoneText}` }) : m.au_no_preview(), valid: true };
    } catch {
      return { label: m.au_zone_error(), valid: false };
    }
  }, [expr, zoneText, minute]);
  const ready = !!preview?.valid && !!prompt.trim() && (!description.trim() || parsed === true);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!ready || busy || !expr) return;
    setBusy(true);
    setFail("");
    try {
      await createAutomation({
        request_key: `web:automation:${uuid()}`,
        cron: expr,
        timezone: zoneText,
        title: title.trim() || undefined,
        prompt: prompt.trim(),
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: keys.automations }),
        queryClient.invalidateQueries({ queryKey: keys.matters }),
        queryClient.invalidateQueries({ queryKey: keys.bots }),
        queryClient.invalidateQueries({ queryKey: keys.activity }),
      ]);
      onClose();
    } catch (error) {
      setFail(m.automation_create_error({ message: serverText(error) }));
    }
    setBusy(false);
  };

  return (
    <div className="min-h-0 overflow-y-auto px-5 pt-4 pb-5">
      <div className="flex min-h-8 items-center gap-2">
        <DialogTitle className="m-0 flex-1 text-section-title font-semibold">{m.automation_new_title()}</DialogTitle>
        <DialogClose asChild>
          <IconButton name="x" label={m.close()} className="-mr-2" />
        </DialogClose>
      </div>
      <form className="mt-3 rounded-card bg-raised p-3" onSubmit={(event) => { event.preventDefault(); fill(); }}>
        <Label htmlFor="au-description">{m.au_text_label()}</Label>
        <div className="flex gap-2">
          <Input id="au-description" className="min-w-0 flex-1 narrow:h-11 narrow:text-[16px]" value={description} onChange={(e) => { setDescription(e.target.value); setParsed(null); }} placeholder={m.au_text_example()} />
          <Button type="submit" className="narrow:h-11" disabled={!description.trim() || busy}>{m.au_parse()}</Button>
        </div>
        <div role="status" className="text-label text-muted">
          {parsed !== null && <p className={cn("mt-2", !parsed && "text-negative")}>{parsed ? m.au_parse_ok() : m.au_parse_fail()}</p>}
        </div>
      </form>
      <form onSubmit={(event) => void submit(event)} className="mt-4">
        <Label htmlFor="au-title">{m.automation_field_title()}</Label>
        <Input id="au-title" maxLength={80} value={title} onChange={(e) => setTitle(e.target.value)} placeholder={m.automation_field_title_hint()} />

        <ScheduleFields freq={freq} onFreqChange={(patch) => setFreq((prev) => ({ ...prev, ...patch }))} zone={zone} onZoneChange={setZone} />

        <p role="status" className="mt-2 text-label text-muted">{preview?.label}</p>

        <Label htmlFor="au-prompt">{m.goal_schedule_prompt()}</Label>
        <Textarea id="au-prompt" required value={prompt} onChange={(e) => setPrompt(e.target.value)} placeholder={m.automation_field_prompt_hint()} />

        {fail && <FormError>{fail}</FormError>}
        <div className="sticky -bottom-5 -mx-5 mt-4 flex flex-wrap gap-2 border-t border-rule bg-card px-5 py-3">
          <Button className="narrow:min-h-11" type="submit" variant="primary" disabled={!ready || busy}>
            {busy ? m.goal_schedule_saving() : m.automation_create_submit()}
          </Button>
          <Button className="narrow:min-h-11" onClick={onClose}>{m.cancel()}</Button>
        </div>
      </form>
    </div>
  );
}

function AutomationDetailDialog({ id, onClose }: { id: string | null; onClose: () => void }) {
  return (
    <Dialog open={id !== null} onOpenChange={(open) => !open && onClose()}>
      <DialogContent aria-describedby={undefined} className="flex max-h-[min(780px,calc(100svh-48px))] w-[min(520px,calc(100vw-32px))] flex-col">
        {id && <DetailBody id={id} onClose={onClose} />}
      </DialogContent>
    </Dialog>
  );
}

function DetailBody({ id, onClose }: { id: string; onClose: () => void }) {
  const queryClient = useQueryClient();
  const detailQuery = useAutomation(id);
  const runsQuery = useAutomationRuns(id);
  const [busy, setBusy] = useState<"run" | "remove" | null>(null);
  const [showInstructions, setShowInstructions] = useState(false);
  const [sure, setSure] = useState(false);
  const [fail, setFail] = useState("");
  const [receipt, setReceipt] = useState("");

  const detail = detailQuery.data;
  const next = detail && nextLabel(detail);
  const runs = runsQuery.data ?? [];
  const hasInstructions = !!(detail?.prompt || detail?.precheck);

  const refresh = () =>
    Promise.all([
      queryClient.invalidateQueries({ queryKey: keys.automations }),
      queryClient.invalidateQueries({ queryKey: keys.automation(id) }),
      queryClient.invalidateQueries({ queryKey: keys.automationRuns(id) }),
      queryClient.invalidateQueries({ queryKey: keys.bots }),
      queryClient.invalidateQueries({ queryKey: keys.activity }),
    ]);

  const runNow = async () => {
    setBusy("run");
    setFail("");
    setReceipt("");
    try {
      const reply = await runAutomation(id);
      setReceipt(reply.text);
      await Promise.all([refresh(), queryClient.invalidateQueries({ queryKey: keys.sessions.all })]);
    } catch (error) {
      setFail(serverText(error));
    }
    setBusy(null);
  };

  const remove = async () => {
    if (!sure) {
      setSure(true);
      return;
    }
    setBusy("remove");
    setFail("");
    try {
      await deleteAutomation(id);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: keys.automations }),
        queryClient.invalidateQueries({ queryKey: keys.matters }),
        queryClient.invalidateQueries({ queryKey: keys.bots }),
        queryClient.invalidateQueries({ queryKey: keys.activity }),
      ]);
      onClose();
    } catch (error) {
      setFail(serverText(error));
    }
    setBusy(null);
    setSure(false);
  };

  return (
    <div className="min-h-0 overflow-y-auto px-5 pt-4 pb-5">
      <div className="flex min-h-8 items-center gap-2">
        <DialogTitle className="m-0 flex-1 text-section-title font-semibold [overflow-wrap:anywhere]">
          {detail?.title ?? id}
        </DialogTitle>
        <DialogClose asChild>
          <IconButton name="x" label={m.close()} className="-mr-2" />
        </DialogClose>
      </div>

      {detailQuery.isError ? (
        <BlockError message={serverText(detailQuery.error)} onRetry={() => void detailQuery.refetch()} />
      ) : !detail ? (
        <div className="pt-3">
          <SkeletonRows count={3} className="h-8" />
        </div>
      ) : (
        <>
          <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-label text-muted">
            <Pill tone={detail.kind === "once" ? "wait" : undefined}>{kindLabel(detail)}</Pill>
            {stateLabel(detail.state) && <Pill tone="off">{stateLabel(detail.state)}</Pill>}
            <span>{formatAutomationSchedule(detail)}</span>
            {next && <span className="tabular-nums">· {next}</span>}
          </div>

          {detail.origin && <p className="mt-2 mb-0 text-small text-faint [overflow-wrap:anywhere]">{detail.origin}</p>}

          {detail.session && (
            <div className="mt-2.5 flex flex-wrap gap-3 text-label">
              <Link to="/sessions/$sessionId" params={{ sessionId: detail.session }} onClick={onClose} className="inline-flex items-center gap-1 text-text underline underline-offset-3">
                <Icon name="chat" className="size-3.5 text-faint" />
                {m.goal_run_session()}
              </Link>
            </div>
          )}

          {hasInstructions && (
            <div className="mt-3">
              <button
                type="button"
                aria-expanded={showInstructions}
                onClick={() => setShowInstructions((prev) => !prev)}
                className="inline-flex cursor-pointer items-center rounded-full bg-raised px-3 py-1 text-label font-medium text-muted transition-colors hover:bg-hover hover:text-text"
              >
                {showInstructions ? m.automation_hide_instructions() : m.automation_show_instructions()}
              </button>
              {showInstructions && (
                <div className="mt-2.5 flex flex-col gap-3">
                  {detail.prompt && (
                    <div>
                      <p className="m-0 mb-1 text-small font-medium text-muted">
                        {detail.kind === "once" ? m.automation_note_label() : m.goal_schedule_prompt()}
                      </p>
                      <p className="m-0 rounded-control bg-raised px-3 py-2 text-label leading-5 whitespace-pre-wrap [overflow-wrap:anywhere]">
                        {detail.prompt}
                      </p>
                    </div>
                  )}
                  {detail.precheck && (
                    <div>
                      <p className="m-0 mb-1 text-small font-medium text-muted">{m.automation_precheck_label()}</p>
                      <p className="m-0 rounded-control bg-raised px-3 py-2 font-mono text-label leading-5 whitespace-pre-wrap [overflow-wrap:anywhere]">
                        {detail.precheck}
                      </p>
                    </div>
                  )}
                </div>
              )}
            </div>
          )}

          {(detail.trigger_once || detail.until) && (
            <p className="m-0 mt-3 text-small text-muted">
              {detail.trigger_once ? m.automation_trigger_once() : ""}
              {detail.trigger_once && detail.until ? " · " : ""}
              {detail.until ? m.automation_until({ at: formatWhen(detail.until) }) : ""}
            </p>
          )}

          <div className="mt-4 flex flex-wrap items-center gap-2">
            {detail.kind === "every" && (
              <Button disabled={busy !== null} className="h-8 px-3.5 text-label shadow-ring" onClick={() => void runNow()}>
                {busy === "run" ? m.cron_run_busy() : m.cron_run_now()}
              </Button>
            )}
            <span className="ml-auto">
              <TextButton tone="danger" disabled={busy !== null} onClick={() => void remove()}>
                {sure ? m.goal_schedule_remove_sure() : m.automation_delete()}
              </TextButton>
            </span>
          </div>

          {fail && <FormError>{fail}</FormError>}
          {receipt && <Notice>{receipt}</Notice>}

          <SubHeading count={runsQuery.data ? runs.length : undefined}>{m.goal_runs()}</SubHeading>
          {runsQuery.isError && !runsQuery.data ? (
            <BlockError message={m.goal_runs_error({ message: errorText(runsQuery.error) })} onRetry={() => void runsQuery.refetch()} />
          ) : !runsQuery.data ? (
            <SkeletonRows count={2} className="h-9" />
          ) : runs.length ? (
            <div className="relative z-0 divide-y divide-rule">
              {runs.map((run, index) => (
                <CronRunRow
                  key={`${run.at}:${index}`}
                  at={run.at}
                  status={run.status}
                  session={run.session}
                  error={run.error}
                  onNavigate={onClose}
                />
              ))}
            </div>
          ) : (
            <Hint>{m.cron_never_ran()}</Hint>
          )}
        </>
      )}
    </div>
  );
}
