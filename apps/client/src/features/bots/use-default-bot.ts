import { useBots } from "@komo/api";

/** 默认 bot（配置里的 `default_agent`）：事项页"和 Komo 聊聊"把话预填进它的主会话。 */
export function useDefaultBot() {
  const bots = useBots();
  return bots.data?.bots.find((bot) => bot.default) ?? bots.data?.bots[0];
}
