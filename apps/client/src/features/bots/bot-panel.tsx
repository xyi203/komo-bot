import { deleteAutomation, keys, setAutomationEnabled, useBotActivity } from "@komo/api";
import type { AutomationSummary, BotRow } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { Icon } from "@/components/icon";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { presetDraft } from "@/features/composer/draft";
import { serverText } from "@/features/items/model";
import { PanelShell, roundButton } from "@/features/process/panel-shell";
import { automationWhen } from "@/lib/cron-text";
import { errorText } from "@/lib/errors";
import { useNarrow } from "@/lib/hooks";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotAbout } from "./bot-about";
import { BotAvatar } from "./bot-avatar";
import { closeBotPanel } from "./bot-panel-store";

/**
 * bot 资料页（docs/web.md §2）：点对话顶上的名字打开，在对话右侧，手机上盖满整屏。
 * 大头像、名字，下面是简介和定时。左上角的齿轮去它的设置页。
 */
export function BotPanel({ bot, onClose }: { bot: BotRow; onClose: () => void }) {
  return (
    <PanelShell label={m.bot_panel_title({ name: bot.name })}>
      <header className="flex h-16 shrink-0 items-center justify-between px-3 narrow:h-auto narrow:px-4 narrow:pt-[max(0px,calc(0.75rem-env(safe-area-inset-top)))] narrow:pb-3">
        <Link to="/bots/$id/settings" params={{ id: bot.id }} aria-label={m.bot_settings_open()} title={m.bot_settings_open()} className={cn(roundButton, "grid place-items-center")}>
          <Icon name="gear" className="size-4.5" />
        </Link>
        <IconButton name="x" label={m.bot_panel_close()} onClick={onClose} className={roundButton} />
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto px-4 pb-[max(2rem,var(--safe-bottom))]">
        <div className="flex flex-col items-center pt-1 pb-6 text-center">
          <BotAvatar bot={bot} size="xl" />
          <p className="mt-3 mb-0 max-w-full truncate text-dialog-title font-semibold">{bot.name}</p>
        </div>
        <div className="mb-6">
          <label htmlFor="bot-about" className="mb-2 block px-4 text-label text-muted">
            {m.bot_about()}
          </label>
          <BotAbout key={bot.id} id={bot.id} inputId="bot-about" className="min-h-12 w-full rounded-card bg-card px-4 py-3 shadow-ring focus:shadow-[0_0_0_1px_var(--color-ring-strong)]" />
        </div>
        <Automations bot={bot} />
      </div>
    </PanelShell>
  );
}

const line = "flex min-h-11 w-full min-w-0 items-center gap-3 rounded-control px-2.5 py-1.5 text-left text-read text-text";

/** 这个 bot 的定时：暂停、继续、删除。新建和改时间直接跟 bot 说。在做的任务看对话里的任务卡片；内置的由后台默认跑，不列。 */
function Automations({ bot }: { bot: BotRow }) {
  const activity = useBotActivity(bot.id);
  const navigate = useNavigate();
  const follow = useNarrow() ? closeBotPanel : undefined;
  if (!activity.data) return <p className="m-0 px-4 text-label text-faint">{activity.isError ? m.activity_error({ message: errorText(activity.error) }) : m.sessions_loading()}</p>;
  const automations = activity.data.automations.filter((automation) => !automation.builtin);
  // 话先填进主对话的输入框，发不发由用户
  const ask = () => {
    presetDraft(bot.session, m.bot_panel_automation_draft());
    follow?.();
    // 从别的对话过来时等主对话的输入框换上来再聚焦
    void navigate({ to: "/bots/$id", params: { id: bot.id } }).then(() => setTimeout(() => document.getElementById("composer-input")?.focus(), 100));
  };
  return (
    <section aria-label={m.bot_panel_automations()} className="mb-6">
      <h3 className="mt-0 mb-2 px-4 text-label font-normal text-muted">{m.bot_panel_automations()}</h3>
      <div className="overflow-hidden rounded-card bg-card p-1.5 shadow-ring">
        {automations.map((automation) => (
          <AutomationLine key={automation.id} automation={automation} />
        ))}
        <button type="button" onClick={ask} className={cn(line, "cursor-pointer transition-colors hover:bg-hover-on-white")}>
          <Icon name="plus" className="size-4.5 shrink-0 text-muted" />
          {m.automation_new_button()}
        </button>
      </div>
    </section>
  );
}

function AutomationLine({ automation }: { automation: AutomationSummary }) {
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [sure, setSure] = useState(false);
  const paused = automation.state === "paused";
  const act = async (write: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await write();
      await Promise.all([keys.bots, keys.activity].map((queryKey) => queryClient.invalidateQueries({ queryKey })));
    } catch (error) {
      showToast(m.bots_save_error({ message: serverText(error) }));
    }
    setBusy(false);
  };
  return (
    <div className={line}>
      <Icon name="clock" className="size-4.5 shrink-0 text-muted" />
      <span className={cn("min-w-0 flex-1", paused && "text-muted")}>
        <span className="block truncate" title={automation.title}>
          {automation.title}
        </span>
        <span className="block truncate text-small text-muted">
          {paused ? `${m.cron_paused()} · ` : ""}
          {automationWhen(automation)}
        </span>
      </span>
      <DropdownMenu onOpenChange={() => setSure(false)}>
        <DropdownMenuTrigger asChild>
          <IconButton name="more" size="sm" label={m.automation_actions({ title: automation.title })} disabled={busy} className="shrink-0 text-muted" />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-40">
          {automation.kind === "every" && (
            <DropdownMenuItem onSelect={() => void act(() => setAutomationEnabled(automation.id, paused))}>
              <Icon name={paused ? "play" : "pause"} />
              {paused ? m.automation_resume() : m.automation_pause()}
            </DropdownMenuItem>
          )}
          <DropdownMenuItem
            danger
            onSelect={(event) => {
              if (sure) return void act(() => deleteAutomation(automation.id));
              event.preventDefault();
              setSure(true);
            }}
          >
            <Icon name="trash" />
            {sure ? m.goal_schedule_remove_sure() : m.automation_delete()}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );
}
