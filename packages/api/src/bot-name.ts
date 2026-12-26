/** 默认 bot 没起过名字时显示的名字。 */
export const DEFAULT_BOT_NAME = "Komo Bot";
/** `komo init` 与旧版迁移写进 bot.toml 的名字，和以前随手叫的 Komo：都不算起过名字。 */
const UNNAMED = new Set(["assistant", "komo"]);

/** 默认 bot 还是占位的名字就显示成 Komo Bot；用户起过的、别的 bot 的原样。只管显示，不写配置。 */
export function withDisplayName<T extends { name: string; default: boolean }>(bot: T): T {
  return bot.default && UNNAMED.has(bot.name.trim().toLowerCase()) ? { ...bot, name: DEFAULT_BOT_NAME } : bot;
}

/** 消息里写的 bot 名（配置里的原名）是不是这个 bot。 */
export function isBotNamed(bot: { name: string; default: boolean }, name: string): boolean {
  return bot.name === name || (bot.default && bot.name === DEFAULT_BOT_NAME && UNNAMED.has(name.trim().toLowerCase()));
}
