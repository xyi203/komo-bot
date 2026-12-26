import { useBots } from "@komo/api";
import { Navigate, createFileRoute } from "@tanstack/react-router";
import { errorText } from "@/lib/errors";
import { useNarrow } from "@/lib/hooks";
import { m } from "@/paraglide/messages.js";

// 根路径跳到默认 bot（配置里的 `default_agent`）的主会话；窄屏上是首页（铺满的侧栏，看得到收件箱有几件）。
export const Route = createFileRoute("/_app/")({ component: Home });

function Home() {
  const bots = useBots();
  const narrow = useNarrow();
  if (narrow) return <Navigate to="/bots" replace />;
  const fallback = bots.data?.bots.find((bot) => bot.default) ?? bots.data?.bots[0];
  if (fallback) return <Navigate to="/bots/$id" params={{ id: fallback.id }} replace />;
  return (
    <div className="grid h-full place-items-center px-6 text-read text-faint">
      {bots.isError ? m.bots_error({ message: errorText(bots.error) }) : m.sessions_loading()}
    </div>
  );
}
