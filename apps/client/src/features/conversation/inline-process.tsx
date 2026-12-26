import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotBubble } from "./bubble";
import type { Turn } from "./model";
import { segments } from "./process";
import { Said } from "./said";

/**
 * 一轮中间说的话：bot 边做边说的几句，和用户在跑时插进来的话，按时间顺序排在回复上面。
 * 思考、工具调用、召回不进对话（Grok Bot 的做法），要看去执行记录（`features/process/`）。
 */
export function InlineProcess({ turn }: { turn: Turn }) {
  return segments(turn.process).map((part) =>
    part.kind === "text" ? (
      <BotBubble key={part.id} text={part.text} className="process-in mt-3" />
    ) : part.kind === "steer" ? (
      <Said key={part.id} text={part.text} at={part.at} className="process-in mt-4" />
    ) : null,
  );
}

/** 一轮在跑时末尾的 Komo 轨道：logo 的大中小三个圆有远近地一起绕中心转（`styles.css` 的 `.live-orbit`）；
 *  回复还没流出来时旁边写「正在处理」。
 *  每个圆外面那层 `<i>` 管左右与前后遮挡，里面的 `<span>` 管远近，两层动画才能各走各的节奏。 */
export function LiveMark({ working = true }: { working?: boolean }) {
  return (
    <div role="status" className="mt-3 flex min-h-7 items-center gap-2.5 text-label text-muted">
      <span aria-hidden="true" className="live-orbit block shrink-0">
        <i>
          <span />
        </i>
        <i>
          <span />
        </i>
        <i>
          <span />
        </i>
      </span>
      <span className={cn(working ? "text-shimmer" : "sr-only")}>{m.live_working()}</span>
    </div>
  );
}
