import assert from "node:assert/strict";
import test from "node:test";
import { isSilentReply, maybeSilentReply } from "./silent-reply.ts";

test("整段是记号才算不说话：带首尾空白、包一层反引号 / 引号 / 「」也认", () => {
  for (const silent of ["NO_REPLY", "  NO_REPLY\n", "\n\nNO_REPLY  ", "`NO_REPLY`", '"NO_REPLY"', "'NO_REPLY'", "「NO_REPLY」"]) {
    assert.equal(isSilentReply(silent), true, JSON.stringify(silent));
  }
});

test("夹在话里、大小写不对、空的都不算", () => {
  for (const spoken of ["", "   ", "no_reply", "NO_REPLY，没什么要说的", "结论：NO_REPLY", "NO_REPLY NO_REPLY", undefined, null]) {
    assert.equal(isSilentReply(spoken), false, JSON.stringify(spoken));
  }
});

test("流到一半是记号的开头时先不显示，一旦不像记号就显示", () => {
  for (const partial of ["N", "NO", " NO_RE", "`NO_REPLY", "NO_REPLY"]) assert.equal(maybeSilentReply(partial), true, partial);
  for (const spoken of ["", "  ", "No", "NO_REPLY，", "好的", "NOTE"]) assert.equal(maybeSilentReply(spoken), false, spoken);
});
