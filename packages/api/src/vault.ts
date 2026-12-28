import type { VaultPutRequest, VaultResponse } from "@komo/protocol";
import { useQuery } from "@tanstack/react-query";
import { del, get, put } from "./http";
import { keys } from "./keys";

// 保险库（docs/vault.md）：给 Bot 用的密钥。值只往里送，没有接口取得回来。

const path = (name: string) => `/v1/vault/${encodeURIComponent(name)}`;

export const fetchVault = () => get<VaultResponse>("/v1/vault");
/** 存一条，同名的换掉；没给的字段不动。回的是改动之后的整份清单。 */
export const putSecret = (name: string, body: VaultPutRequest) => put<VaultResponse>(path(name), body);
export const deleteSecret = (name: string) => del<VaultResponse>(path(name));

/** 填写卡只收这两句答复（`komo-kernel` 的 `SECRET_SAVED` / `SECRET_DECLINED`），是说给 Bot 的，不翻译。 */
export const SECRET_SAVED = "已存进保险库";
export const SECRET_DECLINED = "先不给";

export function useVault() {
  return useQuery({ queryKey: keys.vault, queryFn: fetchVault, staleTime: 0, refetchOnMount: "always", retry: false });
}
