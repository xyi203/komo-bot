import type { InterventionSummary, RunMemoryChanges } from "@komo/protocol";
import { createContext, useContext } from "react";

export type ProcessTab = "steps" | "changes" | "trace";

/** 对话与执行记录里的子组件要用到会话页的东西。 */
export interface ConversationContext {
  /** 每轮的记忆回执（按 run）。 */
  memoryChanges: ReadonlyMap<string, RunMemoryChanges>;
  /** 过程面板里一次调用的"查看"：切到轨迹，选中这条，详情开在概述。 */
  inspect: (resultEvent: string) => void;
  /** 指向这段对话、还没答复的介入（停住的运行在等你）：最后一句投进来的话下面给答复按钮。 */
  interventions: readonly InterventionSummary[];
  /** 这段对话的 id：回复下面的派出 / 定时回执按它取（`GET /v1/sessions/{id}/receipts`）。 */
  session?: string;
}

const Context = createContext<ConversationContext | null>(null);
export const ConversationProvider = Context.Provider;

/** 所在会话的 id；不在会话页里（没有 Provider）就是 undefined。 */
export function useSessionId(): string | undefined {
  return useContext(Context)?.session;
}

export function useConversation(): ConversationContext {
  const value = useContext(Context);
  if (!value) throw new Error("useConversation 要在 ConversationProvider 里用");
  return value;
}
