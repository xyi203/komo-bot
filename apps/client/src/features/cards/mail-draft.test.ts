import assert from "node:assert/strict";
import test from "node:test";
import type { MailCard } from "@komo/protocol";
import { badRecipient, draftOf, recipientsOf, splitRecipients, syncDraft } from "./mail-draft.ts";

test("收件人按逗号、分号拆，引号与尖括号里的逗号不拆", () => {
  assert.deepEqual(splitRecipients(' a@b.c, Ann <ann@x.io>；"Doe, John" <j@x.io>，'), ["a@b.c", "Ann <ann@x.io>", '"Doe, John" <j@x.io>']);
  assert.deepEqual(splitRecipients("  "), []);
});

test("每一条都要认得出带 @ 的地址", () => {
  assert.equal(badRecipient(["a@b.c", "张三 <z@x.io>"]), undefined);
  assert.equal(badRecipient(["a@b.c", "Ann"]), "Ann");
  assert.equal(badRecipient(["Ann <ann>"]), "Ann <ann>");
  assert.equal(badRecipient(["a@b.c x@y.z"]), "a@b.c x@y.z");
  assert.equal(badRecipient(["<a@b.c"]), "<a@b.c");
});

test("没改过的一栏原样带回", () => {
  const original = ["Doe, John <j@x.io>"];
  assert.equal(recipientsOf("Doe, John <j@x.io>", original), original);
  assert.deepEqual(recipientsOf("a@b.c", original), ["a@b.c"]);
});

const card: MailCard = { app: "Gmail", to: ["a@b.c"], cc: [], bcc: [], subject: "s", body: "b", quoted: false, attachments: [], rev: 1 };

test("同一版重取不丢改动；换版换内容，改过才提醒", () => {
  const edited = { ...draftOf(card), form: { ...draftOf(card).form, body: "mine" } };
  assert.equal(syncDraft(edited, { ...card }), edited);
  const next = syncDraft(edited, { ...card, body: "theirs", rev: 2 });
  assert.equal(next.form.body, "theirs");
  assert.equal(next.stale, true);
  assert.equal(syncDraft(draftOf(card), { ...card, rev: 2 }).stale, false);
});
