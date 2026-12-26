/**
 * 输入框是不是两行的卡片（composer.tsx），否则是一行胶囊。有附件、文字放不下一行（`wraps`，由输入框量）时是；
 * 窄屏的一行里没有地方放模型，所以聚焦或有字时也是。
 */
export function composerExpanded({ narrow, focused, text, wraps, attachments }: { narrow: boolean; focused: boolean; text: string; wraps: boolean; attachments: number }): boolean {
  return attachments > 0 || (!!text && (wraps || text.includes("\n"))) || (narrow && (focused || text.length > 0));
}
