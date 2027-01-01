// Komo 的 service worker：收推送显示通知、点通知时回到网页，以及把网页本身留在设备上。
//
// 留网页：每一代构建一个缓存（`komo-web-<构建号>`），里面是壳和它的全部脚本样式。打开网页直接给缓存里的壳，同时到 Gateway
// 看有没有新的一代；新的一代全部下齐才启用，下次打开就是它（开着的页面由「有新版本」提示换）。接口从不经过这里。
//
// 推送负载（JSON）：{ title, body, url, tag?, question? }，url 是站内路径（/chats/<id>、/）。
// question = { matter, id, options }：Item 的提问（komo item ask）。选项做成通知按钮（浏览器只给 Notification.maxActions 个，
// 多出来的在网页里点），点一个按钮就 POST /v1/matters/{matter}/answer，等同于 komo item answer。

self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));

const WEB = "komo-web-";

/** 现在用的那一代：壳最后才写进去，有壳的才是下齐了的；后建的优先。 */
async function keptWeb() {
  const names = (await caches.keys()).filter((name) => name.startsWith(WEB));
  for (const name of names.reverse()) {
    const shell = await (await caches.open(name)).match("/");
    if (shell) return { name, shell };
  }
  return undefined;
}

let updating;
/** 和 Gateway 上的那一代对齐；返回此刻留着的是不是最新的。 */
function updateWeb() {
  updating ??= fetchWeb()
    .catch(() => false)
    .finally(() => {
      updating = undefined;
    });
  return updating;
}

async function fetchWeb() {
  const response = await fetch("/", { cache: "no-store", headers: { accept: "text/html" } });
  if (!response.ok || response.redirected) return false;
  const html = await response.text();
  const build = /<meta name="komo-build" content="([^"]+)"/.exec(html)?.[1];
  if (!build || build === "dev") return false;
  const name = WEB + build;
  const kept = await keptWeb();
  if (kept?.name === name) return true;

  const list = await (await fetch("/precache.json", { cache: "no-store" })).json();
  // 正赶上换网页：壳和清单不是同一代，下次再来
  if (list.build !== build) return false;
  await caches.delete(name);
  const cache = await caches.open(name);
  await Promise.all(
    list.files.map(async (file) => {
      const asset = (await caches.match(file)) ?? (await fetch(file));
      if (!asset.ok) throw new Error(`${file}: ${asset.status}`);
      await cache.put(file, asset);
    }),
  );
  const headers = new Headers(response.headers);
  headers.delete("content-encoding");
  headers.delete("content-length");
  await cache.put("/", new Response(html, { headers }));
  // 上一代留着：开着的旧页面还要从里面取懒加载的脚本
  for (const old of await caches.keys()) {
    if (old.startsWith(WEB) && old !== name && old !== kept?.name) await caches.delete(old);
  }
  return true;
}

/** 由网页自己处理的地址；接口、登录、Cloudflare 的路径和带扩展名的文件不是。 */
const isPage = (path) => !/^\/(v1|auth|healthz|cdn-cgi|\.well-known)(\/|$)/.test(path) && !/\.[^/]+$/.test(path);

self.addEventListener("fetch", (event) => {
  const { request } = event;
  const url = new URL(request.url);
  if (request.method !== "GET" || url.origin !== self.location.origin) return;
  if (request.mode === "navigate" && isPage(url.pathname)) {
    event.respondWith(keptWeb().then((kept) => kept?.shell ?? fetch(request), () => fetch(request)));
    event.waitUntil(updateWeb());
  } else if (url.pathname.startsWith("/assets/")) {
    event.respondWith(caches.match(url.pathname).then((kept) => kept ?? fetch(request), () => fetch(request)));
  }
});

// 网页要换到最新的一代：下齐了回 true
self.addEventListener("message", (event) => {
  if (event.data?.type !== "komo:update") return;
  event.waitUntil(updateWeb().then((latest) => event.ports[0]?.postMessage(latest)));
});

self.addEventListener("push", (event) => {
  let payload = {};
  try {
    payload = event.data ? event.data.json() : {};
  } catch {
    payload = { body: event.data ? event.data.text() : "" };
  }
  const title = payload.title || "Komo";
  const options = {
    body: payload.body || "",
    icon: "/icon-1024.png",
    data: { url: typeof payload.url === "string" && payload.url.startsWith("/") ? payload.url : "/" },
  };
  const question = payload.question;
  if (question && typeof question.matter === "string" && typeof question.id === "string" && Array.isArray(question.options)) {
    options.data.question = { matter: question.matter, id: question.id, options: question.options };
    // 按钮的 action 是选项的序号；标题放不下的长选项截掉，点的时候按序号取原文。
    options.actions = question.options.slice(0, Notification.maxActions || 0).map((option, index) => ({ action: String(index), title: String(option).slice(0, 40) }));
  }
  // 同一个 tag 的通知互相替换（例如同一段对话的多次提醒只留最新一条）
  if (payload.tag) options.tag = payload.tag;
  event.waitUntil(self.registration.showNotification(title, options));
});

// 点通知上的选项按钮：直接答复。同源 cookie 自动带（鉴权同网页）；固定的请求键让重复点击只算一次。
// 成功就换成一条确认通知，失败（没登录、问题已经被答过……）退回开网页，在那里看原因。
async function answerFromNotification(question, index, tag) {
  const option = question.options[index];
  if (typeof option !== "string") return false;
  try {
    const response = await fetch(`/v1/matters/${encodeURIComponent(question.matter)}/answer`, {
      method: "POST",
      credentials: "same-origin",
      headers: { accept: "application/json", "content-type": "application/json" },
      body: JSON.stringify({ question: question.id, answer: option, request_key: `push:answer:${question.matter}:${question.id}` }),
    });
    if (!response.ok) return false;
    await self.registration.showNotification("Komo", { body: `已答复：${option}`, icon: "/icon-1024.png", tag: tag || undefined });
    return true;
  } catch {
    return false;
  }
}

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const data = event.notification.data || {};
  if (event.action && data.question) {
    const answering = answerFromNotification(data.question, Number(event.action), event.notification.tag);
    event.waitUntil(
      answering.then((done) => {
        if (done) return undefined;
        return openTarget(data.url);
      }),
    );
    return;
  }
  event.waitUntil(openTarget(data.url));
});

function openTarget(path) {
  const target = new URL(path || "/", self.location.origin).href;
  return (
    (async () => {
      const windows = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
      for (const client of windows) {
        if (new URL(client.url).origin !== self.location.origin) continue;
        // 已开的窗口：聚焦后让网页自己用路由跳（不整页刷新）；聚焦失败就退回开新窗口
        try {
          await client.focus();
          client.postMessage({ type: "komo:navigate", url: new URL(target).pathname + new URL(target).search });
          return;
        } catch {
          break;
        }
      }
      await self.clients.openWindow(target);
    })()
  );
}
