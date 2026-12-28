import { keys, updateBot, useBot, useBotActivity } from "@komo/api";
import type { BotRow, TaskSummary } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate, useRouterState } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { IconButton } from "@/components/ui/icon-button";
import { pillTab, Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { presetDraft } from "@/features/composer/draft";
import { serverText } from "@/features/items/model";
import { ArchivedChats, SideChatRows, useNewChat, useSideChats } from "@/features/layout/bot-chat-list";
import { expandId } from "@/features/layout/expand-memory";
import { finishedWorker, flatSingleWorkers } from "@/features/layout/tree";
import { PanelShell, roundButton } from "@/features/process/panel-shell";
import { automationWhen } from "@/lib/cron-text";
import { errorText } from "@/lib/errors";
import { useNarrow } from "@/lib/hooks";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotAvatar } from "./bot-avatar";
import { closeBotPanel, setBotPanelTab, useBotPanel, type BotPanelTab } from "./bot-panel-store";
import { Fold, TaskRow } from "./task-row";

/**
 * bot 资料页（docs/web.md §2）：点对话顶上的名字打开，在对话右侧，手机上盖满整屏。
 * 大头像、名字，下面两个标签：「动态」是简介、正在做的事、定时；「对话」是支线对话和做完的任务。左上角的齿轮去它的设置页，记忆也在那里。
 */
export function BotPanel({ bot, onClose }: { bot: BotRow; onClose: () => void }) {
  const { tab } = useBotPanel();
  return (
    <PanelShell label={m.bot_panel_title({ name: bot.name })}>
      <header className="flex h-16 shrink-0 items-center justify-between px-3 narrow:h-auto narrow:px-4 narrow:pt-[max(0px,calc(0.75rem-env(safe-area-inset-top)))] narrow:pb-3">
        <Link to="/bots/$id/settings" params={{ id: bot.id }} aria-label={m.bot_settings_open()} title={m.bot_settings_open()} className={cn(roundButton, "grid place-items-center")}>
          <Icon name="gear" className="size-4.5" />
        </Link>
        <IconButton name="x" label={m.bot_panel_close()} onClick={onClose} className={roundButton} />
      </header>
      <Tabs value={tab} onValueChange={(next) => setBotPanelTab(next as BotPanelTab)} className="min-h-0 flex-1 overflow-y-auto px-4 pb-[max(2rem,var(--safe-bottom))]">
        <div className="flex flex-col items-center pt-1 pb-6 text-center">
          <BotAvatar bot={bot} size="xl" />
          <p className="mt-3 mb-0 max-w-full truncate text-dialog-title font-semibold">{bot.name}</p>
          <TabsList aria-label={m.bot_panel_title({ name: bot.name })} className="mt-4 gap-1">
            <TabsTrigger value="activity" className={pillTab}>
              {m.bot_panel_tab_activity()}
            </TabsTrigger>
            <TabsTrigger value="chats" className={pillTab}>
              {m.sidebar_chats()}
            </TabsTrigger>
          </TabsList>
        </div>
        <TabsContent value="activity" className="outline-none">
          <About key={bot.id} id={bot.id} />
          <Activity bot={bot} />
        </TabsContent>
        <TabsContent value="chats" className="outline-none">
          <BotChats bot={bot} />
        </TabsContent>
      </Tabs>
    </PanelShell>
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

/** 一节：灰色小标题（右边可带一个小动作），下面一张卡。 */
function Block({ title, action, children }: { title: string; action?: ReactNode; children: ReactNode }) {
  return (
    <section aria-label={title} className="mb-6">
      <div className="mb-2 flex items-baseline gap-3 px-4 text-label text-muted">
        <h3 className="m-0 min-w-0 flex-1 font-normal">{title}</h3>
        {action}
      </div>
      <div className="overflow-hidden rounded-card bg-card p-1.5 shadow-ring">{children}</div>
    </section>
  );
}

const line = "flex min-h-11 w-full min-w-0 cursor-pointer items-center gap-3 rounded-control px-2.5 py-1.5 text-left text-read text-text no-underline transition-colors hover:bg-hover-on-white";

/** 正在做的（等你、运行中、没做成；没有就不画）和这个 bot 的定时。做完的任务在「对话」里，主动看看与整理的开关在设置页。 */
function Activity({ bot }: { bot: BotRow }) {
  const activity = useBotActivity(bot.id);
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const navigate = useNavigate();
  const follow = useNarrow() ? closeBotPanel : undefined;
  if (!activity.data) return <p className="m-0 px-4 text-label text-faint">{activity.isError ? m.activity_error({ message: errorText(activity.error) }) : m.sessions_loading()}</p>;
  const doing = flatSingleWorkers(activity.data.workers).filter((worker) => !finishedWorker(worker));
  const automations = activity.data.automations.filter((automation) => !automation.builtin);
  // 新的定时直接跟 bot 说：话先填进主对话的输入框，发不发由用户
  const ask = () => {
    presetDraft(bot.session, m.bot_panel_automation_draft());
    follow?.();
    // 从别的对话过来时等主对话的输入框换上来再聚焦
    void navigate({ to: "/bots/$id", params: { id: bot.id } }).then(() => setTimeout(() => document.getElementById("composer-input")?.focus(), 100));
  };
  return (
    <>
      {doing.length > 0 && (
        <Block title={m.bot_panel_doing()}>
          {doing.map((worker) => (
            <TaskRow key={worker.session} bot={bot} worker={worker} current={pathname === "/sessions/" + worker.session} onOpen={follow} />
          ))}
        </Block>
      )}
      <Block
        title={m.bot_panel_automations()}
        action={
          <Link to="/automations" onClick={follow} className="relative text-muted no-underline hover:text-text narrow:after:absolute narrow:after:-inset-3">
            {m.nav_filter_all()}
          </Link>
        }
      >
        {automations.map((automation) => (
          <Link key={automation.id} to="/automations" hash={automation.id} onClick={follow} className={line}>
            <Icon name="clock" className="size-4.5 shrink-0 text-muted" />
            <span className="min-w-0 flex-1">
              <span className="block truncate">{automation.title}</span>
              <span className="block truncate text-small text-muted">{automationWhen(automation)}</span>
            </span>
          </Link>
        ))}
        <button type="button" onClick={ask} className={line}>
          <Icon name="plus" className="size-4.5 shrink-0 text-muted" />
          {m.automation_new_button()}
        </button>
      </Block>
    </>
  );
}

/** 对话：主对话之外随手开的几段，折起来的做完的任务，和归档了的。 */
function BotChats({ bot }: { bot: BotRow }) {
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const sides = useSideChats(bot);
  const newChat = useNewChat(bot, sides);
  const finished = flatSingleWorkers(useBotActivity(bot.id).data?.workers ?? []).filter(finishedWorker);
  const narrow = useNarrow();
  const taskRow = (worker: TaskSummary, archived = false) => <TaskRow key={worker.session} bot={bot} worker={worker} archived={archived} current={pathname === "/sessions/" + worker.session} />;
  return (
    // 手机上点进一段对话就收起资料页；菜单、改名不是链接，不受影响
    <div className="flex flex-col gap-0.5" onClick={(event) => narrow && (event.target as Element).closest("a") && closeBotPanel()}>
      <button
        type="button"
        className={line}
        disabled={newChat.busy}
        onClick={() => {
          if (narrow) closeBotPanel();
          void newChat.start();
        }}
      >
        <Icon name="plus" className="size-4 shrink-0 text-muted" />
        {m.chat_new()}
      </button>
      <SideChatRows bot={bot} sides={sides} pathname={pathname} />
      <Fold id={expandId("finished", bot.id)} title={m.activity_done({ count: finished.length })} inside={finished.some((worker) => pathname === "/sessions/" + worker.session)}>
        {finished.map((worker) => taskRow(worker))}
      </Fold>
      <ArchivedChats bot={bot} pathname={pathname} workerRow={(worker) => taskRow(worker, true)} />
    </div>
  );
}
