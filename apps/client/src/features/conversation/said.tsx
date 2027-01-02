import { botMailOf } from "@/features/bots/mail";
import { BotMailCard } from "./bot-mail-card";
import { answeredQuestion, cardAnswer, wakeHeaderOf } from "./events";
import { ReceiptLine } from "./receipt-line";
import { UserBubble } from "./user-bubble";

/**
 * 进到对话里的一段输入（一轮的开头、单独的一句、在跑时插进来的）怎么画：点掉的卡片留一行小字，对提问的答复带上问题，别的 bot 来的信是卡片，
 * 用户说的是气泡。唤醒、定时、后台任务交回这类给模型看的提示不画，要看去执行记录。
 */
export function Said({ text, at, event, run, className }: { text: string; at?: string; event: string; run?: string; className?: string }) {
  const card = cardAnswer(text);
  if (card) return <ReceiptLine text={`${card.answer} · ${card.title}`} declined={card.declined} />;
  const answer = answeredQuestion(text);
  if (answer) {
    return (
      <div className="bot-width mt-4 ml-auto w-fit rounded-[22px] user-bubble px-4 py-2.5 [overflow-wrap:anywhere]">
        <p className="text-label whitespace-pre-wrap opacity-75">{answer.question}</p>
        <p className="mt-0.5 text-read leading-6 whitespace-pre-wrap">{answer.answer}</p>
      </div>
    );
  }
  const mail = botMailOf(text);
  if (mail) return <BotMailCard mail={mail} className="mt-4 mb-2" />;
  if (wakeHeaderOf(text)) return null;
  return (
    <div className={className}>
      <UserBubble text={text} at={at} event={event} run={run} />
    </div>
  );
}
