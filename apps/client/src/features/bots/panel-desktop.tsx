import { memoryProblem, useBotActivity, useMemoryStatus } from "@komo/api";
import type { AutomationSummary, BotRow } from "@komo/protocol";
import { Link, useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { Icon } from "@/components/icon";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { roundButton } from "@/features/process/panel-shell";
import { Group, Switch } from "@/features/settings/controls";
import { errorText } from "@/lib/errors";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotAbout } from "./bot-about";
import { BotAvatar } from "./bot-avatar";
import { panelBody, PanelHeader, PlaceRow, WithDetail } from "./bot-panel-page";
import { ModeSelect } from "./mode-select";
import { isOn, listed, useChangeAutomation, useNewAutomation, when } from "./panel-automations";
import { LibraryPanel } from "./panel-library";

type Tab = "activity" | "library";

/** 电脑上的资料页：对话右侧一栏，头像和名字下面两个标签。活动里简介、定时、权限平铺；别的在左上角齿轮打开的设置页。 */
export function DesktopPanel({ bot, onClose }: { bot: BotRow; onClose: () => void }) {
  const [tab, setTab] = useState<Tab>("activity");
  const tabs = [
    { id: "activity", label: m.bot_tab_activity() },
    { id: "library", label: m.library_title() },
  ] as const;
  return (
    <>
      <PanelHeader
        left={
          <Link to="/bots/$id/settings" params={{ id: bot.id }} aria-label={m.bot_settings_open()} title={m.bot_settings_open()} className={cn(roundButton, "grid place-items-center")}>
            <Icon name="gear" className="size-4.5" />
          </Link>
        }
        right={<IconButton name="x" label={m.bot_panel_close()} onClick={onClose} className={roundButton} />}
      />
      <div className={panelBody}>
        <div className="flex flex-col items-center pt-1 text-center">
          <BotAvatar bot={bot} size="xl" />
          <p className="mt-3 mb-0 max-w-full truncate text-dialog-title font-semibold">{bot.name}</p>
        </div>
        <div role="group" aria-label={m.bot_panel_title({ name: bot.name })} className="mt-4 mb-6 flex justify-center gap-1">
          {tabs.map(({ id, label }) => (
            <button
              key={id}
              type="button"
              aria-pressed={tab === id}
              onClick={() => setTab(id)}
              className="h-8.5 cursor-pointer rounded-full px-3.5 text-body text-muted transition-colors hover:text-text aria-pressed:bg-active aria-pressed:text-text"
            >
              {label}
            </button>
          ))}
        </div>
        {tab === "activity" ? <Activity bot={bot} /> : <LibraryPanel bot={bot} />}
      </div>
    </>
  );
}

function Activity({ bot }: { bot: BotRow }) {
  const navigate = useNavigate();
  const memoryDown = memoryProblem(useMemoryStatus().data) === "down";
  return (
    <>
      {memoryDown && (
        <Group>
          <PlaceRow icon="memory" title={m.bot_trouble_memory()} onClick={() => void navigate({ to: "/bots/$id/settings", params: { id: bot.id } })} />
        </Group>
      )}
      <section className="mt-8 first:mt-0">
        <label htmlFor="bot-about" className="mb-2 block px-5 text-label font-medium text-muted">
          {m.bot_about()}
        </label>
        <BotAbout id={bot.id} inputId="bot-about" className="min-h-12 w-full rounded-card bg-card px-5 py-3 shadow-ring focus:shadow-[0_0_0_1px_var(--color-ring-strong)]" />
      </section>
      <Automations bot={bot} />
      <WithDetail id={bot.id}>{(detail) => <ModeSelect detail={detail} />}</WithDetail>
    </>
  );
}

function Automations({ bot }: { bot: BotRow }) {
  const activity = useBotActivity(bot.id);
  const ask = useNewAutomation(bot);
  return (
    <Group title={m.bot_panel_automations()}>
      {activity.data ? (
        <>
          {listed(activity.data.automations).map((automation) => (
            <AutomationRow key={automation.id} automation={automation} />
          ))}
          <button type="button" onClick={ask} className="flex min-h-12 w-full cursor-pointer items-center gap-3 text-left text-read">
            <Icon name="plus" className="size-4.5 text-muted" />
            {m.automation_new_button()}
          </button>
        </>
      ) : (
        <p className="m-0 py-3.5 text-label text-faint">{activity.isError ? m.activity_error({ message: errorText(activity.error) }) : m.sessions_loading()}</p>
      )}
    </Group>
  );
}

/** 一条定时：右边直接开关，只响一次的没有开关；删除在「⋯」里，点两次才删。 */
function AutomationRow({ automation }: { automation: AutomationSummary }) {
  const { busy, turn, remove } = useChangeAutomation(automation.id);
  const [sure, setSure] = useState(false);
  return (
    <div className="flex min-h-14 items-center gap-3 border-b border-rule py-2.5">
      <Icon name="clock" className="size-4.5 shrink-0 text-muted" />
      <span className="min-w-0 flex-1">
        <span className="block truncate text-read leading-5.5" title={automation.title}>
          {automation.title}
        </span>
        <span className="block truncate text-small text-muted">{when(automation)}</span>
      </span>
      <DropdownMenu onOpenChange={() => setSure(false)}>
        <DropdownMenuTrigger asChild>
          <IconButton name="more" size="sm" label={m.automation_actions({ title: automation.title })} disabled={busy} className="shrink-0 text-muted" />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-40">
          <DropdownMenuItem
            danger
            onSelect={(event) => {
              if (sure) return remove();
              event.preventDefault();
              setSure(true);
            }}
          >
            <Icon name="trash" />
            {sure ? m.goal_schedule_remove_sure() : m.automation_delete()}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      {automation.kind === "every" && <Switch checked={isOn(automation)} disabled={busy} label={automation.title} onChange={turn} />}
    </div>
  );
}
