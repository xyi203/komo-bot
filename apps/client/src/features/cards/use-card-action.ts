import { actCard, invalidateCards, isApiError } from "@komo/api";
import type { CardActRequest } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { serverText } from "@/features/items/model";

/** 点一张卡片。处理成了卡片随重取消失，所以重取完才放开按钮；409（处理过了、草稿变了）也重取，卡片留着写原因。 */
export function useCardAction(id: string) {
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const act = async (body: CardActRequest) => {
    if (busy) return;
    setBusy(true);
    setFail("");
    try {
      await actCard(id, body);
      await invalidateCards(queryClient);
    } catch (error) {
      setFail(serverText(error));
      if (isApiError(error) && error.status === 409) await invalidateCards(queryClient);
    }
    setBusy(false);
  };
  return { busy, fail, act };
}
