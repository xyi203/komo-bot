import { useBotGreeting } from "@komo/api";
import type { BotRow } from "@komo/protocol";
import { BotAvatar } from "@/features/bots/bot-avatar";
import { fillDraft } from "@/features/composer/draft";
import { m } from "@/paraglide/messages.js";

/**
 * 空对话的 hero（docs/redesign-product.md §4.2、§4.4）：bot 头像，一句按 SOUL.md 生成的开场，下面 2–3 条起手。
 * 开场白由 Gateway 不带工具问一次模型、缓存到 SOUL.md 变化为止；拿不到（没写 SOUL、出错、老 Gateway）就退回「有什么要我做的？」。
 * 点起手只把那句话换进输入框，不发送。
 */
export function SessionHero({ bot, session }: { bot?: BotRow; session: string }) {
  const greeting = useBotGreeting(bot?.id).data;
  const line = greeting?.line.trim() || m.hero_ask();
  const generated = greeting?.starters.filter((s) => s.trim()) ?? [];
  const starters = generated.length ? generated : [m.hero_plan(), m.hero_review(), m.hero_summary()];
  const pick = (text: string) => {
    fillDraft(session, text);
    const input = document.getElementById("composer-input");
    if (input instanceof HTMLTextAreaElement) {
      input.focus();
      input.setSelectionRange(text.length, text.length);
    }
  };
  return (
    <div className="flex flex-col items-center gap-4">
      {bot && <BotAvatar bot={bot} size="lg" />}
      <h2 className="m-0 max-w-[32em] text-center text-[24px] leading-8 font-medium tracking-[-0.01em] text-balance text-text max-[600px]:text-[20px] max-[600px]:leading-7">{line}</h2>
      {starters.length > 0 && (
        <ul aria-label={m.hero_starters()} className="m-0 flex max-w-[36em] list-none flex-wrap justify-center gap-2 p-0">
          {starters.map((starter) => (
            <li key={starter}>
              <button
                type="button"
                onClick={() => pick(starter)}
                className="cursor-pointer rounded-full narrow:min-h-11 bg-surface px-3.5 py-1.5 text-label leading-5 text-muted shadow-[0_0_0_1px_var(--color-border)] transition-colors hover:bg-hover hover:text-text"
              >
                {starter}
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
