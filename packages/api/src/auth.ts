import type { AuthMeResponse, AuthRevokeResponse, AuthSessionsResponse, TailscaleStatus } from "@komo/protocol";
import { useQuery, type QueryClient } from "@tanstack/react-query";
import { del, get, post, put } from "./http";
import { keys } from "./keys";

// 网页登录（docs/redesign.md §2.9、docs/web.md §19）：`/auth/*` 是 Gateway 的路径，不是 `/v1/**`。
// 登录本身（`GET /auth/login`）是整页跳转，不是 fetch，所以这里没有它。

/** 当前登录状态；永远 200（没登录也是 200，`authenticated: false`）。 */
export const fetchAuthMe = () => get<AuthMeResponse>("/auth/me");

/** 退出登录：吊销当前会话并清 cookie。 */
export const logout = () => post<Record<string, never>>("/auth/logout");

/** 已登录的设备与网页会话。 */
export const fetchAuthSessions = () => get<AuthSessionsResponse>("/v1/auth/sessions");

/** 吊销一条；吊销的是当前这条就等于退出登录。 */
export const revokeAuthSession = (id: string) => del<AuthRevokeResponse>(`/v1/auth/sessions/${encodeURIComponent(id)}`);

/** 设置里的 Tailscale 开关。打开马上返回，登录和办证书的进展由 `useTailscale` 接着看。 */
export const setTailscale = (enabled: boolean) => put<TailscaleStatus>("/v1/tailscale", { enabled });

/** 退出 Komo 自己的 Tailscale 登录，顺带关掉开关。 */
export const signOutTailscale = () => del<TailscaleStatus>("/v1/tailscale");

/** Tailscale 现在怎样：打开了还没好的时候一直跟着，好了以后慢慢看一眼（登录会过期）。 */
export function useTailscale() {
  return useQuery({
    queryKey: keys.tailscale,
    queryFn: () => get<TailscaleStatus>("/v1/tailscale"),
    retry: false,
    staleTime: 0,
    refetchOnWindowFocus: "always",
    refetchInterval: ({ state: { data } }) => (!data?.enabled || data.phase === "missing" ? false : data.phase === "ready" ? 15_000 : 1_500),
  });
}

/**
 * 启动时取一次，之后只在登录失效（401）或登录 / 退出后变：`staleTime: Infinity`。
 * 取不到（连不上、旧 Gateway 没有这个接口）是 error 态，应用照常进入，由各页自己的「连不上」提示说话。
 */
export function useAuthMe() {
  return useQuery({ queryKey: keys.authMe, queryFn: fetchAuthMe, retry: false, staleTime: Infinity });
}

/** 启动时马上取，不等界面挂上：这台设备上存着的登录状态先放进缓存的话，界面就不会再去取，失效了也不知道。 */
export function prefetchAuthMe(queryClient: QueryClient) {
  void queryClient.prefetchQuery({ queryKey: keys.authMe, queryFn: fetchAuthMe });
}

/** 设置「关于」里的设备清单：每次打开都重取。 */
export function useAuthSessions() {
  return useQuery({ queryKey: keys.authSessions, queryFn: fetchAuthSessions, retry: false, staleTime: 0 });
}

/**
 * 登录失效或刚退出：就地把 `/auth/me` 缓存标成未登录（守卫立刻换成登录页），再作废它取真实状态
 * （是否配了 OIDC 等）。已经是未登录就不再动，免得并发的 401 反复刷新。
 */
export function markSignedOut(queryClient: QueryClient): void {
  const current = queryClient.getQueryData<AuthMeResponse>(keys.authMe);
  if (current && !current.authenticated) return;
  queryClient.setQueryData<AuthMeResponse>(keys.authMe, { authenticated: false, oidc_configured: current?.oidc_configured ?? true });
  void queryClient.invalidateQueries({ queryKey: keys.authMe });
}
