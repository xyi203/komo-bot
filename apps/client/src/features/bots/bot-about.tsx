import { keys, updateBot, useBot } from "@komo/api";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { serverText } from "@/features/items/model";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

export const ABOUT_MAX = 120;

/** 简介：一句话，点进去就能写，离开或回车时存。别的 bot 也据此决定找不找它（`bot.toml` 的 `card`）。 */
export function BotAbout({ id, inputId, className, onDraft }: { id: string; inputId: string; className?: string; /** 正写着的字；写完是 `undefined`。 */ onDraft?: (text: string | undefined) => void }) {
  const detail = useBot(id).data;
  const queryClient = useQueryClient();
  const [draft, setDraft] = useState<string>();
  const saved = detail?.card ?? "";
  const save = async () => {
    const text = draft?.trim();
    if (text === undefined || text === saved) return setDraft(undefined);
    try {
      await updateBot(id, { card: text });
      await queryClient.invalidateQueries({ queryKey: keys.bot(id) });
      setDraft(undefined);
    } catch (error) {
      // 没存上就把写的字留在框里
      showToast(m.bots_save_error({ message: serverText(error) }));
    }
  };
  return (
    <textarea
      id={inputId}
      rows={1}
      maxLength={ABOUT_MAX}
      disabled={!detail}
      value={draft ?? saved}
      placeholder={m.bot_about_placeholder()}
      onFocus={() => onDraft?.(draft ?? saved)}
      onChange={(event) => {
        const text = event.target.value.replace(/\n/g, "");
        setDraft(text);
        onDraft?.(text);
      }}
      onBlur={() => {
        onDraft?.(undefined);
        void save();
      }}
      onKeyDown={(event) => {
        if (event.key === "Enter" && !event.nativeEvent.isComposing) event.currentTarget.blur();
      }}
      className={cn("block field-sizing-content resize-none text-read leading-6 text-text outline-none placeholder:text-faint", className)}
    />
  );
}
