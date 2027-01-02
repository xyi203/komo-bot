// 点在消息上的表情。服务端记成一条 `line.reply`，首行 `[表情 👍 · evt-12]` / `[收回表情 👍 · evt-12]`（`chats/react.rs`）。

/** 选表情时给的几个，和 Grok Bot 一样。 */
export const EMOJIS = ["👍", "👎", "❤️", "😂", "🎉", "😮"];
/** 手机上点「更多」后再给的。 */
export const MORE_EMOJIS = [..."🙏👏🙌💪👌🤝👀🔥💯✨🚀✅❌❓💡📌😀😅🤣😊😍😘😎🤔🤨😐🙄😴😢😭😡🤯😱🥳🤗🫡🤷🙈💔"];

/** 消息的事件 ID → 点着的表情，按点的先后。 */
export type Reactions = Map<string, string[]>;

export function parseReaction(text: string) {
  const match = /^\[(收回)?表情 (\S+) · (evt-\d+)\]$/.exec(text);
  return match ? { on: !match[1], emoji: match[2]!, event: match[3]! } : undefined;
}

export function applyReaction(reactions: Reactions, { on, emoji, event }: { on: boolean; emoji: string; event: string }) {
  const rest = (reactions.get(event) ?? []).filter((one) => one !== emoji);
  reactions.set(event, on ? [...rest, emoji] : rest);
}
