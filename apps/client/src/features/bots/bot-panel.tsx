import { keys, runAutomation, useBot, useBotActivity, useBotMessages, useMatterList, useRevisions, useUsage } from "@komo/api";
import type { AutomationSummary, BotDetail, BotRow, LookAroundFrequency, TaskSummary, UsageSession, UsageTotals } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link, useRouterState } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";
import { Icon, type IconName } from "@/components/icon";
import { IconButton } from "@/components/ui/icon-button";
import { Spinner } from "@/components/spinner";
import { Button } from "@/components/ui/button";
import { displayTone, formatWhen, isTracked, serverText, statusLabel } from "@/features/items/model";
import { Pill } from "@/features/items/parts";
import { ArchivedChats, SideChatRows, useNewChat, useSideChats } from "@/features/layout/bot-chat-list";
import { expandId } from "@/features/layout/expand-memory";
import { finishedWorker, flatSingleWorkers, visibleWorkers } from "@/features/layout/tree";
import { ChatMark, WorkerMark, workerTitle } from "@/features/sessions/worker";
import { PanelShell, panelNavClass } from "@/features/process/panel-shell";
import { automationWhen } from "@/lib/cron-text";
import { errorText } from "@/lib/errors";
import { formatRelative, formatTokens, formatUsd } from "@/lib/format";
import { useNarrow } from "@/lib/hooks";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotAvatar } from "./bot-avatar";
import { closeBotPanel, setBotPanelTab, useBotPanel, type BotPanelTab } from "./bot-panel-store";
import { mailKindLabel, oneLine } from "./mail";
import { statusLabel as botStatusLabel } from "./model";
import { BotMemoryTab, BotSettingsTab } from "./bot-settings-page";
import { RunRecordsTab } from "./run-records";
import { Fold, TaskRow } from "./task-row";

/** 用量标签里能显示的当前对话费用（没有按 bot 聚合的接口）。 */
export interface PanelUsage {
  spentUsd?: number;
  priced: boolean;
}

const VIEW_TITLE: Record<BotPanelTab, () => string> = {
  overview: m.bot_panel_tab_overview,
  tasks: m.bot_panel_tasks,
  chats: m.sidebar_chats,
  automations: m.bot_panel_automations,
  memory: m.bot_panel_tab_memory,
  mail: m.bot_mail_recent,
  usage: m.bot_panel_tab_usage,
  runs: m.bg_runs_tab,
  settings: m.bot_panel_tab_settings,
};

/**
 * bot 资料页（docs/web.md §20）：点对话顶上的名字打开，在对话右侧，手机上盖满整屏。
 * 先是一张菜单（大头像、名字、任务 / 对话 / 定时 / 记忆……），点进去才是那一屏的内容。
 */
export function BotPanel({ bot, usage, onClose }: { bot: BotRow; usage?: PanelUsage; onClose: () => void }) {
  const { tab } = useBotPanel();
  return (
    <PanelShell label={m.bot_panel_title({ name: bot.name })}>
      <header className="grid h-14 shrink-0 grid-cols-[2.75rem_minmax(0,1fr)_2.75rem] items-center px-2">
        {tab === "overview" ? <span /> : <IconButton name="left" label={m.bot_panel_back()} onClick={() => setBotPanelTab("overview")} className={panelNavClass} />}
        <h2 className="m-0 truncate text-center text-read font-semibold">{tab === "overview" ? "" : VIEW_TITLE[tab]()}</h2>
        <IconButton name="x" label={m.bot_panel_close()} onClick={onClose} className={cn(panelNavClass, "justify-self-end")} />
      </header>
      <div key={tab} className="min-h-0 flex-1 overflow-y-auto px-4 pb-[max(2rem,var(--safe-bottom))]">
        <PanelView tab={tab} bot={bot} usage={usage} />
      </div>
    </PanelShell>
  );
}

function PanelView({ tab, bot, usage }: { tab: BotPanelTab; bot: BotRow; usage?: PanelUsage }) {
  switch (tab) {
    case "overview":
      return <Menu bot={bot} />;
    case "tasks":
      return <BotTasks bot={bot} />;
    case "chats":
      return <BotChats bot={bot} />;
    case "automations":
      return <Automations bot={bot} />;
    case "memory":
      return (
        <div className="[&>section:first-child]:mt-0">
          <BotMemoryTab id={bot.id} />
        </div>
      );
    case "mail":
      return <RecentMail bot={bot} />;
    case "usage":
      return <UsageTab usage={usage} botId={bot.id} />;
    case "runs":
      return <RunRecordsTab id={bot.id} />;
    case "settings":
      return <BotSettingsTab id={bot.id} />;
  }
}

/** 菜单：头像、名字、编辑，下面两张卡，一行一屏。 */
function Menu({ bot }: { bot: BotRow }) {
  const activity = useBotActivity(bot.id).data;
  const running = visibleWorkers(activity?.workers ?? []).filter((worker) => worker.state === "running" || worker.state === "waiting").length;
  const automations = activity?.automations.length ?? 0;
  return (
    <>
      <div className="flex flex-col items-center pt-1 pb-6 text-center">
        <BotAvatar bot={bot} size="xl" />
        <p className="mt-3 mb-0 max-w-full truncate text-dialog-title font-semibold">{bot.name}</p>
        <p className="mt-0.5 mb-0 text-label text-muted">{botStatusLabel(bot.status)}</p>
        <Button size="sm" className="mt-3 narrow:h-10" onClick={() => setBotPanelTab("settings")}>
          {m.bot_panel_edit()}
        </Button>
      </div>
      <MenuCard>
        <MenuRow icon="worker" tab="tasks" hint={running ? m.bot_panel_tasks_running({ count: running }) : undefined} />
        <MenuRow icon="chat" tab="chats" />
        <MenuRow icon="clock" tab="automations" hint={automations ? String(automations) : undefined} />
        <MenuRow icon="memory" tab="memory" />
      </MenuCard>
      <MenuCard>
        <MenuRow icon="arrow-right" tab="mail" />
        <MenuRow icon="layers" tab="usage" />
        <MenuRow icon="list" tab="runs" />
      </MenuCard>
    </>
  );
}

const MenuCard = ({ children }: { children: ReactNode }) => <div className="mb-3 overflow-hidden rounded-card bg-card shadow-ring">{children}</div>;

function MenuRow({ icon, tab, hint }: { icon: IconName; tab: BotPanelTab; hint?: string }) {
  return (
    <button type="button" onClick={() => setBotPanelTab(tab)} className="flex min-h-12 w-full cursor-pointer items-center gap-3 border-b border-rule px-4 text-left text-read text-text transition-colors last:border-b-0 hover:bg-hover-on-white">
      <Icon name={icon} className="size-4.5 text-muted" />
      <span className="min-w-0 flex-1 truncate">{VIEW_TITLE[tab]()}</span>
      {hint && <span className="text-label text-muted tabular-nums">{hint}</span>}
      <Icon name="right" className="size-3.5 text-faint" />
    </button>
  );
}

function Block({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section aria-label={title} className="mt-5 first:mt-0">
      <h3 className="m-0 mb-1 px-2 text-small font-medium text-faint">{title}</h3>
      {children}
    </section>
  );
}

const allLink = "mt-4 inline-flex min-h-8 items-center px-2 text-label text-muted no-underline hover:text-text hover:underline hover:underline-offset-3 narrow:min-h-11";
const rowLink = "flex min-w-0 narrow:min-h-11 items-center gap-2 rounded-inner px-2 py-1.5 text-label leading-5 text-text no-underline transition-colors hover:bg-hover";
const hint = "shrink-0 text-small text-muted";

const LOOK_EVERY: Record<LookAroundFrequency, () => string> = {
  "2h": m.automation_look_2h,
  "4h": m.automation_look_4h,
  "twice-daily": m.automation_look_twice_daily,
  mornings: m.automation_look_mornings,
  "work-hours": m.automation_look_work_hours,
};

function Loading({ activity }: { activity: ReturnType<typeof useBotActivity> }) {
  return <p className="m-0 px-2 text-label text-faint">{activity.isError ? m.activity_error({ message: errorText(activity.error) }) : m.sessions_loading()}</p>;
}

/** 任务：还没做完的（等你、运行中、没做成）在上，做完的折起来；最后是它负责的事项。 */
function BotTasks({ bot }: { bot: BotRow }) {
  const activity = useBotActivity(bot.id);
  const matters = useMatterList().data;
  const session = useRouterState({ select: (s) => s.location.pathname });
  const follow = useNarrow() ? closeBotPanel : undefined;
  if (!activity.data) return <Loading activity={activity} />;
  const workers = flatSingleWorkers(activity.data.workers);
  const open = workers.filter((worker) => !finishedWorker(worker));
  const finished = workers.filter(finishedWorker);
  const items = (matters?.matters ?? []).filter((item) => isTracked(item) && item.assignee === bot.id);
  const taskRow = (worker: TaskSummary) => <TaskRow key={worker.session} bot={bot} worker={worker} current={session === "/sessions/" + worker.session} onOpen={follow} />;
  return (
    <>
      {!open.length && !finished.length && <p className="m-0 px-2 text-label text-muted">{m.bot_panel_tasks_empty()}</p>}
      <div className="flex flex-col gap-0.5">
        {open.map(taskRow)}
        <Fold id={expandId("finished", bot.id)} title={m.activity_done({ count: finished.length })} inside={finished.some((worker) => session === "/sessions/" + worker.session)}>
          {finished.map(taskRow)}
        </Fold>
      </div>
      {items.length > 0 && (
        <Block title={m.bot_panel_items()}>
          {items.map((item) => (
            <Link key={item.id} to="/goals/$id" params={{ id: item.id }} className={rowLink} onClick={follow}>
              <span className="min-w-0 flex-1 truncate">{item.title}</span>
              {item.status !== "in_progress" && <Pill tone={displayTone(item.status)}>{statusLabel(item.status)}</Pill>}
            </Link>
          ))}
        </Block>
      )}
    </>
  );
}

/** 对话：主对话之外随手开的几段，和归档了的。 */
function BotChats({ bot }: { bot: BotRow }) {
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const sides = useSideChats(bot);
  const newChat = useNewChat(bot, sides);
  const narrow = useNarrow();
  return (
    // 手机上点进一段对话就收起资料页；菜单、改名不是链接，不受影响
    <div className="flex flex-col gap-0.5" onClick={(event) => narrow && (event.target as Element).closest("a") && closeBotPanel()}>
      <Button
        className="mb-3 self-start"
        disabled={newChat.busy}
        onClick={() => {
          if (narrow) closeBotPanel();
          void newChat.start();
        }}
      >
        <Icon name="plus" />
        {m.chat_new()}
      </Button>
      <SideChatRows bot={bot} sides={sides} pathname={pathname} />
      <ArchivedChats
        bot={bot}
        pathname={pathname}
        workerRow={(worker) => <TaskRow key={worker.session} bot={bot} worker={worker} archived current={pathname === "/sessions/" + worker.session} />}
      />
    </div>
  );
}

function Automations({ bot }: { bot: BotRow }) {
  const activity = useBotActivity(bot.id);
  const detail = useBot(bot.id).data;
  const tidied = (useRevisions({ bot: bot.id }, "MEMORY.md", true).data?.revisions ?? []).find((revision) => revision.author === "tidy_up");
  const follow = useNarrow() ? closeBotPanel : undefined;
  if (!activity.data) return <Loading activity={activity} />;
  const builtins = activity.data.automations.filter((automation) => automation.builtin);
  const own = activity.data.automations.filter((automation) => !automation.builtin);
  return (
    <>
      {own.map((automation) => (
        <AutomationRow key={automation.id} automation={automation} title={automation.title} sub={automationWhen(automation)} />
      ))}
      {detail && (
        <Block title={m.bot_panel_builtin()}>
          <BuiltinRows detail={detail} builtins={builtins} />
          {tidied && (
            <p className="m-0 px-2 text-small leading-5 text-muted">
              {m.bot_panel_tidied_line({ reason: tidied.reason })} · {formatRelative(tidied.created_at)}
            </p>
          )}
        </Block>
      )}
      <Link to="/automations" className={allLink} onClick={follow}>
        {m.bot_panel_automations_all()}
      </Link>
    </>
  );
}

/** 「最近往来」：和别的 bot 的提问、交接、告知（含用户转来的），点进来才取。 */
function RecentMail({ bot }: { bot: BotRow }) {
  const mail = useBotMessages(bot.id, true);
  const list = mail.data?.messages ?? [];
  const note = "m-0 px-2 text-label text-faint";
  if (mail.isError) return <p className={note}>{m.activity_error({ message: errorText(mail.error) })}</p>;
  if (!mail.data) return <p className={note}>{m.sessions_loading()}</p>;
  if (!list.length) return <p className={note}>{m.bot_mail_none()}</p>;
  return (
    <div>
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
  const row = "flex items-baseline justify-between gap-3 border-b border-rule py-2.5 text-label";
  return (
    <div className="mt-2">
      {usage?.priced && (
        <div className={row}>
          <span className="text-muted">{m.bot_panel_usage_spent()}</span>
          <span className="num">{usage.spentUsd !== undefined ? formatUsd(usage.spentUsd) : "—"}</span>
        </div>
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
    <section className="mt-5 first:mt-0">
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
