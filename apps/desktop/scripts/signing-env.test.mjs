import assert from "node:assert/strict";
import test from "node:test";
import { signingEnv } from "./signing-env.mjs";

test("没配 secret 时传进来的空串当没设：不签名，也不把空路径交给 electron-builder", () => {
  const { env, signing, notarize } = signingEnv({ PATH: "/bin", EMPTY: "", CSC_LINK: "", CSC_KEY_PASSWORD: "", APPLE_ID: "", APPLE_TEAM_ID: "" });
  assert.deepEqual(env, { PATH: "/bin", EMPTY: "", CSC_IDENTITY_AUTO_DISCOVERY: "false" });
  assert.equal(signing, false);
  assert.equal(notarize, false);
});

test("有证书就签名；公证要三样齐了才做", () => {
  const cert = { CSC_LINK: "base64", CSC_KEY_PASSWORD: "pw" };
  const partial = signingEnv({ ...cert, APPLE_ID: "a", APPLE_TEAM_ID: "" });
  assert.deepEqual([partial.signing, partial.notarize], [true, false]);
  assert.equal("CSC_IDENTITY_AUTO_DISCOVERY" in partial.env, false);
  assert.equal(signingEnv({ ...cert, APPLE_ID: "a", APPLE_APP_SPECIFIC_PASSWORD: "b", APPLE_TEAM_ID: "c" }).notarize, true);
});

test("没签名时有 APPLE_* 也不公证", () => {
  assert.equal(signingEnv({ APPLE_ID: "a", APPLE_APP_SPECIFIC_PASSWORD: "b", APPLE_TEAM_ID: "c" }).notarize, false);
});
