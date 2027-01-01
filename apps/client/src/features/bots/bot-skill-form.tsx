import { deleteBotSkill, putBotSkill } from "@komo/api";
import type { BotSkill } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { serverText } from "@/features/items/model";
import { TextInput } from "@/features/settings/controls";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { DeskDialogHead, deskTextarea } from "./desktop-parts";

const label = "mt-3.5 mb-1.5 block text-label text-muted";

/** 写一个只给这个 bot 的技能。名字就是它的目录名，建好以后不能改。 */
export function SkillForm({ id, skill, onClose }: { id: string; skill?: BotSkill; onClose: () => void }) {
  const queryClient = useQueryClient();
  const [name, setName] = useState("");
  const [description, setDescription] = useState(skill?.description ?? "");
  const [body, setBody] = useState(skill?.body ?? "");
  const [busy, setBusy] = useState(false);
  const [sure, setSure] = useState(false);
  const [fail, setFail] = useState("");
  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    setFail("");
    try {
      await action();
      onClose();
    } catch (error) {
      setFail(m.bots_save_error({ message: serverText(error) }));
      setBusy(false);
    }
  };
  const save = () => run(() => putBotSkill(queryClient, id, skill?.name ?? name.trim().replace(/\s+/g, "-"), { description, body, create: !skill }));
  const complete = (skill || name.trim()) && description.trim() && body.trim();
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        void save();
      }}
    >
      <DeskDialogHead title={skill?.name ?? m.bot_skill_add()} />
      {!skill && (
        <>
          <label htmlFor="skill-name" className={label}>
            {m.bot_skill_name()}
          </label>
          <TextInput id="skill-name" autoFocus value={name} onChange={(event) => setName(event.target.value)} className="w-full" />
        </>
      )}
      <label htmlFor="skill-when" className={label}>
        {m.bot_skill_when()}
      </label>
      <TextInput id="skill-when" value={description} onChange={(event) => setDescription(event.target.value)} placeholder={m.bot_skill_when_example()} className="w-full" />
      <label htmlFor="skill-body" className={label}>
        {m.bot_skill_body()}
      </label>
      <textarea id="skill-body" value={body} onChange={(event) => setBody(event.target.value)} className={cn(deskTextarea, "h-64")} />
      {fail && (
        <p role="alert" className="mt-2.5 mb-0 text-label text-negative">
          {fail}
        </p>
      )}
      <div className="mt-4 flex justify-end gap-2">
        {skill && (
          <Button variant="danger" disabled={busy} onClick={() => (sure ? void run(() => deleteBotSkill(queryClient, id, skill.name)) : setSure(true))} className="mr-auto">
            {sure ? m.bots_delete_confirm() : m.bot_skill_delete()}
          </Button>
        )}
        <Button onClick={onClose}>{m.cancel()}</Button>
        <Button type="submit" variant="primary" disabled={busy || !complete}>
          {m.bot_panel_done()}
        </Button>
      </div>
    </form>
  );
}
