import assert from "node:assert/strict";
import test from "node:test";
import { plainText } from "./plain-text.ts";

test("只留字：去掉标记和代码块，链接留文字", () => {
  assert.equal(plainText("## 建好了\n\n- **时间**：`9:00`\n- 看[说明](https://a.b)\n\n```sh\nls\n```"), "建好了\n\n时间：9:00\n看说明");
});
