import assert from "node:assert/strict";
import test from "node:test";
import { avatarOf, botLooks, COLORS, freshLook, pickedLook, userBubble } from "./face.ts";

const bots = ["m", "a", "b", "c", "d", "e"].map((id) => ({ id, default: id === "m" }));

test("默认 bot 是气泡，其余五个各不相同", () => {
  const faces = botLooks(bots);
  assert.deepEqual(faces.get("m"), { face: "bubble", color: "coral" });
  assert.equal(new Set([...faces.values()].map((look) => look.face)).size, 6);
});

test("脸和列表次序无关", () => {
  assert.deepEqual([...botLooks([...bots].reverse())].sort(), [...botLooks(bots)].sort());
});

test("超过五个也都有脸，不会用默认 bot 那张", () => {
  const faces = botLooks([...bots, ...["f", "g", "h"].map((id) => ({ id, default: false }))]);
  assert.equal(faces.size, 9);
  assert.equal([...faces.values()].filter((look) => look.face === "bubble").length, 1);
});

/** WCAG 相对亮度。 */
function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const c = Number.parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

test("用户气泡用白字；米白底上看不见白字，用深色字", () => {
  const ink = (color: string) => userBubble([{ id: "m", default: true, avatar: `face:cat:${color}` }], "m")!["--color-on-bubble"]!;
  for (const color of Object.keys(COLORS)) if (color !== "cream") assert.equal(ink(color), "#ffffff", color);
  const ratio = (luminance(COLORS.cream.hex) + 0.05) / (luminance(ink("cream")) + 0.05);
  assert.ok(ratio >= 6, ratio.toFixed(2));
});

test("用户气泡和 bot 的脸同色；头像是图片或认不出 bot 时不给", () => {
  assert.equal(userBubble(bots, "m")?.["--color-bubble"], COLORS.coral.hex);
  assert.equal(userBubble(bots, "a")?.["--color-bubble"], COLORS[botLooks(bots).get("a")!.color].hex);
  assert.equal(userBubble([{ id: "m", default: true, avatar: "https://x/y.png" }], "m"), undefined);
  assert.equal(userBubble(bots, undefined), undefined);
});

test("挑好的脸存进 avatar 再读回来；别的写法不认", () => {
  assert.equal(avatarOf({ face: "cat", color: "pink" }), "face:cat:pink");
  assert.deepEqual(pickedLook("face:cat:pink"), { face: "cat", color: "pink" });
  for (const other of [undefined, null, "", "🦊", "https://x/y.png", "face:cat", "face:dog:pink", "face:cat:pink:x"]) assert.equal(pickedLook(other), undefined);
});

test("新建一个挑好脸的 bot，不管 id 排在哪，别的 bot 的脸不变", () => {
  const before = botLooks(bots);
  for (const id of ["0", "aa", "bb", "z"]) {
    const after = botLooks([...bots, { id, default: false, avatar: "face:cat:pink" }]);
    assert.deepEqual(after.get(id), { face: "cat", color: "pink" });
    for (const bot of bots) assert.deepEqual(after.get(bot.id), before.get(bot.id));
  }
});

test("默认 bot 也能换脸，用户气泡跟着变", () => {
  assert.equal(userBubble([{ id: "m", default: true, avatar: "face:cat:pink" }], "m")?.["--color-bubble"], COLORS.pink.hex);
});

test("新建时先给别的 bot 没用过的脸和颜色", () => {
  assert.deepEqual(freshLook([]), { face: "bug", color: "amber" });
  const look = freshLook(botLooks(bots).values());
  assert.equal(look.face, "cat");
  assert.ok(![...botLooks(bots).values()].some((used) => used.color === look.color));
});
