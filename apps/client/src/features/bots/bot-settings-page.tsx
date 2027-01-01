import { memoryProblem, useBot, useMemoryStatus, useSkills } from "@komo/api";
import type { BotDetail } from "@komo/protocol";
import { Link } from "@tanstack/react-router";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { BlockError, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { roundButton } from "@/features/process/panel-shell";
import { CardRow, Group, LinkRow, NativeSelect, SettingsCard, TextButton, TextInput } from "@/features/settings/controls";
import { errorText } from "@/lib/errors";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotAbout } from "./bot-about";
import { BotAvatar } from "./bot-avatar";
import { ModeSelect } from "./mode-select";
import { AvatarDialog } from "./new-bot-dialog";
import { SkillRow, toggled } from "./panel-abilities";
import { RecentMail } from "./recent-mail";
import { RunRecords } from "./run-records";
import { useDeleteBot } from "./use-delete-bot";
import { useIdentity } from "./use-identity";
import { useSaveBot } from "./use-save-bot";

/**
 * 电脑上一个 bot 的设置页（`/bots/$id/settings`，docs/web.md §2），从资料页左上角的齿轮进来，占满对话那一块。
 * 手机上没有这一页，设置在资料页里分层。改了就存，没有保存按钮。推理强度、和别的 bot 来往的上限只在 `bot.toml` 里改。
 */
export function BotSettingsPage({ id }: { id: string }) {
  const bot = useBot(id);
  const [picking, setPicking] = useState(false);
  const close = useRef<HTMLAnchorElement>(null);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || event.isComposing || document.querySelector('[role="dialog"]')) return;
      // 先离开输入框，正写着的才会存上
      if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
      close.current?.click();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  return (
    <div className="relative min-h-full pb-12">
      <Link ref={close} to="/bots/$id" params={{ id }} aria-label={m.bot_settings_close()} title={m.bot_settings_close()} className={cn(roundButton, "fixed top-3 right-3 z-20 grid place-items-center")}>
        <Icon name="x" className="size-4.5" />
      </Link>
      <div className="mx-auto max-w-200 px-8 pt-16">
        {bot.isError ? (
          <BlockError message={m.bots_error({ message: errorText(bot.error) })} onRetry={() => void bot.refetch()} />
        ) : !bot.data ? (
          <SkeletonRows count={4} />
        ) : (
          <>
            <button type="button" onClick={() => setPicking(true)} aria-label={m.bot_avatar_change()} title={m.bot_avatar_change()} className="relative block cursor-pointer rounded-full">
              <BotAvatar bot={bot.data} size="xl" />
              <span aria-hidden="true" className="absolute right-0 bottom-0 grid size-7 place-items-center rounded-full bg-card text-text shadow-ring">
                <Icon name="edit" className="size-3.5" />
              </span>
            </button>
            <AvatarDialog bot={bot.data} open={picking} onOpenChange={setPicking} />
            <h1 className="mt-3 mb-7 text-page-title font-semibold break-words">{bot.data.name}</h1>
            <Identity detail={bot.data} />
            <ModeSelect detail={bot.data} />
            <Skills detail={bot.data} />
            <Trouble id={id} />
            {!bot.data.default && <Delete id={id} />}
          </>
        )}
      </div>
    </div>
  );
}

/** 名字、简介、模型。 */
function Identity({ detail }: { detail: BotDetail }) {
  const { busy, name, setName, saveName, models, saveModel } = useIdentity(detail);
  const field = "w-75";
  return (
    <Group>
      <SettingsCard>
        <CardRow
          title={<label htmlFor="bs-name">{m.bots_field_name()}</label>}
          control={
            <TextInput
              id="bs-name"
              value={name}
              maxLength={60}
              autoComplete="off"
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
          control={<BotAbout id={detail.id} inputId="bs-about" className={cn(field, "min-h-9 rounded-control bg-surface px-3 py-1.5 shadow-ring-control focus:shadow-[0_0_0_2px_var(--color-primary)]")} />}
        />
      </SettingsCard>
      <SettingsCard>
        <CardRow
          title={<label htmlFor="bs-model">{m.bots_field_model()}</label>}
          control={
            <NativeSelect id="bs-model" value={detail.model} disabled={busy} onChange={(event) => saveModel(event.target.value)} className={field}>
              {models.map((entry) => (
                <option key={entry.id} value={entry.id}>
                  {entry.name}
                </option>
              ))}
            </NativeSelect>
          }
        />
      </SettingsCard>
    </Group>
  );
}

/** 它能用的技能：常有上百个，平时收着，只写开着几个。全局关着的不列。 */
function Skills({ detail }: { detail: BotDetail }) {
  const { busy, save } = useSaveBot(detail.id);
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const skills = useSkills().data?.skills.filter((skill) => skill.enabled) ?? [];
  if (!skills.length) return null;
  const on = skills.filter((skill) => !detail.skills_off.includes(skill.name)).length;
  const wanted = query.trim().toLowerCase();
  const found = skills.filter((skill) => `${skill.name} ${skill.description ?? ""}`.toLowerCase().includes(wanted));
  return (
    <Group title={m.connect_tab_skills()}>
      <LinkRow title={m.bot_skills_count({ on, total: skills.length })} expanded={open} onClick={() => setOpen(!open)} />
      {open && (
        <>
          <SettingsCard>
            <TextInput type="search" value={query} onChange={(event) => setQuery(event.target.value)} placeholder={m.bot_skills_search()} aria-label={m.bot_skills_search()} className="w-full" />
          </SettingsCard>
          {found.map((skill) => (
            <SkillRow key={skill.name} skill={skill} on={!detail.skills_off.includes(skill.name)} busy={busy} onChange={(next) => void save({ skills_off: toggled(detail.skills_off, skill.name, next) })} />
          ))}
          {!found.length && <p className="m-0 py-4 text-label text-muted">{m.app_tools_none()}</p>}
        </>
      )}
    </Group>
  );
}

const troubleRow = "flex min-h-13 w-full cursor-pointer items-center gap-3 text-left text-read text-text";

/** 出了错才来看的：记忆服务连不上的原因、执行步骤、运行记录、和别的 bot 的往来。 */
function Trouble({ id }: { id: string }) {
  const memory = useMemoryStatus();
  return (
    <Group title={m.bot_trouble()}>
      {memoryProblem(memory.data) === "down" && (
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
        <Icon name="right" className="size-4 text-faint" />
      </Link>
      <Reveal title={m.bg_runs_tab()}>
        <RunRecords id={id} />
      </Reveal>
      <Reveal title={m.bot_mail_recent()}>
        <RecentMail id={id} />
      </Reveal>
    </Group>
  );
}

/** 收着的一行，点开才挂内容（也才去取）。 */
function Reveal({ title, children }: { title: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="border-b border-rule last:border-b-0">
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className={troubleRow}>
        <span className="flex-1">{title}</span>
        <Icon name="right" className={cn("size-4 text-faint transition-transform", open && "rotate-90")} />
      </button>
      {open && <div className="-mx-2 pb-4">{children}</div>}
    </div>
  );
}

/** 点两次才删。默认 bot 不画这块。 */
function Delete({ id }: { id: string }) {
  const { busy, remove } = useDeleteBot(id);
  const [sure, setSure] = useState(false);
  return (
    <Group hint={m.bots_delete_hint()}>
      <div className="flex gap-2 py-3.5">
        <Button variant="danger" size="sm" disabled={busy} onClick={() => (sure ? void remove() : setSure(true))}>
          {sure ? m.bots_delete_confirm() : m.bots_delete()}
        </Button>
        {sure && (
          <Button size="sm" disabled={busy} onClick={() => setSure(false)}>
            {m.cancel()}
          </Button>
        )}
      </div>
    </Group>
  );
}
