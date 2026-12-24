import { useBotActivity, useSuggestions } from "@komo/api";
import { SuggestionCard } from "@/features/bots/suggestion-card";
import { uncarriedPending } from "@/features/conversation/suggestion-cards";
import { AskCard } from "@/features/items/ask-card";
import { workerToneText } from "@/features/sessions/worker";
import { m } from "@/paraglide/messages.js";

/**
 * 主对话末尾的待处理卡片（docs/redesign-product.md §4.3）：bot 在事项里问你的问题（就地答复），主动看看、整理记忆留下的建议（采纳 / 不用了；标题不指名是谁提的）。
 * 建议只列已加载的消息里没有建议卡承载的（`carried`，见 suggestion-cards.ts）：有卡片的就在卡片原地处理，同一条不画两遍。
 * 都没有就什么也不画；答完、采纳或不用了之后接口不再返回，卡片自己消失。
 */
export function PendingCards({ bot, carried }: { bot: string; carried: ReadonlySet<string> }) {
  const asks = useBotActivity(bot).data?.asks ?? [];
  const suggestions = uncarriedPending(useSuggestions(bot).data?.suggestions ?? [], carried);
  if (asks.length === 0 && suggestions.length === 0) return null;
  return (
    <section aria-label={m.bot_panel_needs_you()} className="mt-6 flex flex-col gap-4">
      {asks.map((ask) => (
        <div key={`${ask.matter}:${ask.question.id}`}>
          <p className={`mt-0 mb-1 truncate text-small ${workerToneText("waiting")}`}>{m.chat_pending_ask({ title: ask.title })}</p>
          <AskCard matter={ask.matter} question={ask.question} />
        </div>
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
