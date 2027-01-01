import { paraglideVitePlugin } from "@inlang/paraglide-js";
import tailwindcss from "@tailwindcss/vite";
import { tanstackStart } from "@tanstack/react-start/plugin/vite";
import viteReact from "@vitejs/plugin-react";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { defineConfig, type Plugin } from "vite";
import { komoGatewayProxy } from "./vite-gateway-proxy.ts";

/**
 * 构建号：每次 `vite build` 一个（时间戳 + git 短提交号），编进包里（`__KOMO_BUILD__`）也写进壳的 meta，
 * 运行时拿来和服务器上那一代比（`features/update/`）；`vite dev` 是 "dev"，不检查。
 */
function buildId(command: string): string {
  if (command !== "build") return "dev";
  // 一次 `vite build` 里配置会被加载不止一次（客户端包一次、预渲染壳的服务端包一次），各算各的时间戳就对不上，
  // 壳里的 meta 和包里的号永远不一样、每个页面都提示刷新。第一次算好存进环境变量，之后（含子进程）都用它。
  if (process.env.KOMO_BUILD_ID) return process.env.KOMO_BUILD_ID;
  let sha = "";
  try {
    sha = execFileSync("git", ["rev-parse", "--short", "HEAD"], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim();
  } catch {
    // 不在 git 检出里（打包好的源码）：只用时间戳
  }
  return (process.env.KOMO_BUILD_ID = [Date.now().toString(36), sha].filter(Boolean).join("-"));
}

/**
 * 存在设备上的那几样数据（`packages/api/src/device-store.ts`）的形状：它们的协议类型连同引用到的，加上存取的代码，算一个哈希。
 * 部署了新网页而形状没变，上次存下的对话照样能先画出来。
 */
function keptShape(): string {
  const packages = new URL("../../packages/", import.meta.url);
  const hash = createHash("sha256");
  const seen = new Set<string>();
  const add = (type: string) => {
    if (seen.has(type)) return;
    seen.add(type);
    const source = readFileSync(new URL(`protocol/src/generated/${type}.ts`, packages), "utf8");
    hash.update(source);
    for (const [, next] of source.matchAll(/from "\.\/(\w+)"/g)) add(next);
  };
  for (const type of ["AuthMeResponse", "BotListResponse", "WireEvent"]) add(type);
  for (const file of ["device-store.ts", "event-window.ts"]) hash.update(readFileSync(new URL(`api/src/${file}`, packages)));
  return hash.digest("hex").slice(0, 12);
}

/** `precache.json`：这一代网页的全部脚本和样式，service worker 照着留在设备上（`public/sw.js`）。 */
function precacheList(build: string): Plugin {
  return {
    name: "komo-precache-list",
    applyToEnvironment: (environment) => environment.name === "client",
    generateBundle(_, bundle) {
      const files = Object.keys(bundle).filter((file) => /\.(js|css)$/.test(file)).map((file) => `/${file}`);
      this.emitFile({ type: "asset", fileName: "precache.json", source: JSON.stringify({ build, files }) });
    },
  };
}

export default defineConfig(({ command }) => ({
  define: { __KOMO_BUILD__: JSON.stringify(buildId(command)), __KOMO_SHAPE__: JSON.stringify(keptShape()) },
  resolve: {
    alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) },
  },
  // 画首屏的服务端包装到哪就在哪跑，旁边没有 node_modules：依赖全打进去（`ssr/render.js`）
  environments: { ssr: { resolve: { noExternal: command === "build" ? true : undefined } } },
  // 构建时 TanStack 预渲染会起 `vite preview`（host 默认 localhost）再用 fetch 连它；
  // localhost 解析成 ::1 和 127.0.0.1 两个地址时两边可能各挑一个，导致 ECONNREFUSED。钉死 IPv4 回环。
  preview: { host: "127.0.0.1" },
  plugins: [
    komoGatewayProxy(),
    precacheList(buildId(command)),
    paraglideVitePlugin({
      project: "./project.inlang",
      outdir: "./src/paraglide",
      // 偏好存 localStorage；没选过跟系统语言（`custom-system`，见 src/lib/i18n.ts），再退到基准语言。
      strategy: ["localStorage", "custom-system", "baseLocale"],
    }),
    // SPA 模式：构建时只预渲染一个壳（`_shell.html`），静态文件自己就能用；服务端包另外拿来画首屏（`ssr/render.js`），没有它也照常。
    tanstackStart({ spa: { enabled: true } }),
    tailwindcss(),
    viteReact(),
  ],
}));
