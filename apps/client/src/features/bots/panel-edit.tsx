import { keys, putSessionModel, updateBot, useBots, useModels } from "@komo/api";
import type { BotDetail } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { Button } from "@/components/ui/button";
import { serverText } from "@/features/items/model";
import { FormError } from "@/features/items/parts";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotAbout } from "./bot-about";
import { BotAvatar } from "./bot-avatar";
import { PanelPage, WithDetail, type PanelPlace } from "./bot-panel-page";
import { avatarOf, botLooks, DEFAULT_LOOK, pickedLook } from "./face";
import { FacePicker } from "./face-picker";
import { FaceSvg } from "./face-svg";
import { useSaveBot } from "./use-save-bot";

const field = "min-h-12 w-full rounded-card bg-card px-4 py-3 text-read leading-6 text-text shadow-ring outline-none focus:shadow-[0_0_0_1px_var(--color-ring-strong)]";

function Labeled({ id, label, children }: { id: string; label: string; children: ReactNode }) {
  return (
    <div className="mt-6">
      <label htmlFor={id} className="mb-2 block px-4 text-label text-muted">
        {label}
      </label>
      {children}
    </div>
  );
}

/** 编辑：头像（点进去挑）、名字、简介、模型。改了就存，「完成」和返回一样回资料页。推理强度只在 `bot.toml` 里改。 */
export function EditPlace({ id, onOpen, onBack }: { id: string; onOpen: (place: PanelPlace) => void; onBack: () => void }) {
  return (
    <PanelPage
      title={m.bot_edit()}
      onBack={onBack}
      action={
        <Button variant="primary" onClick={onBack} className="narrow:h-11">
          {m.bot_panel_done()}
        </Button>
      }
    >
      <WithDetail id={id}>{(detail) => <EditFields detail={detail} onAvatar={() => onOpen({ at: "avatar" })} />}</WithDetail>
    </PanelPage>
  );
}

function EditFields({ detail, onAvatar }: { detail: BotDetail; onAvatar: () => void }) {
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
  return (
    <>
      <button type="button" onClick={onAvatar} aria-label={m.bot_avatar_change()} title={m.bot_avatar_change()} className="relative mx-auto block cursor-pointer rounded-full">
        <BotAvatar bot={detail} size="xl" />
        <span aria-hidden="true" className="absolute right-0 bottom-0 grid size-7 place-items-center rounded-full bg-card text-text shadow-ring">
          <Icon name="edit" className="size-3.5" />
        </span>
      </button>
      <Labeled id="be-name" label={m.bots_field_name()}>
        <input
          id="be-name"
          value={name ?? detail.name}
          maxLength={60}
          autoComplete="off"
          onChange={(event) => setName(event.target.value)}
          onBlur={() => void saveName()}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.nativeEvent.isComposing) event.currentTarget.blur();
          }}
          className={cn(field, "narrow:text-[16px]")}
        />
      </Labeled>
      <Labeled id="be-about" label={m.bot_about()}>
        <BotAbout id={detail.id} inputId="be-about" className={cn(field, "narrow:text-[16px]")} />
      </Labeled>
      <Labeled id="be-model" label={m.bots_field_model()}>
        <div className="relative">
          <select id="be-model" value={detail.model} disabled={busy} onChange={(event) => saveModel(event.target.value)} className={cn(field, "cursor-pointer appearance-none pr-11 disabled:cursor-progress disabled:text-muted narrow:text-[16px]")}>
            {models.map((entry) => (
              <option key={entry.id} value={entry.id}>
                {entry.name || entry.id}
              </option>
            ))}
            {!models.some((entry) => entry.id === detail.model) && <option value={detail.model}>{detail.model}</option>}
          </select>
          <Icon name="down" className="pointer-events-none absolute top-1/2 right-4 size-4 -translate-y-1/2 text-faint" />
        </div>
      </Labeled>
    </>
  );
}

/** 换头像：挑脸和颜色，点「完成」才存；返回就不换。 */
export function AvatarPlace({ id, onBack }: { id: string; onBack: () => void }) {
  return <WithDetail id={id}>{(detail) => <AvatarForm detail={detail} onBack={onBack} />}</WithDetail>;
}

function AvatarForm({ detail, onBack }: { detail: BotDetail; onBack: () => void }) {
  const queryClient = useQueryClient();
  const bots = useBots().data?.bots;
  const [look, setLook] = useState(() => pickedLook(detail.avatar) ?? botLooks(bots ?? []).get(detail.id) ?? DEFAULT_LOOK);
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const done = async () => {
    setBusy(true);
    setFail("");
    try {
      await updateBot(detail.id, { avatar: avatarOf(look) });
      await queryClient.invalidateQueries({ queryKey: keys.bots });
      onBack();
    } catch (error) {
      setFail(m.bots_save_error({ message: serverText(error) }));
      setBusy(false);
    }
  };
  return (
    <PanelPage
      title={m.bot_avatar()}
      onBack={onBack}
      action={
        <Button variant="primary" disabled={busy} onClick={() => void done()} className="narrow:h-11">
          {m.bot_panel_done()}
        </Button>
      }
    >
      <FaceSvg look={look} className="mx-auto mb-6 size-22" />
      <FacePicker look={look} onChange={setLook} />
      {fail && <FormError>{fail}</FormError>}
    </PanelPage>
  );
}
