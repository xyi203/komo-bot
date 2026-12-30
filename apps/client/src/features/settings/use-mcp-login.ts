import { startMcpOauth, useMcp } from "@komo/api";
import type { McpServerView } from "@komo/protocol";
import { useEffect, useState } from "react";

// 授权会话在 Gateway 里最多挂 10 分钟（LOGIN_TTL），网页的轮询也到此为止
const LOGIN_WATCH_MS = 10 * 60_000;

/** MCP 服务器的登录（设置 › 连接与对话里的连接卡片共用）。 */
export function useMcpLogin() {
  // 点了「登录」的服务器与点时的状态：授权在别的窗口里完成，回调落到 Gateway 后状态才变，所以先一直 2 秒取一次
  const [login, setLogin] = useState<{ name: string; from: McpServerView["state"] } | null>(null);
  const [link, setLink] = useState<{ name: string; url: string } | null>(null);
  const mcp = useMcp({ poll: login !== null });
  const watched = login ? mcp.data?.servers.find((s) => s.name === login.name) : undefined;
  // 刚打开的应用先是连接中、再变成要登录，这两步都还在等人授权
  const settled = watched && watched.state !== login?.from && watched.state !== "connecting" && watched.state !== "needs_auth";
  const done = login !== null && !!mcp.data && (!watched || settled);
  useEffect(() => {
    if (!login) return;
    if (done) {
      setLogin(null);
      setLink(null);
      return;
    }
    const timer = setTimeout(() => setLogin(null), LOGIN_WATCH_MS);
    return () => clearTimeout(timer);
  }, [login, done]);
  const start = async (name: string, from: McpServerView["state"]) => {
    setLink(null);
    const { authorization_url } = await startMcpOauth(name);
    // 新标签打开。被拦了就把地址摆出来让人自己点（带 noopener 的话打开了也返回 null，分不出来）
    const tab = window.open(authorization_url, "_blank");
    if (tab) tab.opener = null;
    else setLink({ name, url: authorization_url });
    setLogin({ name, from });
  };
  return { mcp, waiting: login?.name, link, start };
}
