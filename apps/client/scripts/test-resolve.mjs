// 让 `node --test` 认得源码里的两种写法：`@/…` 别名，和不带扩展名的相对路径（打包时由 Vite 解析）。
import { existsSync } from "node:fs";
import { registerHooks } from "node:module";
import { fileURLToPath } from "node:url";

const src = new URL("../src/", import.meta.url);

registerHooks({
  resolve(specifier, context, next) {
    const local = specifier.startsWith("@/") ? new URL(specifier.slice(2), src) : /^\.\.?\//.test(specifier) && context.parentURL?.startsWith(src.href) ? new URL(specifier, context.parentURL) : null;
    if (!local) return next(specifier, context);
    const ts = `${local.href}.ts`;
    return next(!existsSync(fileURLToPath(local)) && existsSync(fileURLToPath(ts)) ? ts : local.href, context);
  },
});
