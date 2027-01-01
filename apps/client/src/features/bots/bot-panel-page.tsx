import { useBot } from "@komo/api";
import type { BotDetail } from "@komo/protocol";
import type { ReactNode } from "react";
import { Icon, type IconName } from "@/components/icon";
import { BlockError, SkeletonRows } from "@/components/page";
import { IconButton } from "@/components/ui/icon-button";
import { roundButton } from "@/features/process/panel-shell";
import { errorText } from "@/lib/errors";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

/** 资料页往里点的各页（第二、三层），名字对应 `bot-panel.tsx` 里的一个分支。 */
export type PanelPlace =
  | { at: "edit" | "avatar" | "automations" | "library" | "skills" | "apps" | "trouble" | "runs" | "mail" }
  | { at: "automation"; id: string }
  | { at: "app"; name: string };

/** 资料页各层共用的顶栏：左边关闭或返回，中间标题，右边一个动作。 */
export function PanelHeader({ title, left, right }: { title?: string; left: ReactNode; right?: ReactNode }) {
  return (
    <header className="grid h-16 shrink-0 grid-cols-[minmax(max-content,1fr)_minmax(0,auto)_minmax(max-content,1fr)] items-center gap-2 px-3 narrow:h-auto narrow:px-4 narrow:pt-[max(0px,calc(0.75rem-env(safe-area-inset-top)))] narrow:pb-3">
      <span className="flex">{left}</span>
      <h2 className="m-0 truncate text-section-title font-semibold">{title}</h2>
      <span className="flex justify-end">{right}</span>
    </header>
  );
}

export const panelBody = "min-h-0 flex-1 overflow-y-auto overscroll-contain px-4 pb-[max(2rem,var(--safe-bottom))]";

/** 往里的一页：左上角返回上一层。 */
export function PanelPage({ title, onBack, action, children }: { title: string; onBack: () => void; action?: ReactNode; children: ReactNode }) {
  return (
    <>
      <PanelHeader title={title} left={<IconButton name="left" label={m.bot_panel_back()} onClick={onBack} className={roundButton} />} right={action} />
      <div className={cn(panelBody, "pt-2")}>{children}</div>
    </>
  );
}

/** 取到这个 bot 的定义再画。 */
export function WithDetail({ id, children }: { id: string; children: (detail: BotDetail) => ReactNode }) {
  const bot = useBot(id);
  if (bot.data) return children(bot.data);
  if (bot.isError) return <BlockError message={m.bots_error({ message: errorText(bot.error) })} onRetry={() => void bot.refetch()} />;
  return <SkeletonRows count={3} />;
}

/** 点进下一层的一行：图标、名字，右边写现在的状态和一个箭头。放在 `Group` 里。 */
export function PlaceRow({ icon, title, desc, value, onClick }: { icon?: IconName; title: ReactNode; desc?: ReactNode; value?: ReactNode; onClick: () => void }) {
  return (
    <button type="button" onClick={onClick} className="flex min-h-14 w-full min-w-0 cursor-pointer items-center gap-3 border-b border-rule py-2.5 text-left last:border-b-0">
      {icon && <Icon name={icon} className="size-4.5 text-muted" />}
      <span className="min-w-0 flex-1">
        <span className="block truncate text-read leading-5.5">{title}</span>
        {desc && <span className="block truncate text-small text-muted">{desc}</span>}
      </span>
      {value && <span className="shrink-0 text-label text-muted tabular-nums">{value}</span>}
      <Icon name="right" className="size-4 text-faint" />
    </button>
  );
}
