import assert from "node:assert/strict";
import test from "node:test";
import { assignFaces } from "./face.ts";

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
