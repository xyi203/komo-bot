import { memoryProblem, useBotActivity, useMemoryStatus } from "@komo/api";
import type { AutomationSummary, BotDetail, BotRow } from "@komo/protocol";
import { Link } from "@tanstack/react-router";
import { useState } from "react";
import { Icon } from "@/components/icon";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { roundButton } from "@/features/process/panel-shell";
import { Switch } from "@/features/settings/controls";
import { errorText } from "@/lib/errors";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotAvatar } from "./bot-avatar";
import { KomoMark } from "./bot-name";
import { panelBody, PanelHeader, WithDetail } from "./bot-panel-page";
import { AboutGroup, DeskAction, DeskGroup, deskLink, DeskRow, DeskTabs, ModeGroup } from "./desktop-parts";
import { isOn, listed, useChangeAutomation, useNewAutomation, when } from "./panel-automations";
import { LibraryPanel } from "./panel-library";
import { useIdentity } from "./use-identity";

/** 电脑上的资料页：对话右侧一栏。名字和简介点一下就能改；活动里定时、权限平铺；别的在左上角齿轮打开的设置页。 */
export function DesktopPanel({ bot, onClose }: { bot: BotRow; onClose: () => void }) {
  const [tab, setTab] = useState<"activity" | "library">("activity");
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
        <WithDetail id={bot.id}>
          {(detail) => (
            <>
              <div className="flex flex-col items-center">
                <BotAvatar bot={bot} className="size-15" />
                <div className="mt-3 flex max-w-full items-center">
                  <Name detail={detail} />
                  {detail.default && <KomoMark className="-ml-1 size-4.5" />}
                </div>
              </div>
              <DeskTabs
                label={m.bot_panel_title({ name: bot.name })}
                value={tab}
                tabs={[
                  { id: "activity", label: m.bot_tab_activity() },
                  { id: "library", label: m.library_title() },
                ]}
                onChange={setTab}
                className="mt-3.5 mb-7 justify-center"
              />
              {tab === "activity" ? <Activity bot={bot} detail={detail} /> : <LibraryPanel bot={bot} />}
            </>
          )}
        </WithDetail>
      </div>
    </>
  );
}

/** 看着是标题，点一下就能改；离开或回车时存。 */
function Name({ detail }: { detail: BotDetail }) {
  const { name, setName, saveName } = useIdentity(detail);
  return (
    <input
      aria-label={m.bots_field_name()}
      title={m.bot_rename()}
      value={name}
      maxLength={60}
      autoComplete="off"
      spellCheck={false}
      onChange={(event) => setName(event.target.value)}
      onBlur={() => void saveName()}
      onKeyDown={(event) => {
        if (event.key === "Enter" && !event.nativeEvent.isComposing) event.currentTarget.blur();
      }}
      className="h-9 field-sizing-content max-w-full min-w-16 cursor-text truncate rounded-control bg-transparent px-3 text-center text-dialog-title font-medium text-text outline-none transition-colors hover:bg-hover focus:bg-card focus:shadow-[0_0_0_1px_var(--color-ring-strong)]"
    />
  );
}

function Activity({ bot, detail }: { bot: BotRow; detail: BotDetail }) {
  const memoryDown = memoryProblem(useMemoryStatus().data) === "down";
  return (
    <>
      {memoryDown && (
        <DeskGroup>
          <Link to="/bots/$id/settings" params={{ id: bot.id }} className={deskLink}>
            <Icon name="memory" className="size-4.5 text-muted" />
            <span className="flex-1">{m.bot_trouble_memory()}</span>
            <Icon name="right" className="size-4 text-faint" />
          </Link>
        </DeskGroup>
      )}
      <AboutGroup id={bot.id} title={m.bot_about()} />
      <Automations bot={bot} />
      <ModeGroup detail={detail} />
    </>
  );
}

function Automations({ bot }: { bot: BotRow }) {
  const activity = useBotActivity(bot.id);
  const ask = useNewAutomation(bot);
  const rows = activity.data && listed(activity.data.automations);
  return (
    <DeskGroup title={m.bot_panel_automations()} action={<DeskAction onClick={ask}>{m.automation_new_button()}</DeskAction>}>
      {rows?.map((automation) => <AutomationRow key={automation.id} automation={automation} />)}
      {!rows?.length && (
        <DeskRow title={<span className="text-muted">{rows ? m.bot_panel_none() : activity.isError ? m.activity_error({ message: errorText(activity.error) }) : m.sessions_loading()}</span>} />
      )}
    </DeskGroup>
  );
}

/** 一条定时：右边直接开关，只响一次的没有开关；指着这一行才出「⋯」，里面删除，点两次才删。 */
function AutomationRow({ automation }: { automation: AutomationSummary }) {
  const { busy, turn, remove } = useChangeAutomation(automation.id);
  const [sure, setSure] = useState(false);
  return (
    <DeskRow icon={<Icon name="clock" className="size-4.5 shrink-0 text-muted" />} title={automation.title} desc={when(automation)} className="group">
      <DropdownMenu onOpenChange={() => setSure(false)}>
        <DropdownMenuTrigger asChild>
          <IconButton name="more" size="sm" label={m.automation_actions({ title: automation.title })} disabled={busy} className="shrink-0 text-muted opacity-0 group-hover:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100 pointer-coarse:opacity-100" />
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
    </DeskRow>
  );
}
