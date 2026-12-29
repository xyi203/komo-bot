import { createBot, keys, updateBot, useBots } from "@komo/api";
import type { BotDetail } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useRef, useState, type FormEvent, type ReactNode } from "react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogClose, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { IconButton } from "@/components/ui/icon-button";
import { serverText } from "@/features/items/model";
import { FormError, Input, Label } from "@/features/items/parts";
import { m } from "@/paraglide/messages.js";
import { avatarOf, botLooks, DEFAULT_LOOK, freshLook, pickedLook, type Look } from "./face";
import { FacePicker } from "./face-picker";
import { FaceSvg } from "./face-svg";

/**
 * 新建 bot 的弹窗（docs/web.md §2）：大头像、名字、挑脸和颜色，别的建好后再改。先给一张别的 bot 没用的脸；
 * 后台自动生成 uuid 与英文 slug 目录，模型继承 default_bot 的，建好直接进它的主会话。
 */
export function NewBotDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  return (
    <FaceDialog open={open} onOpenChange={onOpenChange}>
      <NewForm onClose={() => onOpenChange(false)} />
    </FaceDialog>
  );
}

/** 给建好的 bot 换头像（设置页点头像）。 */
export function AvatarDialog({ bot, open, onOpenChange }: { bot: BotDetail; open: boolean; onOpenChange: (open: boolean) => void }) {
  return (
    <FaceDialog open={open} onOpenChange={onOpenChange}>
      <AvatarForm bot={bot} onClose={() => onOpenChange(false)} />
    </FaceDialog>
  );
}

function FaceDialog({ open, onOpenChange, children }: { open: boolean; onOpenChange: (open: boolean) => void; children: ReactNode }) {
  const content = useRef<HTMLDivElement>(null);
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        ref={content}
        aria-describedby={undefined}
        // 触屏上不自动进输入框，免得键盘一弹就盖住头像
        onOpenAutoFocus={(event) => {
          if (!window.matchMedia("(pointer: coarse)").matches) return;
          event.preventDefault();
          content.current?.focus();
        }}
        className="max-h-[calc(100dvh-32px-var(--safe-bottom))] w-[min(440px,calc(100vw-32px))] overflow-y-auto"
      >
        {children}
      </DialogContent>
    </Dialog>
  );
}

function NewForm({ onClose }: { onClose: () => void }) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const bots = useBots().data?.bots;
  const [name, setName] = useState("");
  const [look, setLook] = useState(() => freshLook(botLooks(bots ?? []).values()));
  return (
    <FaceForm
      title={m.bots_new_title()}
      look={look}
      onLook={setLook}
      ready={!!name.trim()}
      submit={{ label: m.bots_new_submit(), busy: m.bots_new_busy(), failed: (message) => m.bots_new_error({ message }) }}
      onClose={onClose}
      onSubmit={async () => {
        const bot = await createBot({ name: name.trim(), avatar: avatarOf(look) });
        await queryClient.invalidateQueries({ queryKey: keys.bots });
        onClose();
        void navigate({ to: "/bots/$id", params: { id: bot.id } });
      }}
    >
      <Label htmlFor="nb-name">{m.bots_field_name()}</Label>
      <Input
        id="nb-name"
        name="name"
        required
        maxLength={60}
        autoFocus={!window.matchMedia("(pointer: coarse)").matches}
        autoComplete="off"
        placeholder={m.bots_field_name_placeholder()}
        value={name}
        onChange={(event) => setName(event.target.value)}
        className="h-11 rounded-card text-read"
      />
    </FaceForm>
  );
}

function AvatarForm({ bot, onClose }: { bot: BotDetail; onClose: () => void }) {
  const queryClient = useQueryClient();
  const bots = useBots().data?.bots;
  const [look, setLook] = useState(() => pickedLook(bot.avatar) ?? botLooks(bots ?? []).get(bot.id) ?? DEFAULT_LOOK);
  return (
    <FaceForm
      title={m.bot_avatar_change()}
      look={look}
      onLook={setLook}
      ready
      submit={{ label: m.matter_save(), busy: m.goal_schedule_saving(), failed: (message) => m.bots_save_error({ message }) }}
      onClose={onClose}
      onSubmit={async () => {
        await updateBot(bot.id, { avatar: avatarOf(look) });
        await Promise.all([queryClient.invalidateQueries({ queryKey: keys.bot(bot.id) }), queryClient.invalidateQueries({ queryKey: keys.bots })]);
        onClose();
      }}
    />
  );
}

/** 两个弹窗共用的样子：标题、大头像、（名字）、挑脸和颜色、取消和确定。 */
function FaceForm({
  title,
  look,
  onLook,
  ready,
  submit,
  onSubmit,
  onClose,
  children,
}: {
  title: string;
  look: Look;
  onLook: (look: Look) => void;
  ready: boolean;
  submit: { label: string; busy: string; failed: (message: string) => string };
  onSubmit: () => Promise<void>;
  onClose: () => void;
  children?: ReactNode;
}) {
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const send = async (event: FormEvent) => {
    event.preventDefault();
    if (!ready || busy) return;
    setBusy(true);
    setFail("");
    try {
      await onSubmit();
    } catch (error) {
      setFail(submit.failed(serverText(error)));
      setBusy(false);
    }
  };
  return (
    <form onSubmit={(event) => void send(event)} className="p-4">
      <div className="relative flex min-h-9 items-center justify-center px-10">
        <DialogTitle className="m-0 text-section-title font-semibold">{title}</DialogTitle>
        <span className="absolute top-0.5 right-0">
          <DialogClose asChild>
            <IconButton name="x" label={m.close()} />
          </DialogClose>
        </span>
      </div>
      <FaceSvg look={look} className="mx-auto my-5 size-22" />
      {children}
      {children && <div className="mt-3.5 mb-1.5 text-label font-medium">{m.bot_avatar()}</div>}
      <FacePicker look={look} onChange={onLook} />
      {fail && <FormError>{fail}</FormError>}
      <div className="mt-4 grid grid-cols-2 gap-2.5">
        <Button onClick={onClose} className="h-11">
          {m.cancel()}
        </Button>
        <Button type="submit" variant="primary" disabled={!ready || busy} className="h-11 disabled:bg-active disabled:text-muted">
          {busy ? submit.busy : submit.label}
        </Button>
      </div>
    </form>
  );
}
