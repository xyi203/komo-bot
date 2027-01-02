import assert from "node:assert/strict";
import test from "node:test";
import { foldEvents } from "./model.ts";

type Events = Parameters<typeof foldEvents>[0];
const event = (id: string, type: string, data: unknown, run_id?: string) => ({ event_id: id, type, data, run_id, at: "2026-12-16T06:43:42Z" });

test("挂在一轮下的说明排进这一轮的过程，恢复后的回答在它后面；不挂的照旧单独一条", () => {
  const view = foldEvents([
    event("1", "message.user", { text: "q" }, "r"),
    event("2", "run.started", {}, "r"),
    event("3", "line.reply", { text: "额度用完了" }, "r"),
    event("4", "line.reply", { text: "定时结果" }),
    event("5", "message.assistant", { text: "答案" }, "r"),
  ] as unknown as Events);
  assert.deepEqual(
    view.items.map((item) => item.kind),
    ["turn", "reply"],
  );
  const turn = view.turns.get("r");
  assert.deepEqual(turn?.process, [{ kind: "text", id: "3", text: "额度用完了" }]);
  assert.equal(turn?.answer?.text, "答案");
});

test("卡片处理完的那一行带着 source = receipt", () => {
  const view = foldEvents([event("1", "line.reply", { text: "已发送", source: "receipt" })] as unknown as Events);
  const item = view.items[0];
  assert.equal(item?.kind === "reply" && item.source, "receipt");
});

test("表情记在它点的那条消息上，收回就去掉，不占一条消息", () => {
  const view = foldEvents([
    event("evt-1", "message.user", { text: "q" }, "r"),
    event("evt-2", "message.assistant", { text: "答案" }, "r"),
    event("evt-3", "line.reply", { text: "[表情 👍 · evt-2]" }),
    event("evt-4", "line.reply", { text: "[表情 ❤️ · evt-2]" }),
    event("evt-5", "line.reply", { text: "[收回表情 👍 · evt-2]" }),
    event("evt-6", "line.reply", { text: "[表情 😂 · evt-1]" }),
  ] as unknown as Events);
  assert.equal(view.items.length, 1);
  assert.deepEqual([...view.reactions], [["evt-2", ["❤️"]], ["evt-1", ["😂"]]]);
  assert.equal(view.turns.get("r")?.users[0]?.id, "evt-1");
});
