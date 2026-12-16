import assert from "node:assert/strict";
import test from "node:test";
import { chipParts, effortBody, modelBody } from "./model-pick.ts";

const models = [
  { id: "opus", name: "Opus", efforts: ["low", "medium", "high"] },
  { id: "fast", name: "", efforts: [] },
];

test("胶囊显示模型名与档位，档位跟着当前模型", () => {
  assert.deepEqual(chipParts(models, { model: "opus", effort: "medium" }), { name: "Opus", effort: "medium", efforts: ["low", "medium", "high"] });
  assert.deepEqual(chipParts(models, { model: "fast" }), { name: "fast", effort: "", efforts: [] });
});

test("模型不在清单里：alias 当名字，没有档位", () => {
  assert.deepEqual(chipParts(models, { model: "gone", effort: "high" }), { name: "gone", effort: "high", efforts: [] });
});

test("换模型时 effort 回默认，没换不发", () => {
  assert.equal(modelBody("opus", { model: "opus", effort: "high" }), null);
  assert.deepEqual(modelBody("fast", { model: "opus", effort: "high" }), { model: "fast", effort: "" });
});

test("换档位只发 effort，没换不发", () => {
  assert.equal(effortBody("high", { model: "opus", effort: "high" }), null);
  assert.deepEqual(effortBody("low", { model: "opus" }), { effort: "low" });
});
