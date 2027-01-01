// 用 Bun 画首屏。Gateway 拉起它（`crates/komo-gateway/src/render.rs`）：标准输入一行一个请求，标准输出一行一个结果，
// 标准输入关了就退出。它不联网、不碰登录，要画的数据都在请求里。
import { createInterface } from "node:readline";

const answer = (line) => process.stdout.write(JSON.stringify(line) + "\n");
// 标准输出只走协议
console.log = console.info = console.debug = console.error;

const { default: server } = await import("./server.js");

/** 和 `i18n.tsx` 的 `systemLocale` 同一条规则。 */
const localeOf = (languages) => (languages.trim().toLowerCase().startsWith("zh") ? "zh-CN" : "en");

async function render({ path, screen, languages, agent }) {
  globalThis.__komoBoot = { screen, path, locale: localeOf(languages), phone: /Mobile|Android|iPhone/.test(agent) };
  try {
    const response = await server.fetch(new Request(`http://komo.invalid${path}`, { headers: { accept: "text/html" } }));
    if (response.status !== 200) throw new Error(`status ${response.status}`);
    const html = await response.text();
    // React 画到一半出错会留一个等浏览器补的空壳：不如给静态的
    if (!html.includes('id="composer-input"')) throw new Error("no conversation in the page");
    return html;
  } finally {
    globalThis.__komoBoot = undefined;
  }
}

// 一次画一页：`__komoBoot` 是全局的
for await (const line of createInterface({ input: process.stdin })) {
  const { id, ...page } = JSON.parse(line);
  try {
    answer({ id, html: await render(page) });
  } catch (error) {
    answer({ id, error: String(error?.stack ?? error) });
  }
}
