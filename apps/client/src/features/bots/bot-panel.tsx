import { deleteBot, keys, memoryProblem, useBotActivity, useLibrary, useMcp, useMemoryStatus, useSkills } from "@komo/api";
import type { BotDetail, BotRow } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useEffect, useRef, useState } from "react";
import { Icon } from "@/components/icon";
import { Button } from "@/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { PanelShell, roundButton } from "@/features/process/panel-shell";
import { Group } from "@/features/settings/controls";
import { errorText } from "@/lib/errors";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotAvatar } from "./bot-avatar";
import { AppPlace, AppsPlace, SkillsPlace } from "./panel-abilities";
import { AutomationPlace, AutomationsPlace, isOn, listed } from "./panel-automations";
import { AvatarPlace, EditPlace } from "./panel-edit";
import { LibraryPlace } from "./panel-library";
import { MailPlace, RunsPlace, TroublePlace } from "./panel-trouble";
import { closeBotPanel } from "./bot-panel-store";
import { panelBody, PanelHeader, PlaceRow, WithDetail, type PanelPlace } from "./bot-panel-page";
import { useSaveBot } from "./use-save-bot";

/**
 * bot 资料页和它的设置（docs/web.md §2）：点对话顶上的名字打开，在对话右侧，手机上盖满整屏。分三层，都在这一栏里换：
 * 第一层是头像、名字和各项现在的状态，权限直接在这里选；第二层一项一页；第三层是单项里再往里的（头像、一条定时、一个应用）。
 */
export function BotPanel({ bot, onClose }: { bot: BotRow; onClose: () => void }) {
  const [path, setPath] = useState<PanelPlace[]>([]);
  const open = (place: PanelPlace) => setPath((current) => [...current, place]);
  const back = () => setPath((current) => current.slice(0, -1));

  // 换了一层，原来聚焦的按钮没了：焦点落到新一层左上角的按钮上，键盘接着能用
  const box = useRef<HTMLDivElement>(null);
  const depth = useRef(0);
  useEffect(() => {
    if (depth.current === path.length) return;
    depth.current = path.length;
    box.current?.querySelector<HTMLElement>("header button")?.focus({ preventScroll: true });
  }, [path.length]);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || event.isComposing) return;
      const target = event.target as HTMLElement;
      // 开关在存的时候会禁用、丢掉焦点，这时按键落在 body 上，也算在这一栏里
      if (target !== document.body && !box.current?.contains(target)) return;
      // 搜索框里有字时，Esc 是清空它
      if (target instanceof HTMLInputElement && target.type === "search" && target.value) return;
      // 先离开输入框，正写着的才会存上
      target.blur();
      if (path.length) back();
      else onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [path.length, onClose]);

  return (
    <PanelShell label={m.bot_panel_title({ name: bot.name })}>
      <div ref={box} className="flex min-h-0 flex-1 flex-col">
        <Place bot={bot} place={path.at(-1)} onOpen={open} onBack={back} onClose={onClose} />
      </div>
    </PanelShell>
  );
}

function Place({ bot, place, onOpen, onBack, onClose }: { bot: BotRow; place?: PanelPlace; onOpen: (place: PanelPlace) => void; onBack: () => void; onClose: () => void }) {
  switch (place?.at) {
    case undefined:
      return <Profile bot={bot} onOpen={onOpen} onClose={onClose} />;
    case "edit":
      return <EditPlace id={bot.id} onOpen={onOpen} onBack={onBack} />;
    case "avatar":
      return <AvatarPlace id={bot.id} onBack={onBack} />;
    case "automations":
      return <AutomationsPlace bot={bot} onOpen={onOpen} onBack={onBack} />;
    case "automation":
      return <AutomationPlace bot={bot} id={place.id} onBack={onBack} />;
    case "library":
      return <LibraryPlace bot={bot} onBack={onBack} />;
    case "skills":
      return <SkillsPlace id={bot.id} onBack={onBack} />;
    case "apps":
      return <AppsPlace id={bot.id} onOpen={onOpen} onBack={onBack} />;
    case "app":
      return <AppPlace id={bot.id} name={place.name} onBack={onBack} />;
    case "trouble":
      return <TroublePlace id={bot.id} onOpen={onOpen} onBack={onBack} />;
    case "runs":
      return <RunsPlace id={bot.id} onBack={onBack} />;
    case "mail":
      return <MailPlace id={bot.id} onBack={onBack} />;
  }
}

/** 第一层：头像、名字、编辑；定时、资料库、技能、应用各一行写着现在的状态；权限。 */
function Profile({ bot, onOpen, onClose }: { bot: BotRow; onOpen: (place: PanelPlace) => void; onClose: () => void }) {
  const memoryDown = memoryProblem(useMemoryStatus().data) === "down";
  return (
    <>
      <PanelHeader left={<IconButton name="x" label={m.bot_panel_close()} onClick={onClose} className={roundButton} />} right={<More bot={bot} onTrouble={() => onOpen({ at: "trouble" })} />} />
      <div className={panelBody}>
        <div className="flex flex-col items-center pt-1 text-center">
          <BotAvatar bot={bot} size="xl" />
          <p className="mt-3 mb-0 max-w-full truncate text-dialog-title font-semibold">{bot.name}</p>
          <Button onClick={() => onOpen({ at: "edit" })} className="mt-3 narrow:h-11">
            {m.bot_edit()}
          </Button>
        </div>
        <WithDetail id={bot.id}>
          {(detail) => (
            <>
              {memoryDown && (
                <Group>
                  <PlaceRow icon="memory" title={m.bot_trouble_memory()} onClick={() => onOpen({ at: "trouble" })} />
                </Group>
              )}
              <Abilities detail={detail} onOpen={onOpen} />
              <Mode detail={detail} />
            </>
          )}
        </WithDetail>
      </div>
    </>
  );
}

function Abilities({ detail, onOpen }: { detail: BotDetail; onOpen: (place: PanelPlace) => void }) {
  const automations = useBotActivity(detail.id).data?.automations;
  const library = useLibrary(detail.id).data?.items;
  const skills = useSkills().data?.skills.filter((skill) => skill.enabled);
  const apps = useMcp().data?.servers.filter((server) => server.enabled);
  // 还没取到就不写，免得先闪一下「没有」
  const count = (n: number | undefined, text: (args: { count: number }) => string) => (n === undefined ? undefined : n ? text({ count: n }) : m.bot_panel_none());
  return (
    <Group>
      <PlaceRow icon="clock" title={m.bot_panel_automations()} value={count(automations && listed(automations).filter(isOn).length, m.bot_panel_count_on)} onClick={() => onOpen({ at: "automations" })} />
      <PlaceRow icon="library" title={m.library_title()} value={count(library?.length, m.bot_panel_count)} onClick={() => onOpen({ at: "library" })} />
      <PlaceRow icon="file" title={m.connect_tab_skills()} value={count(skills?.filter((skill) => !detail.skills_off.includes(skill.name)).length, m.bot_panel_count)} onClick={() => onOpen({ at: "skills" })} />
      <PlaceRow icon="plug" title={m.connect_tab_apps()} value={count(apps?.filter((app) => !detail.apps_off.includes(app.name)).length, m.bot_panel_count)} onClick={() => onOpen({ at: "apps" })} />
    </Group>
  );
}

/** 权限：平常自己做主，还是只许看（`docs/confirm.md` §1.1）。`bot.toml` 里别的沙箱档位都算自动。 */
function Mode({ detail }: { detail: BotDetail }) {
  const { busy, save } = useSaveBot(detail.id);
  const readOnly = detail.sandbox === "read-only";
  const modes = [
    { sandbox: "full", title: m.bot_mode_auto(), desc: m.bot_mode_auto_desc(), on: !readOnly },
    { sandbox: "read-only", title: m.bot_mode_read(), desc: m.bot_mode_read_desc(), on: readOnly },
  ];
  return (
    <Group title={m.bot_mode()}>
      <div role="radiogroup" aria-label={m.bot_mode()}>
        {modes.map((mode) => (
          <label key={mode.sandbox} className="flex cursor-pointer items-center gap-3 border-b border-rule py-3.5 last:border-b-0 has-focus-visible:outline-2 has-focus-visible:outline-focus">
            <input type="radio" name="bot-mode" checked={mode.on} disabled={busy} onChange={() => void save({ sandbox: mode.sandbox })} aria-label={mode.title} className="sr-only" />
            <span className="min-w-0 flex-1">
              <span className="block text-read leading-5.5">{mode.title}</span>
              <span className="mt-1 block text-label leading-5 text-muted">{mode.desc}</span>
            </span>
            <Icon name="check" className={cn("size-4.5 shrink-0", !mode.on && "invisible")} />
          </label>
        ))}
      </div>
    </Group>
  );
}

/** 右上角的「⋯」：排查问题；删除（默认 bot 没有），点两次才删，删完回首页（默认 bot）。 */
function More({ bot, onTrouble }: { bot: BotRow; onTrouble: () => void }) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [sure, setSure] = useState(false);
  const [busy, setBusy] = useState(false);
  const remove = async () => {
    setBusy(true);
    try {
      await deleteBot(bot.id);
    } catch (error) {
      showToast(errorText(error));
      return setBusy(false);
    }
    closeBotPanel();
    await queryClient.invalidateQueries({ queryKey: keys.bots });
    await navigate({ to: "/" });
    queryClient.removeQueries({ queryKey: keys.bot(bot.id) });
  };
  return (
    <DropdownMenu onOpenChange={() => setSure(false)}>
      <DropdownMenuTrigger asChild>
        <IconButton name="more" label={m.bot_panel_more()} disabled={busy} className={roundButton} />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-56">
        <DropdownMenuItem onSelect={onTrouble} className="narrow:h-11">
          <Icon name="steps" />
          {m.bot_trouble()}
        </DropdownMenuItem>
        {!bot.default && (
          <DropdownMenuItem
            danger
            className="narrow:h-11"
            onSelect={(event) => {
              if (sure) return void remove();
              event.preventDefault();
              setSure(true);
            }}
          >
            <Icon name="trash" />
            {sure ? m.bots_delete_confirm() : m.bots_delete()}
          </DropdownMenuItem>
        )}
        {sure && <p role="status" className="m-0 px-2.5 pt-1 pb-1.5 text-small leading-4.5 text-muted">{m.bots_delete_hint()}</p>}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
