import assert from "node:assert/strict";
import { test } from "node:test";
import type { McpToolView } from "@komo/protocol";
import { groupPermission, matchesTool, toolName } from "./app-tools";

const tool = (name: string, more: Partial<McpToolView> = {}): McpToolView => ({ name, exposure: "codemode", enabled: true, reads: false, permission: "risky", ...more });

test("工具名写成人话，服务器给了标题就用标题", () => {
  assert.equal(toolName(tool("create_reply_draft")), "Create reply draft");
  assert.equal(toolName(tool("todo__HassListAddItem")), "Todo hass list add item");
  assert.equal(toolName(tool("list_messages", { title: "列出邮件" })), "列出邮件");
  assert.equal(toolName(tool("___")), "___");
});

test("一组里档位不一样就是部分自定义", () => {
  assert.equal(groupPermission([tool("a"), tool("b")]), "risky");
  assert.equal(groupPermission([tool("a"), tool("b", { permission: "off" })]), null);
});

test("按名字和说明搜工具", () => {
  const send = tool("send_mail", { description: "发一封邮件" });
  assert.ok(matchesTool(send, "Send mail"));
  assert.ok(matchesTool(send, "邮件"));
  assert.ok(!matchesTool(send, "日历"));
});
