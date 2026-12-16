import { keys, runAutomation, useBot, useBotActivity, useBotMessages, useMatterList, useRevisions, useSuggestions, useUsage } from "@komo/api";
import type { AutomationSummary, BotDetail, BotRow, LookAroundFrequency, UsageSession, UsageTotals } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { IconButton } from "@/components/ui/icon-button";
import { Spinner } from "@/components/spinner";
import { Button } from "@/components/ui/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { IssueCard } from "@/features/activity/issue-actions";
import { pendingSessions } from "@/features/activity/attention";
import type { ContextView } from "@/features/composer/context-usage";
import { displayLabel, displayTone, formatWhen, isTracked, serverText, taskLabel } from "@/features/goals/model";
import { Pill } from "@/features/goals/parts";
import { visibleWorkers } from "@/features/layout/sidebar";
import { ChatMark, WorkerMark, workerTitle, workerTone } from "@/features/sessions/worker";
import { PanelShell, panelNavClass } from "@/features/process/panel-shell";
import { automationWhen } from "@/lib/cron-text";
import { errorText } from "@/lib/errors";
import { formatRelative, formatTokens, formatUsd } from "@/lib/format";
import { useNarrow } from "@/lib/hooks";
import { showToast } from "@/lib/toast";
import { m } from "@/paraglide/messages.js";
import { BotAvatar } from "./bot-avatar";
import { closeBotPanel, isBotPanelTab, setBotPanelTab, useBotPanel } from "./bot-panel-store";
import { mailKindLabel, oneLine } from "./mail";
import { BotMemoryTab, BotSettingsTab } from "./bot-settings-page";
import { RunRecordsTab } from "./run-records";

/** 用量标签里能显示的数：只有当前打开的这段对话的（没有按 bot 聚合的接口）。 */
export interface PanelUsage {
  context: ContextView;
  spentUsd?: number;
  priced: boolean;
}

const tabClass =
  "h-8 rounded-full px-3.5 narrow:h-11 narrow:px-2 text-label text-muted transition-colors hover:text-text data-[state=active]:bg-surface data-[state=active]:text-text data-[state=active]:shadow-[0_0_0_1px_var(--color-border)]";

/**
 * bot 面板（docs/redesign-product.md §4.3）��对话右侧，默认收起，由顶栏按钮开关；手机上盖满整屏。
 * 四个标签：概况（需要你 → 在做的事 → 定时 → 最近整理，空块不画）、记忆、设置（原 bot 设置页搬进来，接口不变）、用量。
 * 取代原来的活动面板与 `/bots/$id/settings` 页。
 */
export function BotPanel({ bot, usage, onClose }: { bot: BotRow; usage?: PanelUsage; onClose: () => void }) {
  const { tab } = useBotPanel();
  return (
    <PanelShell label={m.bot_panel_title({ name: bot.name })}>
      <header className="flex h-14 shrink-0 items-center gap-2.5 pr-3 pl-4 max-[900px]:pr-1.5">
        <BotAvatar bot={bot} />
        <h2 className="m-0 min-w-0 flex-1 truncate text-section-title font-semibold">{bot.name}</h2>
        <IconButton name="x" label={m.bot_panel_close()} onClick={onClose} className={panelNavClass} />
      </header>
      <Tabs value={tab} onValueChange={(value) => isBotPanelTab(value) && setBotPanelTab(value)} className="flex min-h-0 flex-1 flex-col">
        <TabsList aria-label={m.bot_panel_title({ name: bot.name })} className="mx-4 mb-2 gap-0.5 self-start rounded-full bg-raised p-1">
          <TabsTrigger value="overview" className={tabClass}>
            {m.bot_panel_tab_overview()}
          </TabsTrigger>
          <TabsTrigger value="memory" className={tabClass}>
            {m.bot_panel_tab_memory()}
          </TabsTrigger>
          <TabsTrigger value="settings" className={tabClass}>
            {m.bot_panel_tab_settings()}
          </TabsTrigger>
          <TabsTrigger value="usage" className={tabClass}>
            {m.bot_panel_tab_usage()}
          </TabsTrigger>
          <TabsTrigger value="runs" className={tabClass}>
            {m.bg_runs_tab()}
          </TabsTrigger>
        </TabsList>
        <div className="min-h-0 flex-1 overflow-y-auto px-4 pb-8">
          <TabsContent value="overview">
            <Overview bot={bot} />
          </TabsContent>
          <TabsContent value="memory" className="[&>section:first-child]:mt-2">
            <BotMemoryTab id={bot.id} />
          </TabsContent>
          <TabsContent value="settings" className="mt-3">
            <BotSettingsTab id={bot.id} />
          </TabsContent>
          <TabsContent value="usage">
            <UsageTab usage={usage} botId={bot.id} />
          </TabsContent>
          <TabsContent value="runs">
            <RunRecordsTab id={bot.id} />
          </TabsContent>
        </div>
      </Tabs>
    </PanelShell>
  );
}

function Block({ title, all, children }: { title: string; all?: ReactNode; children: ReactNode }) {
  return (
    <section aria-label={title} className="mt-5 first:mt-2">
      <div className="mb-1.5 flex items-baseline gap-2">
        <h3 className="m-0 text-label font-semibold">{title}</h3>
        {all && <span className="ml-auto text-small">{all}</span>}
      </div>
      {children}
    </section>
  );
}

const allLink = "inline-flex min-h-8 items-center narrow:min-h-11 text-muted no-underline hover:text-text hover:underline hover:underline-offset-3";
const rowLink = "flex min-w-0 narrow:min-h-11 items-center gap-2 rounded-inner px-2 py-1.5 text-label leading-5 text-text no-underline transition-colors hover:bg-hover";
const hint = "shrink-0 text-small text-muted";

const LOOK_EVERY: Record<LookAroundFrequency, () => string> = {
  "2h": m.automation_look_2h,
  "4h": m.automation_look_4h,
  "twice-daily": m.automation_look_twice_daily,
  mornings: m.automation_look_mornings,
  "work-hours": m.automation_look_work_hours,
};

function Overview({ bot }: { bot: BotRow }) {
  const activity = useBotActivity(bot.id);
  const narrow = useNarrow();
  const follow = narrow ? closeBotPanel : undefined;
  const detail = useBot(bot.id).data;
  const matters = useMatterList().data;
  const suggestions = (useSuggestions(bot.id).data?.suggestions ?? []).filter((suggestion) => suggestion.status === "pending");
  const revisions = useRevisions({ bot: bot.id }, "MEMORY.md", true).data?.revisions ?? [];
  const data = activity.data;
  if (!data) return <p className="mt-2 text-label text-faint">{activity.isError ? m.activity_error({ message: errorText(activity.error) }) : m.sessions_loading()}</p>;

  const status = matters?.status ?? {};
  const rank = (id: string) => (status[id]?.display === "needs_you" ? 0 : (status[id]?.display === "stale" || status[id]?.no_wake) ? 1 : 2);
  // 只列这个 bot 负责的（docs/redesign-bots.md §4）；没有负责人的归用户，不进任何 bot 的面板。
  const tracked = (matters?.matters ?? [])
    .filter((item) => isTracked(item) && item.assignee === bot.id)
    .sort((a, b) => rank(a.id) - rank(b.id));
  const pending = pendingSessions(data);
  const live = visibleWorkers(data.workers).filter((worker) => !pending.has(worker.session) && (worker.state === "running" || worker.state === "waiting"));
  const builtins = data.automations.filter((automation) => automation.builtin);
  const own = data.automations.filter((automation) => !automation.builtin);
  const tidied = revisions.find((revision) => revision.author === "tidy_up");
  const needs = data.asks.length + data.interventions.length + suggestions.length;
  const quiet = needs === 0 && tracked.length === 0 && live.length === 0 && own.length === 0 && builtins.length === 0 && !detail && !tidied;

  return (
    <>
      {needs > 0 && (
        <Block title={m.bot_panel_needs_you()}>
          {data.asks.map((ask) => (
            <Link key={`${ask.matter}:${ask.question.id}`} to="/goals/$id" params={{ id: ask.matter }} className={rowLink} onClick={follow}>
              <span className="min-w-0 flex-1 truncate">{ask.title}</span>
              <span className={hint}>{m.issue_answer()}</span>
            </Link>
          ))}
          {data.interventions.map((intervention) => (
            <IssueCard key={intervention.handle} item={intervention} onFollow={follow} />
          ))}
          {suggestions.map((suggestion) => (
            <Link key={suggestion.id} to="/bots/$id" params={{ id: bot.id }} className={rowLink} onClick={follow}>
              <span className="min-w-0 flex-1 truncate">{suggestion.title}</span>
              <span className={hint}>{m.bot_panel_suggestion_in_chat()}</span>
            </Link>
          ))}
        </Block>
      )}
      <Block
        title={m.bot_panel_doing()}
        all={
          <Link to="/goals" className={allLink} onClick={follow}>
            {m.overview_all_items()}
          </Link>
        }
      >
        {!tracked.length && !live.length && matters && <p className="px-2 text-label text-muted">{m.overview_no_items()}</p>}
        {live.map((worker) => (
          <Link key={worker.session} to="/sessions/$sessionId" params={{ sessionId: worker.session }} className={rowLink} onClick={follow}>
            <WorkerMark tone={workerTone(worker.state, worker.outcome)} ring="shadow-[0_0_0_1.5px_var(--color-surface)]" />
            <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{workerTitle(worker.title, worker.handle)}</span>
            <span className={hint}>{taskLabel(worker, worker.state === "waiting")}</span>
          </Link>
        ))}
        {tracked.map((item) => {
          const state = status[item.id];
          return (
            <Link key={item.id} to="/goals/$id" params={{ id: item.id }} className={rowLink} onClick={follow}>
              <span className="min-w-0 flex-1 truncate">{item.title}</span>
              {state && <Pill tone={displayTone(state)}>{state.display !== "stale" && state.no_wake ? m.goal_no_wake() : displayLabel(state.display)}</Pill>}
            </Link>
          );
        })}
      </Block>
      {(own.length > 0 || builtins.length > 0 || detail) && (
        <Block
          title={m.bot_panel_automations()}
          all={
            <Link to="/automations" className={allLink} onClick={follow}>
              {m.activity_all()}
            </Link>
          }
        >
          {own.map((automation) => (
            <AutomationRow key={automation.id} automation={automation} title={automation.title} sub={automationWhen(automation)} />
          ))}
          {detail && <BuiltinRows detail={detail} builtins={builtins} />}
        </Block>
      )}
      {tidied && (
        <Block title={m.bot_panel_tidied()}>
          <p className="m-0 px-2 text-label leading-5">{m.bot_panel_tidied_line({ reason: tidied.reason })}</p>
          <p className="m-0 px-2 text-small text-muted">{formatRelative(tidied.created_at)}</p>
        </Block>
      )}
      {quiet && <p className="mt-2 text-label text-faint">{m.bot_panel_quiet()}</p>}
      <RecentMail bot={bot} />
    </>
  );
}

/** 「最近往来」：和别的 bot 的提问、交接、告知（含用户转来的），默认收起，展开才取。 */
function RecentMail({ bot }: { bot: BotRow }) {
  const [open, setOpen] = useState(false);
  const mail = useBotMessages(bot.id, open);
  const list = mail.data?.messages ?? [];
  return (
    <section aria-label={m.bot_mail_recent()} className="mt-5">
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className="flex items-center gap-1.5 text-label font-semibold text-text">
        <Icon name={open ? "down" : "right"} className="size-3.5 text-muted" />
        {m.bot_mail_recent()}
      </button>
      {open &&
        (mail.isError ? (
          <p className="mt-1.5 mb-0 px-2 text-label text-faint">{m.activity_error({ message: errorText(mail.error) })}</p>
        ) : !mail.data ? (
          <p className="mt-1.5 mb-0 px-2 text-label text-faint">{m.sessions_loading()}</p>
        ) : list.length === 0 ? (
          <p className="mt-1.5 mb-0 px-2 text-label text-faint">{m.bot_mail_none()}</p>
        ) : (
          <div className="mt-1.5">
            {list.map((item) => (
              <div key={item.id} className="rounded-inner px-2 py-1.5 text-label leading-5">
                <div className="flex min-w-0 items-center gap-2">
                  <Pill tone="off">{mailKindLabel(item.kind)}</Pill>
                  <span className="min-w-0 flex-1 truncate">{item.subject || oneLine(item.body)}</span>
                  <span className={hint}>{formatRelative(item.at)}</span>
                </div>
                <p className="m-0 truncate text-small text-muted">
                  {item.from === bot.id ? m.bot_mail_to({ name: item.to_name }) : m.bot_mail_from({ name: item.from_name })}
                  {item.reply
                    ? ` · ${m.bot_mail_reply_line({ text: oneLine(item.reply.body, 60) })}`
                    : item.kind !== "status"
                      ? ` · ${m.bot_mail_waiting()}`
                      : ""}
                </p>
              </div>
            ))}
          </div>
        ))}
    </section>
  );
}

function BuiltinRows({ detail, builtins }: { detail: BotDetail; builtins: AutomationSummary[] }) {
  const look = builtins.find((item) => item.id.startsWith("look-around:"));
  const tidy = builtins.find((item) => item.id.startsWith("tidy-up:"));
  const frequency = look ? automationWhen(look) : LOOK_EVERY[detail.look_around_every]();
  const lookNext = look?.next ? m.bot_panel_next({ when: formatWhen(look.next) }) : "";
  const tidyNext = tidy?.next ? m.au_earliest({ when: formatWhen(tidy.next) }) : "";
  return (
    <>
      <AutomationRow
        automation={detail.look_around_enabled ? look : undefined}
        title={m.bots_look_around()}
        sub={detail.look_around_enabled ? [frequency, lookNext].filter(Boolean).join(" · ") : m.cron_paused()}
        runLabel={m.activity_look_now()}
      />
      <AutomationRow
        automation={detail.tidy_up ? tidy : undefined}
        title={m.au_tidy()}
        sub={detail.tidy_up ? [m.automation_tidy_schedule(), tidyNext].filter(Boolean).join(" · ") : m.cron_paused()}
      />
    </>
  );
}

function AutomationRow({ automation, title, sub, runLabel }: { automation?: AutomationSummary; title: string; sub: string; runLabel?: string }) {
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const run = async () => {
    if (!automation) return;
    setBusy(true);
    try {
      const reply = await runAutomation(automation.id);
      showToast(reply.text);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: keys.automations }),
        queryClient.invalidateQueries({ queryKey: keys.bots }),
        queryClient.invalidateQueries({ queryKey: keys.sessions.all }),
      ]);
    } catch (error) {
      showToast(serverText(error));
    }
    setBusy(false);
  };
  return (
    <div className="flex min-w-0 items-center gap-2 rounded-inner px-2 py-1.5 text-label leading-5">
      <span className="min-w-0 flex-1">
        <span className="block truncate">{title}</span>
        <span className="block text-small leading-4.5 text-muted">{sub}</span>
      </span>
      {automation && automation.kind !== "once" && (
        <Button size="sm" className="narrow:h-11" disabled={busy} onClick={() => void run()}>
          {runLabel ?? m.activity_run_now()}
        </Button>
      )}
    </div>
  );
}

function UsageTab({ usage, botId }: { usage?: PanelUsage; botId: string }) {
  const used = usage?.context.total ?? 0;
  const idle = usage?.context.idle;
  const win = usage?.context.win;
  const amount = `${formatTokens(used)} / ${win ? formatTokens(win) : "—"}`;
  const label = usage?.context.measured ? amount : m.context_estimate({ value: amount });
  const row = "flex items-baseline justify-between gap-3 border-b border-rule py-2.5 text-label";
  return (
    <div className="mt-2">
      {usage ? (
        <>
          <div className={row}>
            <span className="text-muted">{m.bot_panel_usage_context()}</span>
            <span className="num">
              {used ? label : "—"}
              {used && win ? <span className="ml-1.5 text-muted">{`${Math.round((used / win) * 100)}%`}</span> : null}
            </span>
          </div>
          {idle && (
            <div className={row}>
              <span className="text-muted">{m.bot_panel_idle_compaction()}</span>
              <span className="num">{m.context_estimate({ value: `${formatTokens(idle.before)} → ${formatTokens(idle.after)}` })}</span>
            </div>
          )}
          {usage.priced && (
            <div className={row}>
              <span className="text-muted">{m.bot_panel_usage_spent()}</span>
              <span className="num">{usage.spentUsd !== undefined ? formatUsd(usage.spentUsd) : "—"}</span>
            </div>
          )}
        </>
      ) : (
        <p className="m-0 text-label text-faint">{m.bot_panel_usage_none()}</p>
      )}
      <RecentUsage botId={botId} />
    </div>
  );
}

const usageRow = "flex items-baseline justify-between gap-3 border-b border-rule py-2 text-label";

function percent(rate: number | undefined): string {
  return rate === undefined ? m.bot_usage_unknown() : `${Math.round(rate * 100)}%`;
}

/** 缓存读 / 写：一次都没报是「未知」，部分报了的注明几次里报了几次。 */
function cacheText(value: number | undefined, reported: number, requests: number): string {
  if (value === undefined) return m.bot_usage_unknown();
  const text = formatTokens(value);
  return reported < requests ? m.bot_usage_partial({ value: text, reported: String(reported), requests: String(requests) }) : text;
}

const KIND_LABEL: Record<string, () => string> = {
  main: m.bot_usage_kind_main,
  normal: m.bot_usage_kind_normal,
  task: m.bot_usage_kind_task,
  cron: m.bot_usage_kind_cron,
};

/** 近 7 天（用户时区）：合计、每天一条、最耗的会话与 worker。数来自 `GET /v1/usage`。 */
function RecentUsage({ botId }: { botId: string }) {
  const query = useUsage(botId, 7);
  const report = query.data;
  const bot = report?.bots.find((row) => row.bot === botId);
  return (
    <section className="mt-5">
      <h3 className="m-0 mb-1 text-small font-medium text-muted">{m.bot_usage_recent_title()}</h3>
      {query.isError ? (
        <p className="m-0 text-label text-negative">{m.bot_usage_error({ message: errorText(query.error) })}</p>
      ) : !report ? (
        <Spinner small />
      ) : !bot || bot.totals.requests === 0 ? (
        <p className="m-0 text-label text-faint">{m.bot_usage_empty()}</p>
      ) : (
        <>
          <UsageTotalsRows totals={bot.totals} />
          <UsageDays days={bot.days} />
          {bot.sessions.length > 0 && <UsageSessions sessions={bot.sessions} />}
          <p className="mt-3 mb-0 text-small leading-4.5 text-faint">{m.bot_usage_footnote({ timezone: report.timezone })}</p>
        </>
      )}
    </section>
  );
}

function UsageTotalsRows({ totals }: { totals: UsageTotals }) {
  return (
    <>
      <div className={usageRow}>
        <span className="text-muted">{m.bot_usage_requests()}</span>
        <span className="num">{totals.requests}</span>
      </div>
      <div className={usageRow}>
        <span className="text-muted">{m.bot_usage_input()}</span>
        <span className="num">{formatTokens(totals.input)}</span>
      </div>
      <div className={usageRow}>
        <span className="text-muted">{m.bot_usage_cache_read()}</span>
        <span className="num">{cacheText(totals.cache_read, totals.cache_read_reported, totals.requests)}</span>
      </div>
      <div className={usageRow}>
        <span className="text-muted">{m.bot_usage_hit_rate()}</span>
        <span className="num">{percent(totals.hit_rate)}</span>
      </div>
      <div className={usageRow}>
        <span className="text-muted">{m.bot_usage_cache_write()}</span>
        <span className="num">{cacheText(totals.cache_write, totals.cache_write_reported, totals.requests)}</span>
      </div>
      <div className={usageRow}>
        <span className="text-muted">{m.bot_usage_output()}</span>
        <span className="num">{formatTokens(totals.output)}</span>
      </div>
      <div className={usageRow}>
        <span className="text-muted">{m.bot_usage_reasoning()}</span>
        <span className="num">{totals.reasoning === undefined ? m.bot_usage_unknown() : formatTokens(totals.reasoning)}</span>
      </div>
    </>
  );
}

/** 每天一行：日期、输入 token 的横条（相对这 7 天里最多的一天）、数与命中率。 */
function UsageDays({ days }: { days: { date: string; totals: UsageTotals }[] }) {
  const max = Math.max(1, ...days.map((day) => day.totals.input));
  return (
    <div className="mt-3">
      <h4 className="m-0 mb-1 text-small font-normal text-faint">{m.bot_usage_by_day()}</h4>
      {days.map(({ date, totals }) => (
        <div key={date} className="flex items-center gap-2 py-1 text-small">
          <span className="num w-11 shrink-0 text-muted">{date.slice(5)}</span>
          <span className="h-1.5 min-w-0 flex-1 rounded-full bg-hover">
            <span className="block h-full rounded-full bg-muted" style={{ width: `${(totals.input / max) * 100}%` }} />
          </span>
          <span className="num w-14 shrink-0 text-right">{totals.requests ? formatTokens(totals.input) : "—"}</span>
          <span className="num w-10 shrink-0 text-right text-muted">{totals.requests ? percent(totals.hit_rate) : ""}</span>
        </div>
      ))}
    </div>
  );
}

/** 最耗的会话与 worker：按输入 token 排，点进会话。 */
function UsageSessions({ sessions }: { sessions: UsageSession[] }) {
  const follow = useNarrow() ? closeBotPanel : undefined;
  return (
    <div className="mt-3">
      <h4 className="m-0 mb-1 text-small font-normal text-faint">{m.bot_usage_top_sessions()}</h4>
      {sessions.map((row) => (
        <Link key={row.session} to="/sessions/$sessionId" params={{ sessionId: row.session }} className={rowLink} onClick={follow}>
          {row.kind === "task" ? <WorkerMark ring="" /> : row.kind === "cron" ? null : <ChatMark ring="" />}
          <span className="shrink-0 text-small text-muted">{(KIND_LABEL[row.kind] ?? m.bot_usage_kind_normal)()}</span>
          <span className="min-w-0 flex-1 truncate">{row.kind === "task" ? workerTitle(row.title, undefined) : row.title || row.session.slice(0, 8)}</span>
          <span className={hint}>
            {formatTokens(row.totals.input)} · {percent(row.totals.hit_rate)}
          </span>
        </Link>
      ))}
    </div>
  );
}
