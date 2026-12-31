import { deleteBot, keys, memoryProblem, putSessionModel, updateBot, useBot, useBots, useMcp, useMemoryStatus, useModels, useSkills } from "@komo/api";
import type { BotDetail, BotUpdateRequest, McpServerView } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { BlockError, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { serverText } from "@/features/items/model";
import { FormError } from "@/features/items/parts";
import { roundButton } from "@/features/process/panel-shell";
import { appName } from "@/features/settings/app-tools";
import { CardRow, Group, LinkRow, NativeSelect, SettingsCard, Switch, TextButton, TextInput } from "@/features/settings/controls";
import { openSettings } from "@/features/settings/store";
import { errorText } from "@/lib/errors";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotAbout } from "./bot-about";
import { BotAvatar } from "./bot-avatar";
import { closeBotPanel } from "./bot-panel-store";
import { botLooks, COLORS, DEFAULT_LOOK } from "./face";
import { AvatarDialog } from "./new-bot-dialog";
import { RecentMail } from "./recent-mail";
import { RunRecords } from "./run-records";

/**
 * 一个 bot 的设置页（`/bots/$id/settings`，docs/web.md §2），从资料页左上角的齿轮进来：顶上一条它颜色的底、头像和名字，
 * 下面是名字、简介、模型，它能用的应用和技能，权限，删除。改了就存，没有保存按钮。推理强度、和别的 bot 来往的上限只在 `bot.toml` 里改。
 */
export function BotSettingsPage({ id }: { id: string }) {
  const bot = useBot(id);
  const bots = useBots().data?.bots;
  // 顶上那条底色取它那张脸的颜色，压暗
  const color = COLORS[(botLooks(bots ?? []).get(id) ?? DEFAULT_LOOK).color].hex;
  const [picking, setPicking] = useState(false);
  const close = useRef<HTMLAnchorElement>(null);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented && !document.querySelector('[role="dialog"]')) close.current?.click();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  return (
    <div className="relative min-h-full pb-[max(3rem,var(--safe-bottom))]">
      <div aria-hidden="true" className="h-36 bg-card narrow:h-28" style={{ backgroundImage: `linear-gradient(120deg, color-mix(in oklab, ${color} 55%, #101012), color-mix(in oklab, ${color} 16%, #101012))` }} />
      <Link ref={close} to="/bots/$id" params={{ id }} aria-label={m.bot_settings_close()} title={m.bot_settings_close()} className={cn(roundButton, "fixed top-[max(0.75rem,env(safe-area-inset-top))] right-3 narrow:right-4 z-20 grid place-items-center")}>
        <Icon name="x" className="size-4.5" />
      </Link>
      <div className="mx-auto max-w-200 px-8 max-[600px]:px-4">
        {bot.isError ? (
          <BlockError message={m.bots_error({ message: errorText(bot.error) })} onRetry={() => void bot.refetch()} />
        ) : !bot.data ? (
          <SkeletonRows count={4} />
        ) : (
          <>
            <button type="button" onClick={() => setPicking(true)} aria-label={m.bot_avatar_change()} title={m.bot_avatar_change()} className="relative -mt-11 block cursor-pointer rounded-full">
              <BotAvatar bot={bot.data} size="xl" />
              <span aria-hidden="true" className="absolute right-0 bottom-0 grid size-7 place-items-center rounded-full bg-card text-text shadow-ring">
                <Icon name="edit" className="size-3.5" />
              </span>
            </button>
            <AvatarDialog bot={bot.data} open={picking} onOpenChange={setPicking} />
            <h1 className="mt-3 mb-0 text-page-title font-semibold break-words">{bot.data.name}</h1>
            <div className="mt-7">
              <Identity detail={bot.data} />
              <Apps detail={bot.data} />
              <Skills detail={bot.data} />
              <Mode detail={bot.data} />
              <Trouble id={id} />
              {!bot.data.default && <DeleteSection id={id} />}
            </div>
          </>
        )}
      </div>
    </div>
  );
}

/** 改一项存一项；没存上弹一句。`then` 是存上后还要做的一步，它失败算没存成。 */
function useSaveBot(id: string) {
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const save = async (body: BotUpdateRequest, then?: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await updateBot(id, body);
      await then?.();
    } catch (error) {
      showToast(m.bots_save_error({ message: serverText(error) }));
    }
    await queryClient.invalidateQueries({ queryKey: keys.bots });
    setBusy(false);
  };
  return { busy, save };
}

/** 名字、简介、模型。 */
function Identity({ detail }: { detail: BotDetail }) {
  const { busy, save } = useSaveBot(detail.id);
  const models = useModels().data ?? [];
  const [name, setName] = useState<string>();
  const saveName = async () => {
    const next = name?.trim();
    if (next && next !== detail.name) await save({ name: next });
    setName(undefined);
  };
  const saveModel = (model: string) => {
    // 原来的推理强度新模型不认就清掉；主对话上可能还留着单独选的模型，不清掉换 bot 的模型看起来没生效
    const efforts = models.find((entry) => entry.id === model)?.efforts ?? [];
    const drop = !!detail.effort && !efforts.includes(detail.effort);
    void save({ model, ...(drop && { effort: "" }) }, () => putSessionModel(detail.session, { model: "", effort: "" }));
  };
  const field = "w-75 max-[600px]:w-auto max-[600px]:flex-1";
  return (
    <Group>
      <SettingsCard>
        <CardRow
          title={<label htmlFor="bs-name">{m.bots_field_name()}</label>}
          control={
            <TextInput
              id="bs-name"
              value={name ?? detail.name}
              maxLength={60}
              onChange={(event) => setName(event.target.value)}
              onBlur={() => void saveName()}
              onKeyDown={(event) => {
                if (event.key === "Enter" && !event.nativeEvent.isComposing) event.currentTarget.blur();
              }}
              className={field}
            />
          }
        />
      </SettingsCard>
      <SettingsCard>
        <CardRow
          title={<label htmlFor="bs-about">{m.bot_about()}</label>}
          control={<BotAbout id={detail.id} inputId="bs-about" className={cn(field, "min-h-9 rounded-control bg-surface px-3 py-1.5 shadow-ring-control focus:shadow-[0_0_0_1px_var(--color-text)]")} />}
        />
      </SettingsCard>
      <SettingsCard>
        <CardRow
          title={<label htmlFor="bs-model">{m.bots_field_model()}</label>}
          control={
            <NativeSelect id="bs-model" value={detail.model} disabled={busy} onChange={(event) => saveModel(event.target.value)} className={field}>
              {models.map((entry) => (
                <option key={entry.id} value={entry.id}>
                  {entry.name || entry.id}
                </option>
              ))}
              {!models.some((entry) => entry.id === detail.model) && <option value={detail.model}>{detail.model}</option>}
            </NativeSelect>
          }
        />
      </SettingsCard>
    </Group>
  );
}

const toggled = (off: readonly string[], name: string, on: boolean) => (on ? off.filter((other) => other !== name) : [...off, name]);

const appState = (server: McpServerView) =>
  server.state === "needs_auth" ? m.mcp_state_needs_auth() : server.state === "failed" ? m.mcp_state_failed() : undefined;

/** 它能用的应用：连好的默认都能用，在这里单独给它关掉。整台关着的不列。 */
function Apps({ detail }: { detail: BotDetail }) {
  const { busy, save } = useSaveBot(detail.id);
  const mcp = useMcp();
  const servers = mcp.data?.servers.filter((server) => server.enabled) ?? [];
  return (
    <Group
      title={m.bot_apps()}
      action={
        <button type="button" onClick={() => openSettings("connect")} className="relative cursor-pointer hover:text-text narrow:after:absolute narrow:after:-inset-3">
          {m.nav_connect_apps()}
        </button>
      }
    >
      {servers.map((server) => (
        <SettingsCard key={server.name}>
          <CardRow
            inline
            title={appName(server.name)}
            desc={appState(server)}
            control={
              <Switch
                checked={!detail.apps_off.includes(server.name)}
                disabled={busy}
                label={server.name}
                onChange={(on) => void save({ apps_off: toggled(detail.apps_off, server.name, on) })}
              />
            }
          />
        </SettingsCard>
      ))}
      {servers.length === 0 && (
        <p className="m-0 py-4 text-label text-muted">{mcp.isError ? m.mcp_load_error({ message: errorText(mcp.error) }) : mcp.data ? m.bot_apps_empty() : m.sessions_loading()}</p>
      )}
    </Group>
  );
}

/** 它能用的技能：平时收着，只写开着几个。全局关着的不列。 */
function Skills({ detail }: { detail: BotDetail }) {
  const { busy, save } = useSaveBot(detail.id);
  const [open, setOpen] = useState(false);
  const skills = useSkills().data?.skills.filter((skill) => skill.enabled) ?? [];
  if (!skills.length) return null;
  const on = skills.filter((skill) => !detail.skills_off.includes(skill.name)).length;
  return (
    <Group title={m.connect_tab_skills()}>
      <LinkRow title={m.bot_skills_count({ on, total: skills.length })} expanded={open} onClick={() => setOpen(!open)} />
      {open &&
        skills.map((skill) => (
          <SettingsCard key={skill.name}>
            <CardRow
              inline
              title={skill.name}
              desc={<span className="line-clamp-2">{skill.description}</span>}
              control={
                <Switch
                  checked={!detail.skills_off.includes(skill.name)}
                  disabled={busy}
                  label={skill.name}
                  onChange={(next) => void save({ skills_off: toggled(detail.skills_off, skill.name, next) })}
                />
              }
            />
          </SettingsCard>
        ))}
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
          <label key={mode.sandbox} className="flex cursor-pointer items-center gap-3 border-b border-rule py-4 last:border-b-0 has-focus-visible:outline-2 has-focus-visible:outline-focus max-[600px]:py-3.5">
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

/** 出了错才来看的：执行步骤、运行记录、和别的 bot 的往来。平时收着，记忆服务连不上时在这一行上写出来。 */
function Trouble({ id }: { id: string }) {
  const [open, setOpen] = useState(false);
  const memory = useMemoryStatus();
  const memoryDown = memoryProblem(memory.data) === "down";
  return (
    <Group>
      <LinkRow title={m.bot_trouble()} desc={memoryDown ? m.bot_trouble_memory() : undefined} expanded={open} onClick={() => setOpen(!open)} />
      {open && (
        <>
          {memoryDown && (
            <SettingsCard>
              <CardRow
                title={m.memory_service_title()}
                desc={<span className="text-negative [overflow-wrap:anywhere]">{m.memory_service_down({ url: memory.data?.url ?? "", message: memory.data?.error ?? "" })}</span>}
                control={<TextButton onClick={() => void memory.refetch()}>{m.retry()}</TextButton>}
              />
            </SettingsCard>
          )}
          <Link to="/bots/$id" params={{ id }} hash="steps" className={cn(troubleRow, "border-b border-rule no-underline")}>
            <span className="flex-1">{m.bot_trouble_steps()}</span>
            <Icon name="right" className="size-3.5 text-faint" />
          </Link>
          <Reveal title={m.bg_runs_tab()}>
            <RunRecords id={id} />
          </Reveal>
          <Reveal title={m.bot_mail_recent()}>
            <RecentMail id={id} />
          </Reveal>
        </>
      )}
    </Group>
  );
}

const troubleRow = "flex min-h-13 w-full cursor-pointer items-center gap-3 text-left text-read text-text";

/** 收着的一行，点开才挂内容（也才去取）。 */
function Reveal({ title, children }: { title: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="border-b border-rule last:border-b-0">
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className={troubleRow}>
        <span className="flex-1">{title}</span>
        <Icon name={open ? "chev-up" : "down"} className="size-3.5 text-faint" />
      </button>
      {open && <div className="-mx-2 pb-4">{children}</div>}
    </div>
  );
}

// ---- 删除 ----

/** 软删这个 bot：点两次才删；删完跳回列表首页（默认 bot）。默认 bot 不画这块。 */
function DeleteSection({ id }: { id: string }) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const remove = async () => {
    setBusy(true);
    setFail("");
    try {
      await deleteBot(id);
      closeBotPanel();
      await queryClient.invalidateQueries({ queryKey: keys.bots });
      await navigate({ to: "/" });
      queryClient.removeQueries({ queryKey: keys.bot(id) });
    } catch (failure) {
      setFail(errorText(failure));
      setBusy(false);
    }
  };
  return (
    <Group title={m.bots_delete_title()}>
      <p className="m-0 pt-4 pb-3 text-label leading-5 text-muted">{m.bots_delete_hint()}</p>
      {confirming ? (
        <div className="flex items-center gap-2 pb-5">
          <Button variant="danger" size="sm" disabled={busy} onClick={() => void remove()}>
            {m.bots_delete_confirm()}
          </Button>
          <Button size="sm" disabled={busy} onClick={() => setConfirming(false)}>
            {m.cancel()}
          </Button>
        </div>
      ) : (
        <Button variant="danger" size="sm" className="mb-5" onClick={() => setConfirming(true)}>
          {m.bots_delete()}
        </Button>
      )}
      {fail && <FormError>{fail}</FormError>}
    </Group>
  );
}
