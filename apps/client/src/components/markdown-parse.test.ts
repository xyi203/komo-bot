import assert from "node:assert/strict";
import test from "node:test";
import { parseMarkdown, type Block } from "./markdown-parse.ts";

/** 把块树压成好比对的样子：列表写成 { ol|ul: [[项首行, ...子块]] }，ol 不从 1 开始时带 start。 */
type Shape = string | { [tag: string]: unknown };
function shape(blocks: Block[]): Shape[] {
  return blocks.map((b) => {
    if (b.kind !== "list") return b.kind === "paragraph" ? `p:${b.lines.join("/")}` : `${b.kind}`;
    const items = b.items.map((it) => [it.lines.join("/"), ...shape(it.blocks)]);
    const tag = b.ordered ? "ol" : "ul";
    return b.ordered && b.start !== 1 ? { [tag]: items, start: b.start } : { [tag]: items };
  });
}

test("有序列表第 2 项下挂三个无序子项：子项是嵌套的 ul，后面的 3、4 仍是同一个 ol 的第 3、4 项（截图里的原文）", () => {
  const text = [
    "**四件事**",
    "1. **监听详情去重**：只留一句。",
    "2. **对话首屏瘦身**：原来约 320K。",
    "   - 工具结果先只给预览。",
    "   - 去掉 Run 的用量明细。",
    "   - 「记忆改动」改成只取首屏。",
    "3. **排队消息显示原话**：下面一行灰字。",
    "4. **安装脚本**：加一把锁。",
    "",
    "后三件要改 Gateway。",
  ].join("\n");
  assert.deepEqual(shape(parseMarkdown(text)), [
    "p:**四件事**",
    {
      ol: [
        ["**监听详情去重**：只留一句。"],
        ["**对话首屏瘦身**：原来约 320K。", { ul: [["工具结果先只给预览。"], ["去掉 Run 的用量明细。"], ["「记忆改动」改成只取首屏。"]] }],
        ["**排队消息显示原话**：下面一行灰字。"],
        ["**安装脚本**：加一把锁。"],
      ],
    },
    "p:后三件要改 Gateway。",
  ]);
});

test("「1. 」下面只缩 2 格、用 tab 缩进也算嵌套", () => {
  const expected = [{ ol: [["a", { ul: [["x"], ["y"]] }], ["b"]] }];
  assert.deepEqual(shape(parseMarkdown("1. a\n  - x\n  - y\n2. b")), expected);
  assert.deepEqual(shape(parseMarkdown("1. a\n\t- x\n\t- y\n2. b")), expected);
});

test("有序套有序", () => {
  assert.deepEqual(shape(parseMarkdown("1. a\n   1. x\n   2. y\n2. b")), [{ ol: [["a", { ol: [["x"], ["y"]] }], ["b"]] }]);
});

test("无序套有序", () => {
  assert.deepEqual(shape(parseMarkdown("- a\n  1. x\n  2. y\n- b")), [{ ul: [["a", { ol: [["x"], ["y"]] }], ["b"]] }]);
});

test("三层嵌套，回到外层时编号接着数", () => {
  const text = "1. a\n   - b\n     1. c\n     2. d\n   - e\n2. f";
  assert.deepEqual(shape(parseMarkdown(text)), [{ ol: [["a", { ul: [["b", { ol: [["c"], ["d"]] }], ["e"]] }], ["f"]] }]);
});

test("项与项之间空一行仍是同一个列表；被代码块隔开后另起的有序列表保留起始编号", () => {
  assert.deepEqual(shape(parseMarkdown("1. a\n\n2. b\n\n3. c")), [{ ol: [["a"], ["b"], ["c"]] }]);
  assert.deepEqual(shape(parseMarkdown("1. a\n2. b\n\n```\ncode\n```\n\n3. c")), [{ ol: [["a"], ["b"]] }, "code", { ol: [["c"]], start: 3 }]);
});

test("同一层换了种类（有序 ↔ 无序）就是两个列表", () => {
  assert.deepEqual(shape(parseMarkdown("1. a\n- b")), [{ ol: [["a"]] }, { ul: [["b"]] }]);
});

test("项下面缩进的续行接在这一项里；空一行再缩进的是这一项的子段落", () => {
  assert.deepEqual(shape(parseMarkdown("- a\n  续行\n\n  子段落\n- b")), [{ ul: [["a/续行", "p:子段落"], ["b"]] }]);
});

test("列表后不缩进、隔空行的段落不进列表；没有列表的正文照旧", () => {
  assert.deepEqual(shape(parseMarkdown("- a\n\n正文")), [{ ul: [["a"]] }, "p:正文"]);
  assert.deepEqual(shape(parseMarkdown("# 标题\n第一行\n第二行\n\n| a | b |\n|---|---|\n| 1 | 2 |")), ["heading", "p:第一行/第二行", "table"]);
});

test("列表项里缩进的代码块", () => {
  const blocks = parseMarkdown("1. 跑：\n   ```\n   pnpm build\n   ```\n2. 看结果");
  assert.deepEqual(shape(blocks), [{ ol: [["跑：", "code"], ["看结果"]] }]);
  const list = blocks[0] as Extract<Block, { kind: "list" }>;
  assert.deepEqual(list.items[0]!.blocks[0], { kind: "code", text: "pnpm build" });
});
