import assert from "node:assert/strict";
import test from "node:test";
import type { ItemAsk } from "@komo/protocol";
import { pickTypedAsk } from "./typed-ask.ts";

const ask = (matter: string, session: string, secret?: string) => ({ matter, title: matter, question: { id: "q1", session, secret } }) as unknown as ItemAsk;

test("自己问的一条就是它，任务问的不算在内", () => {
  const own = ask("i-1", "main");
  assert.equal(pickTypedAsk([own, ask("i-2", "worker")], "main"), own);
});

test("只有任务问的、要密钥的、或没有提问时不接", () => {
  assert.equal(pickTypedAsk([ask("i-2", "worker")], "main"), undefined);
  assert.equal(pickTypedAsk([ask("i-3", "main", "TOKEN")], "main"), undefined);
  assert.equal(pickTypedAsk([], "main"), undefined);
});

test("自己问的有两条时分不清，不接", () => {
  assert.equal(pickTypedAsk([ask("i-1", "main"), ask("i-4", "main")], "main"), undefined);
});
