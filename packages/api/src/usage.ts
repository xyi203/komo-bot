import type { UsageReport } from "@komo/protocol";
import { useQuery } from "@tanstack/react-query";
import { get } from "./http";

const enc = encodeURIComponent;

/** `GET /v1/usage`：按 bot、会话、天（用户时区）汇总的用量；`bot` 不给 = 全部 bot。 */
export const fetchUsage = (bot?: string, days = 7) =>
  get<UsageReport>(`/v1/usage?days=${days}${bot ? `&bot=${enc(bot)}` : ""}`);

export function useUsage(bot?: string, days = 7) {
  return useQuery({
    queryKey: ["usage", bot ?? "", days],
    queryFn: () => fetchUsage(bot, days),
    staleTime: 60_000,
    retry: false,
  });
}
