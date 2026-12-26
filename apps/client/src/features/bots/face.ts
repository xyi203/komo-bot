/** 没设头像图片的 bot 用的脸（图形在 face-svg.tsx）。 */
export type Face = "bubble" | "bug" | "star" | "books" | "boat" | "egg";

/** 每张脸的颜色（face-svg.tsx 里画的那个），设置页顶上那条底色用。 */
export const FACE_COLOR: Record<Face, string> = { bubble: "#ff7a5c", bug: "#4d9bff", star: "#a57bff", books: "#e0a13a", boat: "#2fbf7f", egg: "#f3ecdd" };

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
