import { useModels } from "@komo/api";
import { useSyncExternalStore } from "react";

// 支线对话（worker 等）每条消息带的模型与 effort：顶栏的模型胶囊选，输入框发送时读。在会话之间保留，刷新后回到默认。
// 主对话不在这里选——它用 bot 自己的模型（bot 面板「设置」里改）。
interface Choice {
  model: string | null;
  effort: string;
}

let chosen: Choice = { model: null, effort: "" };
const listeners = new Set<() => void>();

export function chooseModel(next: Choice) {
  chosen = next;
  for (const listener of listeners) listener();
}

/** 模型清单、当前选的（没选就是默认的）与它能用的 effort 档位。 */
export function useModelChoice() {
  const pick = useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => chosen,
    () => chosen,
  );
  const models = useModels().data;
  const defaultModel = models?.find((x) => x.default) ?? models?.[0];
  const current = models?.find((x) => x.id === (pick.model ?? defaultModel?.id)) ?? defaultModel;
  const efforts = current?.efforts ?? [];
  const effort = efforts.includes(pick.effort) ? pick.effort : "";
  return { models, defaultModel, current, efforts, effort, pick };
}
