import type { ProviderRequestBody } from "@komo/api";
import type { ConfigModelsResponse } from "@komo/protocol";

// 第一次用：一个模型服务的密钥都没填时，先把 Gateway 第一次启动生成的那个占位服务商改成用户选的这家（docs/web.md §15）。

/** 一把密钥都没有，bot 没法说话。自己写了端点的模型（standalone）不归网页管，有就不拦。 */
export function needsSetup(config: ConfigModelsResponse): boolean {
  return config.providers.length > 0 && config.providers.every((provider) => !provider.key_set) && !config.models.some((model) => model.standalone);
}

/** 从服务商给的模型列表里挑一个默认的：按顺序试，每条里取版本最高的；都没有就取第一个。 */
export function defaultModel(ids: readonly string[], prefer: readonly RegExp[]): string {
  for (const pattern of prefer) {
    const hits = ids.filter((id) => pattern.test(id));
    if (hits.length) return hits.reduce((best, id) => (id.localeCompare(best, "en", { numeric: true }) > 0 ? id : best));
  }
  return ids[0] ?? "";
}

export interface SetupChoice {
  id: string;
  name: string;
  base_url: string;
  api_backend: string;
  env_key: string;
  api_key: string;
  model: string;
}

/**
 * 改哪个服务商、写什么。沿用占位服务商下的模型别名（bot 按别名指模型，别名不变 bot 就不用动），
 * 只把它们指向选好的模型。
 */
export function setupRequest(config: ConfigModelsResponse, choice: SetupChoice): { id: string; body: ProviderRequestBody } | null {
  const used = config.providers.find((provider) => config.models.some((model) => model.provider === provider.id));
  if (!used) return null;
  const taken = config.providers.some((provider) => provider.id === choice.id && provider.id !== used.id);
  return {
    id: used.id,
    body: {
      rename: choice.id === used.id || taken ? undefined : choice.id,
      name: choice.name,
      base_url: choice.base_url.trim(),
      api_backend: choice.api_backend,
      env_key: choice.env_key,
      api_key: choice.api_key.trim(),
      models: config.models.filter((model) => model.provider === used.id).map((model) => ({ alias: model.alias, model: choice.model.trim(), name: choice.model.trim() })),
    },
  };
}
