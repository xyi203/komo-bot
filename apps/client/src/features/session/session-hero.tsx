import type { IconName } from "@/components/icon";
import { Icon } from "@/components/icon";
import { m } from "@/paraglide/messages.js";

/** 空会话 hero 的标题：主对话问今天做什么，支线对话说明这是新的一段。下面一行沿用原来空对话的提示。 */
export function SessionHeroTitle({ isHome }: { isHome: boolean }) {
  return (
    <>
      <h2 className="text-[28px] leading-9 font-medium tracking-[-0.01em] text-text max-[600px]:text-[24px] max-[600px]:leading-8">
        {isHome ? m.hero_title_home() : m.hero_title()}
      </h2>
      <p className="mt-2 text-read text-muted">{isHome ? m.thread_empty_hint_home() : m.thread_empty_hint()}</p>
    </>
  );
}

const picks: { icon: IconName; label: () => string; text: () => string }[] = [
  { icon: "globe", label: m.hero_pick_link, text: m.hero_pick_link_text },
  { icon: "file", label: m.hero_pick_clip, text: m.hero_pick_clip_text },
  { icon: "inbox", label: m.hero_pick_waiting, text: m.hero_pick_waiting_text },
  { icon: "clock", label: m.hero_pick_remind, text: m.hero_pick_remind_text },
];

/** 输入框下面的一排常用操作（胶囊）：点一下只把开头的话填进输入框，等主人补完再发，不自动发送。 */
export function SessionHeroPicks({ onPick }: { onPick: (text: string) => void }) {
  return (
    <ul aria-label={m.hero_suggestions()} className="mx-auto mt-4 flex max-w-180 flex-wrap justify-center gap-2 px-8 max-[600px]:px-4">
      {picks.map((pick) => (
        <li key={pick.icon}>
          <button
            type="button"
            onClick={() => onPick(pick.text())}
            className="flex h-9 cursor-pointer items-center gap-2 rounded-full border border-border bg-surface px-3.5 text-label text-muted transition-colors hover:bg-hover-on-white hover:text-text"
          >
            <Icon name={pick.icon} className="size-4 shrink-0" />
            {pick.label()}
          </button>
        </li>
      ))}
    </ul>
  );
}
