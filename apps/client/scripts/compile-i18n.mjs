// 编译文案表（messages/*.json → src/paraglide）。插件读不出来时 paraglide 只打一行警告、照样成功退出，
// 编出来的网页没有一个字，所以编完再对一遍：基准语言里的每条文案都得在。
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { compile } from "@inlang/paraglide-js";

const path = (rel) => fileURLToPath(new URL(`../${rel}`, import.meta.url));
await compile({ project: path("project.inlang"), outdir: path("src/paraglide") });

const { m } = await import("../src/paraglide/messages.js");
const keys = Object.keys(JSON.parse(readFileSync(path("messages/zh-CN.json"), "utf8"))).filter((key) => key !== "$schema");
const missing = keys.filter((key) => typeof m[key] !== "function");
if (!keys.length || missing.length) {
  console.error(`文案没编出来：${keys.length} 条里缺 ${missing.length} 条（${missing.slice(0, 5).join("、")}…）。看看 project.inlang/settings.json 里的插件能不能加载。`);
  process.exit(1);
}
console.log(`文案编好了：${keys.length} 条`);
