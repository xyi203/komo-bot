import { useBots } from "@komo/api";
import { Link } from "@tanstack/react-router";
import { errorText } from "@/lib/errors";
import { m } from "@/paraglide/messages.js";
import { SessionPage } from "@/features/session/session-page";

/**
 * `/bots/$id`（docs/lean.md §9.7）：这个 bot 的主会话（Home Chat），右栏是 bot 面板（默认收起）。主对话是它的默认对话；
 * 侧栏里可以给它新建支线对话（docs/redesign-product.md §4.1，`/sessions/$id`），worker 等别的会话也从侧栏或活动面板点进去。
 */
export function BotPage({ id }: { id: string }) {
  const bots = useBots();
  const bot = bots.data?.bots.find((candidate) => candidate.id === id);
  if (bot) return <SessionPage sessionId={bot.session} bot={bot} />;
  return (
    <div className="grid h-full place-items-center px-6 text-center text-read text-faint">
      {bots.isError ? (
        m.bots_error({ message: errorText(bots.error) })
      ) : bots.data ? (
        <p>
          {m.bots_not_found({ name: id })}{" "}
          <Link to="/" className="font-medium text-text underline underline-offset-3">
            {m.bots_back_default()}
          </Link>
        </p>
      ) : (
        m.sessions_loading()
      )}
    </div>
  );
}
