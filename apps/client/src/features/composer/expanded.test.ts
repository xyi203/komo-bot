import assert from "node:assert/strict";
import test from "node:test";
import { composerExpanded } from "./expanded.ts";

const base = { narrow: true, focused: false, text: "", attachments: 0 };

test("桌面一直是卡片", () => {
  assert.equal(composerExpanded({ ...base, narrow: false }), true);
});

test("窄屏没聚焦、没内容是胶囊", () => {
  assert.equal(composerExpanded(base), false);
});

test("窄屏聚焦、有字或有附件都是卡片", () => {
  assert.equal(composerExpanded({ ...base, focused: true }), true);
  assert.equal(composerExpanded({ ...base, text: "hi" }), true);
  assert.equal(composerExpanded({ ...base, text: "\n" }), true);
  assert.equal(composerExpanded({ ...base, attachments: 1 }), true);
});
