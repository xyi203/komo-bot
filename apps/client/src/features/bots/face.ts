/** 没设头像图片的 bot 用的脸（图形在 face-svg.tsx），按选择器里的次序。 */
export const FACES = ["bubble", "bug", "star", "boat", "books", "egg", "cat", "ghost", "sprout", "mushroom", "fish", "cup"] as const;
export type Face = (typeof FACES)[number];

/**
 * 脸的颜色，按选择器里的次序。用户气泡和设置页顶上那条底色也用。
 * `eye`：眼睛不用白色的；`edge`：太浅的脸在浅色底上看不清气泡边界，加一圈同色系的细边。
 */
export const COLOR_NAMES = ["coral", "amber", "green", "teal", "blue", "violet", "pink", "brown", "gray", "cream"] as const;
export type Color = (typeof COLOR_NAMES)[number];
export const COLORS: Record<Color, { hex: string; eye?: string; edge?: string }> = {
  coral: { hex: "#ff7a5c" },
  amber: { hex: "#e0a13a" },
  green: { hex: "#2fbf7f" },
  teal: { hex: "#2bb5b8" },
  blue: { hex: "#4d9bff" },
  violet: { hex: "#a57bff" },
  pink: { hex: "#f478b0" },
  brown: { hex: "#bd8a5e" },
  gray: { hex: "#93979e" },
  cream: { hex: "#f3ecdd", eye: "#19191b", edge: "#d8cdb4" },
};

/** 一个 bot 的样子：哪张脸、什么颜色。 */
export interface Look {
  face: Face;
  color: Color;
}

/** 没挑过的 bot 按 id 分到的脸，各有固定的颜色。 */
export const DEFAULT_LOOK: Look = { face: "bubble", color: "coral" };
const REST: readonly Look[] = [
  { face: "bug", color: "blue" },
  { face: "star", color: "violet" },
  { face: "boat", color: "green" },
  { face: "books", color: "amber" },
  { face: "egg", color: "cream" },
];

/** 用户气泡上的字色。这些颜色上白字对比度都不够，一律近黑（不低于 6），深浅两套外观共用。 */
export const BUBBLE_INK = "#0b0b0b";

/** 挑好的脸存进 `bot.toml` 的 `avatar`：`face:cat:pink`。 */
export const avatarOf = ({ face, color }: Look): string => `face:${face}:${color}`;

/** 读 `avatar` 里挑好的脸；不是这种写法、或是不认识的脸和颜色时没有。 */
export function pickedLook(avatar: string | null | undefined): Look | undefined {
  const [kind, name, paint, ...rest] = avatar?.split(":") ?? [];
  const face = FACES.find((value) => value === name);
  const color = COLOR_NAMES.find((value) => value === paint);
  return kind === "face" && face && color && rest.length === 0 ? { face, color } : undefined;
}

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
  const look = bot && !avatarUrl(bot.avatar) ? botLooks(bots).get(bot.id) : undefined;
  if (!look) return undefined;
  const { hex, edge } = COLORS[look.color];
  return { "--color-bubble": hex, "--color-on-bubble": BUBBLE_INK, "--color-bubble-edge": edge ?? "transparent" };
}

/** FNV-1a：同一个 id 每次、每台设备都落在同一张脸上。 */
function hash(text: string): number {
  let value = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) value = Math.imul(value ^ text.charCodeAt(i), 0x01000193) >>> 0;
  return value;
}

/**
 * 每个 bot 一张脸：挑过的用挑的；没挑过的，默认 bot 是橙色气泡，其余按 id 分，撞了往后找一张没人用的，五张用完才重复。
 * 按 id 排过再分，和列表的次序（在等你的排前面）无关；挑过的不占这五张，所以新建 bot（一律带着挑好的脸）不会让别的 bot 变脸。
 */
export function botLooks(bots: readonly { id: string; default: boolean; avatar?: string | null }[]): Map<string, Look> {
  const looks = new Map<string, Look>();
  const used = new Set<Look>();
  for (const bot of [...bots].sort((a, b) => (a.id < b.id ? -1 : 1))) {
    const picked = pickedLook(bot.avatar) ?? (bot.default ? DEFAULT_LOOK : undefined);
    if (picked) {
      looks.set(bot.id, picked);
      continue;
    }
    if (used.size === REST.length) used.clear();
    const start = hash(bot.id) % REST.length;
    const look = REST.map((_, i) => REST[(start + i) % REST.length]).find((candidate) => !used.has(candidate)) ?? REST[start];
    used.add(look);
    looks.set(bot.id, look);
  }
  return looks;
}

/** 新建时先选好的样子：别的 bot 没用的第一张脸、第一种颜色，都用过了就从头来。 */
export function freshLook(looks: Iterable<Look>): Look {
  const taken = [...looks];
  return {
    face: FACES.find((face) => face !== "bubble" && !taken.some((look) => look.face === face)) ?? "bug",
    color: COLOR_NAMES.find((color) => color !== "coral" && !taken.some((look) => look.color === color)) ?? "blue",
  };
}
