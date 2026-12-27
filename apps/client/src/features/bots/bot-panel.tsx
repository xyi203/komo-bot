import { keys, runAutomation, updateBot, useBot, useBotActivity, useRevisions } from "@komo/api";
import type { AutomationSummary, BotDetail, BotRow, LookAroundFrequency, TaskSummary } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link, useRouterState } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";
import { Icon, type IconName } from "@/components/icon";
import { IconButton } from "@/components/ui/icon-button";
import { Button } from "@/components/ui/button";
import { formatWhen, serverText } from "@/features/items/model";
import { ArchivedChats, SideChatRows, useNewChat, useSideChats } from "@/features/layout/bot-chat-list";
import { expandId } from "@/features/layout/expand-memory";
import { finishedWorker, flatSingleWorkers, visibleWorkers } from "@/features/layout/tree";
import { PanelShell, roundButton } from "@/features/process/panel-shell";
import { automationWhen } from "@/lib/cron-text";
import { errorText } from "@/lib/errors";
import { formatRelative } from "@/lib/format";
import { useNarrow } from "@/lib/hooks";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotAvatar } from "./bot-avatar";
import { closeBotPanel, setBotPanelTab, useBotPanel, type BotPanelTab } from "./bot-panel-store";
import { statusLabel as botStatusLabel } from "./model";
import { BotMemoryTab } from "./bot-memory";
import { Fold, TaskRow } from "./task-row";

const VIEW_TITLE: Record<BotPanelTab, () => string> = {
  overview: m.bot_panel_tab_overview,
  tasks: m.bot_panel_tasks,
  chats: m.sidebar_chats,
  automations: m.bot_panel_automations,
  memory: m.bot_panel_tab_memory,
};

/**
 * bot 资料页（docs/web.md §20）：点对话顶上的名字打开，在对话右侧，手机上盖满整屏。
 * 先是大头像、名字、简介和一张菜单（任务 / 对话 / 定时 / 记忆），点进去才是那一屏的内容。左上角的齿轮去它的设置页。
 */
export function BotPanel({ bot, onClose }: { bot: BotRow; onClose: () => void }) {
  const { tab } = useBotPanel();
  return (
    <PanelShell label={m.bot_panel_title({ name: bot.name })}>
      <header className="grid h-16 shrink-0 grid-cols-[2.75rem_minmax(0,1fr)_2.75rem] items-center px-3 narrow:h-auto narrow:px-4 narrow:pt-[max(0px,calc(0.75rem-env(safe-area-inset-top)))] narrow:pb-3">
        {tab === "overview" ? (
          <Link to="/bots/$id/settings" params={{ id: bot.id }} aria-label={m.bot_settings_open()} title={m.bot_settings_open()} className={cn(roundButton, "grid place-items-center")}>
            <Icon name="gear" className="size-4.5" />
          </Link>
        ) : (
          <IconButton name="left" label={m.bot_panel_back()} onClick={() => setBotPanelTab("overview")} className={roundButton} />
        )}
        <h2 className="m-0 truncate text-center text-read font-semibold">{tab === "overview" ? "" : VIEW_TITLE[tab]()}</h2>
        <IconButton name="x" label={m.bot_panel_close()} onClick={onClose} className={cn(roundButton, "justify-self-end")} />
      </header>
      <div key={tab} className="min-h-0 flex-1 overflow-y-auto px-4 pb-[max(2rem,var(--safe-bottom))]">
        <PanelView tab={tab} bot={bot} />
      </div>
    </PanelShell>
  );
}

function PanelView({ tab, bot }: { tab: BotPanelTab; bot: BotRow }) {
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
  }
}

/** 头像、名字、简介，下面一张卡，一行一屏。 */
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
      </div>
      <About key={bot.id} id={bot.id} />
      <MenuCard>
        <MenuRow icon="worker" tab="tasks" hint={running ? m.bot_panel_tasks_running({ count: running }) : undefined} />
        <MenuRow icon="chat" tab="chats" />
        <MenuRow icon="clock" tab="automations" hint={automations ? String(automations) : undefined} />
        <MenuRow icon="memory" tab="memory" />
      </MenuCard>
    </>
  );
}

/** 简介：一句话，点进去就能写，离开或回车时存。别的 bot 也据此决定找不找它（`bot.toml` 的 `card`）。 */
function About({ id }: { id: string }) {
  const detail = useBot(id).data;
  const queryClient = useQueryClient();
  const [draft, setDraft] = useState<string>();
  const saved = detail?.card ?? "";
  const save = async () => {
    const text = draft?.trim();
    if (text === undefined || text === saved) return setDraft(undefined);
    try {
      await updateBot(id, { card: text });
      await queryClient.invalidateQueries({ queryKey: keys.bot(id) });
      setDraft(undefined);
    } catch (error) {
      // 没存上就把写的字留在框里
      showToast(m.bots_save_error({ message: serverText(error) }));
    }
  };
  return (
    <div className="mb-6">
      <label htmlFor="bot-about" className="mb-2 block px-4 text-label text-muted">
        {m.bot_about()}
      </label>
      <textarea
        id="bot-about"
        rows={1}
        maxLength={120}
        disabled={!detail}
        value={draft ?? saved}
        placeholder={m.bot_about_placeholder()}
        onChange={(event) => setDraft(event.target.value.replace(/\n/g, ""))}
        onBlur={() => void save()}
        onKeyDown={(event) => {
          if (event.key === "Enter" && !event.nativeEvent.isComposing) event.currentTarget.blur();
        }}
        className="block field-sizing-content min-h-12 w-full resize-none rounded-card bg-card px-4 py-3 text-read leading-6 text-text shadow-ring outline-none placeholder:text-faint focus:shadow-[0_0_0_1px_var(--color-ring-strong)]"
      />
    </div>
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

/** 任务：还没做完的（等你、运行中、没做成）在上，做完的折起来。 */
function BotTasks({ bot }: { bot: BotRow }) {
  const activity = useBotActivity(bot.id);
  const session = useRouterState({ select: (s) => s.location.pathname });
  const follow = useNarrow() ? closeBotPanel : undefined;
  if (!activity.data) return <Loading activity={activity} />;
  const workers = flatSingleWorkers(activity.data.workers);
  const open = workers.filter((worker) => !finishedWorker(worker));
  const finished = workers.filter(finishedWorker);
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
