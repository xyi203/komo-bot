import { useQuery } from "@tanstack/react-query";
import { globalLive } from "./global-stream";
import { del, get, post, put } from "./http";
import { keys } from "./keys";
import type {
  AreaMigrationResponse,
  AutomationCreateRequest,
  AutomationDetail,
  AutomationListResponse,
  AutomationRunsResponse,
  CommandReply,
  LookAroundSetRequest,
  TidyUpSetRequest,
} from "@komo/protocol";

const enc = encodeURIComponent;

export const fetchAutomations = (all = false) =>
  get<AutomationListResponse>("/v1/automations", { all: all || undefined });

export const fetchAutomation = (id: string) =>
  get<AutomationDetail>(`/v1/automations/${enc(id)}`);

export const createAutomation = (body: AutomationCreateRequest) =>
  post<CommandReply>("/v1/automations", body);

export const deleteAutomation = (id: string) =>
  del<CommandReply>(`/v1/automations/${enc(id)}`);

export const runAutomation = (id: string) =>
  post<CommandReply>(`/v1/automations/${enc(id)}/run`);

export const fetchAutomationRuns = (id: string) =>
  get<AutomationRunsResponse>(`/v1/automations/${enc(id)}/runs`);

export const fetchAreaMigration = () =>
  get<AreaMigrationResponse>("/v1/automations/area-migration");

export const setTidyUp = (body: TidyUpSetRequest) =>
  post<CommandReply>("/v1/tidy-up", body);

export const setLookAround = (body: LookAroundSetRequest) =>
  put<CommandReply>("/v1/look-around", body);

/** `poll = false`：不自己定时取，只随事件流失效（对话页的「等待中」：这段对话中途建的定时随工具调用做完失效，一轮结束随 `run.*` 再取）与回到窗口时重取。 */
export function useAutomations(all = false, enabled = true, poll = true) {
  return useQuery({
    queryKey: all ? keys.automationsAll : keys.automations,
    queryFn: () => fetchAutomations(all),
    select: (data) => data.automations,
    refetchInterval: () => (poll && !globalLive() ? 15_000 : false),
    enabled,
    retry: false,
  });
}

export function useAutomation(id: string | undefined, enabled = true) {
  return useQuery({
    queryKey: keys.automation(id ?? ""),
    queryFn: () => fetchAutomation(id!),
    enabled: !!id && enabled,
    retry: false,
  });
}

export function useAutomationRuns(id: string | undefined, enabled = true) {
  return useQuery({
    queryKey: keys.automationRuns(id ?? ""),
    queryFn: () => fetchAutomationRuns(id!),
    select: (data) => data.runs,
    enabled: !!id && enabled,
    retry: false,
  });
}

export function useAreaMigration(enabled = true) {
  return useQuery({
    queryKey: keys.areaMigration,
    queryFn: fetchAreaMigration,
    enabled,
    retry: false,
  });
}
