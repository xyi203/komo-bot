import { useBotActivity } from "@komo/api";
import type { BotRow, ItemAsk } from "@komo/protocol";
import { Link } from "@tanstack/react-router";
import { IssueCard } from "@/features/activity/issue-actions";
import { ConfirmCard } from "@/features/cards/confirm-card";
import { ConnectCard } from "@/features/cards/connect-card";
import { MailCard } from "@/features/cards/mail-card";
import { AskCard } from "@/features/items/ask-card";
import { workerTitle, workerToneText } from "@/features/sessions/worker";
import { m } from "@/paraglide/messages.js";

/**
 * 主对话末尾的待处理卡片（docs/redesign-product.md §4.3）。没有收件箱，要你处理的都在这里：bot（和它派出去的任务）问你的问题就地答复，
 * 等你点的卡片（确认、邮件、连接应用）就地点，停住的运行就地定。问题和卡片是任务里出的才标是哪件事，点进那个任务。`typed` 是输入框正在答的那一条，它的卡片不再另给填写行。
 * 都没有就什么也不画；答完之后接口不再返回，卡片自己消失。
 */
export function PendingCards({ bot, typed }: { bot: BotRow; typed?: ItemAsk }) {
  const activity = useBotActivity(bot.id).data;
  const asks = activity?.asks ?? [];
  const cards = activity?.cards ?? [];
  const interventions = activity?.interventions ?? [];
  if (!asks.length && !cards.length && !interventions.length) return null;
  const source = (from: string | undefined, title: string | undefined) =>
    from &&
    from !== bot.session && (
      <p className={`mt-0 mb-2 truncate text-small ${workerToneText("waiting")}`}>
        <Link to="/sessions/$sessionId" params={{ sessionId: from }} className="text-inherit no-underline hover:underline hover:underline-offset-3">
          {title ? m.chat_pending_ask({ title }) : m.bot_panel_needs_you()}
        </Link>
      </p>
    );
  const taskTitle = (session: string) => {
    const task = activity?.workers.find((worker) => worker.session === session);
    return task && workerTitle(task.title, task.handle);
  };
  return (
    <section aria-label={m.bot_panel_needs_you()} className="bot-width mt-6 flex flex-col gap-4">
      {asks.map((ask) => (
        <div key={`${ask.matter}:${ask.question.id}`}>
          {source(ask.question.session, ask.title)}
          <AskCard matter={ask.matter} question={ask.question} typed={typed?.matter === ask.matter && typed.question.id === ask.question.id} />
        </div>
      ))}
      {cards.map(({ id, session, content }) => (
        <div key={id}>
          {source(session, taskTitle(session))}
          {content.kind === "confirm" ? <ConfirmCard id={id} card={content} /> : content.kind === "mail" ? <MailCard id={id} card={content} /> : <ConnectCard id={id} card={content} />}
        </div>
      ))}
      {interventions.map((item) => (
        <IssueCard key={item.handle} item={item} here={item.session === bot.session} />
      ))}
    </section>
  );
}
