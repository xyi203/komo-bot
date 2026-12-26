import assert from "node:assert/strict";
import test from "node:test";
import type { ConfigModelsResponse } from "@komo/protocol";
import { defaultModel, needsSetup, setupRequest } from "./setup.ts";

const fresh = {
  version: "1",
  providers: [{ id: "default", base_url: "https://api.openai.com/v1", api_backend: "responses", env_key: "KOMO_LLM_API_KEY", key_set: false }],
  models: [{ alias: "chat", provider: "default", model: "gpt-5" }],
} as unknown as ConfigModelsResponse;
const choice = { id: "anthropic", name: "Anthropic", base_url: "https://api.anthropic.com/v1", api_backend: "anthropic_messages", env_key: "ANTHROPIC_API_KEY", api_key: " sk-1 ", model: "claude-sonnet-5-6" };

test("一把密钥都没有才要先连模型", () => {
  assert.equal(needsSetup(fresh), true);
  assert.equal(needsSetup({ ...fresh, providers: [...fresh.providers, { ...fresh.providers[0]!, id: "b", key_set: true }] }), false);
  assert.equal(needsSetup({ ...fresh, models: [...fresh.models, { alias: "x", model: "x", standalone: true }] }), false);
});

test("把占位服务商改成选的那家，别名不变，bot 不用跟着改", () => {
  const request = setupRequest(fresh, choice)!;
  assert.equal(request.id, "default");
  assert.equal(request.body.rename, "anthropic");
  assert.equal(request.body.api_key, "sk-1");
  assert.deepEqual(request.body.models, [{ alias: "chat", model: "claude-sonnet-5-6", name: "claude-sonnet-5-6" }]);
});

test("默认模型取偏好里版本最高的，没有就取第一个", () => {
  const ids = ["claude-opus-5-6", "claude-sonnet-5", "claude-sonnet-5-6", "claude-haiku-5-5"];
  assert.equal(defaultModel(ids, [/^claude-sonnet-/]), "claude-sonnet-5-6");
  assert.equal(defaultModel(["qwen", "glm"], [/^gpt-/]), "qwen");
  assert.equal(defaultModel([], []), "");
});
