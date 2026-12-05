// Komo 的 service worker：只做两件事——收推送显示通知，点通知时回到网页。
// 刻意不做离线缓存、不拦截 fetch：网页壳每次都向 Gateway 问最新的，不会被旧版本缓住。
// 负载（JSON）：{ title, body, url, tag?, question? }，url 是站内路径（/chats/<id>、/）。
// question = { matter, id, options }：Item 的提问（komo item ask）。选项做成通知按钮（浏览器只给 Notification.maxActions 个，
// 多出来的在网页里点），点一个按钮就 POST /v1/matters/{matter}/answer，等同于 komo item answer。

self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));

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
