import { createBot, keys, useModels } from "@komo/api";
import type { BotCreateRequest } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogClose, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { IconButton } from "@/components/ui/icon-button";
import { FormError, Hint, Input, Label, Select, Textarea } from "@/features/goals/parts";
import { serverText } from "@/features/goals/model";
import { m } from "@/paraglide/messages.js";
import { sandboxHint, SANDBOXES, sandboxLabel, type Sandbox } from "./model";

/**
 * 新建 bot 的弹窗：名字、用途、模型、沙箱档位。建好直接进它的主会话；名字是 Agent 的 id，建好后不能改。
 * 名字只认字母、数字、`-` 和 `_`（它同时是配置里的键与记忆文件的目录名），不合规 Gateway 会说清。
 */
export function NewBotDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent aria-describedby={undefined} className="w-[min(480px,calc(100vw-32px))]">
        <NewForm onClose={() => onOpenChange(false)} />
      </DialogContent>
    </Dialog>
  );
}

function NewForm({ onClose }: { onClose: () => void }) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const models = useModels().data ?? [];
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const [sandbox, setSandbox] = useState<Sandbox>("full");

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const data = new FormData(event.currentTarget);
    const v = (key: string) => String(data.get(key) ?? "").trim();
    const body: BotCreateRequest = { name: v("name"), sandbox };
    if (v("purpose")) body.purpose = v("purpose");
    if (v("model")) body.model = v("model");
    setBusy(true);
    setFail("");
    try {
      const bot = await createBot(body);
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
      <Input id="nb-name" name="name" required maxLength={40} autoFocus autoComplete="off" pattern="[A-Za-z0-9][A-Za-z0-9_\-]*" placeholder={m.bots_field_name_placeholder()} />
      <Hint>{m.bots_field_name_hint()}</Hint>
      <Label htmlFor="nb-purpose">{m.bots_field_purpose()}</Label>
      <Textarea id="nb-purpose" name="purpose" maxLength={8000} placeholder={m.bots_field_purpose_placeholder()} />
      <Label htmlFor="nb-model">{m.bots_field_model()}</Label>
      <Select id="nb-model" name="model" defaultValue="">
        <option value="">{m.bots_model_default()}</option>
        {models.map((model) => (
          <option key={model.id} value={model.id}>
            {model.name || model.id}
          </option>
        ))}
      </Select>
      <Label htmlFor="nb-sandbox">{m.bots_field_sandbox()}</Label>
      <Select id="nb-sandbox" value={sandbox} onChange={(event) => setSandbox(event.target.value as Sandbox)}>
        {SANDBOXES.map((value) => (
          <option key={value} value={value}>
            {sandboxLabel(value)}
          </option>
        ))}
      </Select>
      <Hint>{sandboxHint(sandbox)}</Hint>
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
