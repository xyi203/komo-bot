/**
 * 输入框是不是卡片态（composer.tsx）：桌面一直是；窄屏聚焦、或框里有东西（文字含空白、附件）时是，否则是一行胶囊。
 * 有东西时不收回胶囊：胶囊只有一行、放不下多行文字和附件缩略图，收回去等于把内容藏起来。
 */
export function composerExpanded({ narrow, focused, text, attachments }: { narrow: boolean; focused: boolean; text: string; attachments: number }): boolean {
  return !narrow || focused || text.length > 0 || attachments > 0;
}
