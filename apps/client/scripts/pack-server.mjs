// 把画首屏的服务端包放进静态目录的 `.server/`：跟着网页一起安装、一起换代、一起回滚。点开头的路径 Gateway 不对外给。
import { spawnSync } from "node:child_process";
import { cpSync, rmSync } from "node:fs";
import { fileURLToPath } from "node:url";

const at = (path) => fileURLToPath(new URL(`../${path}`, import.meta.url));
rmSync(at("dist/client/.server"), { recursive: true, force: true });
cpSync(at("dist/server"), at("dist/client/.server"), { recursive: true });
cpSync(at("ssr/render.js"), at("dist/client/.server/render.js"));

// 真画一页：对话页里混进只有浏览器才有的东西时，在这里就失败，不等上线后悄悄退回静态网页。
const session = "01a00000-0000-7000-8000-000000000002";
const bot = { id: "01a00000-0000-7000-8000-000000000001", name: "Komo", session, default: true, pinned: true, model: "main", status: "idle", running: false, asks: 0, needs_you: 0, last_message: "", last_message_at: "2027-01-01T00:00:00Z", sandbox: "full" };
const screen = { me: { authenticated: true, oidc_configured: false, providers: [] }, bots: { bots: [bot], waiting_count: 0 }, events: { session, events: [], more: false, next: 0, older: false } };
const { stdout, stderr } = spawnSync(process.execPath, [at("dist/client/.server/render.js")], {
  input: JSON.stringify({ id: 1, path: `/bots/${bot.id}`, screen, languages: "zh-CN", agent: "iPhone Mobile" }) + "\n",
  encoding: "utf8",
  env: { ...process.env, NODE_ENV: "production" },
});
if (!JSON.parse(stdout.split("\n")[0] || "{}").html) {
  console.error(stdout, stderr);
  throw new Error("服务端画不出首屏");
}
console.log("首屏能在服务端画出来");
