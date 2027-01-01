import { deleteBot, keys } from "@komo/api";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { errorText } from "@/lib/errors";
import { showToast } from "@/lib/toast";
import { closeBotPanel } from "./bot-panel-store";

/** 删掉这个 bot，删完回首页（默认 bot）；没删成弹一句。 */
export function useDeleteBot(id: string) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [busy, setBusy] = useState(false);
  const remove = async () => {
    setBusy(true);
    try {
      await deleteBot(id);
    } catch (error) {
      showToast(errorText(error));
      return setBusy(false);
    }
    closeBotPanel();
    await queryClient.invalidateQueries({ queryKey: keys.bots });
    await navigate({ to: "/" });
    queryClient.removeQueries({ queryKey: keys.bot(id) });
  };
  return { busy, remove };
}
