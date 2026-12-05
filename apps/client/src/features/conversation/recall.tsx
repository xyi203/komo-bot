import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import type { MemoryUse } from "./events";

/** 实心点：过程里一行召回的标记。 */
export const mote = () => <span aria-hidden="true" className={cn("inline-block size-2 shrink-0 rounded-full bg-accent")} />;

/**
 * 过程面板里的一行召回：只读，不能点。记忆不再每轮自动注入（模型自己 `komo memory recall`，会作为脚本里的
 * 一个子调用出现在过程里），所以只有老会话的 `memory.injected` 事件还会到这里。
 */
export function RecallLine({ uses }: { uses: MemoryUse[] }) {
  return (
    <div className="mb-2 inline-flex items-center gap-2 py-0.5 text-body leading-6 text-muted">
      {mote()}
      {m.recall_brought({ parts: m.recall_references({ count: uses.length }) })}
    </div>
  );
}
