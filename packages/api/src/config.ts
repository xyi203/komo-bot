// 设置（docs/web.md §15）用到的读写：配置检查、配置 / 环境变量 / 模型三份视图、MCP。
//
// 三份视图（`models` / `settings` / `env`）共用一个 `version`：任何一次写都带读到的 version，文件在别处被改过 Gateway 回 409。
// 写的回应（`ConfigEditResponse`）带回新的三份视图，`applyConfigEdit` 把它们写回各自的缓存。
import type {
  AcpAgentRequest,
  AcpAgentsResponse,
  AcpCheckResponse,
  ConfigCheckResponse,
  ConfigEditResponse,
  ConfigEnvResponse,
  ConfigIssue,
  ConfigModelsResponse,
  ConfigReloadResponse,
  ConfigSettingsResponse,
  EnvAssignment,
  HealthResponse,
  McpReconnectResponse,
  McpServersResponse,
  ToolPermissionRequest,
  SkillsResponse,
} from "@komo/protocol";
import { useMutation, useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { get, post, request } from "./http";
import { keys } from "./keys";

const enc = encodeURIComponent;

export const configKeys = {
  check: ["config", "check"] as const,
  models: ["config", "models"] as const,
  settings: ["config", "settings"] as const,
  env: ["config", "env"] as const,
  mcp: ["config", "mcp"] as const,
  acp: ["config", "acp"] as const,
  skills: ["config", "skills"] as const,
};

// 读
export const fetchConfigCheck = () => get<ConfigCheckResponse>("/v1/config/check");
export const fetchConfigModels = () => get<ConfigModelsResponse>("/v1/config/models");
export const fetchConfigSettings = () => get<ConfigSettingsResponse>("/v1/config/settings");
export const fetchConfigEnv = () => get<ConfigEnvResponse>("/v1/config/env");
export const fetchMcp = () => get<McpServersResponse>("/v1/mcp");
export const fetchAcpAgents = () => get<AcpAgentsResponse>("/v1/acp");
export const fetchSkills = () => get<SkillsResponse>("/v1/skills");

// 写
export const reloadConfig = () => post<ConfigReloadResponse>("/v1/config/reload");
/** 常用设置：`value` 为 `null` = 删掉那一行（回到默认）。 */
export const putSetting = (key: string, version: string, value: unknown) =>
  request<ConfigEditResponse>("PUT", `/v1/config/settings/${enc(key)}`, { body: { version, value } });
export const putEnv = (version: string, vars: EnvAssignment[]) =>
  request<ConfigEditResponse>("PUT", "/v1/config/env", { body: { version, vars } });
export const deleteEnv = (version: string, name: string) =>
  request<ConfigEditResponse>("DELETE", `/v1/config/env/${enc(name)}`, { body: { version } });
export const reconnectMcp = (servers: string[] = []) => post<McpReconnectResponse>("/v1/mcp/reconnect", { servers });
/** 网页里的 MCP 登录（OAuth）：回授权地址，浏览器去那里授权，Gateway 收回调后后台重连。没配 public_url 时 400。 */
export const startMcpOauth = (name: string) => post<{ authorization_url: string }>(`/v1/mcp/${enc(name)}/oauth/start`);

/** MCP 整台开关（持久，写 `enabled`）：回应是所有服务器此刻的样子。 */
export const setMcpServerEnabled = (name: string, enabled: boolean) =>
  request<McpServersResponse>("PUT", `/v1/mcp/${enc(name)}`, { body: { enabled } });
/** 断开一个应用：整台关掉，登录也删掉。回应同上。 */
export const disconnectMcp = (name: string) => post<McpServersResponse>(`/v1/mcp/${enc(name)}/disconnect`);
/** 这几个工具都改成这一档（直接做、有风险先问、每次先问、不许用）。回应同上。 */
export const setToolPermission = (name: string, body: ToolPermissionRequest) =>
  request<McpServersResponse>("PUT", `/v1/mcp/${enc(name)}/permissions`, { body });
/** 加一个外部 agent 或者改几项（持久，没带的不动）：回应是整张表。 */
export const putAcpAgent = (name: string, body: AcpAgentRequest) => request<AcpAgentsResponse>("PUT", `/v1/acp/${enc(name)}`, { body });
export const deleteAcpAgent = (name: string) => request<AcpAgentsResponse>("DELETE", `/v1/acp/${enc(name)}`);
/** 真的起一次看能不能用，要等几秒到一分钟。 */
export const checkAcpAgent = (name: string) => post<AcpCheckResponse>(`/v1/acp/${enc(name)}/check`);
/** 技能开关（持久）：回应是整张技能表。 */
export const setSkillEnabled = (name: string, enabled: boolean) =>
  request<SkillsResponse>("PUT", `/v1/skills/${enc(name)}`, { body: { enabled } });

/** 写完把回应里新的三份视图写回缓存，并让配置检查与 `/v1/models`（输入框下的模型菜单）重读。 */
export function applyConfigEdit(queryClient: QueryClient, response: ConfigEditResponse) {
  queryClient.setQueryData(configKeys.models, response.models);
  queryClient.setQueryData(configKeys.settings, response.settings);
  queryClient.setQueryData(configKeys.env, response.env);
  void queryClient.invalidateQueries({ queryKey: configKeys.check });
  void queryClient.invalidateQueries({ queryKey: keys.models });
}

/** 三份视图共用的 version：哪份读到了用哪份。 */
export function configVersion(queryClient: QueryClient): string | undefined {
  return (
    queryClient.getQueryData<ConfigSettingsResponse>(configKeys.settings)?.version ??
    queryClient.getQueryData<ConfigModelsResponse>(configKeys.models)?.version ??
    queryClient.getQueryData<ConfigEnvResponse>(configKeys.env)?.version
  );
}

/** 每次打开设置都重读一遍（配置可能在文件里改过）：`staleTime: 0` 且挂载时重取。 */
const fresh = { staleTime: 0, refetchOnMount: "always", retry: false } as const;

export function useConfigCheck() {
  return useQuery({ queryKey: configKeys.check, queryFn: fetchConfigCheck, ...fresh });
}
export function useConfigModels() {
  return useQuery({ queryKey: configKeys.models, queryFn: fetchConfigModels, ...fresh });
}
export function useConfigSettings() {
  return useQuery({ queryKey: configKeys.settings, queryFn: fetchConfigSettings, ...fresh });
}
export function useConfigEnv() {
  return useQuery({ queryKey: configKeys.env, queryFn: fetchConfigEnv, ...fresh });
}
export function useMcp(options: { poll?: boolean } = {}) {
  // 有服务器正在连接（刚打开整台开关、重连）时 2 秒重取一次，连上或失败后自己停；
  // poll：点了登录之后在浏览器里授权，回调落到 Gateway 才会变状态，调用方要求先一直取着
  return useQuery({
    queryKey: configKeys.mcp,
    queryFn: fetchMcp,
    ...fresh,
    refetchInterval: (query) => (options.poll || query.state.data?.servers.some((server) => server.state === "connecting") ? 2000 : false),
  });
}
export function useAcpAgents() {
  return useQuery({ queryKey: configKeys.acp, queryFn: fetchAcpAgents, ...fresh });
}
/** 改完把回应里的整张表写回缓存；开着的 agent 也在 bot 的模型菜单里，那份跟着重取。 */
function useAcpWrite<T>(write: (input: T) => Promise<AcpAgentsResponse>) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: write,
    onSuccess: (data) => {
      queryClient.setQueryData(configKeys.acp, data);
      void queryClient.invalidateQueries({ queryKey: keys.models });
    },
  });
}
export const usePutAcpAgent = () => useAcpWrite(({ name, body }: { name: string; body: AcpAgentRequest }) => putAcpAgent(name, body));
export const useDeleteAcpAgent = () => useAcpWrite(deleteAcpAgent);

const acpCheck = (name: string) => ({ queryKey: ["config", "acp-check", name] as const, queryFn: () => checkAcpAgent(name), retry: false });
/** 最近一次试连的结果；自己不去试，由 `useCheckAcpAgent` 触发。 */
export function useAcpCheck(name: string) {
  return useQuery({ ...acpCheck(name), enabled: false });
}
export function useCheckAcpAgent() {
  const queryClient = useQueryClient();
  return (name: string) => queryClient.fetchQuery({ ...acpCheck(name), staleTime: 0 }).catch(() => undefined);
}
export function useSkills() {
  return useQuery({ queryKey: configKeys.skills, queryFn: fetchSkills, ...fresh });
}

/**
 * 要用户去处理的配置提醒。没配登录（`auth.oidc` 整节没写）不算：本机用本来就不需要登录，算进去黄点会一直亮着；
 * 它仍列在「关于」的配置检查里。写了一半或写错的是 `auth.oidc.*` 各键，照算。
 */
export const actionableIssues = (issues: readonly ConfigIssue[]) => issues.filter((issue) => issue.key !== "auth.oidc");

/** 配置检查的提醒条数（图标栏设置图标上的点用）：不像设置里那样每次都重读，几分钟取一次；取不到当没有。 */
export function useConfigIssueCount(): number {
  const query = useQuery({
    queryKey: configKeys.check,
    queryFn: fetchConfigCheck,
    select: (data) => actionableIssues(data.issues).length,
    retry: false,
    staleTime: 60_000,
    refetchInterval: 300_000,
  });
  return query.data ?? 0;
}

/** Gateway 的 `/healthz`，附上这一圈请求的往返时间（浏览器 → Gateway）。 */
export function useGatewayHealth() {
  return useQuery({
    queryKey: ["config", "health"] as const,
    queryFn: async (): Promise<HealthResponse & { rtt_ms: number }> => {
      const t0 = performance.now();
      const health = await get<HealthResponse>("/healthz");
      return { ...health, rtt_ms: Math.round(performance.now() - t0) };
    },
    ...fresh,
  });
}
