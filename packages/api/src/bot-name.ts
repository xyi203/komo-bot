/** 默认 bot 没起过名字时显示的名字。 */
export const DEFAULT_BOT_NAME = "Komo Bot";
/** 旧版第一次启动与迁移写进 bot.toml 的名字：不算起过名字。 */
const isUnnamed = (name: string) => name.trim().toLowerCase() === "assistant";

/** 默认 bot 还是占位的名字就显示成 Komo Bot；别的填什么就显示什么。只管显示，不写配置。 */
export function withDisplayName<T extends { name: string; default: boolean }>(bot: T): T {
  return bot.default && isUnnamed(bot.name) ? { ...bot, name: DEFAULT_BOT_NAME } : bot;
}

/** 消息里写的 bot 名（配置里的原名）是不是这个 bot。 */
export function isBotNamed(bot: { name: string; default: boolean }, name: string): boolean {
  return bot.name === name || (bot.default && bot.name === DEFAULT_BOT_NAME && isUnnamed(name));
}
