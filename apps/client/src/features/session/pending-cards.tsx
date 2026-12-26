import { useBotActivity, useSuggestions } from "@komo/api";
import type { BotRow } from "@komo/protocol";
import { Link } from "@tanstack/react-router";
import { IssueCard } from "@/features/activity/issue-actions";
import { SuggestionCard } from "@/features/bots/suggestion-card";
import { uncarriedPending } from "@/features/conversation/suggestion-cards";
import { AskCard } from "@/features/items/ask-card";
import { workerToneText } from "@/features/sessions/worker";
import { m } from "@/paraglide/messages.js";

/**
 * 主对话末尾的待处理卡片（docs/redesign-product.md §4.3）。没有收件箱，要你处理的都在这里：bot（和它派出去的任务）问你的问题就地答复，
 * 停住的运行就地定，主动看看、整理记忆留下的建议采纳 / 不用了（标题不指名是谁提的）。问题是任务里问的，标题点进那个任务。
 * 建议只列已加载的消息里没有建议卡承载的（`carried`，见 suggestion-cards.ts）：有卡片的就在卡片原地处理，同一条不画两遍。
 * 都没有就什么也不画；答完、采纳或不用了之后接口不再返回，卡片自己消失。
 */
export function PendingCards({ bot, carried }: { bot: BotRow; carried: ReadonlySet<string> }) {
  const activity = useBotActivity(bot.id).data;
  const asks = activity?.asks ?? [];
  const interventions = activity?.interventions ?? [];
  const suggestions = uncarriedPending(useSuggestions(bot.id).data?.suggestions ?? [], carried);
  if (!asks.length && !interventions.length && !suggestions.length) return null;
  return (
    <section aria-label={m.bot_panel_needs_you()} className="bot-width mt-6 flex flex-col gap-4">
      {asks.map((ask) => {
        const label = m.chat_pending_ask({ title: ask.title });
        const from = ask.question.session;
        return (
          <div key={`${ask.matter}:${ask.question.id}`}>
            <p className={`mt-0 mb-2 truncate text-small ${workerToneText("waiting")}`}>
              {from && from !== bot.session ? (
                <Link to="/sessions/$sessionId" params={{ sessionId: from }} className="text-inherit no-underline hover:underline hover:underline-offset-3">
                  {label}
                </Link>
              ) : (
                label
              )}
            </p>
            <AskCard matter={ask.matter} question={ask.question} />
          </div>
        );
      })}
      {interventions.map((item) => (
        <IssueCard key={item.handle} item={item} here={item.session === bot.session} />
      ))}
      {suggestions.length > 0 && (
        <div>
          <p className="mt-0 mb-2 text-small text-muted">{m.chat_pending_suggestion()}</p>
          <div className="flex flex-col gap-2.5">
            {suggestions.map((suggestion) => (
              <SuggestionCard key={suggestion.id} suggestion={suggestion} />
            ))}
          </div>
        </div>
      )}
    </section>
  );
}
