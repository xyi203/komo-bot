import { useBots } from "@komo/api";
import { Link } from "@tanstack/react-router";
import { errorText } from "@/lib/errors";
import { m } from "@/paraglide/messages.js";
import { SessionPage } from "@/features/session/session-page";
import { ActivityPanel } from "./activity-panel";

/**
 * `/bots/$id`（docs/lean.md §9.7）：这个 bot 的主会话（Home Chat），右栏是活动面板。一个 bot 只有这一个会话，没有 chat 列表，
 * 也没有"新建 chat"；worker 等别的会话从活动面板点进去（`/sessions/$id`）。
 */
export function BotPage({ id }: { id: string }) {
  const bots = useBots();
  const bot = bots.data?.bots.find((candidate) => candidate.id === id);
  if (bot) return <SessionPage sessionId={bot.session} bot={bot} activity={(close) => <ActivityPanel bot={bot} onClose={close} />} />;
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
