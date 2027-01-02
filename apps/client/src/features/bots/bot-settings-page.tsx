import { memoryProblem, useBot, useBots, useMemoryStatus } from "@komo/api";
import type { BotDetail } from "@komo/protocol";
import { Link } from "@tanstack/react-router";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { BlockError, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { roundButton } from "@/features/process/panel-shell";
import { TextButton } from "@/features/settings/controls";
import { errorText } from "@/lib/errors";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotAvatar } from "./bot-avatar";
import { KomoMark } from "./bot-name";
import { OwnApps } from "./bot-own-apps";
import { Knowledge } from "./bot-knowledge";
import { DeskGroup, deskLink, DeskRow, DeskSelect, DeskTabs, ModeGroup } from "./desktop-parts";
import { botLooks, COLORS, DEFAULT_LOOK } from "./face";
import { AvatarDialog } from "./new-bot-dialog";
import { RecentMail } from "./recent-mail";
import { RunRecords } from "./run-records";
import { useDeleteBot } from "./use-delete-bot";
import { useIdentity } from "./use-identity";

/**
 * 电脑上一个 bot 的设置页（`/bots/$id/settings`，docs/web.md §2），从资料页左上角的齿轮进来，占满对话那一块。
 * 手机上没有这一页，设置在资料页里分层。名字在资料页上改。推理强度、和别的 bot 来往的上限只在 `bot.toml` 里改。
 */
export function BotSettingsPage({ id }: { id: string }) {
  const bot = useBot(id);
  const bots = useBots().data?.bots;
  // 封面用它那张脸的颜色
  const color = COLORS[(botLooks(bots ?? []).get(id) ?? DEFAULT_LOOK).color].hex;
  const [tab, setTab] = useState<"settings" | "knowledge">("settings");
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
      <div
        aria-hidden="true"
        className="h-31"
        style={{ backgroundImage: `linear-gradient(100deg, color-mix(in oklab, ${color} 45%, var(--color-surface)), color-mix(in oklab, ${color} 18%, var(--color-surface)) 70%, color-mix(in oklab, ${color} 38%, var(--color-surface)))` }}
      />
      <Link ref={close} to="/bots/$id" params={{ id }} aria-label={m.bot_settings_close()} title={m.bot_settings_close()} className={cn(roundButton, "fixed top-3 right-3 z-20 grid place-items-center")}>
        <Icon name="x" className="size-4.5" />
      </Link>
      <div className="mx-auto max-w-230 px-8">
        {bot.isError ? (
          <BlockError message={m.bots_error({ message: errorText(bot.error) })} onRetry={() => void bot.refetch()} />
        ) : !bot.data ? (
          <SkeletonRows count={4} />
        ) : (
          <>
            <div className="px-3.5">
              <button type="button" onClick={() => setPicking(true)} aria-label={m.bot_avatar_change()} title={m.bot_avatar_change()} className="group relative -mt-9 -ml-1 grid size-18 cursor-pointer place-items-center rounded-full bg-surface">
                <BotAvatar bot={bot.data} className="size-13" />
                <span aria-hidden="true" className="absolute right-0 bottom-0 grid size-6 place-items-center rounded-full bg-card text-text opacity-0 shadow-ring transition-opacity group-hover:opacity-100 group-focus-visible:opacity-100 pointer-coarse:opacity-100">
                  <Icon name="edit" className="size-3" />
                </span>
              </button>
              <AvatarDialog bot={bot.data} open={picking} onOpenChange={setPicking} />
              <h1 className="mt-1.5 mb-0 text-page-title font-medium break-words">
                {bot.data.name}
                {bot.data.default && <KomoMark className="ml-2 size-5 align-[-2px]" />}
              </h1>
            </div>
            <DeskTabs
              label={m.bot_settings_open()}
              value={tab}
              tabs={[
                { id: "settings", label: m.bot_settings_open() },
                { id: "knowledge", label: m.bot_tab_knowledge() },
              ]}
              onChange={setTab}
              className="mt-4 mb-7 ml-0.5"
            />
            {tab === "settings" ? (
              <>
                <OwnApps detail={bot.data} />
                <ModeGroup detail={bot.data} />
                <Model detail={bot.data} />
                <Trouble id={id} />
                {!bot.data.default && <Delete id={id} />}
              </>
            ) : (
              <Knowledge detail={bot.data} />
            )}
          </>
        )}
      </div>
    </div>
  );
}

function Model({ detail }: { detail: BotDetail }) {
  const { busy, models, saveModel } = useIdentity(detail);
  return (
    <DeskGroup title={m.bots_field_model()}>
      <DeskRow title={<label htmlFor="bs-model">{m.bot_model_chat()}</label>}>
        <DeskSelect id="bs-model" value={detail.model} disabled={busy} onChange={(event) => saveModel(event.target.value)}>
          {models.map((entry) => (
            <option key={entry.id} value={entry.id}>
              {entry.name}
            </option>
          ))}
        </DeskSelect>
      </DeskRow>
    </DeskGroup>
  );
}

/** 出了错才来看的：记忆服务连不上的原因、执行步骤、运行记录、和别的 bot 的往来。 */
function Trouble({ id }: { id: string }) {
  const memory = useMemoryStatus();
  return (
    <DeskGroup title={m.bot_trouble()}>
      {memoryProblem(memory.data) === "down" && (
        <DeskRow title={m.memory_service_title()} desc={<span className="text-negative">{m.memory_service_down({ url: memory.data?.url ?? "", message: memory.data?.error ?? "" })}</span>}>
          <TextButton onClick={() => void memory.refetch()}>{m.retry()}</TextButton>
        </DeskRow>
      )}
      <Link to="/bots/$id" params={{ id }} hash="steps" className={deskLink}>
        <span className="flex-1">{m.bot_trouble_steps()}</span>
        <Icon name="right" className="size-4 text-faint" />
      </Link>
      <Reveal title={m.bg_runs_tab()}>
        <RunRecords id={id} />
      </Reveal>
      <Reveal title={m.bot_mail_recent()}>
        <RecentMail id={id} />
      </Reveal>
    </DeskGroup>
  );
}

/** 收着的一行，点开才挂内容（也才去取）。 */
function Reveal({ title, children }: { title: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="border-b border-rule last:border-b-0">
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className={deskLink}>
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
    <DeskGroup>
      <DeskRow title={m.bots_delete()} desc={m.bots_delete_hint()}>
        {sure && (
          <Button size="sm" disabled={busy} onClick={() => setSure(false)}>
            {m.cancel()}
          </Button>
        )}
        <Button variant="danger" size="sm" disabled={busy} onClick={() => (sure ? void remove() : setSure(true))}>
          {sure ? m.bots_delete_confirm() : m.automation_delete()}
        </Button>
      </DeskRow>
    </DeskGroup>
  );
}
