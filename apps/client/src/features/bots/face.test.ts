import assert from "node:assert/strict";
import test from "node:test";
import { assignFaces, FACE_BUBBLE, userBubble } from "./face.ts";

const bots = ["m", "a", "b", "c", "d", "e"].map((id) => ({ id, default: id === "m" }));

test("默认 bot 是气泡，其余五个各不相同", () => {
  const faces = assignFaces(bots);
  assert.equal(faces.get("m"), "bubble");
  assert.equal(new Set(faces.values()).size, 6);
});

test("脸和列表次序无关", () => {
  assert.deepEqual([...assignFaces([...bots].reverse())].sort(), [...assignFaces(bots)].sort());
});

test("超过五个也都有脸，不会用默认 bot 那张", () => {
  const faces = assignFaces([...bots, ...["f", "g", "h"].map((id) => ({ id, default: false }))]);
  assert.equal(faces.size, 9);
  assert.equal([...faces.values()].filter((face) => face === "bubble").length, 1);
});

/** WCAG 对比度：底色上的白字。 */
function whiteOn(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const c = Number.parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 1.05 / (0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05);
}

test("每种用户气泡上的白字都看得清", () => {
  for (const [face, hex] of Object.entries(FACE_BUBBLE)) assert.ok(whiteOn(hex) >= 4.5, `${face} ${whiteOn(hex).toFixed(2)}`);
});

test("用户气泡跟着 bot 的脸；头像是图片或认不出 bot 时不给", () => {
  assert.equal(userBubble(bots, "m"), FACE_BUBBLE.bubble);
  assert.equal(userBubble(bots, "a"), FACE_BUBBLE[assignFaces(bots).get("a")!]);
  assert.equal(userBubble([{ id: "m", default: true, avatar: "https://x/y.png" }], "m"), undefined);
  assert.equal(userBubble(bots, undefined), undefined);
});
