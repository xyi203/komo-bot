import assert from "node:assert/strict";
import { test } from "node:test";
import { issueLink, issueReason, issueText } from "./mcp-issue";

test("403 有原话和没原话说的不一样", () => {
  assert.notEqual(issueText({ kind: "forbidden", status: 403, reason: "disabled" }), issueText({ kind: "forbidden", status: 403 }));
});

test("缺密钥：名字写进那句话，不再重复一行", () => {
  const issue = { kind: "missing_secret", reason: "GITHUB_TOKEN" } as const;
  assert.ok(issueText(issue).includes("GITHUB_TOKEN"));
  assert.equal(issueReason(issue), undefined);
});

test("链接只认得出来的 https，写坏的不显示", () => {
  assert.deepEqual(issueLink({ kind: "forbidden", link: "https://a.test/x?y=1" }), { href: "https://a.test/x?y=1", host: "a.test" });
  assert.equal(issueLink({ kind: "forbidden", link: "https://[" }), null);
  assert.equal(issueLink({ kind: "forbidden", link: "javascript:alert(1)" }), null);
  assert.equal(issueLink({ kind: "forbidden" }), null);
});
