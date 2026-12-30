import type { ReplyFrom } from "@komo/protocol";
import { formatStamp } from "@/lib/format";
import { m } from "@/paraglide/messages.js";

/** 定时结果正文上面的一行来源：「主动看看 · 09:00」「定时：开热水器 · 18:00」；那次运行的过程在 bot 设置的「排查问题」里。 */
export function ReplySource({ from }: { from: ReplyFrom }) {
  const name = from.builtin ? from.name : m.bg_source_routine({ name: from.name });
  return (
    <p className="m-0 mt-4 flex flex-wrap items-baseline gap-x-2 text-label text-muted">
      <span>
        {name}
        {from.at && ` · ${formatStamp(from.at)}`}
        {from.manual && ` · ${m.bg_source_manual()}`}
      </span>
    </p>
  );
}
