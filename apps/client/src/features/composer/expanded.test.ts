import assert from "node:assert/strict";
import test from "node:test";
import { composerExpanded } from "./expanded.ts";

const base = { narrow: true, focused: false, text: "", wraps: false, attachments: 0 };

test("没内容是一行胶囊，桌面上聚焦、写一行字也不变", () => {
  assert.equal(composerExpanded(base), false);
  assert.equal(composerExpanded({ ...base, narrow: false, focused: true }), false);
  assert.equal(composerExpanded({ ...base, narrow: false, text: "hi" }), false);
});

test("桌面放不下一行、换行或有附件是卡片，清空后收回", () => {
  assert.equal(composerExpanded({ ...base, narrow: false, text: "很长", wraps: true }), true);
  assert.equal(composerExpanded({ ...base, narrow: false, text: "a\nb" }), true);
  assert.equal(composerExpanded({ ...base, narrow: false, attachments: 1 }), true);
  assert.equal(composerExpanded({ ...base, narrow: false, wraps: true }), false);
});

test("窄屏聚焦、有字或有附件都是卡片", () => {
  assert.equal(composerExpanded({ ...base, focused: true }), true);
  assert.equal(composerExpanded({ ...base, text: "hi" }), true);
  assert.equal(composerExpanded({ ...base, text: "\n" }), true);
  assert.equal(composerExpanded({ ...base, attachments: 1 }), true);
});
