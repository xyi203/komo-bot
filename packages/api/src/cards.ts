import type { CardActRequest, CommandReply, PermissionsResponse } from "@komo/protocol";
import { useQuery, type QueryClient } from "@tanstack/react-query";
import { del, get, post } from "./http";
import { keys } from "./keys";

// 对话里等用户点的卡片与「不用问」的规则（docs/confirm.md）。卡片本身在 `GET /v1/bots/{id}/activity` 的 `cards`。

const enc = encodeURIComponent;

/** 点一张卡片；已经处理过、邮件草稿变过回 409。 */
export const actCard = (id: string, body: CardActRequest) => post<CommandReply>(`/v1/cards/${enc(id)}`, body);
export const fetchPermissions = () => get<PermissionsResponse>("/v1/permissions");
export const deletePermission = (id: string) => del<PermissionsResponse>(`/v1/permissions/${enc(id)}`);

export function usePermissions() {
  return useQuery({ queryKey: keys.permissions, queryFn: fetchPermissions, retry: false });
}

/** 卡片变了：活动与 bot 列表（都在 `bots` 前缀下）、规则一起重取。 */
export const invalidateCards = (queryClient: QueryClient) =>
  Promise.all([keys.bots, keys.permissions].map((queryKey) => queryClient.invalidateQueries({ queryKey })));
