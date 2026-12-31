import { keys, updateBot } from "@komo/api";
import type { BotUpdateRequest } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { serverText } from "@/features/items/model";
import { showToast } from "@/lib/toast";
import { m } from "@/paraglide/messages.js";

/** 改一项存一项；没存上弹一句。`then` 是存上后还要做的一步，它失败算没存成。 */
export function useSaveBot(id: string) {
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
