import assert from "node:assert/strict";
import test from "node:test";
import { CHECK_MIN_GAP_MS, DEV_BUILD, isChunkLoadError, isReconnect, isStale, parseBuildId, shouldCheck } from "./build-version.ts";

test("从壳的 HTML 里取构建号：属性顺序、引号不限；没有就是 null", () => {
  assert.equal(parseBuildId('<head><meta charSet="utf-8"/><meta name="komo-build" content="mj7k2a-fe6bd790"/></head>'), "mj7k2a-fe6bd790");
  assert.equal(parseBuildId("<meta content='abc' name='komo-build'>"), "abc");
  assert.equal(parseBuildId('<meta name="komo-build" content="">'), null);
  assert.equal(parseBuildId('<meta name="theme-color" content="#fff">'), null);
  assert.equal(parseBuildId(""), null);
});

test("两边都是真构建号且不一样才算过期", () => {
  assert.equal(isStale("a", "b"), true);
  assert.equal(isStale("a", "a"), false);
  assert.equal(isStale("a", null), false, "取不到不算");
  assert.equal(isStale(DEV_BUILD, "b"), false, "开发模式不算");
  assert.equal(isStale("", "b"), false);
});

test("触发时机：定时 / 启动照取，前台与重连有最小间隔，已知过期不再取", () => {
  const now = 1_000_000;
  assert.equal(shouldCheck("interval", now, now - 1, false), true);
  assert.equal(shouldCheck("start", now, null, false), true);
  assert.equal(shouldCheck("visible", now, null, false), true, "从没取过就取");
  assert.equal(shouldCheck("visible", now, now - CHECK_MIN_GAP_MS + 1, false), false);
  assert.equal(shouldCheck("reconnect", now, now - CHECK_MIN_GAP_MS, false), true);
  assert.equal(shouldCheck("interval", now, null, true), false, "已经提示了就不再取");
});

test("只有「重连中 → 已连上」算重连", () => {
  assert.equal(isReconnect("reconnecting", "open"), true);
  assert.equal(isReconnect("connecting", "open"), false, "第一次连上不算");
  assert.equal(isReconnect(null, "open"), false);
  assert.equal(isReconnect("open", "reconnecting"), false);
});

test("认得各浏览器的 chunk 加载失败，别的错误不认", () => {
  assert.equal(isChunkLoadError(new TypeError("Failed to fetch dynamically imported module: https://x/assets/session-page-abc.js")), true, "Chrome");
  assert.equal(isChunkLoadError(new TypeError("Importing a module script failed.")), true, "Safari");
  assert.equal(isChunkLoadError(new TypeError("error loading dynamically imported module: https://x/a.js")), true, "Firefox");
  assert.equal(isChunkLoadError(new Error("Unable to preload CSS for /assets/a.css")), true, "vite 预加载 CSS");
  assert.equal(isChunkLoadError(Object.assign(new Error("x"), { name: "ChunkLoadError" })), true);
  assert.equal(isChunkLoadError(new Error("Network request failed")), false);
  assert.equal(isChunkLoadError(undefined), false);
});
