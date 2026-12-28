/** 没设头像图片的 bot 用的脸（图形在 face-svg.tsx）。 */
export type Face = "bubble" | "bug" | "star" | "books" | "boat" | "egg";

/** 每张脸的颜色（face-svg.tsx 里画的那个），用户气泡和设置页顶上那条底色也用。 */
export const FACE_COLOR: Record<Face, string> = { bubble: "#ff7a5c", bug: "#4d9bff", star: "#a57bff", books: "#e0a13a", boat: "#2fbf7f", egg: "#f3ecdd" };

/** 用户气泡上的字色。六张脸上白字最高只有 3.05，都用近黑（对比度不低于 6.4），深浅两套外观共用。 */
export const BUBBLE_INK = "#0b0b0b";

/** 太浅的脸在浅色底上看不清气泡边界，加一圈同色系的细边。 */
const BUBBLE_EDGE: Partial<Record<Face, string>> = { egg: "#d8cdb4" };

/** 头像是图片地址时返回它；否则用脸。 */
export function avatarUrl(avatar: string | null | undefined): string | undefined {
  return avatar && /^(https?:|data:image\/|\/)/.test(avatar) ? avatar : undefined;
}

/**
 * 用户气泡跟着 bot 走：底色就是它那张脸的颜色。返回要盖在对话外框上的 CSS 变量（styles.css 的 `user-bubble` 读它们）。
 * 头像是图片的不知道是什么颜色，不给，用默认的 `--bubble`。
 */
export function userBubble(bots: readonly { id: string; default: boolean; avatar?: string | null }[], id: string | undefined): Record<`--color-${string}`, string> | undefined {
  const bot = bots.find((row) => row.id === id);
  const face = bot && !avatarUrl(bot.avatar) ? assignFaces(bots).get(bot.id) : undefined;
  if (!face) return undefined;
  return { "--color-bubble": FACE_COLOR[face], "--color-on-bubble": BUBBLE_INK, "--color-bubble-edge": BUBBLE_EDGE[face] ?? "transparent" };
}

const REST: readonly Face[] = ["bug", "star", "boat", "books", "egg"];

/** FNV-1a：同一个 id 每次、每台设备都落在同一张脸上。 */
function hash(text: string): number {
  let value = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) value = Math.imul(value ^ text.charCodeAt(i), 0x01000193) >>> 0;
  return value;
}

/**
 * 每个 bot 一张脸：默认 bot 固定是气泡；其余按 id 挑，撞了往后找一张没人用的，五张用完才重复。
 * 按 id 排过再分，所以和列表的次序（在等你的排前面）无关。
 */
export function assignFaces(bots: readonly { id: string; default: boolean }[]): Map<string, Face> {
  const faces = new Map<string, Face>();
  const used = new Set<Face>();
  for (const bot of [...bots].sort((a, b) => (a.id < b.id ? -1 : 1))) {
    if (bot.default) {
      faces.set(bot.id, "bubble");
      continue;
    }
    if (used.size === REST.length) used.clear();
    const start = hash(bot.id) % REST.length;
    const face = REST.map((_, i) => REST[(start + i) % REST.length]).find((candidate) => !used.has(candidate)) ?? REST[start];
    used.add(face);
    faces.set(bot.id, face);
  }
  return faces;
}
