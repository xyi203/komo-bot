import { createBot, keys } from "@komo/api";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogClose, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { IconButton } from "@/components/ui/icon-button";
import { serverText } from "@/features/goals/model";
import { FormError, Hint, Input, Label } from "@/features/goals/parts";
import { m } from "@/paraglide/messages.js";

/**
 * 新建 bot 的弹窗（docs/lean.md §9.8）：只填名字（允许中文与空格），后台自动生成 uuid 与英文 slug 目录，
 * 模型先继承 default_bot 的模型，建好直接进它的主会话。
 */
export function NewBotDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent aria-describedby={undefined} className="w-[min(440px,calc(100vw-32px))]">
        <NewForm onClose={() => onOpenChange(false)} />
      </DialogContent>
    </Dialog>
  );
}

function NewForm({ onClose }: { onClose: () => void }) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const data = new FormData(event.currentTarget);
    const name = String(data.get("name") ?? "").trim();
    if (!name) return;
    setBusy(true);
    setFail("");
    try {
      const bot = await createBot({ name });
      await queryClient.invalidateQueries({ queryKey: keys.bots });
      onClose();
      void navigate({ to: "/bots/$id", params: { id: bot.id } });
    } catch (error) {
      setFail(m.bots_new_error({ message: serverText(error) }));
      setBusy(false);
    }
  };

  return (
    <form onSubmit={(event) => void submit(event)} className="p-5">
      <div className="flex min-h-8 items-center gap-2">
        <DialogTitle className="m-0 flex-1 text-section-title font-semibold">{m.bots_new_title()}</DialogTitle>
        <DialogClose asChild>
          <IconButton name="x" label={m.close()} className="-mr-2" />
        </DialogClose>
      </div>
      <Label htmlFor="nb-name">{m.bots_field_name()}</Label>
      <Input id="nb-name" name="name" required maxLength={60} autoFocus autoComplete="off" placeholder={m.bots_field_name_placeholder()} />
      <Hint>{m.bots_field_name_hint()}</Hint>
      {fail && <FormError>{fail}</FormError>}
      <div className="mt-5 flex flex-wrap gap-2">
        <Button type="submit" variant="primary" disabled={busy}>
          {busy ? m.bots_new_busy() : m.bots_new_submit()}
        </Button>
        <Button onClick={onClose}>{m.cancel()}</Button>
      </div>
    </form>
  );
}
