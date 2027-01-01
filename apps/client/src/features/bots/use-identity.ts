import { putSessionModel, useModels } from "@komo/api";
import type { BotDetail } from "@komo/protocol";
import { useState } from "react";
import { useSaveBot } from "./use-save-bot";

/** 改名字和模型，手机的编辑页和电脑的设置页共用。 */
export function useIdentity(detail: BotDetail) {
  const { busy, save } = useSaveBot(detail.id);
  const known = useModels().data ?? [];
  const [name, setName] = useState<string>();
  const saveName = async () => {
    const next = name?.trim();
    if (next && next !== detail.name) await save({ name: next });
    setName(undefined);
  };
  const saveModel = (model: string) => {
    // 原来的推理强度新模型不认就清掉；主对话上可能还留着单独选的模型，不清掉换 bot 的模型看起来没生效
    const efforts = known.find((entry) => entry.id === model)?.efforts ?? [];
    const drop = !!detail.effort && !efforts.includes(detail.effort);
    void save({ model, ...(drop && { effort: "" }) }, () => putSessionModel(detail.session, { model: "", effort: "" }));
  };
  const models = known.map((entry) => ({ id: entry.id, name: entry.name || entry.id }));
  if (!known.some((entry) => entry.id === detail.model)) models.push({ id: detail.model, name: detail.model });
  return { busy, name: name ?? detail.name, setName, saveName, models, saveModel };
}
