import { del, post, put } from "./http";
import type { AutomationSummary, CommandReply, LookAroundSetRequest, TidyUpSetRequest } from "@komo/protocol";

// 定时的清单在 bot 的活动里（`useBotActivity`），新建由 bot 来做。

const enc = encodeURIComponent;

export const deleteAutomation = (id: string) =>
  del<CommandReply>(`/v1/automations/${enc(id)}`);

/** 暂停或继续一条重复的定时；只响一次的和内置的回 400。 */
export const setAutomationEnabled = (id: string, enabled: boolean) =>
  put<AutomationSummary>(`/v1/automations/${enc(id)}`, { enabled });

export const setTidyUp = (body: TidyUpSetRequest) =>
  post<CommandReply>("/v1/tidy-up", body);

export const setLookAround = (body: LookAroundSetRequest) =>
  put<CommandReply>("/v1/look-around", body);
